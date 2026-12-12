use super::protocol::{find_client_version, read_bounded, send, valid_version};
use super::{ProviderError, Result};
use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::time::Duration;

const MAX_RESPONSE: u64 = 1024 * 1024;
const MAX_BOOTSTRAP: u64 = 2 * 1024 * 1024;
const HOME: &str = "https://music.youtube.com/";

pub(super) struct Session {
    client: Client,
    version: Option<String>,
}

impl Session {
    /// No network request or JS runtime until the first search/resolve.
    pub(super) fn new() -> Result<Self> {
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

    pub(super) fn request(&mut self, endpoint: &str, mut body: Value) -> Result<Value> {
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
