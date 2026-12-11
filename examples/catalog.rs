//! Optional live YouTube Music feasibility probe; never prints signed media URLs.
//! The distributed player does not compile this example or its PO-token helper.
#[path = "../src/catalog_cache.rs"]
mod catalog_cache;
#[path = "../src/range.rs"]
mod range;

use catalog_cache::{TicketCache, now_secs};

use rustypipe::{
    client::{ClientType, RustyPipe},
    error::{Error as ProviderError, ExtractionError},
    model::AudioCodec,
};
use std::{path::PathBuf, time::Duration};

const BLOCK: u64 = 64 * 1024;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let query = std::env::args().nth(1).ok_or("expected a song title")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async { tokio::time::timeout(Duration::from_secs(90), probe(&query)).await? })
}

async fn probe(query: &str) -> Result<(), Box<dyn std::error::Error>> {
    // RustyPipe already knows how to request content- and session-bound PO tokens
    // when the optional rustypipe-botguard binary is available.
    let client = match std::env::var_os("VELOCE_BOTGUARD_BIN") {
        Some(path) => RustyPipe::builder()
            .botguard_bin(PathBuf::from(path))
            .build()?,
        None => RustyPipe::new(),
    };
    let botguard = client.version_botguard().await;
    println!(
        "PO token helper: {}",
        botguard.as_deref().unwrap_or("unavailable")
    );
    // Allow a stable video ID to bypass YTM search and distinguish a broken
    // extractor from a song-specific availability or classification failure.
    let requested_video_id = std::env::var("VELOCE_YOUTUBE_VIDEO_ID").ok();
    let video_ids = if let Some(value) = requested_video_id {
        if !is_video_id(&value) {
            return Err("VELOCE_YOUTUBE_VIDEO_ID must be 11 URL-safe characters".into());
        }
        println!("Using explicit diagnostic video ID (YouTube Music search skipped)");
        vec![value]
    } else {
        let results = client
            .query()
            .music_search_tracks(query)
            .await
            .map_err(|err| format!("catalog search failed: {}", provider_error_kind(&err)))?;
        // Music search may return a video that is blocked or unplayable on
        // this runner. Probe up to three distinct tracks before failing.
        let mut ids = Vec::new();
        for track in results
            .items
            .items
            .iter()
            .filter(|t| t.track_type.is_track())
        {
            if is_video_id(&track.id) && !ids.contains(&track.id) {
                println!("Candidate {}: {}", ids.len() + 1, track.name);
                ids.push(track.id.clone());
            }
            if ids.len() == 3 {
                break;
            }
        }
        if ids.is_empty() {
            return Err("no playable-looking song IDs from search".into());
        }
        ids
    };

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;

    let mut failures = Vec::new();
    let mut tickets = TicketCache::default();
    for (index, video_id) in video_ids.iter().enumerate() {
        match verify_video(&client, video_id, &http, &mut tickets).await {
            Ok(()) => return Ok(()),
            Err(errors) => failures.push(format!("candidate {}: {}", index + 1, errors.join("; "))),
        }
    }
    Err(format!(
        "No verified YouTube AAC stream. {}. {}",
        failures.join(" | "),
        if botguard.is_none() {
            "A missing PO token may cause HTTP 403. Install rustypipe-botguard or set VELOCE_BOTGUARD_BIN to its binary path."
        } else {
            "PO token helper detected; a YouTube client change or CI runner IP restriction may still block the request."
        }
    )
    .into())
}

async fn verify_video(
    client: &RustyPipe,
    video_id: &str,
    http: &reqwest::Client,
    tickets: &mut TicketCache,
) -> Result<(), Vec<String>> {
    // A single cached ticket avoids repeating deciphering and token generation
    // when the same track is selected again in this process.
    let mut attempts = Vec::new();
    if let Some(ticket) = tickets.get(video_id, now_secs()) {
        match verify_stream(http, &ticket.url, &ticket.bitrate).await {
            Ok(()) => return Ok(()),
            Err(_) => {
                tickets.remove(video_id);
                attempts.push("cached media ticket rejected; refreshing".to_owned());
            }
        }
    }
    // RustyPipe remains the only extractor. No second JS engine or token
    // generator is introduced; a failed ticket is re-resolved once per client.

    match client.query().player(video_id).await {
        Ok(player) => {
            if let Some(aac) = player
                .audio_streams
                .iter()
                .find(|stream| stream.codec == AudioCodec::Mp4a)
            {
                match verify_and_cache(http, tickets, video_id, &aac.url, &aac.bitrate.to_string())
                    .await
                {
                    Ok(()) => return Ok(()),
                    Err(error) => attempts.push(format!("auto: {error}")),
                }
            } else {
                attempts.push("auto: no AAC representation".to_owned());
            }
        }
        Err(error) => attempts.push(format!("auto: {}", provider_error_kind(&error))),
    }

    for profile in [
        ClientType::Ios,
        ClientType::DesktopMusic,
        ClientType::Desktop,
        ClientType::Tv,
        ClientType::Android,
    ] {
        let player = match client.query().player_from_client(video_id, profile).await {
            Ok(player) => player,
            Err(error) => {
                attempts.push(format!("{profile:?}: {}", provider_error_kind(&error)));
                continue;
            }
        };
        let Some(aac) = player
            .audio_streams
            .iter()
            .find(|stream| stream.codec == AudioCodec::Mp4a)
        else {
            attempts.push(format!("{profile:?}: no AAC representation"));
            continue;
        };
        match verify_and_cache(http, tickets, video_id, &aac.url, &aac.bitrate.to_string()).await {
            Ok(()) => return Ok(()),
            Err(error) => attempts.push(format!("{profile:?}: {error}")),
        }
    }
    Err(attempts)
}

// A cache entry is only retained after successful HTTP range checks *and*
// real PCM decoding. Failed signatures/403s are never kept for reuse.
async fn verify_and_cache(
    http: &reqwest::Client,
    tickets: &mut TicketCache,
    video_id: &str,
    url: &str,
    bitrate: &str,
) -> Result<(), String> {
    match verify_stream(http, url, bitrate).await {
        Ok(()) => {
            let _ = tickets.insert(video_id, url, bitrate, now_secs());
            Ok(())
        }
        Err(error) => {
            tickets.remove(video_id);
            Err(error)
        }
    }
}

/// Never print raw upstream request errors: these can contain signed stream
/// URLs, account identifiers or proof-of-origin tokens.
fn provider_error_kind(error: &ProviderError) -> String {
    match error {
        ProviderError::HttpStatus(code, _) => format!("upstream HTTP {code}"),
        ProviderError::Http(_) => "upstream network failure".to_string(),
        ProviderError::Auth(_) => "provider authentication required".to_string(),
        ProviderError::Extraction(ExtractionError::Unavailable { reason, .. }) => {
            format!("provider unavailable ({reason})")
        }
        ProviderError::Extraction(ExtractionError::Deobfuscation(_)) => {
            "outdated YouTube JavaScript signature deciphering".to_string()
        }
        ProviderError::Extraction(ExtractionError::Botguard(_)) => {
            "PO-token/Botguard generation failed".to_string()
        }
        ProviderError::Extraction(ExtractionError::InvalidData(_)) => {
            "upstream response schema changed".to_string()
        }
        ProviderError::Extraction(_) => "provider extraction failed".to_string(),
        ProviderError::Other(_) => "other provider error".to_string(),
    }
}

fn is_video_id(value: &str) -> bool {
    value.len() == 11
        && value
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
}

async fn verify_stream(
    http: &reqwest::Client,
    url: &str,
    bitrate: impl std::fmt::Display,
) -> Result<(), String> {
    let total = check_media(http, url).await?;
    // The production RangeReader is synchronous (reqwest::blocking).
    // Constructing/dropping it inside Tokio's async execution context can
    // panic, even when YouTube returned valid audio. Isolate that work.
    let owned_url = url.to_owned();
    let (sample_rate, channels, samples) =
        tokio::task::spawn_blocking(move || verify_decoded_audio(&owned_url))
            .await
            .map_err(|_| "audio decode worker panicked or was cancelled".to_owned())??;
    println!(
        "Verified AAC at {bitrate} bits/s: first and mid-file HTTP 206 ranges, \
         {total} bytes total, {sample_rate} Hz, {channels} channels, \
         {samples} decoded PCM samples"
    );
    Ok(())
}

/// Verify that the exact same byte-range transport used by the player can
/// decode a meaningful amount of finite PCM, not only an MP4 header.
fn verify_decoded_audio(url: &str) -> Result<(u32, u16, u64), String> {
    use rodio::{Decoder, Source};

    let reader = range::RangeReader::open(url)
        .map_err(|err| format!("native HTTPS range reader failed ({:?})", err.kind()))?;
    let failure = reader.failure.clone();
    let decoder = Decoder::try_from(std::io::BufReader::new(reader))
        .map_err(|_| "media decoder could not open resolved AAC/M4A".to_string())?;
    let channels = decoder.channels();
    let rate = decoder.sample_rate();
    if !(1..=8).contains(&channels) || !(8_000..=192_000).contains(&rate) {
        return Err("unsupported decoded audio channel count or sample rate".into());
    }
    let mut count = 0u64;
    let mut peak = 0.0f32;
    for sample in decoder.take(16_384) {
        if !sample.is_finite() {
            return Err("non-finite decoded PCM sample".into());
        }
        peak = peak.max(sample.abs());
        count += 1;
    }
    if let Some(kind) = failure.get() {
        return Err(format!(
            "HTTPS byte-range read failed during decode ({kind:?})"
        ));
    }
    if count < 4_096 {
        return Err(format!("decoded too few PCM samples: {count}"));
    }
    if peak <= 1e-7 {
        return Err("decoded PCM was silent".into());
    }
    Ok((rate, channels, count))
}

async fn check_media(client: &reqwest::Client, url: &str) -> Result<u64, String> {
    let total = read_range(client, url, 0, true).await?;
    if total <= BLOCK * 2 {
        return Err("stream is too short to validate playback beyond the initial range".into());
    }
    // Deliberately fetch beyond the first MiB to detect tokenless CDN caps.
    let offset = (total / 2).max(1_048_576);
    if offset >= total {
        return Err("stream too small for a >1 MiB range probe".into());
    }
    let next_total = read_range(client, url, offset, false).await?;
    if next_total != total {
        return Err("stream length changed between requests".into());
    }
    Ok(total)
}

async fn read_range(
    client: &reqwest::Client,
    url: &str,
    start: u64,
    expect_mp4: bool,
) -> Result<u64, String> {
    let end = start.checked_add(BLOCK - 1).ok_or("range overflow")?;
    let response = client
        .get(url)
        .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|_| "media request failed")?;
    if response.status() == reqwest::StatusCode::FORBIDDEN {
        return Err("HTTP 403 Forbidden (expired URL, missing PO token or blocked IP)".into());
    }
    if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        return Err(format!("expected HTTP 206, got {}", response.status()));
    }
    let content_range = response
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_content_range)
        .ok_or("invalid Content-Range")?;
    let (actual_start, actual_end, total) = content_range;
    if total == 0 || actual_start != start || actual_end != end.min(total - 1) {
        return Err("unexpected Content-Range".into());
    }
    let expected = (actual_end - actual_start + 1) as usize;
    let mut response = response;
    let mut bytes = Vec::with_capacity(expected);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "failed to read media range")?
    {
        if chunk.len() > expected.saturating_sub(bytes.len()) {
            return Err("media range body exceeds requested limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.len() != expected || bytes.len() > BLOCK as usize {
        return Err("invalid media range length".into());
    }
    if expect_mp4 && bytes.get(4..8) != Some(b"ftyp") {
        return Err("AAC representation did not have an MP4 header".into());
    }
    Ok(total)
}

fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let (span, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = span.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocking_range_reader_can_run_from_async_probe_without_panicking() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = runtime.block_on(async {
            tokio::task::spawn_blocking(|| {
                // No server at port 1. The request must fail cleanly, not
                // panic while constructing or dropping reqwest::blocking.
                verify_decoded_audio("http://127.0.0.1:1/no-audio.m4a")
            })
            .await
        });
        assert!(result.is_ok(), "blocking worker itself must not panic");
        assert!(result.unwrap().is_err(), "fixture endpoint is unavailable");
    }

    #[test]
    fn validates_video_ids_without_accepting_urls() {
        assert!(is_video_id("dQw4w9WgXcQ"));
        assert!(!is_video_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ"));
        assert!(!is_video_id("../../secrets"));
        assert!(!is_video_id(""));
    }

    #[test]
    fn accepts_valid_partial_content() {
        assert_eq!(
            parse_content_range("bytes 1048576-1114111/4000000"),
            Some((1_048_576, 1_114_111, 4_000_000))
        );
    }

    // Uses a local HTTP server: entirely deterministic and never contacts YouTube.
    // A 403 after an initial 206 must not be mistaken for successful playback.
    #[test]
    fn detects_mid_file_http_403() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/stream.m4a", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for (attempt, expected_range) in
                ["range: bytes=0-65535", "range: bytes=2000000-2065535"]
                    .iter()
                    .enumerate()
            {
                let (mut connection, _) = listener.accept().unwrap();
                connection
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut one = [0];
                    connection.read_exact(&mut one).unwrap();
                    request.push(one[0]);
                    assert!(request.len() <= 16_384, "oversized request");
                }
                assert!(
                    String::from_utf8(request)
                        .unwrap()
                        .to_ascii_lowercase()
                        .contains(expected_range),
                    "range request differs"
                );
                if attempt == 0 {
                    let mut first_block = vec![0u8; BLOCK as usize];
                    first_block[4..8].copy_from_slice(b"ftyp");
                    write!(
                        connection,
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-65535/4000000\r\nContent-Length: 65536\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                    connection.write_all(&first_block).unwrap();
                } else {
                    write!(
                        connection,
                        "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                }
            }
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let result = runtime.block_on(check_media(&client, &url));
        assert!(result.unwrap_err().contains("HTTP 403 Forbidden"));
        server.join().unwrap();
    }

    #[test]
    fn rejects_malformed_or_unknown_ranges() {
        for value in ["bytes */4000000", "bytes 0-3/*", "bytes a-b/9", "0-3/9"] {
            assert_eq!(parse_content_range(value), None);
        }
    }
}
