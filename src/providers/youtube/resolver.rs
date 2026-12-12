use super::{MAX_URL, ProviderError, Result, StreamTicket};
use serde_json::Value;

// Log only a finite enum, never arbitrary provider messages or signed URLs.
pub(super) fn check_playability(value: &Value) -> Result<()> {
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
pub(super) fn select_direct_audio(value: &Value) -> Result<StreamTicket> {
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
                expires_at: None,
                headers: Default::default(),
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
