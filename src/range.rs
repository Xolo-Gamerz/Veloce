use reqwest::blocking::Client;
use reqwest::header::{
    ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE, HeaderMap, RANGE,
};
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

const BLOCK: u64 = 64 * 1024;
const MAX_BLOCK: u64 = 1024 * 1024;

pub struct RangeReader {
    // Rodio's sample iterator can turn a read error into end-of-stream.
    pub failure: Arc<OnceLock<io::ErrorKind>>,
    client: Client,
    url: reqwest::Url,
    offset: u64,
    block: u64,
    length: Option<u64>,
    pending: std::io::Cursor<Vec<u8>>,
}

impl RangeReader {
    pub fn open(url: &str) -> io::Result<Self> {
        Self::open_with_block(url, BLOCK)
    }

    /// Larger blocks reduce round trips for publicly hosted lossless recordings.
    /// The maximum allocation remains bounded at one MiB plus one byte.
    pub fn open_with_block(url: &str, block: u64) -> io::Result<Self> {
        Self::open_with_headers(url, block, HeaderMap::new())
    }

    pub fn open_with_headers(url: &str, block: u64, headers: HeaderMap) -> io::Result<Self> {
        if !(BLOCK..=MAX_BLOCK).contains(&block) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid range block size",
            ));
        }
        let url = reqwest::Url::parse(url).map_err(|_| io::Error::other("invalid media URL"))?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "embedded URL credentials are unsupported",
            ));
        }
        // Permit unencrypted HTTP only for local development fixtures.
        if url.scheme() != "https"
            && !(url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]")))
        {
            return Err(io::Error::other("remote media requires HTTPS"));
        }
        let mut builder = Client::builder()
            .user_agent("Sondle/0.1 (https://github.com/anurag-05-cmd/sondle)")
            .default_headers(headers)
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none());
        if matches!(url.host_str(), Some("127.0.0.1" | "[::1]")) {
            builder = builder.no_proxy();
            if let Some(path) = std::env::var_os("VELOCE_LOOPBACK_CA") {
                let pem = std::fs::read(path)
                    .map_err(|_| io::Error::other("could not read fixture CA"))?;
                let cert = reqwest::Certificate::from_pem(&pem)
                    .map_err(|_| io::Error::other("invalid fixture CA"))?;
                builder = builder.add_root_certificate(cert);
            }
        }
        let client = builder
            .build()
            .map_err(|_| io::Error::other("could not initialize HTTP client"))?;
        let mut reader = Self {
            failure: Arc::default(),
            client,
            url,
            offset: 0,
            block,
            length: None,
            pending: std::io::Cursor::new(Vec::new()),
        };
        reader.fetch()?;
        Ok(reader)
    }

    fn fetch(&mut self) -> io::Result<()> {
        let url = self.url.clone();
        let mut request = || veloce::transport::with_media_slot(&url, None, || self.fetch_once());
        match request() {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::ConnectionAborted
                ) =>
            {
                std::thread::sleep(Duration::from_millis(200));
                request()
            }
            result => result,
        }
    }

    fn fetch_once(&mut self) -> io::Result<()> {
        let start = self.offset;
        let end = start
            .saturating_add(self.block - 1)
            .min(self.length.unwrap_or(u64::MAX) - 1);
        let mut response = self
            .client
            .get(self.url.clone())
            .header(RANGE, format!("bytes={start}-{end}"))
            .header(ACCEPT_ENCODING, "identity")
            .send()
            .map_err(|error| {
                let (kind, detail) = if error.is_timeout() {
                    (io::ErrorKind::TimedOut, "media request timed out")
                } else if error.is_connect() {
                    (io::ErrorKind::ConnectionAborted, "media connection failed")
                } else {
                    (io::ErrorKind::Other, "media HTTP request failed")
                };
                io::Error::new(kind, detail)
            })?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "media HTTP 401 Unauthorized",
            ));
        }
        if response.status() == reqwest::StatusCode::FORBIDDEN {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "media HTTP 403 Forbidden: the signed URL may be expired or the provider requires authentication",
            ));
        }
        if response.status().as_u16() == 429 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "media HTTP 429: rate limited; stop playback",
            ));
        }
        if matches!(response.status().as_u16(), 500 | 502 | 503 | 504) {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                format!("temporary media HTTP {}", response.status()),
            ));
        }
        if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
            return Err(io::Error::other(format!(
                "expected HTTP 206, got {}",
                response.status()
            )));
        }
        let headers = response.headers();
        if headers
            .get(CONTENT_ENCODING)
            .is_some_and(|value| value != "identity")
        {
            return Err(io::Error::other("encoded range response rejected"));
        }
        let (actual_start, actual_end, total) = headers
            .get(CONTENT_RANGE)
            .and_then(|value| parse_range(value.to_str().ok()?))
            .ok_or_else(|| io::Error::other("invalid Content-Range"))?;
        if total == 0
            || actual_start != start
            || actual_end != end.min(total - 1)
            || actual_end < start
            || self.length.is_some_and(|length| length != total)
        {
            return Err(io::Error::other(format!(
                "unexpected Content-Range: requested {start}-{end}, got {actual_start}-{actual_end}/{total}"
            )));
        }
        let expected = actual_end - start + 1;
        if headers
            .get(CONTENT_LENGTH)
            .is_some_and(|v| v.to_str().ok().and_then(|s| s.parse::<u64>().ok()) != Some(expected))
        {
            return Err(io::Error::other("inconsistent Content-Length"));
        }
        // The validated range fits one block. Reuse its allocation and publish
        // bytes only after a complete read. A disconnect retries this same range
        // once via fetch(), without forwarding any partial bytes to the decoder.
        let bytes = self.pending.get_mut();
        bytes.resize(expected as usize, 0);
        let interrupted = |_| {
            io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "media range body interrupted",
            )
        };
        response.read_exact(bytes).map_err(interrupted)?;
        if response.read(&mut [0]).map_err(interrupted)? != 0 {
            return Err(io::Error::other("range body length mismatch"));
        }
        self.length = Some(total);
        self.pending.set_position(0);
        Ok(())
    }
}

fn parse_range(value: &str) -> Option<(u64, u64, u64)> {
    let (span, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = span.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

impl Read for RangeReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        // A decoder may retry reads after an error. Do not send another HTTP
        // request after a terminal failure (especially 403 or 429).
        if let Some(kind) = self.failure.get() {
            return Err(io::Error::new(*kind, "media reader already failed"));
        }
        if self.offset >= self.length.expect("validated length") {
            return Ok(0);
        }
        if self.pending.position() as usize >= self.pending.get_ref().len() {
            self.fetch().inspect_err(|err| {
                let _ = self.failure.set(err.kind());
                eprintln!("media_range_failure offset={} detail={err}", self.offset);
            })?;
        }
        let read = self.pending.read(buffer)?;
        self.offset += read as u64;
        Ok(read)
    }
}

impl Seek for RangeReader {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let next = match position {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::Current(delta) => self.offset.checked_add_signed(delta),
            SeekFrom::End(delta) => self
                .length
                .expect("validated length")
                .checked_add_signed(delta),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid seek offset"))?;
        if next != self.offset {
            self.pending.get_mut().clear();
            self.offset = next;
        }
        Ok(self.offset)
    }
}

#[cfg(test)]
#[path = "range_tests.rs"]
mod test_suite;
