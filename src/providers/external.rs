//! Experimental, user-installed resolver for media the user is authorized to stream.
//! No vendored runtime, browser, credential extraction or custom access verification.
use super::{MusicProvider, ProviderError, Result, StreamResolver, StreamTicket, Track};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::Value;
use std::ffi::OsString;
use std::io::{self, Read};
use std::os::windows::io::{AsRawHandle, BorrowedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, WaitForSingleObject};

#[path = "pipe_buffer.rs"]
mod pipe_buffer;
#[path = "recovery.rs"]
mod recovery;
#[path = "telemetry.rs"]
mod telemetry;
pub use pipe_buffer::PipeAudioReader;
pub use recovery::RecoveringAudio;

// Keep the mutex only while reserving/releasing a slot. A cancelled worker
// can leave the wait queue without waiting for another track to finish.
struct Gate {
    busy: Mutex<bool>,
    changed: Condvar,
}

struct Permit<'a>(&'a Gate);

impl Gate {
    const fn new() -> Self {
        Self {
            busy: Mutex::new(false),
            changed: Condvar::new(),
        }
    }

    fn acquire(&self, timeout: Duration, cancel: Option<&PipeAudioReader>) -> Result<Permit<'_>> {
        let busy = self
            .busy
            .lock()
            .map_err(|_| ProviderError::ResolverProcessControl)?;
        let cancelled = || cancel.is_some_and(PipeAudioReader::is_cancelled);
        let (mut busy, _) = self
            .changed
            .wait_timeout_while(busy, timeout, |busy| *busy && !cancelled())
            .map_err(|_| ProviderError::ResolverProcessControl)?;
        if cancelled() {
            return Err(ProviderError::MediaPipeReadFailed);
        }
        if *busy {
            return Err(ProviderError::ResolverTimeout);
        }
        *busy = true;
        Ok(Permit(self))
    }

    fn wake_cancelled(&self) {
        // Synchronize with the predicate check before notifying. The reader
        // lock must already be released by the thread calling cancel().
        let _guard = self.busy.lock().unwrap_or_else(|error| error.into_inner());
        self.changed.notify_all();
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let gate = self.0;
        *gate.busy.lock().unwrap_or_else(|error| error.into_inner()) = false;
        gate.changed.notify_all();
    }
}

static SINGLE_FLIGHT: Gate = Gate::new();
// One metadata-only search can coexist with the audio resolver. Never
// acquire both locks: search must not wait for a streaming FIFO to drain.
static SEARCH_FLIGHT: Gate = Gate::new();
static SUGGEST_FLIGHT: Gate = Gate::new();
const LIMIT: usize = 32 * 1024;
const SEARCH_TEMPLATE: &str = include_str!("search_template.txt");
const INJECTED_EXIT: u32 = 0x5645;
const TIMEOUT: Duration = Duration::from_secs(30);
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_MEDIA_BYTES: u64 = 64 * 1024 * 1024;
const TEMPLATE: &str = r#"{"url":%(url)j,"format_id":%(format_id)j,"protocol":%(protocol)j,"ext":%(ext)j,"acodec":%(acodec)j,"vcodec":%(vcodec)j,"http_headers":%(http_headers)j,"duration":%(duration)j}"#;

pub struct YtDlpCliResolver {
    program: OsString,
    quickjs: Option<OsString>,
    pub last_peak_commit: Option<usize>,
    pub last_duration_secs: Option<f64>,
}

impl YtDlpCliResolver {
    pub fn from_env() -> Self {
        let quickjs = std::env::var_os("SONDLE_QUICKJS")
            .or_else(|| std::env::var_os("VELOCE_QUICKJS"))
            .or_else(|| {
                let exe = std::env::current_exe().ok()?;
                let adjacent = exe.with_file_name("qjs.exe");
                adjacent.is_file().then(|| adjacent.into_os_string())
            });
        Self {
            // Windows Command looks beside the running app and on PATH.
            // Never search arbitrary working or media directories ourselves.
            program: std::env::var_os("SONDLE_YT_DLP")
                .or_else(|| std::env::var_os("VELOCE_YT_DLP"))
                .unwrap_or_else(|| OsString::from("yt-dlp.exe")),
            quickjs,
            last_peak_commit: None,
            last_duration_secs: None,
        }
    }

    fn command(&self) -> Result<Command> {
        let program = executable_path(&self.program)?;
        let mut command = Command::new(program);
        command.args([
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-remote-components",
            "--no-cache-dir",
            "--no-progress",
            "--retries",
            "0",
            "--fragment-retries",
            "0",
            "--extractor-retries",
            "0",
            "--socket-timeout",
            "15",
            "--no-js-runtimes",
            "--js-runtimes",
        ]);
        let mut runtime = OsString::from("quickjs");
        if let Some(path) = &self.quickjs {
            runtime.push(":");
            runtime.push(executable_path(path)?);
        }
        command.arg(runtime);
        Ok(command)
    }

    /// Offline, explicitly requested option probe. No extra process at startup
    /// or before a track. A version response cannot establish provider access.
    pub fn version(&self) -> Result<String> {
        let mut command = self.command()?;
        command.args(["--playlist-items", ":20", "--version"]);
        let output = execute_with_gate(command, Duration::from_secs(10), &SEARCH_FLIGHT)?;
        parse_version(&output.stdout)
    }
}

// Reject batch and shell wrappers, including config mistakes. Windows can
// otherwise route .cmd/.bat arguments through a command interpreter.
fn executable_path(program: &std::ffi::OsStr) -> Result<PathBuf> {
    let path = Path::new(program);
    match path.extension() {
        Some(ext) if ext.eq_ignore_ascii_case("exe") => Ok(path.to_owned()),
        None if path.file_name().is_some() => Ok(path.with_extension("exe")),
        _ => Err(ProviderError::InvalidInput),
    }
}

fn parse_version(bytes: &[u8]) -> Result<String> {
    let version = std::str::from_utf8(bytes)
        .map_err(|_| ProviderError::InvalidResponse)?
        .trim();
    // Only echo date-based release numbers, never arbitrary subprocess text.
    let mut parts = version.split('.');
    for width in [4, 2, 2] {
        let field = parts.next().ok_or(ProviderError::InvalidResponse)?;
        if field.len() != width || !field.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ProviderError::InvalidResponse);
        }
    }
    if let Some(build) = parts.next()
        && (build.is_empty()
            || build.len() > 12
            || !build.bytes().all(|b| b.is_ascii_digit())
            || parts.next().is_some())
    {
        return Err(ProviderError::InvalidResponse);
    }
    Ok(version.to_owned())
}

// Ordinary metadata-only public search, selected upfront rather than a
// fallback from any failed private endpoint or access denial. No media download.
impl MusicProvider for YtDlpCliResolver {
    fn search(&mut self, query: &str) -> Result<Vec<Track>> {
        let query = query.trim();
        if query.is_empty() || query.len() > 1024 || query.chars().any(char::is_control) {
            return Err(ProviderError::InvalidInput);
        }
        self.last_peak_commit = None;
        let mut command = self.command()?;
        command.args(["--flat-playlist", "--simulate"]);
        command.args(["--playlist-items", ":20", "--print", SEARCH_TEMPLATE, "--"]);
        command.arg(format!("ytsearch20:{query}"));
        let output = execute_with_gate(command, TIMEOUT, &SEARCH_FLIGHT)?;
        let tracks = parse_catalog_lines(&output.stdout).inspect_err(|_| {
            eprintln!(
                "catalog_failure=invalid_metadata bytes={}",
                output.stdout.len()
            );
        })?;
        self.last_peak_commit = Some(output.peak_commit);
        Ok(tracks)
    }
}

fn parse_catalog_lines(bytes: &[u8]) -> Result<Vec<Track>> {
    let text = std::str::from_utf8(bytes).map_err(|_| ProviderError::InvalidResponse)?;
    let mut tracks: Vec<Track> = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let value: Value =
            serde_json::from_str(line).map_err(|_| ProviderError::InvalidResponse)?;
        if !value.is_object() {
            return Err(ProviderError::InvalidResponse);
        }
        let id = value["id"].as_str().unwrap_or_default();
        if id.len() != 11
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || tracks.iter().any(|track| track.id == id)
        {
            continue;
        }
        let clean = |key: &str| {
            value[key]
                .as_str()
                .filter(|s| *s != "NA")
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_control())
                .take(160)
                .collect::<String>()
        };
        let title = clean("title");
        if title.trim().is_empty() {
            continue;
        }
        let mut artist = clean("channel");
        if artist.trim().is_empty() {
            artist = clean("uploader");
        }
        tracks.push(Track {
            id: id.to_owned(),
            title,
            artist,
        });
        if tracks.len() == 20 {
            break;
        }
    }
    Ok(tracks)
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
        let mut command = self.command()?;
        command.args([
            "--no-playlist",
            "--no-simulate",
            "--fixup",
            "never",
            "--max-filesize",
            "64M",
        ]);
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
        let mut command = self.command()?;
        command.args(["--no-playlist", "--no-warnings", "--simulate"]);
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

const PIPE_META: &str = "VELOCE_META=";

pub struct PipeAudio {
    child: Child,
    job: Option<Job>,
    reader: PipeAudioReader,
    stderr: mpsc::Receiver<io::Result<(Vec<u8>, bool)>>,
    workers: [Option<std::thread::JoinHandle<()>>; 2],
    observed_duration: Option<f64>,
    observed_peak: Option<usize>,
    _flight: Permit<'static>,
}

impl PipeAudio {
    pub fn reader(&self) -> PipeAudioReader {
        self.reader.clone()
    }

    fn duplicate_job(&self) -> Result<std::os::windows::io::OwnedHandle> {
        let job = self
            .job
            .as_ref()
            .ok_or(ProviderError::ResolverProcessControl)?;
        // SAFETY: the live job owns this handle; the sampler receives a duplicate.
        let borrowed = unsafe { BorrowedHandle::borrow_raw(job.0.cast()) };
        borrowed
            .try_clone_to_owned()
            .map_err(|_| ProviderError::ResolverProcessControl)
    }

    pub fn monitor(&self) -> Result<telemetry::Monitor> {
        Ok(telemetry::Monitor::start(self.duplicate_job()?))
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
        self.finish_child(false)
    }

    // Explicit benchmark fault, never selected by normal playback. Do not
    // simulate a network error by misclassifying an actual child failure.
    fn inject_fault(&mut self) -> Result<(f64, usize)> {
        match self.child.try_wait() {
            Ok(None) => {}
            Ok(Some(_)) => return Err(ProviderError::FaultInjectionNotReached),
            Err(_) => return Err(ProviderError::ResolverProcessControl),
        }
        self.reader.cancel();
        self.job
            .as_ref()
            .ok_or(ProviderError::ResolverProcessControl)?
            .terminate(INJECTED_EXIT)?;
        self.finish_child(true)
    }

    fn finish_child(&mut self, injected: bool) -> Result<(f64, usize)> {
        let status = wait_for_child(&mut self.child, Duration::from_secs(5))?;
        let peak = self
            .job
            .as_ref()
            .ok_or(ProviderError::ResolverProcessControl)?
            .peak_commit()?;
        self.observed_peak = Some(peak);
        drop(self.job.take());
        let (stderr, oversized) = self
            .stderr
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| ProviderError::ResolverProcessControl)?
            .map_err(|_| ProviderError::ResolverFailed)?;
        if oversized {
            return Err(ProviderError::ResolverOutputTooLarge);
        }
        self.observed_duration = pipe_duration(&stderr).ok();
        if injected {
            let reason = child_error(&stderr);
            // A known terminal upstream error must never become retryable
            // just because a benchmark termination raced with its exit.
            if matches!(
                reason,
                ProviderError::HttpForbidden
                    | ProviderError::HttpUnauthorized
                    | ProviderError::RateLimited
                    | ProviderError::BotVerificationRequired
                    | ProviderError::LoginRequired
                    | ProviderError::AgeVerificationRequired
                    | ProviderError::NoDirectAudio
            ) {
                return Err(reason);
            }
            if status.code() != Some(INJECTED_EXIT as i32) {
                return Err(ProviderError::FaultInjectionFailed);
            }
        } else if !status.success() {
            let code = status.code().unwrap_or(-1);
            eprintln!("pipe_failure_stage=child_exit code={code}");
            let reason = child_error(&stderr);
            let reason = if reason == ProviderError::ResolverFailed {
                ProviderError::ResolverExited(code)
            } else {
                reason
            };
            eprintln!(
                "resolver_failure={}",
                failure_diagnostic(&stderr, self.reader.received_bytes(), code, reason)
            );
            return Err(reason);
        }
        Ok((
            self.observed_duration
                .ok_or(ProviderError::InvalidResponse)?,
            peak,
        ))
    }
}

fn pipe_duration(stderr: &[u8]) -> Result<f64> {
    let text = std::str::from_utf8(stderr).map_err(|_| ProviderError::InvalidResponse)?;
    let mut metadata = text.lines().filter_map(|line| line.strip_prefix(PIPE_META));
    let value: Value = serde_json::from_str(metadata.next().ok_or(ProviderError::InvalidResponse)?)
        .map_err(|_| ProviderError::InvalidResponse)?;
    if metadata.next().is_some() {
        return Err(ProviderError::InvalidResponse);
    }
    validate_audio_metadata(&value)
}

impl Drop for PipeAudio {
    fn drop(&mut self) {
        // Closing the job terminates the producer and descendants, including
        // when the reader is blocked on backpressure or playback is cancelled.
        self.reader.cancel();
        drop(self.job.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        for worker in &mut self.workers {
            if let Some(worker) = worker.take() {
                let _ = worker.join();
            }
        }
    }
}

impl YtDlpCliResolver {
    /// Explicit incremental transfer of authorized media via the ordinary
    /// upstream downloader. No signed URL rewriting or denial fallback.
    pub fn stream_authorized_audio(&self, id: &str) -> Result<PipeAudio> {
        let value = match std::env::var("VELOCE_PIPE_KIB") {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(_) => return Err(ProviderError::InvalidBufferCapacity),
        };
        let capacity =
            pipe_buffer::capacity(value.as_deref()).ok_or(ProviderError::InvalidBufferCapacity)?;
        self.stream_with_capacity(id, capacity, None)
    }

    fn stream_with_capacity(
        &self,
        id: &str,
        capacity: usize,
        cancel: Option<&PipeAudioReader>,
    ) -> Result<PipeAudio> {
        if id.len() != 11
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(ProviderError::InvalidInput);
        }
        let flight = SINGLE_FLIGHT.acquire(TIMEOUT, cancel)?;
        let job = Job::new()?;
        let mut command = self.command()?;
        command.args([
            "--no-playlist",
            "--no-simulate",
            "--no-part",
            "--fixup",
            "never",
        ]);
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
        let (err_tx, err_rx) = mpsc::sync_channel(1);
        let reader = PipeAudioReader::new(capacity);
        let producer = reader.clone();
        let stdout_worker = std::thread::spawn(move || {
            let mut bytes = vec![0; pipe_buffer::CHUNK];
            loop {
                match stdout.read(&mut bytes) {
                    Ok(0) => {
                        producer.end(None);
                        break;
                    }
                    Ok(count) => {
                        if !producer.push(&bytes[..count]) {
                            break;
                        }
                    }
                    Err(error) => {
                        producer.end(Some(error.kind()));
                        break;
                    }
                }
            }
        });
        let stderr_worker = std::thread::spawn(move || {
            let _ = err_tx.send(drain(stderr));
        });
        Ok(PipeAudio {
            child,
            job: Some(job),
            reader,
            stderr: err_rx,
            workers: [Some(stdout_worker), Some(stderr_worker)],
            observed_duration: None,
            observed_peak: None,
            _flight: flight,
        })
    }
}

// Only fixed vocabulary and numeric evidence are emitted. The before_dl
// marker is a phase hint, not a trace of the upstream HTTP request.
fn failure_diagnostic(stderr: &[u8], media_bytes: u64, code: i32, reason: ProviderError) -> Value {
    let text = String::from_utf8_lossy(stderr);
    let metadata_seen = text.lines().any(|line| line.starts_with(PIPE_META));
    let metadata_valid = pipe_duration(stderr).is_ok();
    let phase = if media_bytes > 0 {
        "media_bytes_started"
    } else if metadata_seen {
        "after_before_dl_marker"
    } else {
        "before_before_dl_marker_or_unknown"
    };
    let mut statuses = Vec::new();
    let mut error_lines = 0;
    let mut download_error_reported = false;
    let mut extractor_error_reported = false;
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if !lower.trim_start().starts_with("error:") {
            continue;
        }
        error_lines += 1;
        download_error_reported |= lower.contains("unable to download video data")
            || lower.contains("unable to download media");
        extractor_error_reported |= lower.contains("unable to extract");
        // Report explicit status phrases, not arbitrary numeric substrings
        // that might be part of a URL, ID, signature, or timestamp.
        for status in [401, 403, 429, 500, 502, 503, 504] {
            let marker = format!("http error {status}");
            if lower.match_indices(&marker).any(|(offset, _)| {
                lower
                    .as_bytes()
                    .get(offset + marker.len())
                    .is_none_or(|byte| matches!(byte, b':' | b' ' | b')' | b'.'))
            }) && !statuses.contains(&status)
            {
                statuses.push(status);
            }
        }
    }
    serde_json::json!({
        "phase_hint": phase,
        "before_dl_metadata_seen": metadata_seen,
        "before_dl_metadata_valid": metadata_valid,
        "media_stdout_bytes": media_bytes,
        "exit_code": code,
        "classified_reason": format!("{reason:?}"),
        "reported_http_statuses": statuses,
        "download_error_reported": download_error_reported,
        "extractor_error_reported": extractor_error_reported,
        "stderr_error_lines": error_lines,
    })
}

fn child_error(stderr: &[u8]) -> ProviderError {
    // Never print child stderr: it may contain signed URLs or sensitive data.
    let reason = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    if reason.contains("not a bot") || reason.contains("bot verification") {
        ProviderError::BotVerificationRequired
    } else if reason.contains("429") {
        ProviderError::RateLimited
    } else if reason.contains("403") || reason.contains("forbidden") {
        ProviderError::HttpForbidden
    } else if reason.contains("401") || reason.contains("unauthorized") {
        ProviderError::HttpUnauthorized
    } else if reason.contains("sign in") || reason.contains("login required") {
        ProviderError::LoginRequired
    } else if reason.contains("age-restricted") || reason.contains("age verification") {
        ProviderError::AgeVerificationRequired
    } else if reason.contains("rate limit") {
        ProviderError::RateLimited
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

    fn terminate(&self, code: u32) -> Result<()> {
        // SAFETY: job owns the valid handle; terminate only assigned children.
        if unsafe { TerminateJobObject(self.0, code) } == 0 {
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
        // Monitoring can retain duplicate handles, so kill-on-last-close
        // alone is insufficient for prompt cancellation.
        let _ = self.terminate(1);
        // SAFETY: this owned handle is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

fn drain(input: impl Read) -> io::Result<(Vec<u8>, bool)> {
    drain_bounded(input, LIMIT)
}

fn drain_bounded(mut input: impl Read, limit: usize) -> io::Result<(Vec<u8>, bool)> {
    let mut output = Vec::new();
    let mut buffer = [0; 4096];
    let mut oversized = false;
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            return Ok((output, oversized));
        }
        let keep = n.min(limit.saturating_sub(output.len()));
        output.extend_from_slice(&buffer[..keep]);
        oversized |= n > keep;
    }
}

/// One catalog-only child, using the same bounded output and job supervisor
/// as metadata search. Never acquires the audio-resolver lock.
pub fn search_music(query: &str, fixture: bool) -> Result<super::catalog::CatalogReport> {
    if !super::catalog::valid_query(query) {
        return Err(ProviderError::InvalidInput);
    }
    let exe = std::env::current_exe().map_err(|_| ProviderError::ResolverMissing)?;
    let mut command = Command::new(exe);
    command
        .arg(if fixture {
            "catalog-worker-fixture"
        } else {
            "catalog-worker"
        })
        .arg(query);
    let started = Instant::now();
    let output = execute_with_gate(command, TIMEOUT, &SEARCH_FLIGHT)?;
    let report = super::catalog::decode(&output.stdout)?;
    eprintln!(
        "catalog_resources={}",
        serde_json::json!({
            "elapsed_ms":started.elapsed().as_millis(),
            "worker_elapsed_ms":report.worker_elapsed_ms,
            "worker_peak_ws_bytes":report.worker_peak_ws_bytes,
            "worker_job_peak_commit_bytes":output.peak_commit,
            "songs":report.songs.len(),
        })
    );
    Ok(report)
}

pub fn collection_request(mode: &str, value: &str, fixture: bool) -> Result<Vec<u8>> {
    if !matches!(
        mode,
        "albums"
            | "playlists"
            | "artists"
            | "album-tracks"
            | "playlist-tracks"
            | "artist-tracks"
            | "song-search"
            | "song-album"
            | "suggestions"
    ) || !super::catalog::valid_query(value)
    {
        return Err(ProviderError::InvalidInput);
    }
    let mut command =
        Command::new(std::env::current_exe().map_err(|_| ProviderError::ResolverMissing)?);
    command
        .arg(if fixture {
            "collection-worker-fixture"
        } else {
            "collection-worker"
        })
        .arg(mode)
        .arg(value);
    let limit = if matches!(
        mode,
        "album-tracks" | "playlist-tracks" | "artist-tracks" | "song-search"
    ) {
        super::catalog::MAX_COLLECTION_WIRE_BYTES
    } else {
        LIMIT
    };
    if mode == "suggestions" {
        return Ok(
            execute_bounded(command, Duration::from_secs(6), &SUGGEST_FLIGHT, limit)?.stdout,
        );
    }
    Ok(execute_bounded(command, TIMEOUT, &SEARCH_FLIGHT, limit)?.stdout)
}

// Block on Windows' process signal instead of waking every 10 ms. Callers
// keep ownership of the job and reap the child on timeout or failure.
fn wait_for_child(child: &mut Child, timeout: Duration) -> Result<ExitStatus> {
    let millis = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    // SAFETY: the exclusive Child borrow keeps its process handle open
    // throughout the wait. The process was created by this module.
    match unsafe { WaitForSingleObject(child.as_raw_handle().cast(), millis) } {
        WAIT_OBJECT_0 => child
            .wait()
            .map_err(|_| ProviderError::ResolverProcessControl),
        WAIT_TIMEOUT => Err(ProviderError::ResolverTimeout),
        _ => Err(ProviderError::ResolverProcessControl),
    }
}

fn execute(command: Command, timeout: Duration) -> Result<Output> {
    execute_with_gate(command, timeout, &SINGLE_FLIGHT)
}

fn execute_with_gate(command: Command, timeout: Duration, gate: &Gate) -> Result<Output> {
    execute_bounded(command, timeout, gate, LIMIT)
}

fn execute_bounded(
    mut command: Command,
    timeout: Duration,
    gate: &Gate,
    limit: usize,
) -> Result<Output> {
    let _flight = gate.acquire(timeout, None)?;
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
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        drop(job);
        let _ = child.kill();
        let _ = child.wait();
        return Err(ProviderError::ResolverProcessControl);
    };
    let (out_tx, out_rx) = mpsc::sync_channel(1);
    let (err_tx, err_rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = out_tx.send(drain_bounded(stdout, limit));
    });
    std::thread::spawn(move || {
        let _ = err_tx.send(drain(stderr));
    });
    let status = wait_for_child(&mut child, timeout);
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
    fn cancelled_waiter_does_not_need_the_active_slot() {
        let gate = Gate::new();
        let held = gate.acquire(TIMEOUT, None).unwrap();
        let reader = PipeAudioReader::new(pipe_buffer::CHUNK);
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                matches!(
                    gate.acquire(Duration::from_secs(2), Some(&reader)),
                    Err(ProviderError::MediaPipeReadFailed)
                )
            });
            reader.cancel();
            gate.wake_cancelled();
            assert!(waiter.join().unwrap());
        });
        assert!(matches!(
            gate.acquire(Duration::ZERO, None),
            Err(ProviderError::ResolverTimeout)
        ));
        drop(held);
        assert!(gate.acquire(Duration::ZERO, None).is_ok());
    }

    #[test]
    fn resolver_accepts_native_executables_and_numeric_versions_only() {
        for bad in ["", "bad.bat", "bad.Cmd", "bad.ps1", "bad.exe.cmd"] {
            assert!(executable_path(bad.as_ref()).is_err());
        }
        assert_eq!(
            executable_path("yt-dlp".as_ref()).unwrap(),
            Path::new("yt-dlp.exe")
        );
        assert!(executable_path(r"C:\Music Tools\yt-dlp.EXE".as_ref()).is_ok());
        assert_eq!(parse_version(b"2026.12.12\r\n").unwrap(), "2026.12.12");
        assert!(parse_version(b"2026.12.12.235959").is_ok());
        for bad in ["", "2026.1", "2026.12.12\nprivate", "2026.12.12.1.extra"] {
            assert_eq!(
                parse_version(bad.as_bytes()),
                Err(ProviderError::InvalidResponse)
            );
        }
    }

    #[test]
    fn external_search_bounds_and_filters_metadata() {
        let mut rows = vec![
            json!({"id":"AAAAAAAAAAA","title":"Title","channel":null,"uploader":"Artist","url":"https://private.invalid/?sig=secret"}),
            json!({"id":"AAAAAAAAAAA","title":"Duplicate"}),
            json!({"id":"bad","title":"Invalid"}),
            json!({"id":"BBBBBBBBBBB","title":null}),
        ];
        for i in 0..30 {
            rows.push(json!({"id":format!("{i:011}"),"title":"x".repeat(300),"channel":"Channel"}));
        }
        let raw = rows
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let tracks = parse_catalog_lines(raw.as_bytes()).unwrap();
        assert_eq!(tracks.len(), 20);
        assert_eq!(tracks[0].title, "Title");
        assert_eq!(tracks[0].artist, "Artist");
        assert_eq!(tracks[1].title.len(), 160);
        assert!(!format!("{tracks:?}").contains("secret"));
        assert!(parse_catalog_lines(b"bad JSON").is_err());
        assert!(parse_catalog_lines(br#""AAAAAAAAAAA""#).is_err());
        assert!(parse_catalog_lines(b"").unwrap().is_empty());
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
    fn failure_diagnostic_is_sanitized_and_phase_aware() {
        let before = failure_diagnostic(
            b"ERROR: HTTP Error 403: Forbidden https://private.invalid/secret?sig=abc",
            0,
            1,
            ProviderError::HttpForbidden,
        );
        assert_eq!(before["phase_hint"], "before_before_dl_marker_or_unknown");
        assert_eq!(before["reported_http_statuses"], json!([403]));
        assert_eq!(before["before_dl_metadata_seen"], false);
        assert!(!before.to_string().contains("private"));
        let after = failure_diagnostic(
            br#"VELOCE_META={"format_id":"140","ext":"m4a","acodec":"mp4a.40.2","vcodec":"none","duration":120}
ERROR: unable to download video data: HTTP Error 403: Forbidden"#,
            0,
            1,
            ProviderError::HttpForbidden,
        );
        assert_eq!(after["phase_hint"], "after_before_dl_marker");
        assert_eq!(after["before_dl_metadata_valid"], true);
        assert_eq!(after["download_error_reported"], true);
        let ambiguous = failure_diagnostic(
            b"ERROR: unknown https://private.invalid/403",
            1024,
            1,
            ProviderError::HttpForbidden,
        );
        assert_eq!(ambiguous["phase_hint"], "media_bytes_started");
        assert_eq!(ambiguous["reported_http_statuses"], json!([]));
        assert!(!ambiguous.to_string().contains("https://"));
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
