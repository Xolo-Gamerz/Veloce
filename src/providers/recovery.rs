//! Experimental recovery of an ordinary authorized transfer. No upstream
//! stdout retries: each fresh attempt must reproduce the exact prior prefix.
use super::{PipeAudioReader, ProviderError, Result, YtDlpCliResolver, pipe_buffer, telemetry};
use sha2::{Digest, Sha256};
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Instant;

const QUEUE: usize = 2 * 1024 * 1024;
const DISK_QUEUE: usize = 8 * 1024 * 1024;
const MAX_REPLAY_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Default)]
struct Prefix {
    digest: Sha256,
    bytes: u64,
}

impl Prefix {
    fn append(&mut self, bytes: &[u8]) {
        self.digest.update(bytes);
        self.bytes += bytes.len() as u64;
    }

    fn verify(&self, replay: &Prefix) -> Result<()> {
        if replay.bytes != self.bytes {
            return Err(ProviderError::ReplayPrefixIncomplete);
        }
        if self.digest.clone().finalize() != replay.digest.clone().finalize() {
            return Err(ProviderError::ReplayPrefixMismatch);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Stats {
    attempts: u64,
    replayed_bytes: u64,
    verified_prefix: bool,
    peak_commit: usize,
    injected: bool,
    injection_queue_bytes: Option<usize>,
    recovery_ms: Option<u128>,
    recovery_started: Option<Instant>,
    recovering: Arc<AtomicBool>,
}

pub struct RecoveringAudio {
    reader: PipeAudioReader,
    active: Arc<Mutex<Option<PipeAudioReader>>>,
    worker: Option<JoinHandle<()>>,
    result: mpsc::Receiver<Result<(f64, usize)>>,
    monitor: Option<telemetry::Monitor>,
    recovering: Arc<AtomicBool>,
}

impl RecoveringAudio {
    pub fn open(id: &str, inject_after: Option<u64>) -> Result<Self> {
        Self::open_inner(id, inject_after, true)
    }

    pub fn open_for_engine(id: &str) -> Result<Self> {
        Self::open_inner(id, None, false)
    }

    fn open_inner(id: &str, inject_after: Option<u64>, benchmark: bool) -> Result<Self> {
        if inject_after.is_some_and(|n| !(1024..=MAX_REPLAY_BYTES).contains(&n)) {
            return Err(ProviderError::InvalidInput);
        }
        if id.len() != 11
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(ProviderError::InvalidInput);
        }
        let id = id.to_owned();
        let (reader, budget, disk_buffer) = if benchmark {
            (PipeAudioReader::new(QUEUE), QUEUE, false)
        } else {
            match PipeAudioReader::new_disk(DISK_QUEUE) {
                Ok(reader) => (reader, DISK_QUEUE, true),
                Err(_) => (PipeAudioReader::new(QUEUE), QUEUE, false),
            }
        };
        let producer = reader.clone();
        let active = Arc::new(Mutex::new(None));
        let worker_active = active.clone();
        let (tx, result) = mpsc::sync_channel(1);
        let jobs = Arc::new(Mutex::new(telemetry::RecoveryJobs::default()));
        let monitor = benchmark.then(|| telemetry::Monitor::start_recovery(jobs.clone()));
        let recovering = Arc::new(AtomicBool::new(false));
        let worker_recovering = recovering.clone();
        let worker = std::thread::spawn(move || {
            let mut prefix = Prefix::default();
            let mut stats = Stats {
                recovering: worker_recovering,
                ..Stats::default()
            };
            let outcome = run(
                &id,
                &producer,
                &worker_active,
                &jobs,
                inject_after,
                &mut prefix,
                &mut stats,
            );
            stats.recovering.store(false, Ordering::Release);
            jobs.lock().unwrap().done();
            println!(
                "bench_recovery={}",
                serde_json::json!({
                    "attempts": stats.attempts,
                    "replayed_prefix_bytes": stats.replayed_bytes,
                    "verified_prefix": stats.verified_prefix,
                    "published_bytes": prefix.bytes,
                    "resolver_peak_commit": stats.peak_commit,
                    "success": outcome.is_ok(),
                    "fault_after_bytes": inject_after,
                    "fault_injected": stats.injected,
                    "queued_bytes_at_fault": stats.injection_queue_bytes,
                    "recovery_ms": stats.recovery_ms,
                    "queue_capacity_bytes": budget,
                    "disk_buffer": disk_buffer,
                    "inner_queue_capacity_bytes": pipe_buffer::CHUNK,
                })
            );
            let _ = tx.send(outcome);
            // EOF permits the decoder to drain verified data. The separate
            // result channel is authoritative, even when decoding ends cleanly.
            producer.end(None);
        });
        Ok(Self {
            reader,
            active,
            worker: Some(worker),
            result,
            monitor,
            recovering,
        })
    }

    pub fn reader(&self) -> PipeAudioReader {
        self.reader.clone()
    }

    pub fn recovery_flag(&self) -> Arc<AtomicBool> {
        self.recovering.clone()
    }

    pub fn mark_playing(&self) {
        if let Some(monitor) = &self.monitor {
            monitor.mark_playing();
        }
    }

    pub fn finish(&mut self) -> Result<(f64, usize)> {
        io::copy(&mut self.reader, &mut io::sink())
            .map_err(|_| ProviderError::MediaPipeReadFailed)?;
        if let Some(worker) = self.worker.take() {
            worker
                .join()
                .map_err(|_| ProviderError::ResolverProcessControl)?;
        }
        if let Some(monitor) = self.monitor.take() {
            monitor.finish();
        }
        self.result
            .recv()
            .map_err(|_| ProviderError::ResolverProcessControl)?
    }
}

impl Drop for RecoveringAudio {
    fn drop(&mut self) {
        self.reader.cancel();
        super::SINGLE_FLIGHT.wake_cancelled();
        if let Some(reader) = self.active.lock().unwrap().as_ref() {
            reader.cancel();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn retryable(error: ProviderError) -> bool {
    matches!(
        error,
        ProviderError::ResolverConnectionLost
            | ProviderError::ResolverTransferTimeout
            | ProviderError::ResolverTransferIncomplete
    )
}

fn run(
    id: &str,
    producer: &PipeAudioReader,
    active: &Mutex<Option<PipeAudioReader>>,
    jobs: &Mutex<telemetry::RecoveryJobs>,
    inject_after: Option<u64>,
    prefix: &mut Prefix,
    stats: &mut Stats,
) -> Result<(f64, usize)> {
    let resolver = YtDlpCliResolver::from_env();
    let mut first_duration = None;
    for attempt in 0..2 {
        if producer.is_cancelled() {
            return Err(ProviderError::MediaPipeReadFailed);
        }
        stats.attempts += 1;
        let mut pipe = resolver.stream_with_capacity(id, pipe_buffer::CHUNK, Some(producer))?;
        jobs.lock().unwrap().add(pipe.duplicate_job()?);
        let mut reader = pipe.reader();
        {
            let mut slot = active.lock().unwrap();
            if producer.is_cancelled() {
                return Err(ProviderError::MediaPipeReadFailed);
            }
            *slot = Some(reader.clone());
        }
        let target = prefix.bytes;
        let mut replay = Prefix::default();
        let mut verified = attempt == 0 || target == 0;
        let mut bytes = [0; pipe_buffer::CHUNK];
        let mut inject = false;
        loop {
            let limit = if attempt == 0 {
                inject_after.map_or(bytes.len(), |target| {
                    (target - prefix.bytes).min(bytes.len() as u64) as usize
                })
            } else {
                bytes.len()
            };
            let count = reader
                .read(&mut bytes[..limit])
                .map_err(|_| ProviderError::MediaPipeReadFailed)?;
            if count == 0 {
                break;
            }
            let mut chunk = &bytes[..count];
            if !verified {
                let take = chunk.len().min((target - replay.bytes) as usize);
                replay.append(&chunk[..take]);
                stats.replayed_bytes += take as u64;
                chunk = &chunk[take..];
                if replay.bytes == target {
                    prefix.verify(&replay)?;
                    verified = true;
                    stats.verified_prefix = true;
                    stats.recovering.store(false, Ordering::Release);
                    stats.recovery_ms = stats
                        .recovery_started
                        .map(|start| start.elapsed().as_millis());
                }
            }
            if !chunk.is_empty() {
                if !producer.push(chunk) {
                    return Err(ProviderError::MediaPipeReadFailed);
                }
                prefix.append(chunk);
            }
            if attempt == 0 && inject_after == Some(prefix.bytes) {
                stats.injection_queue_bytes = Some(producer.queued_bytes());
                stats.recovery_started = Some(Instant::now());
                inject = true;
                break;
            }
        }
        let outcome = if inject {
            match pipe.inject_fault() {
                Ok((_, _)) => {
                    stats.injected = true;
                    eprintln!("recovery_fault_injected prefix_bytes={}", prefix.bytes);
                    Err(ProviderError::ResolverConnectionLost)
                }
                Err(error) => Err(error),
            }
        } else {
            pipe.finish()
        };
        let duration = pipe.observed_duration;
        stats.peak_commit = stats.peak_commit.max(pipe.observed_peak.unwrap_or(0));
        // Drop/reap the entire first job before a fresh attempt is opened.
        *active.lock().unwrap() = None;
        drop(reader);
        drop(pipe);
        if attempt == 1 && !verified {
            return match outcome {
                Err(error) if !retryable(error) => Err(error),
                _ => Err(ProviderError::ReplayPrefixIncomplete),
            };
        }
        match outcome {
            Ok((duration, _)) => {
                if inject_after.is_some() && !stats.injected {
                    return Err(ProviderError::FaultInjectionNotReached);
                }
                if first_duration.is_some_and(|first: f64| (first - duration).abs() > 0.001) {
                    return Err(ProviderError::ReplayMetadataMismatch);
                }
                return Ok((duration, stats.peak_commit));
            }
            Err(error)
                if attempt == 0
                    && retryable(error)
                    && prefix.bytes > 0
                    && prefix.bytes <= MAX_REPLAY_BYTES
                    && duration.is_some()
                    && !producer.is_cancelled() =>
            {
                first_duration = duration;
                stats.recovering.store(true, Ordering::Release);
                stats.recovery_started.get_or_insert_with(Instant::now);
                eprintln!(
                    "recovery_restart reason={error} prefix_bytes={}",
                    prefix.bytes
                );
            }
            Err(error) => return Err(error),
        }
    }
    Err(ProviderError::ResolverFailed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_digest_is_chunk_boundary_independent() {
        let mut first = Prefix::default();
        first.append(b"abcdef");
        let mut replay = Prefix::default();
        replay.append(b"ab");
        replay.append(b"cdef");
        assert!(first.verify(&replay).is_ok());
        replay.append(b"g");
        assert_eq!(
            first.verify(&replay),
            Err(ProviderError::ReplayPrefixIncomplete)
        );
        let mut changed = Prefix::default();
        changed.append(b"abcdeg");
        assert_eq!(
            first.verify(&changed),
            Err(ProviderError::ReplayPrefixMismatch)
        );
    }

    #[test]
    fn access_denial_is_never_retryable() {
        for error in [
            ProviderError::HttpForbidden,
            ProviderError::HttpUnauthorized,
            ProviderError::BotVerificationRequired,
            ProviderError::LoginRequired,
            ProviderError::AgeVerificationRequired,
            ProviderError::RateLimited,
            ProviderError::ResolverFailed,
            ProviderError::MediaPipeReadFailed,
        ] {
            assert!(!retryable(error));
        }
        assert!(retryable(ProviderError::ResolverConnectionLost));
    }
}
