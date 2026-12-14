//! Bounded forward-only compressed audio FIFO; optional delete-on-close disk ring.
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub(super) const CHUNK: usize = 32 * 1024;
const DEFAULT_KIB: usize = 2048;
const MAX_KIB: usize = 2048;
const IDLE: Duration = Duration::from_secs(20);

pub(super) fn capacity(value: Option<&str>) -> Option<usize> {
    let kib = match value {
        Some(value) => value.parse::<usize>().ok()?,
        None => DEFAULT_KIB,
    };
    (32..=MAX_KIB)
        .contains(&kib)
        .then_some(kib)
        .filter(|kib| kib.is_multiple_of(32))
        .map(|kib| kib * 1024)
}

static NEXT_DISK: AtomicU64 = AtomicU64::new(0);

struct DiskRing {
    file: File,
    capacity: usize,
    head: usize,
    len: usize,
}

impl DiskRing {
    fn new(capacity: usize) -> io::Result<Self> {
        let file = loop {
            let path = std::env::temp_dir().join(format!(
                "veloce-prefetch-{}-{}.tmp",
                std::process::id(),
                NEXT_DISK.fetch_add(1, Ordering::Relaxed)
            ));
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .custom_flags(0x04000000) // FILE_FLAG_DELETE_ON_CLOSE
                .open(path)
            {
                Ok(file) => break file,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        };
        Ok(Self {
            file,
            capacity,
            head: 0,
            len: 0,
        })
    }

    fn push(&mut self, bytes: &[u8]) -> io::Result<()> {
        debug_assert!(bytes.len() <= self.capacity - self.len);
        let tail = (self.head + self.len) % self.capacity;
        let first = bytes.len().min(self.capacity - tail);
        self.file.seek(SeekFrom::Start(tail as u64))?;
        self.file.write_all(&bytes[..first])?;
        if first < bytes.len() {
            self.file.seek(SeekFrom::Start(0))?;
            self.file.write_all(&bytes[first..])?;
        }
        self.len += bytes.len();
        Ok(())
    }

    fn pop(&mut self, bytes: &mut [u8]) -> io::Result<()> {
        debug_assert!(bytes.len() <= self.len);
        let first = bytes.len().min(self.capacity - self.head);
        self.file.seek(SeekFrom::Start(self.head as u64))?;
        self.file.read_exact(&mut bytes[..first])?;
        if first < bytes.len() {
            self.file.seek(SeekFrom::Start(0))?;
            self.file.read_exact(&mut bytes[first..])?;
        }
        self.head = (self.head + bytes.len()) % self.capacity;
        self.len -= bytes.len();
        Ok(())
    }
}

enum Buffer {
    Ram(VecDeque<u8>),
    Disk(DiskRing),
}

impl Buffer {
    fn len(&self) -> usize {
        match self {
            Self::Ram(queue) => queue.len(),
            Self::Disk(queue) => queue.len,
        }
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn push(&mut self, bytes: &[u8]) -> io::Result<()> {
        match self {
            Self::Ram(queue) => {
                queue.extend(bytes);
                Ok(())
            }
            Self::Disk(queue) => queue.push(bytes),
        }
    }

    fn pop(&mut self, output: &mut [u8]) -> io::Result<()> {
        match self {
            Self::Ram(queue) => {
                let (first, second) = queue.as_slices();
                let n = output.len();
                let split = n.min(first.len());
                output[..split].copy_from_slice(&first[..split]);
                output[split..].copy_from_slice(&second[..n - split]);
                queue.drain(..n);
                Ok(())
            }
            Self::Disk(queue) => queue.pop(output),
        }
    }
}

struct State {
    queue: Buffer,
    consumed: u64,
    received: u64,
    high_water: usize,
    waits: u64,
    blocked: Duration,
    longest_wait: Duration,
    first_byte: Option<Duration>,
    eof_at: Option<Duration>,
    producer_error: Option<io::ErrorKind>,
    read_failure: Option<io::ErrorKind>,
    cancelled: bool,
}

struct Shared {
    capacity: usize,
    started: Instant,
    state: Mutex<State>,
    readable: Condvar,
    writable: Condvar,
}

#[derive(Clone)]
pub struct PipeAudioReader {
    shared: Arc<Shared>,
}

impl PipeAudioReader {
    pub(super) fn new(capacity: usize) -> Self {
        Self::with_buffer(capacity, Buffer::Ram(VecDeque::with_capacity(capacity)))
    }

    pub(super) fn new_disk(capacity: usize) -> io::Result<Self> {
        Ok(Self::with_buffer(
            capacity,
            Buffer::Disk(DiskRing::new(capacity)?),
        ))
    }

    fn with_buffer(capacity: usize, queue: Buffer) -> Self {
        Self {
            shared: Arc::new(Shared {
                capacity,
                started: Instant::now(),
                state: Mutex::new(State {
                    queue,
                    consumed: 0,
                    received: 0,
                    high_water: 0,
                    waits: 0,
                    blocked: Duration::ZERO,
                    longest_wait: Duration::ZERO,
                    first_byte: None,
                    eof_at: None,
                    producer_error: None,
                    read_failure: None,
                    cancelled: false,
                }),
                readable: Condvar::new(),
                writable: Condvar::new(),
            }),
        }
    }

    pub(super) fn received_bytes(&self) -> u64 {
        self.shared.state.lock().unwrap().received
    }

    pub fn queued_bytes(&self) -> usize {
        self.shared.state.lock().unwrap().queue.len()
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.shared.state.lock().unwrap().cancelled
    }

    pub fn first_byte_ms(&self) -> Option<u128> {
        self.shared
            .state
            .lock()
            .unwrap()
            .first_byte
            .map(|t| t.as_millis())
    }

    pub fn producer_eof(&self) -> bool {
        self.shared.state.lock().unwrap().eof_at.is_some()
    }

    pub(super) fn push(&self, mut bytes: &[u8]) -> bool {
        let shared = &self.shared;
        let mut state = shared.state.lock().unwrap();
        state
            .first_byte
            .get_or_insert_with(|| shared.started.elapsed());
        state.received += bytes.len() as u64;
        while !bytes.is_empty() {
            if state.queue.len() == shared.capacity && !state.cancelled {
                let start = Instant::now();
                state.waits += 1;
                while state.queue.len() == shared.capacity && !state.cancelled {
                    state = shared.writable.wait(state).unwrap();
                }
                let elapsed = start.elapsed();
                state.blocked += elapsed;
                state.longest_wait = state.longest_wait.max(elapsed);
            }
            if state.cancelled {
                return false;
            }
            let n = bytes.len().min(shared.capacity - state.queue.len());
            if let Err(error) = state.queue.push(&bytes[..n]) {
                state.producer_error = Some(error.kind());
                shared.readable.notify_all();
                return false;
            }
            state.high_water = state.high_water.max(state.queue.len());
            bytes = &bytes[n..];
            shared.readable.notify_one();
        }
        true
    }

    pub(super) fn end(&self, error: Option<io::ErrorKind>) {
        let mut state = self.shared.state.lock().unwrap();
        if let Some(error) = error {
            state.producer_error = Some(error);
        } else {
            state.eof_at = Some(self.shared.started.elapsed());
        }
        self.shared.readable.notify_all();
    }

    pub fn cancel(&self) {
        self.shared.state.lock().unwrap().cancelled = true;
        self.shared.readable.notify_all();
        self.shared.writable.notify_all();
    }

    pub fn report(&self) {
        let state = self.shared.state.lock().unwrap();
        println!(
            "pipe_bytes_consumed={} pipe_producer_eof={} pipe_read_failure={:?}",
            state.consumed,
            state.eof_at.is_some(),
            state.read_failure
        );
        println!(
            "bench_transport={}",
            serde_json::json!({
                "queue_capacity_bytes": self.shared.capacity,
                "producer_chunk_bytes": CHUNK,
                "queue_high_water_bytes": state.high_water,
                "queue_remaining_bytes": state.queue.len(),
                "producer_stdout_bytes": state.received,
                "consumer_bytes": state.consumed,
                "producer_block_events": state.waits,
                "producer_blocked_ms": state.blocked.as_millis(),
                "producer_longest_block_ms": state.longest_wait.as_millis(),
                "first_stdout_ms": state.first_byte.map(|t| t.as_millis()),
                "stdout_eof_ms": state.eof_at.map(|t| t.as_millis()),
                "producer_eof": state.eof_at.is_some(),
            })
        );
    }
}

impl Read for PipeAudioReader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        let shared = &self.shared;
        let mut state = shared.state.lock().unwrap();
        let deadline = Instant::now() + IDLE;
        loop {
            if let Some(kind) = state.read_failure {
                return Err(io::Error::new(kind, "audio pipe already failed"));
            }
            if state.cancelled {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "audio pipe cancelled",
                ));
            }
            if !state.queue.is_empty() {
                let n = output.len().min(state.queue.len());
                if let Err(error) = state.queue.pop(&mut output[..n]) {
                    state.read_failure = Some(error.kind());
                    state.cancelled = true;
                    shared.writable.notify_all();
                    return Err(error);
                }
                state.consumed += n as u64;
                shared.writable.notify_one();
                return Ok(n);
            }
            if let Some(kind) = state.producer_error {
                state.read_failure = Some(kind);
                return Err(io::Error::new(kind, "audio producer read failed"));
            }
            if state.eof_at.is_some() {
                return Ok(0);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                state.read_failure = Some(io::ErrorKind::TimedOut);
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "audio producer idle timeout",
                ));
            }
            state = shared.readable.wait_timeout(state, remaining).unwrap().0;
        }
    }
}

impl Seek for PipeAudioReader {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let state = self.shared.state.lock().unwrap();
        if matches!(position, SeekFrom::Current(0))
            || matches!(position, SeekFrom::Start(offset) if offset == state.consumed)
        {
            Ok(state.consumed)
        } else {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "audio pipe is not seekable",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_buffer_budgets() {
        assert_eq!(capacity(None), Some(2048 * 1024));
        assert_eq!(capacity(Some("1024")), Some(1024 * 1024));
        assert_eq!(capacity(Some("2048")), Some(2048 * 1024));
        for bad in ["0", "33", "2049", "no", "-1"] {
            assert_eq!(capacity(Some(bad)), None);
        }
    }

    #[test]
    fn bounded_queue_preserves_every_byte_under_backpressure() {
        for size in [32 * 1024, 256 * 1024, 1024 * 1024, 2048 * 1024] {
            let mut reader = PipeAudioReader::new(size);
            let writer = reader.clone();
            let expected: Vec<u8> = (0..size * 2 + 19).map(|n| (n % 251) as u8).collect();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    for chunk in expected.chunks(CHUNK) {
                        assert!(writer.push(chunk));
                    }
                    writer.end(None);
                });
                // Wait for deterministic backpressure before consuming.
                let deadline = Instant::now() + Duration::from_secs(3);
                loop {
                    if reader.shared.state.lock().unwrap().waits > 0 {
                        break;
                    }
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(1));
                }
                let mut actual = Vec::new();
                reader.read_to_end(&mut actual).unwrap();
                assert_eq!(actual, expected);
            });
            let state = reader.shared.state.lock().unwrap();
            assert_eq!(state.high_water, size);
            assert!(state.waits > 0);
            assert_eq!(state.received, state.consumed);
            assert!(state.queue.is_empty());
        }
    }

    #[test]
    fn disk_ring_wraps_and_preserves_bytes() {
        let mut reader = PipeAudioReader::new_disk(32).unwrap();
        assert!(reader.push(b"abcdefghijklmnopqrstuvwxyz012345"));
        let mut first = [0; 24];
        reader.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"abcdefghijklmnopqrstuvwx");
        assert!(reader.push(b"ABCDEFGHIJKLMNOPQRSTUVWX"));
        reader.end(None);
        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"yz012345ABCDEFGHIJKLMNOPQRSTUVWX");
        let state = reader.shared.state.lock().unwrap();
        assert_eq!(state.high_water, 32);
        let Buffer::Disk(disk) = &state.queue else {
            panic!("expected disk buffer");
        };
        assert!(disk.file.metadata().unwrap().len() <= 32);
    }

    #[test]
    fn disk_ring_backpressure_and_cancel() {
        let reader = PipeAudioReader::new_disk(32).unwrap();
        let writer = reader.clone();
        let worker = std::thread::spawn(move || writer.push(&[1; 64]));
        let deadline = Instant::now() + Duration::from_secs(3);
        while reader.shared.state.lock().unwrap().waits == 0 {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        reader.cancel();
        assert!(!worker.join().unwrap());
    }

    #[test]
    fn cancel_unblocks_full_queue_producer() {
        let reader = PipeAudioReader::new(32);
        let writer = reader.clone();
        let worker = std::thread::spawn(move || writer.push(&[1; 64]));
        let deadline = Instant::now() + Duration::from_secs(3);
        while reader.shared.state.lock().unwrap().waits == 0 {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        reader.cancel();
        assert!(!worker.join().unwrap());
    }

    #[test]
    fn cancellation_interrupts_waiting_reader_without_retryable_interrupted() {
        let mut reader = PipeAudioReader::new(32);
        let cancel = reader.clone();
        let worker = std::thread::spawn(move || {
            let mut byte = [0];
            reader.read_exact(&mut byte).unwrap_err().kind()
        });
        cancel.cancel();
        assert_eq!(worker.join().unwrap(), io::ErrorKind::ConnectionAborted);
    }

    #[test]
    fn producer_error_drains_prefix_then_fails() {
        let mut reader = PipeAudioReader::new(32);
        assert!(reader.push(b"abc"));
        reader.end(Some(io::ErrorKind::ConnectionReset));
        let mut actual = Vec::new();
        assert_eq!(
            reader.read_to_end(&mut actual).unwrap_err().kind(),
            io::ErrorKind::ConnectionReset
        );
        assert_eq!(actual, b"abc");
        assert!(!reader.producer_eof());
    }
}
