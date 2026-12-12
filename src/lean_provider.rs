//! Minimal native catalog adapter. No JavaScript engine, helper executable,
//! token generator, or stored credentials. The anonymous YouTube adapter is
//! experimental: its private API may change, and direct URLs are not guaranteed.
use reqwest::blocking::{Client, Response};
use serde_json::{Value, json};
use std::io::Read;
use std::time::Duration;

const MAX_RESPONSE: u64 = 1024 * 1024;
const MAX_BOOTSTRAP: u64 = 2 * 1024 * 1024;
const MAX_TRACKS: usize = 20;
const MAX_URL: usize = 8192;
const HOME: &str = "https://music.youtube.com/";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderError {
    InvalidInput,
    Network,
    TransientNetwork,
    HttpUnauthorized,
    HttpForbidden,
    LoginRequired,
    BotVerificationRequired,
    AgeVerificationRequired,
    Unplayable,
    PlayerError,
    LiveStreamOffline,
    UnsupportedPlayerStatus,
    RateLimited,
    Upstream(u16),
    OversizedResponse,
    InvalidResponse,
    BootstrapMissing,
    ProtectedAudio,
    CipheredAudio,
    NoDirectAudio,
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for ProviderError {}

type Result<T> = std::result::Result<T, ProviderError>;

/// Deliberately no Debug implementation: a URL may contain a signed ticket.
pub struct StreamTicket {
    pub url: String,
    pub bitrate: u64,
}

pub trait MusicProvider {
    fn search(&mut self, query: &str) -> Result<Vec<Track>>;
    fn resolve(&mut self, id: &str) -> Result<StreamTicket>;
}

pub struct LeanProvider {
    client: Client,
    version: Option<String>,
}

impl LeanProvider {
    /// No network request or JS runtime until the first search/resolve.
    pub fn new() -> Result<Self> {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .pool_max_idle_per_host(1)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Veloce/0.1 (native catalog experiment)")
            .build()
            .map_err(|_| ProviderError::Network)?;
        Ok(Self {
            client,
            version: None,
        })
    }

    fn version(&mut self) -> Result<&str> {
        if self.version.is_none() {
            let response = send(|| self.client.get(HOME).header("Accept", "text/html").send())?;
            let bytes = read_bounded(response, MAX_BOOTSTRAP)?;
            let page = std::str::from_utf8(&bytes).map_err(|_| ProviderError::InvalidResponse)?;
            // A pinned public client version is an explicit test configuration,
            // not an automatic fallback across identities or access controls.
            // Do not use it after an HTTP denial or a rate limit.
            let fallback = std::env::var("VELOCE_MUSIC_CLIENT_VERSION").ok();
            self.version = Some(
                find_client_version(page)
                    .or_else(|| fallback.filter(|version| valid_version(version)))
                    .ok_or(ProviderError::BootstrapMissing)?,
            );
        }
        self.version
            .as_deref()
            .ok_or(ProviderError::InvalidResponse)
    }

    fn request(&mut self, endpoint: &str, mut body: Value) -> Result<Value> {
        let version = self.version()?.to_owned();
        body["context"] = json!({
            "client": {
                "clientName": "WEB_REMIX",
                "clientVersion": version.as_str(),
                "hl": "en"
            }
        });
        let body = body.to_string();
        let response = send(|| {
            self.client
                .post(format!("{HOME}youtubei/v1/{endpoint}?prettyPrint=false"))
                .header("Content-Type", "application/json")
                .header("X-YouTube-Client-Name", "67")
                .header("X-YouTube-Client-Version", version.as_str())
                .header("Origin", "https://music.youtube.com")
                .body(body.clone())
                .send()
        })?;
        let bytes = read_bounded(response, MAX_RESPONSE)?;
        serde_json::from_slice(&bytes).map_err(|_| ProviderError::InvalidResponse)
    }
}

impl MusicProvider for LeanProvider {
    fn search(&mut self, query: &str) -> Result<Vec<Track>> {
        if query.trim().is_empty() || query.len() > 128 {
            return Err(ProviderError::InvalidInput);
        }
        let value = self.request(
            "search",
            json!({"query": query, "params": "EgWKAQIIAQ%3D%3D"}),
        )?;
        parse_search(&value)
    }

    fn resolve(&mut self, id: &str) -> Result<StreamTicket> {
        if !valid_id(id) {
            return Err(ProviderError::InvalidInput);
        }
        let value = self.request("player", json!({"videoId": id}))?;
        select_direct_audio(&value)
    }
}

fn check_status(status: u16) -> Result<()> {
    match status {
        200 => Ok(()),
        401 => Err(ProviderError::HttpUnauthorized),
        403 => Err(ProviderError::HttpForbidden),
        429 => Err(ProviderError::RateLimited),
        code => Err(ProviderError::Upstream(code)),
    }
}

// Both catalog operations are read-only. Retry at most once on a transient
// connection failure or a narrowly defined temporary HTTP response. Never
// retry authentication, forbidden, rate limits or player-level denials.
fn transient(error: ProviderError) -> bool {
    matches!(
        error,
        ProviderError::TransientNetwork | ProviderError::Upstream(408 | 500 | 502 | 503 | 504)
    )
}

fn retry_once<T>(mut attempt: impl FnMut() -> Result<T>, pause: impl FnOnce()) -> Result<T> {
    match attempt() {
        Err(error) if transient(error) => {
            pause();
            attempt()
        }
        result => result,
    }
}

fn send(mut request: impl FnMut() -> reqwest::Result<Response>) -> Result<Response> {
    retry_once(
        || {
            let response = request().map_err(|error| {
                if error.is_timeout() || error.is_connect() {
                    ProviderError::TransientNetwork
                } else {
                    ProviderError::Network
                }
            })?;
            check_status(response.status().as_u16())?;
            Ok(response)
        },
        || std::thread::sleep(Duration::from_millis(150)),
    )
}

// Log only a finite enum, never arbitrary provider messages or signed URLs.
fn check_playability(value: &Value) -> Result<()> {
    let status = value["playabilityStatus"]["status"]
        .as_str()
        .ok_or(ProviderError::InvalidResponse)?;
    let reason = value["playabilityStatus"]["reason"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(512)
        .collect::<String>()
        .to_ascii_lowercase();
    match status {
        "OK" => Ok(()),
        "LOGIN_REQUIRED" if reason.contains("not a bot") || reason.contains("robot") => {
            Err(ProviderError::BotVerificationRequired)
        }
        "AGE_CHECK_REQUIRED" | "AGE_VERIFICATION_REQUIRED" => {
            Err(ProviderError::AgeVerificationRequired)
        }
        "LOGIN_REQUIRED" if reason.contains("age") => Err(ProviderError::AgeVerificationRequired),
        "LOGIN_REQUIRED" => Err(ProviderError::LoginRequired),
        "UNPLAYABLE" => Err(ProviderError::Unplayable),
        "ERROR" => Err(ProviderError::PlayerError),
        "LIVE_STREAM_OFFLINE" => Err(ProviderError::LiveStreamOffline),
        _ => Err(ProviderError::UnsupportedPlayerStatus),
    }
}

fn read_bounded(reader: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ProviderError::Network)?;
    if bytes.len() as u64 > limit {
        return Err(ProviderError::OversizedResponse);
    }
    Ok(bytes)
}

fn find_client_version(page: &str) -> Option<String> {
    [
        "\"INNERTUBE_CONTEXT_CLIENT_VERSION\"",
        "\"INNERTUBE_CLIENT_VERSION\"",
    ]
    .into_iter()
    .find_map(|key| {
        let (_, tail) = page.split_once(key)?;
        let tail = tail.trim_start().strip_prefix(':')?.trim_start();
        let tail = tail.strip_prefix('"')?;
        let (version, _) = tail.split_once('"')?;
        valid_version(version).then(|| version.to_owned())
    })
}

fn valid_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.bytes().all(|c| c.is_ascii_digit() || c == b'.')
        && value.contains('.')
}

fn valid_id(value: &str) -> bool {
    value.len() == 11
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn bounded_text(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(160)
        .filter(|c| !c.is_control())
        .collect()
}

fn parse_search(value: &Value) -> Result<Vec<Track>> {
    if !value.get("contents").is_some_and(Value::is_object) {
        return Err(ProviderError::InvalidResponse);
    }
    let mut tracks = Vec::new();
    visit(&value["contents"], &mut tracks, 0);
    Ok(tracks)
}

// Only traverse the bounded JSON payload; retain at most 20 compact records.
// Recursive descent stops at depth 48, independent of provider schema nesting.
fn visit(value: &Value, tracks: &mut Vec<Track>, depth: usize) {
    if tracks.len() >= MAX_TRACKS || depth > 48 {
        return;
    }
    if let Some(item) = value.get("musicResponsiveListItemRenderer") {
        let id = item
            .pointer("/playlistItemData/videoId")
            .or_else(|| item.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/watchEndpoint/videoId"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let title = bounded_text(
            &item["flexColumns"][0]["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"][0]
                ["text"],
        );
        let artist = bounded_text(
            &item["flexColumns"][1]["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"][0]
                ["text"],
        );
        if valid_id(id) && !title.is_empty() && !tracks.iter().any(|track| track.id == id) {
            tracks.push(Track {
                id: id.to_owned(),
                title,
                artist,
            });
        }
        return;
    }
    match value {
        Value::Array(items) => {
            for item in items {
                visit(item, tracks, depth + 1);
                if tracks.len() >= MAX_TRACKS {
                    break;
                }
            }
        }
        Value::Object(items) => {
            for item in items.values() {
                visit(item, tracks, depth + 1);
                if tracks.len() >= MAX_TRACKS {
                    break;
                }
            }
        }
        _ => {}
    }
}

fn trusted_media_url(value: &str) -> bool {
    if value.len() > MAX_URL {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(value) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default();
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && (host == "googlevideo.com" || host.ends_with(".googlevideo.com"))
}

// Only accept already-direct, non-DRM AAC URLs. If access is denied or the
// response contains ciphered-only formats, return a typed failure; do not
// impersonate other device clients, forge tokens, or bypass the restriction.
fn select_direct_audio(value: &Value) -> Result<StreamTicket> {
    check_playability(value)?;
    let formats = value["streamingData"]["adaptiveFormats"]
        .as_array()
        .ok_or(ProviderError::NoDirectAudio)?;
    let mut selected: Option<StreamTicket> = None;
    let mut protected = false;
    let mut ciphered = false;
    for item in formats {
        if !item["mimeType"]
            .as_str()
            .is_some_and(|mime| mime.starts_with("audio/mp4") && mime.contains("mp4a.40.2"))
        {
            continue;
        }
        if item.get("drmFamilies").is_some() || item.get("licenseInfos").is_some() {
            protected = true;
            continue;
        }
        if item.get("signatureCipher").is_some() || item.get("cipher").is_some() {
            ciphered = true;
            continue;
        }
        let Some(url) = item["url"].as_str().filter(|url| trusted_media_url(url)) else {
            continue;
        };
        let bitrate = item["bitrate"].as_u64().unwrap_or(0);
        if bitrate == 0 || bitrate > 512_000 {
            continue;
        }
        if selected
            .as_ref()
            .is_none_or(|ticket| bitrate > ticket.bitrate)
        {
            selected = Some(StreamTicket {
                url: url.to_owned(),
                bitrate,
            });
        }
    }
    selected.ok_or(if protected {
        ProviderError::ProtectedAudio
    } else if ciphered {
        ProviderError::CipheredAudio
    } else {
        ProviderError::NoDirectAudio
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    fn item(id: &str) -> Value {
        json!({"musicResponsiveListItemRenderer":{
            "playlistItemData":{"videoId":id},
            "flexColumns":[
                {"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[{"text":"Title"}]}}},
                {"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[{"text":"Artist"}]}}}
            ]
        }})
    }

    #[test]
    fn bounded_catalog_deduplicates_and_limits() {
        let mut items = vec![item("AAAAAAAAAAA"), item("AAAAAAAAAAA"), item("bad")];
        for index in 0..30 {
            items.push(item(&format!("{index:011}")));
        }
        let results = parse_search(&json!({"contents":{"items":items}})).unwrap();
        assert_eq!(results.len(), MAX_TRACKS);
        assert_eq!(results[0].title, "Title");
        assert_eq!(results[0].artist, "Artist");
        assert_eq!(
            results
                .iter()
                .filter(|track| track.id == "AAAAAAAAAAA")
                .count(),
            1
        );
    }

    #[test]
    fn bootstrap_and_body_limits() {
        assert_eq!(
            find_client_version(r#"{"INNERTUBE_CLIENT_VERSION":"1.20261211.01.00"}"#).as_deref(),
            Some("1.20261211.01.00")
        );
        assert_eq!(
            find_client_version(r#"{"INNERTUBE_CONTEXT_CLIENT_VERSION":"1.20261212.01.00"}"#)
                .as_deref(),
            Some("1.20261212.01.00")
        );
        assert!(find_client_version(r#"{"INNERTUBE_CLIENT_VERSION":"bad"}"#).is_none());
        assert_eq!(
            read_bounded(io::Cursor::new(vec![0; 33]), 32).unwrap_err(),
            ProviderError::OversizedResponse
        );
        assert_eq!(
            read_bounded(io::Cursor::new(vec![0; 32]), 32)
                .unwrap()
                .len(),
            32
        );
    }

    #[test]
    fn chooses_only_direct_aac_and_rejects_wrong_host() {
        let payload = json!({"playabilityStatus":{"status":"OK"},"streamingData":{"adaptiveFormats":[
            {"mimeType":"audio/mp4; codecs=\"mp4a.40.2\"","bitrate":128000,"url":"https://r1.googlevideo.com/a"},
            {"mimeType":"audio/mp4; codecs=\"mp4a.40.2\"","bitrate":256000,"url":"https://r1.googlevideo.com/b"},
            {"mimeType":"audio/mp4; codecs=\"mp4a.40.2\"","bitrate":300000,"url":"https://googlevideo.com.evil.test/c"},
            {"mimeType":"audio/mp4; codecs=\"mp4a.40.2\"","bitrate":350000,"signatureCipher":"not-supported"},
            {"mimeType":"audio/webm; codecs=\"opus\"","bitrate":400000,"url":"https://r1.googlevideo.com/d"}
        ]}});
        let ticket = select_direct_audio(&payload).unwrap();
        assert_eq!(ticket.bitrate, 256000);
        assert_eq!(ticket.url, "https://r1.googlevideo.com/b");
    }

    #[test]
    fn reports_denied_or_missing_formats_without_retry() {
        assert!(matches!(
            select_direct_audio(&json!({"playabilityStatus":{"status":"LOGIN_REQUIRED"}})),
            Err(ProviderError::LoginRequired)
        ));
        assert!(matches!(
            select_direct_audio(&json!({"playabilityStatus":{"status":"OK"}})),
            Err(ProviderError::NoDirectAudio)
        ));
        assert_eq!(check_status(401), Err(ProviderError::HttpUnauthorized));
        assert_eq!(check_status(403), Err(ProviderError::HttpForbidden));
        assert_eq!(check_status(429), Err(ProviderError::RateLimited));
        assert_eq!(check_status(503), Err(ProviderError::Upstream(503)));
    }

    #[test]
    fn reports_actual_player_status_without_echoing_provider_text() {
        for (status, reason, expected) in [
            (
                "LOGIN_REQUIRED",
                "Sign in to confirm you're not a bot",
                ProviderError::BotVerificationRequired,
            ),
            (
                "LOGIN_REQUIRED",
                "Sign in to confirm your age",
                ProviderError::AgeVerificationRequired,
            ),
            ("UNPLAYABLE", "Video unavailable", ProviderError::Unplayable),
            (
                "ERROR",
                "private upstream error",
                ProviderError::PlayerError,
            ),
            ("LIVE_STREAM_OFFLINE", "", ProviderError::LiveStreamOffline),
            ("NEW_STATUS", "", ProviderError::UnsupportedPlayerStatus),
        ] {
            let result =
                check_playability(&json!({"playabilityStatus":{"status":status,"reason":reason}}));
            assert_eq!(result, Err(expected));
            assert!(!expected.to_string().contains("private upstream error"));
        }
        assert_eq!(
            check_playability(&json!({})),
            Err(ProviderError::InvalidResponse)
        );
    }

    #[test]
    fn protected_or_ciphered_audio_is_explicitly_unsupported() {
        for (field, expected) in [
            ("drmFamilies", ProviderError::ProtectedAudio),
            ("licenseInfos", ProviderError::ProtectedAudio),
            ("signatureCipher", ProviderError::CipheredAudio),
            ("cipher", ProviderError::CipheredAudio),
        ] {
            let mut format = json!({
                "mimeType":"audio/mp4; codecs=\"mp4a.40.2\"",
                "bitrate":128000,
                "url":"https://r1.googlevideo.com/a"
            });
            format[field] = json!("present");
            assert!(matches!(
                select_direct_audio(&json!({"playabilityStatus":{"status":"OK"},"streamingData":{"adaptiveFormats":[format]}})),
                Err(error) if error == expected
            ));
        }
    }

    #[test]
    fn retries_temporary_failure_only_once_and_never_retries_denials() {
        let mut calls = 0;
        let result = retry_once(
            || {
                calls += 1;
                if calls == 1 {
                    Err(ProviderError::Upstream(503))
                } else {
                    Ok(42)
                }
            },
            || {},
        );
        assert_eq!(result, Ok(42));
        assert_eq!(calls, 2);

        calls = 0;
        let result = retry_once::<()>(
            || {
                calls += 1;
                Err(ProviderError::TransientNetwork)
            },
            || {},
        );
        assert_eq!(result, Err(ProviderError::TransientNetwork));
        assert_eq!(calls, 2);

        for error in [
            ProviderError::HttpUnauthorized,
            ProviderError::HttpForbidden,
            ProviderError::RateLimited,
            ProviderError::BotVerificationRequired,
            ProviderError::LoginRequired,
            ProviderError::AgeVerificationRequired,
            ProviderError::Unplayable,
            ProviderError::ProtectedAudio,
            ProviderError::CipheredAudio,
            ProviderError::InvalidResponse,
        ] {
            calls = 0;
            let result = retry_once::<()>(
                || {
                    calls += 1;
                    Err(error)
                },
                || panic!("must not retry permanent failures"),
            );
            assert_eq!(result, Err(error));
            assert_eq!(calls, 1);
        }
    }
}
