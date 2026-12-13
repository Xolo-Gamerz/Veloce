use super::protocol::{check_status, find_client_version, read_bounded, retry_once};
use super::resolver::check_playability;
use super::*;
use serde_json::{Value, json};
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
fn songs_mode_excludes_videos_and_untyped_results() {
    let typed = |id, kind| {
        let mut v = item(id);
        v["musicResponsiveListItemRenderer"]["overlay"] = json!({
            "musicItemThumbnailOverlayRenderer":{"content":{"musicPlayButtonRenderer":{
                "playNavigationEndpoint":{"watchEndpoint":{"watchEndpointMusicSupportedConfigs":{
                    "watchEndpointMusicConfig":{"musicVideoType":kind}
                }}}
            }}}
        });
        v
    };
    let data = json!({"contents":{"items":[
        typed("AAAAAAAAAAA", "MUSIC_VIDEO_TYPE_ATV"),
        typed("BBBBBBBBBBB", "MUSIC_VIDEO_TYPE_OMV"),
        typed("CCCCCCCCCCC", "MUSIC_VIDEO_TYPE_UGC"),
        item("DDDDDDDDDDD"),
        typed("AAAAAAAAAAA", "MUSIC_VIDEO_TYPE_ATV")
    ]}});
    let songs = parse_songs(&data).unwrap();
    assert_eq!(songs.len(), 1);
    assert_eq!(songs[0].id, "AAAAAAAAAAA");
}

#[test]
fn bootstrap_and_body_limits() {
    assert_eq!(
        find_client_version(r#"ytcfg.set({"INNERTUBE_CONTEXT":{"client":{"clientName":"WEB_REMIX","clientVersion":"1.20261212.01.00"}},"other":true});"#).as_deref(),
        Some("1.20261212.01.00")
    );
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
