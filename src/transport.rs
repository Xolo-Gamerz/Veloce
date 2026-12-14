//! Strict resumable HTTP transport for explicitly authorized range sources.
//! A complete block is validated before any bytes enter the decoder. No URL
//! rewriting, authorization refresh, disk staging, or retry of denied requests.
use reqwest::header::{
    ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE, ETAG, IF_RANGE, RANGE,
};
use std::future::{Future, poll_fn};
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, TryLockError};
use std::task::Poll;
use std::time::Duration;

const BLOCK: u64 = 64 * 1024;
const RETRIES_PER_BLOCK: u64 = 2;
const TOTAL_RETRIES: u64 = 16;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

// The open catalogue contains large PCM recordings. Keep a full-speed
// decoder from bursting through dozens of ranges on the shared media host.
// See https://wikitech.wikimedia.org/wiki/Robot_policy#Robot_policy
const COMMONS_BLOCK: u64 = 512 * 1024;
const COMMONS_INTERVAL: Duration = Duration::from_secs(1);

fn commons(url: &reqwest::Url) -> bool {
    url.host_str() == Some("upload.wikimedia.org")
}

/// Serialize Commons range requests across desktop playback, prefetch and
/// catalogue diagnostics. Only transport workers wait here. Other hosts bypass
/// the gate. Never turn a denial into a retry.
pub fn with_media_slot<T>(
    url: &reqwest::Url,
    cancel: Option<&Cancellation>,
    send: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    if !commons(url) {
        return send();
    }
    static LAST_START: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    loop {
        if let Some(token) = cancel {
            token.check()?;
        }
        let mut last = match LAST_START.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(err)) => err.into_inner(),
            Err(TryLockError::WouldBlock) => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
        };
        let delay = last.map_or(Duration::ZERO, |time| {
            COMMONS_INTERVAL.saturating_sub(time.elapsed())
        });
        if delay.is_zero() {
            *last = Some(std::time::Instant::now());
            return send();
        }
        drop(last);
        std::thread::sleep(if cancel.is_some() {
            delay.min(Duration::from_millis(20))
        } else {
            delay
        });
    }
}

#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn check(&self) -> io::Result<()> {
        if self.0.load(Ordering::Acquire) {
            Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "transport cancelled",
            ))
        } else {
            Ok(())
        }
    }

    async fn run<T>(&self, future: impl Future<Output = io::Result<T>>) -> io::Result<T> {
        let mut future = std::pin::pin!(future);
        let mut tick = std::pin::pin!(tokio::time::sleep(Duration::from_millis(10)));
        poll_fn(|cx| {
            if let Err(error) = self.check() {
                return Poll::Ready(Err(error));
            }
            if tick.as_mut().poll(cx).is_ready() {
                tick.as_mut()
                    .reset(tokio::time::Instant::now() + Duration::from_millis(10));
                let _ = tick.as_mut().poll(cx);
            }
            future.as_mut().poll(cx)
        })
        .await
    }
}

#[derive(Default, Debug, Clone, Copy)]
pub struct Metrics {
    pub requests: u64,
    pub retries: u64,
    pub verified_blocks: u64,
    pub discarded_bytes: u64,
    pub peak_block_bytes: usize,
}

pub struct ResumableReader {
    runtime: tokio::runtime::Runtime,
    client: reqwest::Client,
    url: reqwest::Url,
    cancel: Cancellation,
    pub failure: Arc<OnceLock<io::ErrorKind>>,
    identity: Option<(u64, reqwest::header::HeaderValue)>,
    offset: u64,
    block_start: u64,
    pending: io::Cursor<Vec<u8>>,
    metrics: Metrics,
}

fn protocol(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn transient(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, message)
}

fn parse_range(value: &str) -> Option<(u64, u64, u64)> {
    let (span, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = span.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

fn strong_etag(value: &reqwest::header::HeaderValue) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2
        && bytes.len() <= 256
        && bytes[0] == b'"'
        && bytes[bytes.len() - 1] == b'"'
        && bytes[1..bytes.len() - 1]
            .iter()
            .all(|&b| b == 0x21 || (0x23..=0x7e).contains(&b) || b >= 0x80)
}

impl ResumableReader {
    pub fn open(url: &str, cancel: Cancellation) -> io::Result<Self> {
        cancel.check()?;
        let url = reqwest::Url::parse(url).map_err(|_| protocol("invalid media URL"))?;
        let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
        if !(url.scheme() == "https" || (url.scheme() == "http" && local))
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(protocol(
                "authorized HTTPS media or loopback fixture required",
            ));
        }
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(REQUEST_TIMEOUT)
            .user_agent("Sondle/0.1 (https://github.com/anurag-05-cmd/sondle)");
        if local {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|_| protocol("HTTP client initialization failed"))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let mut reader = Self {
            runtime,
            client,
            url,
            cancel,
            failure: Arc::default(),
            identity: None,
            offset: 0,
            block_start: 0,
            pending: io::Cursor::new(Vec::new()),
            metrics: Metrics::default(),
        };
        reader.fetch()?;
        Ok(reader)
    }

    pub fn byte_len(&self) -> u64 {
        self.identity.as_ref().expect("validated identity").0
    }

    pub fn metrics(&self) -> Metrics {
        self.metrics
    }

    fn fetch(&mut self) -> io::Result<()> {
        for attempt in 0..=RETRIES_PER_BLOCK {
            self.cancel.check()?;
            self.metrics.requests += 1;
            let cancel = self.cancel.clone();
            let result = with_media_slot(&self.url, Some(&cancel), || {
                self.runtime.block_on(cancel.run(fetch_block(
                    &self.client,
                    &self.url,
                    self.offset,
                    &mut self.identity,
                    self.pending.get_mut(),
                    &mut self.metrics,
                )))
            });
            match result {
                Ok(()) => {
                    self.block_start = self.offset;
                    self.pending.set_position(0);
                    return Ok(());
                }
                Err(error)
                    if error.kind() == io::ErrorKind::TimedOut
                        && attempt < RETRIES_PER_BLOCK
                        && self.metrics.retries < TOTAL_RETRIES =>
                {
                    self.metrics.retries += 1;
                    self.runtime.block_on(cancel.run(async {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        Ok(())
                    }))?;
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!()
    }
}

async fn fetch_block(
    client: &reqwest::Client,
    url: &reqwest::Url,
    start: u64,
    identity: &mut Option<(u64, reqwest::header::HeaderValue)>,
    bytes: &mut Vec<u8>,
    metrics: &mut Metrics,
) -> io::Result<()> {
    bytes.clear();
    let block = if commons(url) { COMMONS_BLOCK } else { BLOCK };
    let end = start
        .saturating_add(block - 1)
        .min(identity.as_ref().map_or(u64::MAX, |(total, _)| total - 1));
    let mut request = client
        .get(url.clone())
        .header(RANGE, format!("bytes={start}-{end}"))
        .header(ACCEPT_ENCODING, "identity");
    if let Some((_, tag)) = identity.as_ref() {
        request = request.header(IF_RANGE, tag.clone());
    }
    let mut response = request.send().await.map_err(|error| {
        if error.is_timeout() || error.is_connect() || error.is_request() {
            transient("transient media request failure")
        } else {
            protocol("media request failed")
        }
    })?;
    match response.status().as_u16() {
        206 => {}
        401 | 403 => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "media authorization denied",
            ));
        }
        429 => {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "media rate limited",
            ));
        }
        500 | 502 | 503 | 504 => return Err(transient("temporary HTTP server error")),
        _ => return Err(protocol("expected HTTP 206")),
    }
    let headers = response.headers();
    if headers
        .get(CONTENT_ENCODING)
        .is_some_and(|value| value != "identity")
    {
        return Err(protocol("encoded range response rejected"));
    }
    let (actual_start, actual_end, total) = headers
        .get(CONTENT_RANGE)
        .and_then(|v| parse_range(v.to_str().ok()?))
        .ok_or_else(|| protocol("missing or invalid Content-Range"))?;
    if total == 0 || actual_start != start || actual_end < start || actual_end != end.min(total - 1)
    {
        return Err(protocol("range offset or length mismatch"));
    }
    let expected = actual_end - start + 1;
    if headers
        .get(CONTENT_LENGTH)
        .is_some_and(|v| v.to_str().ok().and_then(|s| s.parse::<u64>().ok()) != Some(expected))
    {
        return Err(protocol("Content-Length disagrees with Content-Range"));
    }
    let tag = headers
        .get(ETAG)
        .filter(|tag| strong_etag(tag))
        .ok_or_else(|| protocol("strong ETag required for resumable transport"))?;
    if let Some((previous_total, previous_tag)) = identity.as_ref() {
        if *previous_total != total || previous_tag != tag {
            return Err(protocol("media representation changed"));
        }
    } else {
        *identity = Some((total, tag.clone()));
    }
    // A fragmented first response should never grow the buffer past one block.
    // The validated span above bounds expected by the selected block size.
    bytes.reserve_exact(expected as usize);
    while let Some(chunk) = match response.chunk().await {
        Ok(chunk) => chunk,
        Err(_) => {
            metrics.discarded_bytes += bytes.len() as u64;
            bytes.clear();
            return Err(transient("range body interrupted"));
        }
    } {
        if chunk.len() as u64 > expected - bytes.len() as u64 {
            return Err(protocol("oversized range body"));
        }
        bytes.extend_from_slice(&chunk);
        metrics.peak_block_bytes = metrics.peak_block_bytes.max(bytes.len());
    }
    if bytes.len() as u64 != expected {
        metrics.discarded_bytes += bytes.len() as u64;
        bytes.clear();
        return Err(transient("short range body"));
    }
    metrics.verified_blocks += 1;
    Ok(())
}

impl Read for ResumableReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if let Some(kind) = self.failure.get() {
            return Err(io::Error::new(*kind, "transport already failed"));
        }
        let result: io::Result<usize> = (|| {
            self.cancel.check()?;
            if self.offset >= self.identity.as_ref().expect("validated identity").0 {
                return Ok(0);
            }
            if self.pending.position() as usize >= self.pending.get_ref().len() {
                self.fetch()?;
            }
            let count = self.pending.read(out)?;
            self.offset += count as u64;
            Ok(count)
        })();
        if let Err(error) = &result {
            let _ = self.failure.set(error.kind());
        }
        result
    }
}

impl Seek for ResumableReader {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.cancel.check()?;
        let length = self.identity.as_ref().expect("validated identity").0;
        let next = match position {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::Current(delta) => self.offset.checked_add_signed(delta),
            SeekFrom::End(delta) => length.checked_add_signed(delta),
        }
        .ok_or_else(|| protocol("invalid seek offset"))?;
        // Keep the verified block across length probes and short seeks. A miss
        // parks the cursor at the end, deferring a new request until a read.
        let len = self.pending.get_ref().len() as u64;
        let relative = next.checked_sub(self.block_start).unwrap_or(len);
        self.pending.set_position(relative.min(len));
        self.offset = next;
        Ok(self.offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread;
    use std::time::Instant;

    #[test]
    fn commons_requests_are_serialized_cancellable_and_host_specific() {
        let media = reqwest::Url::parse("https://upload.wikimedia.org/a.wav").unwrap();
        let other = reqwest::Url::parse("https://upload.wikimedia.org.example.org/a").unwrap();
        let token = Cancellation::default();
        let started = Instant::now();
        with_media_slot(&media, None, || {
            token.cancel();
            let err = with_media_slot(&media, Some(&token), || Ok(())).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::ConnectionAborted);
            assert!(with_media_slot(&other, None, || Ok(())).is_ok());
            Ok(())
        })
        .unwrap();
        with_media_slot(&media, None, || Ok(())).unwrap();
        assert!(started.elapsed() >= COMMONS_INTERVAL);
    }

    #[test]
    fn length_probe_and_short_seeks_reuse_verified_bytes() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/test", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                assert!(request.len() < 8192);
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            stream
                .write_all(
                    b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-4/5\r\n\
                      Content-Length: 5\r\nETag: \"v1\"\r\nConnection: close\r\n\r\nabcde",
                )
                .unwrap();
        });
        let mut reader = ResumableReader::open(&url, Cancellation::default()).unwrap();
        server.join().unwrap();

        let mut buf = [0; 3];
        reader.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"abc");
        assert_eq!(reader.seek(SeekFrom::End(0)).unwrap(), 5);
        assert_eq!(reader.read(&mut buf).unwrap(), 0);
        reader.seek(SeekFrom::End(-3)).unwrap();
        reader.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"cde");
        reader.rewind().unwrap();
        reader.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"abc");
        assert_eq!(reader.metrics().requests, 1);
        assert_eq!(reader.metrics().verified_blocks, 1);
    }

    #[test]
    fn cancellation_interrupts_inflight_http() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/test", listener.local_addr().unwrap());
        let cancel = Cancellation::default();
        let signal = cancel.clone();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-3/4\r\nContent-Length: 4\r\nETag: \"v1\"\r\n\r\na");
            signal.cancel();
            thread::sleep(Duration::from_millis(300));
        });
        let start = Instant::now();
        let error = ResumableReader::open(&url, cancel).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
        assert!(start.elapsed() < Duration::from_secs(2));
        server.join().unwrap();
    }

    #[test]
    fn etag_requires_strong_quoted_identity() {
        for bad in ["W/\"abc\"", "abc", "*", "\"a\"b\""] {
            assert!(!strong_etag(&bad.parse().unwrap()));
        }
        assert!(strong_etag(&"\"abc\"".parse().unwrap()));
    }
}
