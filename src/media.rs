//! Source adapters for the single persistent playback engine.
use crate::queue::MediaInput;
use std::ffi::OsString;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use veloce::providers::external::{PipeAudio, PipeAudioReader, RecoveringAudio, YtDlpCliResolver};
use veloce::transport::{Cancellation, ResumableReader};

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Entry {
    File(OsString),
    Http(String),
    External(String),
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.kind())
    }
}

impl Entry {
    pub fn parse(arg: OsString) -> crate::Result<Self> {
        if let Some(s) = arg.to_str() {
            if let Some(id) = s.strip_prefix("yt:") {
                return Ok(Self::External(crate::youtube_input::video_id(id)?));
            }
            if s.starts_with("http://") || s.starts_with("https://") {
                if s.len() > 8192 {
                    return Err("media URL too long".into());
                }
                return Ok(Self::Http(s.to_owned()));
            }
            if s.contains("://") {
                return Err("unsupported media scheme".into());
            }
        }
        if arg.is_empty() {
            return Err("empty media path".into());
        }
        Ok(Self::File(arg))
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::File(_) => "file",
            Self::Http(_) => "http-range",
            Self::External(_) => "external-pipe",
        }
    }
}

#[derive(Clone)]
pub enum Cancel {
    Token(Cancellation),
    Pipe(PipeAudioReader),
    Recovered(PipeAudioReader, Arc<AtomicBool>),
}

impl Cancel {
    pub fn cancel(&self) {
        match self {
            Self::Token(token) => token.cancel(),
            Self::Pipe(reader) | Self::Recovered(reader, _) => reader.cancel(),
        }
    }

    pub fn recovering(&self) -> bool {
        matches!(self, Self::Recovered(_, flag) if flag.load(Ordering::Acquire))
    }
}

struct Local {
    file: std::fs::File,
    cancel: Cancellation,
    failure: Arc<OnceLock<io::ErrorKind>>,
}

impl Read for Local {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.cancel.check()?;
        self.file.read(out).inspect_err(|error| {
            let _ = self.failure.set(error.kind());
        })
    }
}

impl Seek for Local {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.cancel.check()?;
        self.file.seek(pos).inspect_err(|error| {
            let _ = self.failure.set(error.kind());
        })
    }
}

struct SharedRange(Arc<Mutex<ResumableReader>>);

impl Read for SharedRange {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.0.lock().unwrap().read(out)
    }
}

impl Seek for SharedRange {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.0.lock().unwrap().seek(pos)
    }
}

pub struct Prepared {
    pub reader: Box<dyn MediaInput>,
    pub byte_len: Option<u64>,
    pub hint: Option<&'static str>,
    pub completion: Completion,
}

pub enum Completion {
    File(Arc<OnceLock<io::ErrorKind>>),
    Http(Arc<Mutex<ResumableReader>>),
    External(PipeAudio),
    Recovered(RecoveringAudio),
}

pub struct Finished {
    pub expected_duration: Option<f64>,
    pub metrics: serde_json::Value,
}

impl Completion {
    pub fn finish(&mut self, decoder_ok: bool) -> crate::Result<Finished> {
        let (duration, metrics) = match self {
            Self::File(failure) => {
                if let Some(kind) = failure.get() {
                    return Err(io::Error::new(*kind, "local media read failed").into());
                }
                (None, serde_json::json!({}))
            }
            Self::Http(reader) => {
                let reader = reader.lock().unwrap();
                if let Some(kind) = reader.failure.get() {
                    return Err(io::Error::new(*kind, "resumable media read failed").into());
                }
                let m = reader.metrics();
                (
                    None,
                    serde_json::json!({
                        "requests": m.requests, "retries": m.retries,
                        "verified_blocks": m.verified_blocks, "discarded_bytes": m.discarded_bytes,
                        "peak_block_bytes": m.peak_block_bytes,
                    }),
                )
            }
            Self::Recovered(pipe) => {
                if !decoder_ok && !pipe.reader().producer_eof() {
                    return Ok(Finished {
                        expected_duration: None,
                        metrics: serde_json::json!({}),
                    });
                }
                let (duration, peak) = pipe.finish()?;
                (
                    Some(duration),
                    serde_json::json!({"resolver_peak_commit": peak, "prefix_recovery": true}),
                )
            }
            Self::External(pipe) => {
                if !decoder_ok && !pipe.reader().producer_eof() {
                    return Ok(Finished {
                        expected_duration: None,
                        metrics: serde_json::json!({}),
                    });
                }
                let (duration, peak) = pipe.finish()?;
                (
                    Some(duration),
                    serde_json::json!({"resolver_peak_commit": peak}),
                )
            }
        };
        Ok(Finished {
            expected_duration: duration,
            metrics,
        })
    }
}

pub fn prepare_recovered(pipe: RecoveringAudio, attach: impl Fn(Cancel)) -> Prepared {
    let reader = pipe.reader();
    attach(Cancel::Recovered(reader.clone(), pipe.recovery_flag()));
    Prepared {
        reader: Box::new(reader),
        byte_len: None,
        hint: Some("m4a"),
        completion: Completion::Recovered(pipe),
    }
}

pub fn open(entry: &Entry, recover: bool, attach: impl Fn(Cancel)) -> crate::Result<Prepared> {
    let token = Cancellation::default();
    attach(Cancel::Token(token.clone()));
    token.check()?;
    match entry {
        Entry::File(path) => {
            let file = std::fs::File::open(path)?;
            let metadata = file.metadata()?;
            if !metadata.is_file() {
                return Err("media path must be a regular file".into());
            }
            let failure = Arc::new(OnceLock::new());
            Ok(Prepared {
                reader: Box::new(Local {
                    file,
                    cancel: token,
                    failure: failure.clone(),
                }),
                byte_len: Some(metadata.len()),
                hint: None,
                completion: Completion::File(failure),
            })
        }
        Entry::Http(url) => {
            let source = ResumableReader::open(url, token)?;
            let byte_len = source.byte_len();
            let reader = Arc::new(Mutex::new(source));
            Ok(Prepared {
                reader: Box::new(SharedRange(reader.clone())),
                byte_len: Some(byte_len),
                hint: None,
                completion: Completion::Http(reader),
            })
        }
        Entry::External(id) if recover => {
            let pipe = RecoveringAudio::open_for_engine(id)?;
            Ok(prepare_recovered(pipe, attach))
        }
        Entry::External(id) => {
            let pipe = YtDlpCliResolver::from_env().stream_authorized_audio(id)?;
            let reader = pipe.reader();
            attach(Cancel::Pipe(reader.clone()));
            Ok(Prepared {
                reader: Box::new(reader),
                byte_len: None,
                hint: Some("m4a"),
                completion: Completion::External(pipe),
            })
        }
    }
}
