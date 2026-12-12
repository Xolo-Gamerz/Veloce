//! Experimental, user-installed resolver for media the user is authorized to stream.
//! No vendored runtime, browser, credential extraction, custom verification or retries.
use super::{ProviderError, Result, StreamResolver, StreamTicket};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::Value;
use std::ffi::OsString;
use std::io::{self, Read};
use std::os::windows::io::{AsRawHandle, BorrowedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

#[path = "telemetry.rs"]
mod telemetry;

static SINGLE_FLIGHT: Mutex<()> = Mutex::new(());
const LIMIT: usize = 32 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_MEDIA_BYTES: u64 = 64 * 1024 * 1024;
const TEMPLATE: &str = r#"{"url":%(url)j,"format_id":%(format_id)j,"protocol":%(protocol)j,"ext":%(ext)j,"acodec":%(acodec)j,"vcodec":%(vcodec)j,"http_headers":%(http_headers)j,"duration":%(duration)j}"#;

pub struct YtDlpCliResolver {
    program: OsString,
    quickjs: OsString,
    pub last_peak_commit: Option<usize>,
    pub last_duration_secs: Option<f64>,
}

impl YtDlpCliResolver {
    pub fn from_env() -> Self {
        let quickjs = match std::env::var_os("VELOCE_QUICKJS") {
            Some(path) => {
                let mut arg = OsString::from("quickjs:");
                arg.push(path);
                arg
            }
            None => OsString::from("quickjs"),
        };
        Self {
            program: std::env::var_os("VELOCE_YT_DLP")
                .unwrap_or_else(|| OsString::from("yt-dlp.exe")),
            quickjs,
            last_peak_commit: None,
            last_duration_secs: None,
        }
    }
}

/// A single authorized downloaded recording, deleted on ordinary return/error.
pub struct StagedAudio {
    directory: PathBuf,
    pub duration_secs: f64,
    pub peak_commit: usize,
    pub bytes: u64,
}

impl StagedAudio {
    fn create() -> Result<Self> {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| ProviderError::MediaStagingFailed)?
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("veloce-audio-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&directory).map_err(|_| ProviderError::MediaStagingFailed)?;
        Ok(Self {
            directory,
            duration_secs: 0.0,
            peak_commit: 0,
            bytes: 0,
        })
    }

    pub fn open(&self) -> io::Result<std::fs::File> {
        std::fs::File::open(self.directory.join("audio.m4a"))
    }

    pub fn cleanup(self) -> Result<()> {
        std::fs::remove_dir_all(&self.directory).map_err(|_| ProviderError::MediaStagingFailed)
    }
}

impl Drop for StagedAudio {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn staged_size(path: &Path) -> Result<u64> {
    let metadata =
        std::fs::symlink_metadata(path).map_err(|_| ProviderError::MediaStagingFailed)?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_MEDIA_BYTES {
        return Err(ProviderError::MediaStagingFailed);
    }
    Ok(metadata.len())
}

impl YtDlpCliResolver {
    /// Explicit download-first mode for media the user has permission to download.
    /// Not a fallback from a denied direct URL. Uses normal upstream transfer.
    pub fn stage_authorized_audio(&self, id: &str) -> Result<StagedAudio> {
        if id.len() != 11
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(ProviderError::InvalidInput);
        }
        let mut audio = StagedAudio::create()?;
        let mut command = Command::new(&self.program);
        command.args([
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-remote-components",
            "--no-cache-dir",
            "--no-playlist",
            "--no-progress",
            "--no-simulate",
            "--retries",
            "0",
            "--fragment-retries",
            "0",
            "--extractor-retries",
            "0",
            "--fixup",
            "never",
            "--max-filesize",
            "64M",
            "--no-js-runtimes",
            "--js-runtimes",
        ]);
        command.arg(&self.quickjs);
        command.arg("--paths").arg(&audio.directory);
        command.args([
            "-f",
            "140",
            "-o",
            "audio.m4a",
            "--print",
            r#"after_move:{"format_id":%(format_id)j,"ext":%(ext)j,"acodec":%(acodec)j,"vcodec":%(vcodec)j,"duration":%(duration)j}"#,
            "--",
        ]);
        command.arg(format!("https://music.youtube.com/watch?v={id}"));
        let output = execute(command, TRANSFER_TIMEOUT)?;
        let value: Value =
            serde_json::from_slice(&output.stdout).map_err(|_| ProviderError::InvalidResponse)?;
        audio.duration_secs = validate_audio_metadata(&value)?;
        audio.bytes = staged_size(&audio.directory.join("audio.m4a"))?;
        audio.peak_commit = output.peak_commit;
        Ok(audio)
    }
}

impl StreamResolver for YtDlpCliResolver {
    fn resolve(&mut self, id: &str) -> Result<StreamTicket> {
        self.last_peak_commit = None;
        self.last_duration_secs = None;
        if id.len() != 11
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(ProviderError::InvalidInput);
        }
        let mut command = Command::new(&self.program);
        command.args([
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-remote-components",
            "--no-cache-dir",
            "--no-playlist",
            "--no-warnings",
            "--no-progress",
            "--simulate",
            "--no-js-runtimes",
            "--js-runtimes",
        ]);
        command.arg(&self.quickjs);
        command.args(["-f", "140", "--print", TEMPLATE, "--"]);
        command.arg(format!("https://music.youtube.com/watch?v={id}"));
        let output = execute(command, TIMEOUT)?;
        self.last_peak_commit = Some(output.peak_commit);
        let (ticket, duration) = parse_ticket(&output.stdout)?;
        ticket.ensure_fresh()?;
        self.last_duration_secs = Some(duration);
        Ok(ticket)
    }
}

fn validate_audio_metadata(value: &Value) -> Result<f64> {
    if value["format_id"].as_str() != Some("140")
        || value["ext"].as_str() != Some("m4a")
        || value["vcodec"].as_str() != Some("none")
        || !value["acodec"]
            .as_str()
            .is_some_and(|s| s.starts_with("mp4a"))
    {
        return Err(ProviderError::NoDirectAudio);
    }
    let duration = value["duration"]
        .as_f64()
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0 && *seconds <= 86_400.0)
        .ok_or(ProviderError::InvalidResponse)?;
    Ok(duration)
}

fn parse_ticket(bytes: &[u8]) -> Result<(StreamTicket, f64)> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| ProviderError::InvalidResponse)?;
    let duration = validate_audio_metadata(&value)?;
    if value["protocol"].as_str() != Some("https") {
        return Err(ProviderError::NoDirectAudio);
    }
    let raw = value["url"]
        .as_str()
        .filter(|s| s.len() <= 8192)
        .ok_or(ProviderError::InvalidResponse)?;
    let url = reqwest::Url::parse(raw).map_err(|_| ProviderError::InvalidResponse)?;
    let host = url.host_str().unwrap_or("");
    if url.scheme() != "https"
        || !(host == "googlevideo.com" || host.ends_with(".googlevideo.com"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port().is_some_and(|port| port != 443)
    {
        return Err(ProviderError::InvalidResponse);
    }
    let mut expires_at = None;
    for (key, val) in url.query_pairs() {
        if key == "expire" {
            if expires_at.is_some() {
                return Err(ProviderError::InvalidResponse);
            }
            expires_at = Some(val.parse().map_err(|_| ProviderError::InvalidResponse)?);
        }
    }
    let mut headers = HeaderMap::new();
    if let Some(values) = value["http_headers"].as_object() {
        if values.len() > 16 {
            return Err(ProviderError::UnsupportedHeaders);
        }
        for (key, val) in values {
            let name = HeaderName::from_bytes(key.as_bytes())
                .map_err(|_| ProviderError::UnsupportedHeaders)?;
            if !matches!(
                name.as_str(),
                "user-agent"
                    | "accept"
                    | "accept-language"
                    | "referer"
                    | "origin"
                    | "sec-fetch-mode"
                    | "sec-fetch-site"
                    | "sec-fetch-dest"
                    | "dnt"
            ) {
                // Never propagate cookies, credentials, range overrides or arbitrary headers.
                return Err(ProviderError::UnsupportedHeaders);
            }
            let text = val
                .as_str()
                .filter(|s| s.len() <= 2048)
                .ok_or(ProviderError::UnsupportedHeaders)?;
            let header =
                HeaderValue::from_str(text).map_err(|_| ProviderError::UnsupportedHeaders)?;
            headers.insert(name, header);
        }
    } else if !value["http_headers"].is_null() {
        return Err(ProviderError::UnsupportedHeaders);
    }
    Ok((
        StreamTicket {
            url: url.to_string(),
            bitrate: 0,
            expires_at,
            headers,
        },
        duration,
    ))
}

// Eight queued 32 KiB chunks, plus one chunk each at the reader and producer.
// The OS pipe and decoder have their own bounded buffers. No media file.
const PIPE_CHUNK: usize = 32 * 1024;
const PIPE_SLOTS: usize = 8;
const PIPE_IDLE_TIMEOUT: Duration = Duration::from_secs(20);
const PIPE_META: &str = "VELOCE_META=";

struct PipeState {
    incoming: mpsc::Receiver<io::Result<Vec<u8>>>,
    current: io::Cursor<Vec<u8>>,
    position: u64,
    failure: Option<io::ErrorKind>,
}

#[derive(Clone)]
pub struct PipeAudioReader {
    state: Arc<Mutex<PipeState>>,
    eof: Arc<AtomicBool>,
}

impl PipeAudioReader {
    pub fn producer_eof(&self) -> bool {
        self.eof.load(Ordering::Acquire)
    }

    pub fn report(&self) {
        if let Ok(state) = self.state.lock() {
            println!(
                "pipe_bytes_consumed={} pipe_producer_eof={} pipe_read_failure={:?}",
                state.position,
                self.producer_eof(),
                state.failure
            );
        }
    }
}

impl Read for PipeAudioReader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("audio pipe poisoned"))?;
        if let Some(kind) = state.failure {
            return Err(io::Error::new(kind, "audio pipe already failed"));
        }
        if state.current.position() as usize == state.current.get_ref().len() {
            match state.incoming.recv_timeout(PIPE_IDLE_TIMEOUT) {
                Ok(Ok(chunk)) => state.current = io::Cursor::new(chunk),
                Ok(Err(error)) => {
                    state.failure = Some(error.kind());
                    return Err(error);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) if self.producer_eof() => return Ok(0),
                Err(error) => {
                    let kind = match error {
                        mpsc::RecvTimeoutError::Timeout => io::ErrorKind::TimedOut,
                        mpsc::RecvTimeoutError::Disconnected => io::ErrorKind::BrokenPipe,
                    };
                    state.failure = Some(kind);
                    return Err(io::Error::new(kind, "audio producer stopped responding"));
                }
            }
        }
        let count = state.current.read(output)?;
        state.position += count as u64;
        Ok(count)
    }
}

impl io::Seek for PipeAudioReader {
    fn seek(&mut self, position: io::SeekFrom) -> io::Result<u64> {
        let state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("audio pipe poisoned"))?;
        // Position queries and no-op seeks are fine. No backward seeking or
        // unbounded replay cache. Symphonia handles its own lookback buffer.
        if matches!(position, io::SeekFrom::Current(0))
            || matches!(position, io::SeekFrom::Start(offset) if offset == state.position)
        {
            Ok(state.position)
        } else {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "audio pipe is not seekable",
            ))
        }
    }
}

pub struct PipeAudio {
    child: Child,
    job: Option<Job>,
    reader: PipeAudioReader,
    stderr: mpsc::Receiver<io::Result<(Vec<u8>, bool)>>,
    _flight: std::sync::MutexGuard<'static, ()>,
}

impl PipeAudio {
    pub fn reader(&self) -> PipeAudioReader {
        self.reader.clone()
    }

    pub fn monitor(&self) -> Result<telemetry::Monitor> {
        let job = self
            .job
            .as_ref()
            .ok_or(ProviderError::ResolverProcessControl)?;
        // SAFETY: the live job owns this handle; the sampler receives a duplicate.
        let borrowed = unsafe { BorrowedHandle::borrow_raw(job.0.cast()) };
        let owned = borrowed
            .try_clone_to_owned()
            .map_err(|_| ProviderError::ResolverProcessControl)?;
        Ok(telemetry::Monitor::start(owned))
    }

    pub fn finish(&mut self) -> Result<(f64, usize)> {
        // Check the actual end of transfer, including any trailing container
        // bytes the decoder did not consume. A partial decode is not success.
        let drain_result = io::copy(&mut self.reader, &mut io::sink());
        if let Err(error) = drain_result {
            let kind = error.kind();
            eprintln!("pipe_failure_stage=read kind={kind:?}");
            return Err(if kind == io::ErrorKind::TimedOut {
                ProviderError::MediaPipeIdleTimeout
            } else {
                ProviderError::MediaPipeReadFailed
            });
        }
        let start = Instant::now();
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if start.elapsed() < Duration::from_secs(5) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(None) => return Err(ProviderError::ResolverTimeout),
                Err(_) => return Err(ProviderError::ResolverProcessControl),
            }
        };
        let peak = self
            .job
            .as_ref()
            .ok_or(ProviderError::ResolverProcessControl)?
            .peak_commit()?;
        drop(self.job.take());
        let (stderr, oversized) = self
            .stderr
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| ProviderError::ResolverProcessControl)?
            .map_err(|_| ProviderError::ResolverFailed)?;
        if oversized {
            return Err(ProviderError::ResolverOutputTooLarge);
        }
        if !status.success() {
            let code = status.code().unwrap_or(-1);
            eprintln!("pipe_failure_stage=child_exit code={code}");
            let reason = child_error(&stderr);
            return Err(if reason == ProviderError::ResolverFailed {
                ProviderError::ResolverExited(code)
            } else {
                reason
            });
        }
        let text = std::str::from_utf8(&stderr).map_err(|_| ProviderError::InvalidResponse)?;
        let mut metadata = text.lines().filter_map(|line| line.strip_prefix(PIPE_META));
        let value: Value =
            serde_json::from_str(metadata.next().ok_or(ProviderError::InvalidResponse)?)
                .map_err(|_| ProviderError::InvalidResponse)?;
        if metadata.next().is_some() {
            return Err(ProviderError::InvalidResponse);
        }
        Ok((validate_audio_metadata(&value)?, peak))
    }
}

impl Drop for PipeAudio {
    fn drop(&mut self) {
        // Closing the job terminates the producer and descendants, including
        // when the reader is blocked on backpressure or playback is cancelled.
        drop(self.job.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl YtDlpCliResolver {
    /// Explicit incremental transfer of authorized media via the ordinary
    /// upstream downloader. No signed URL rewriting or denial fallback.
    pub fn stream_authorized_audio(&self, id: &str) -> Result<PipeAudio> {
        if id.len() != 11
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(ProviderError::InvalidInput);
        }
        let flight = SINGLE_FLIGHT
            .lock()
            .map_err(|_| ProviderError::ResolverProcessControl)?;
        let job = Job::new()?;
        let mut command = Command::new(&self.program);
        command.args([
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-remote-components",
            "--no-cache-dir",
            "--no-playlist",
            "--no-progress",
            "--no-simulate",
            "--no-part",
            "--retries",
            "0",
            "--fragment-retries",
            "0",
            "--extractor-retries",
            "0",
            "--socket-timeout",
            "15",
            "--fixup",
            "never",
            "--no-js-runtimes",
            "--js-runtimes",
        ]);
        command.arg(&self.quickjs);
        command.args([
            "-f",
            "140[protocol=https]",
            "-o",
            "-",
            "--print",
            r#"before_dl:VELOCE_META={"format_id":%(format_id)j,"ext":%(ext)j,"acodec":%(acodec)j,"vcodec":%(vcodec)j,"duration":%(duration)j}"#,
            "--",
        ]);
        command.arg(format!("https://music.youtube.com/watch?v={id}"));
        let mut child = command
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    ProviderError::ResolverMissing
                } else {
                    ProviderError::ResolverFailed
                }
            })?;
        if let Err(error) = job.assign(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        let mut stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let (tx, rx) = mpsc::sync_channel(PIPE_SLOTS);
        let (err_tx, err_rx) = mpsc::sync_channel(1);
        let eof = Arc::new(AtomicBool::new(false));
        let producer_eof = eof.clone();
        std::thread::spawn(move || {
            loop {
                let mut bytes = vec![0; PIPE_CHUNK];
                match stdout.read(&mut bytes) {
                    Ok(0) => {
                        producer_eof.store(true, Ordering::Release);
                        break;
                    }
                    Ok(count) => {
                        bytes.truncate(count);
                        if tx.send(Ok(bytes)).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = tx.send(Err(error));
                        break;
                    }
                }
            }
        });
        std::thread::spawn(move || {
            let _ = err_tx.send(drain(stderr));
        });
        Ok(PipeAudio {
            child,
            job: Some(job),
            reader: PipeAudioReader {
                state: Arc::new(Mutex::new(PipeState {
                    incoming: rx,
                    current: io::Cursor::new(Vec::new()),
                    position: 0,
                    failure: None,
                })),
                eof,
            },
            stderr: err_rx,
            _flight: flight,
        })
    }
}

fn child_error(stderr: &[u8]) -> ProviderError {
    // Never print child stderr: it may contain signed URLs or sensitive data.
    let reason = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    if reason.contains("not a bot") || reason.contains("bot verification") {
        ProviderError::BotVerificationRequired
    } else if reason.contains("429") {
        ProviderError::RateLimited
    } else if reason.contains("403") {
        ProviderError::HttpForbidden
    } else if reason.contains("requested format is not available") {
        ProviderError::NoDirectAudio
    } else if reason.contains("timed out") || reason.contains("timeout") {
        ProviderError::ResolverTransferTimeout
    } else if reason.contains("content too short")
        || reason.contains("incomplete read")
        || reason.contains("incompleteread")
        || reason.contains("downloaded bytes")
        || reason.contains("incomplete download")
    {
        ProviderError::ResolverTransferIncomplete
    } else if reason.contains("connection reset")
        || reason.contains("connection aborted")
        || reason.contains("remote end closed")
        || reason.contains("connection was forcibly closed")
        || reason.contains("broken pipe")
    {
        ProviderError::ResolverConnectionLost
    } else {
        ProviderError::ResolverFailed
    }
}

struct Output {
    stdout: Vec<u8>,
    peak_commit: usize,
}

/// Kill-on-close applies to the assigned process and its descendants.
/// Assignment follows std::process spawn; this is not a security sandbox.
struct Job(HANDLE);

impl Job {
    fn new() -> Result<Self> {
        // SAFETY: null attributes/name create a private unnamed job.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(ProviderError::ResolverProcessControl);
        }
        let job = Self(handle);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: buffer and size match the information class.
        let ok = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
        };
        if ok == 0 {
            return Err(ProviderError::ResolverProcessControl);
        }
        Ok(job)
    }

    fn assign(&self, child: &Child) -> Result<()> {
        // SAFETY: both handles are valid while borrowed.
        if unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle().cast()) } == 0 {
            return Err(ProviderError::ResolverProcessControl);
        }
        Ok(())
    }

    fn peak_commit(&self) -> Result<usize> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // SAFETY: output buffer and information class agree.
        let ok = unsafe {
            QueryInformationJobObject(
                self.0,
                JobObjectExtendedLimitInformation,
                (&raw mut limits).cast(),
                std::mem::size_of_val(&limits) as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(ProviderError::ResolverProcessControl);
        }
        Ok(limits.PeakJobMemoryUsed)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the sole owned job handle is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

fn drain(mut input: impl Read) -> io::Result<(Vec<u8>, bool)> {
    let mut output = Vec::new();
    let mut buffer = [0; 4096];
    let mut oversized = false;
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            return Ok((output, oversized));
        }
        let keep = n.min(LIMIT.saturating_sub(output.len()));
        output.extend_from_slice(&buffer[..keep]);
        oversized |= n > keep;
    }
}

fn execute(mut command: Command, timeout: Duration) -> Result<Output> {
    let _flight = SINGLE_FLIGHT
        .lock()
        .map_err(|_| ProviderError::ResolverProcessControl)?;
    let job = Job::new()?;
    let mut child = command
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                ProviderError::ResolverMissing
            } else {
                ProviderError::ResolverFailed
            }
        })?;
    if let Err(error) = job.assign(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let (out_tx, out_rx) = mpsc::sync_channel(1);
    let (err_tx, err_rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = out_tx.send(drain(stdout));
    });
    std::thread::spawn(move || {
        let _ = err_tx.send(drain(stderr));
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Ok(None) => break Err(ProviderError::ResolverTimeout),
            Err(_) => break Err(ProviderError::ResolverProcessControl),
        }
    };
    let peak_commit = job.peak_commit();
    // Close even on errors: kill remaining assigned descendants before draining pipes.
    drop(job);
    if status.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let stdout = out_rx
        .recv_timeout(Duration::from_secs(2))
        .map_err(|_| ProviderError::ResolverProcessControl)?
        .map_err(|_| ProviderError::ResolverFailed)?;
    let stderr = err_rx
        .recv_timeout(Duration::from_secs(2))
        .map_err(|_| ProviderError::ResolverProcessControl)?
        .map_err(|_| ProviderError::ResolverFailed)?;
    let status = status?;
    if stdout.1 || stderr.1 {
        return Err(ProviderError::ResolverOutputTooLarge);
    }
    if !status.success() {
        return Err(child_error(&stderr.0));
    }
    Ok(Output {
        stdout: stdout.0,
        peak_commit: peak_commit?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn payload() -> Value {
        json!({"url":"https://r1.googlevideo.com/media?expire=4102444800",
            "format_id":"140","protocol":"https","ext":"m4a","acodec":"mp4a.40.2",
            "vcodec":"none","http_headers":{"User-Agent":"fixture"},"duration":120.0})
    }

    #[test]
    fn parses_only_direct_aac_and_safe_headers() {
        let value = payload();
        let (ticket, duration) = parse_ticket(value.to_string().as_bytes()).unwrap();
        assert_eq!(duration, 120.0);
        assert_eq!(ticket.expires_at, Some(4102444800));
        assert_eq!(ticket.headers["user-agent"], "fixture");
        ticket.ensure_fresh().unwrap();
        for (key, bad) in [
            ("format_id", json!("251")),
            ("url", json!("https://googlevideo.com.evil.test/audio")),
            ("url", json!("http://r1.googlevideo.com/audio")),
            (
                "url",
                json!("https://r1.googlevideo.com/audio?expire=1&expire=2"),
            ),
            ("protocol", json!("m3u8_native")),
            ("duration", json!(0)),
            ("duration", json!("NA")),
            ("duration", json!(86401)),
            ("http_headers", json!({"Cookie":"private"})),
            ("http_headers", json!({"Range":"bytes=0-"})),
        ] {
            let mut value = payload();
            value[key] = bad;
            assert!(parse_ticket(value.to_string().as_bytes()).is_err());
        }
        let mut value = payload();
        value["url"] = json!("https://r1.googlevideo.com/audio?expire=1");
        assert_eq!(
            parse_ticket(value.to_string().as_bytes())
                .unwrap()
                .0
                .ensure_fresh(),
            Err(ProviderError::ExpiredTicket)
        );
    }

    #[test]
    fn classifies_transfer_failures_without_exposing_details() {
        for (message, expected) in [
            (
                "ERROR: read operation timed out https://private.invalid",
                ProviderError::ResolverTransferTimeout,
            ),
            (
                "ERROR: Content too short (expected 100 bytes)",
                ProviderError::ResolverTransferIncomplete,
            ),
            (
                "ERROR: Connection reset by peer",
                ProviderError::ResolverConnectionLost,
            ),
            (
                "ERROR: HTTP Error 403: Forbidden",
                ProviderError::HttpForbidden,
            ),
            ("ERROR: unknown failure", ProviderError::ResolverFailed),
        ] {
            assert_eq!(child_error(message.as_bytes()), expected);
        }
    }

    #[test]
    fn capture_is_bounded() {
        let (bytes, oversized) = drain(io::Cursor::new(vec![1; LIMIT + 100])).unwrap();
        assert_eq!(bytes.len(), LIMIT);
        assert!(oversized);
    }

    #[test]
    fn child_sleep() {
        if std::env::var_os("VELOCE_TEST_RESOLVER_SLEEP").is_some() {
            std::thread::sleep(Duration::from_secs(10));
        }
    }

    #[test]
    fn child_exclusive() {
        let Some(path) = std::env::var_os("VELOCE_TEST_RESOLVER_LOCK") else {
            return;
        };
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .expect("overlapping resolver subprocesses");
        std::thread::sleep(Duration::from_millis(200));
        drop(file);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn serializes_concurrent_resolver_calls() {
        let path =
            std::env::temp_dir().join(format!("veloce-resolver-test-{}.lock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        std::thread::scope(|scope| {
            let launch = || {
                let mut command = Command::new(std::env::current_exe().unwrap());
                command
                    .env("VELOCE_TEST_RESOLVER_LOCK", &path)
                    .args(["--exact", "providers::external::tests::child_exclusive"]);
                assert!(execute(command, Duration::from_secs(5)).is_ok());
            };
            let first = scope.spawn(launch);
            let second = scope.spawn(launch);
            first.join().unwrap();
            second.join().unwrap();
        });
        assert!(!path.exists());
    }

    #[test]
    fn times_out_and_reaps_child() {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .env("VELOCE_TEST_RESOLVER_SLEEP", "1")
            .args(["--exact", "providers::external::tests::child_sleep"]);
        assert!(matches!(
            execute(command, Duration::from_millis(250)),
            Err(ProviderError::ResolverTimeout)
        ));
    }
}
