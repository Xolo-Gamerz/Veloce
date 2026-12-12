//! Isolated experiment only: not linked into the distributed Veloce binary.
//! A URL being returned is never a "pass"; require mid-file HTTP 206 and PCM.
//! Never log signed URLs, provider error bodies, cookies, tokens or player JS.
#[path = "../../../src/range.rs"]
mod range;

use innertube_rs::{
    FormatFilter, FormatType, Innertube, MusicSearchFilter, QualityPreference, SearchResultItem,
};
use std::time::Duration;

const BLOCK: u64 = 65_536;
const MIN_MID_RANGE: u64 = 1_048_576;
const MAX_RESOLVE_TIME: Duration = Duration::from_secs(30);
const MAX_REQUEST_TIME: Duration = Duration::from_secs(15);

fn valid_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn trusted_media_url(value: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(value) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default();
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && (host == "googlevideo.com" || host.ends_with(".googlevideo.com"))
        && value.len() <= 8192
}

fn parse_range(value: &str) -> Option<(u64, u64, u64)> {
    let (range, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (first, last) = range.split_once('-')?;
    let (first, last, total) = (
        first.parse::<u64>().ok()?,
        last.parse::<u64>().ok()?,
        total.parse::<u64>().ok()?,
    );
    (total > 0 && first <= last && last < total).then_some((first, last, total))
}

fn filter() -> FormatFilter {
    FormatFilter {
        format_type: FormatType::AudioOnly,
        quality: QualityPreference::Highest,
        container: Some("mp4".to_string()),
    }
}

async fn request_range(
    http: &reqwest::Client,
    url: &str,
    start: u64,
    mp4_header: bool,
) -> Result<u64, String> {
    let end = start.saturating_add(BLOCK - 1);
    let response = http
        .get(url)
        .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|_| "CDN request failed".to_string())?;
    if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        return Err(if response.status() == reqwest::StatusCode::FORBIDDEN {
            "CDN denied ranged request (HTTP 403)".into()
        } else {
            format!("CDN returned HTTP {} instead of 206", response.status())
        });
    }
    let (got_start, got_end, total) = response
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|h| h.to_str().ok())
        .and_then(parse_range)
        .ok_or("invalid CDN Content-Range")?;
    if got_start != start || got_end != end.min(total - 1) {
        return Err("CDN range does not match request".into());
    }
    let expected = usize::try_from(got_end - got_start + 1).map_err(|_| "range too large")?;
    let body = response
        .bytes()
        .await
        .map_err(|_| "CDN body read failed".to_string())?;
    if body.len() != expected || body.len() > BLOCK as usize {
        return Err("CDN body size mismatch".into());
    }
    if mp4_header && body.get(4..8) != Some(b"ftyp") {
        return Err("non-MP4 first media block".into());
    }
    Ok(total)
}

fn decode_pcm(url: &str) -> Result<(u32, u16, u64), String> {
    use rodio::{Decoder, Source};
    let reader = range::RangeReader::open(url)
        .map_err(|e| format!("native range reader failed ({:?})", e.kind()))?;
    let flag = reader.failure.clone();
    let decoder = Decoder::try_from(std::io::BufReader::new(reader))
        .map_err(|_| "native AAC decoder could not initialize".to_string())?;
    let rate = decoder.sample_rate();
    let channels = decoder.channels();
    if !(8_000..=192_000).contains(&rate) || !(1..=8).contains(&channels) {
        return Err("invalid decoded audio format".into());
    }
    let mut samples = 0u64;
    let mut peak = 0f32;
    for sample in decoder.take(16_384) {
        if !sample.is_finite() {
            return Err("non-finite PCM sample".into());
        }
        peak = peak.max(sample.abs());
        samples += 1;
    }
    if let Some(err) = flag.get() {
        return Err(format!("native stream failed ({err:?})"));
    }
    if samples < 4_096 || peak < 0.000_000_1 {
        return Err("insufficient non-silent decoded PCM".into());
    }
    Ok((rate, channels, samples))
}

async fn verify_video(client: &Innertube, video_id: &str) -> Result<(), String> {
    if !valid_id(video_id) {
        return Err("malformed YouTube video ID".into());
    }
    let url = tokio::time::timeout(MAX_RESOLVE_TIME, client.get_stream_url(video_id, &filter()))
        .await
        .map_err(|_| "provider stream resolution timed out".to_owned())?
        .map_err(|_| "provider failed to resolve AAC stream".to_owned())?;
    // Never follow a provider-supplied signed URL to an arbitrary HTTP host.
    if !trusted_media_url(&url) {
        return Err("provider returned an unsupported or insecure media URL".into());
    }
    let http = reqwest::Client::builder()
        .timeout(MAX_REQUEST_TIME)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "unable to create media HTTP client")?;
    let total = request_range(&http, &url, 0, true).await?;
    if total <= MIN_MID_RANGE + BLOCK {
        return Err("stream too short for beyond-1-MiB check".into());
    }
    let offset = (total / 2).max(MIN_MID_RANGE);
    let second_total = request_range(&http, &url, offset, false).await?;
    if total != second_total {
        return Err("stream length changed across ranges".into());
    }
    let (rate, channels, samples) = tokio::task::spawn_blocking(move || decode_pcm(&url))
        .await
        .map_err(|_| "blocking decoder worker failed".to_string())??;
    println!(
        "verified_audio=pass http_206_ranges=2 total_bytes={total} pcm_samples={samples} sample_rate={rate} channels={channels}"
    );
    Ok(())
}

async fn run(mode: &str, arg: Option<&str>) -> Result<(), String> {
    let client = tokio::time::timeout(Duration::from_secs(35), Innertube::new())
        .await
        .map_err(|_| "provider initialization timed out".to_string())?
        .map_err(|_| "provider initialization failed".to_string())?;
    println!("provider_init=pass");
    match mode {
        "init" => {
            // Give our 20ms RSS sampler enough time to capture settled state.
            tokio::time::sleep(Duration::from_millis(800)).await;
            Ok(())
        }
        "fixed" => verify_video(&client, arg.ok_or("missing video ID")?).await,
        "search" => {
            let query = arg.ok_or("missing search text")?;
            if query.is_empty() || query.len() > 128 {
                return Err("search text must contain 1-128 bytes".into());
            }
            let results = tokio::time::timeout(
                Duration::from_secs(30),
                client.search_music(query, Some(MusicSearchFilter::Songs)),
            )
            .await
            .map_err(|_| "YouTube Music search timed out".to_string())?
            .map_err(|_| "YouTube Music search failed".to_string())?;
            let mut attempts = 0;
            for song in results
                .songs
                .iter()
                .filter(|s| valid_id(&s.video_id))
                .take(3)
            {
                attempts += 1;
                println!("search_candidate={attempts}");
                match verify_video(&client, &song.video_id).await {
                    Ok(()) => return Ok(()),
                    Err(reason) => println!("search_candidate_failure={reason}"),
                }
            }
            Err(format!(
                "none of {attempts} music-search candidates returned verified AAC"
            ))
        }
        "search-lite" => {
            // Compare the simpler general-search parser with full YouTube Music
            // parsing. The general results can include non-music videos, so
            // this is diagnostic only, not a replacement music catalog.
            let query = arg.ok_or("missing search text")?;
            if query.is_empty() || query.len() > 128 {
                return Err("search text must contain 1-128 bytes".into());
            }
            let results = tokio::time::timeout(Duration::from_secs(30), client.search(query, None))
                .await
                .map_err(|_| "general search timed out".to_string())?
                .map_err(|_| "general search failed".to_string())?;
            let mut attempts = 0;
            for item in results.items {
                let SearchResultItem::Video(video) = item else {
                    continue;
                };
                if !valid_id(&video.video_id) {
                    continue;
                }
                attempts += 1;
                println!("general_search_candidate={attempts}");
                match verify_video(&client, &video.video_id).await {
                    Ok(()) => return Ok(()),
                    Err(reason) => println!("general_search_failure={reason}"),
                }
                if attempts >= 3 {
                    break;
                }
            }
            Err(format!(
                "none of {attempts} general-search videos returned verified AAC"
            ))
        }
        _ => Err("use init | fixed <video-id> | search <song title> | search-lite <title>".into()),
    }
}

fn main() -> std::process::ExitCode {
    let mut args = std::env::args();
    let _ = args.next();
    let mode = args.next().unwrap_or_else(|| "init".to_string());
    let arg = args.next();
    if args.next().is_some()
        || !matches!(mode.as_str(), "init" | "fixed" | "search" | "search-lite")
    {
        eprintln!(
            "usage: veloce-provider-spike [init|fixed VIDEO_ID|search SONG_TITLE|search-lite SONG_TITLE]"
        );
        return std::process::ExitCode::FAILURE;
    }
    // Worker threads are short-lived. No Node, Python, Chromium, WebView,
    // external Botguard executable, or parallel extractor is launched.
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => return std::process::ExitCode::FAILURE,
    };
    match runtime.block_on(run(&mode, arg.as_deref())) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("probe_status=unverified reason={error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ids_without_accepting_urls() {
        assert!(valid_id("dQw4w9WgXcQ"));
        assert!(!valid_id("not-an-id"));
        assert!(!valid_id("https://www.youtube.com"));
        assert!(!valid_id("../private_"));
    }

    #[test]
    fn accepts_only_bounded_googlevideo_https() {
        assert!(trusted_media_url(
            "https://r1.googlevideo.com/videoplayback?expire=1"
        ));
        assert!(!trusted_media_url(
            "https://googlevideo.com.attacker.test/x"
        ));
        assert!(!trusted_media_url("http://r1.googlevideo.com/x"));
        assert!(!trusted_media_url("https://u:p@r1.googlevideo.com/x"));
        assert!(!trusted_media_url(&format!(
            "https://r1.googlevideo.com/{}",
            "x".repeat(9000)
        )));
    }

    #[test]
    fn parses_strict_range_headers() {
        assert_eq!(
            parse_range("bytes 1048576-1114111/4000000"),
            Some((1048576, 1114111, 4000000))
        );
        assert_eq!(parse_range("bytes */4000000"), None);
        assert_eq!(parse_range("bytes 12-2/400"), None);
        assert_eq!(parse_range("bytes 0-400/400"), None);
    }

    #[test]
    fn only_selects_aac_in_mp4() {
        let value = filter();
        assert!(matches!(value.format_type, FormatType::AudioOnly));
        assert!(matches!(value.quality, QualityPreference::Highest));
        assert_eq!(value.container.as_deref(), Some("mp4"));
    }
}
