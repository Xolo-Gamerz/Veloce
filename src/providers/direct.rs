//! Supported direct audio provider for a user-supplied, authorized catalog.
//! No upstream account, scraping, auto-discovery, or secret persistence.
use super::{MusicProvider, ProviderError, Result, StreamResolver, StreamTicket, Track};
use serde_json::Value;
use std::io::Read;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_MANIFEST: u64 = 512 * 1024;
const MAX_RECORDS: usize = 128;
const MAX_RESULTS: usize = 20;
const MAX_URL: usize = 8192;
const EXPIRY_MARGIN: u64 = 30;

struct Entry {
    track: Track,
    url: String,
    bitrate: u64,
    expires_at: Option<u64>,
}

pub struct DirectProvider {
    entries: Vec<Entry>,
}

impl DirectProvider {
    /// Metadata only. Resolving a ticket does not contact the media host.
    pub fn open_music() -> Result<Self> {
        Self::from_reader(include_bytes!("../../assets/open-music.json").as_slice())
    }

    pub fn tracks(&self) -> impl Iterator<Item = &Track> {
        self.entries.iter().map(|entry| &entry.track)
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::from_reader(std::fs::File::open(path).map_err(|_| ProviderError::CatalogIo)?)
    }

    pub fn from_reader(reader: impl Read) -> Result<Self> {
        let mut bytes = Vec::new();
        reader
            .take(MAX_MANIFEST + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| ProviderError::CatalogIo)?;
        if bytes.len() as u64 > MAX_MANIFEST {
            return Err(ProviderError::OversizedResponse);
        }
        let value: Value =
            serde_json::from_slice(&bytes).map_err(|_| ProviderError::InvalidResponse)?;
        if value["version"].as_u64() != Some(1) {
            return Err(ProviderError::UnsupportedCatalogVersion);
        }
        let records = value["tracks"]
            .as_array()
            .ok_or(ProviderError::InvalidResponse)?;
        if records.is_empty() || records.len() > MAX_RECORDS {
            return Err(ProviderError::InvalidResponse);
        }
        let mut entries: Vec<Entry> = Vec::with_capacity(records.len());
        for record in records {
            let id = field(record, "id", 64)?;
            if !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                || entries.iter().any(|entry| entry.track.id == id)
            {
                return Err(ProviderError::InvalidResponse);
            }
            let title = field(record, "title", 640)?;
            let artist = field(record, "artist", 640)?;
            let url = field(record, "url", MAX_URL)?;
            if !valid_url(url) {
                return Err(ProviderError::InvalidResponse);
            }
            let bitrate = optional_number(record, "bitrate")?.unwrap_or(0);
            if bitrate > 10_000_000 {
                return Err(ProviderError::InvalidResponse);
            }
            let expires_at = optional_number(record, "expires_at")?;
            entries.push(Entry {
                track: Track {
                    id: id.to_owned(),
                    title: title.to_owned(),
                    artist: artist.to_owned(),
                },
                url: url.to_owned(),
                bitrate,
                expires_at,
            });
        }
        Ok(Self { entries })
    }

    fn resolve_at(&self, id: &str, now: u64) -> Result<StreamTicket> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.track.id == id)
            .ok_or(ProviderError::UnknownTrack)?;
        if entry
            .expires_at
            .is_some_and(|expiry| expiry <= now.saturating_add(EXPIRY_MARGIN))
        {
            return Err(ProviderError::ExpiredTicket);
        }
        Ok(StreamTicket {
            url: entry.url.clone(),
            bitrate: entry.bitrate,
            expires_at: entry.expires_at,
            headers: Default::default(),
        })
    }
}

impl MusicProvider for DirectProvider {
    fn search(&mut self, query: &str) -> Result<Vec<Track>> {
        if query.trim().is_empty() || query.len() > 128 {
            return Err(ProviderError::InvalidInput);
        }
        let query = query.to_lowercase();
        Ok(self
            .entries
            .iter()
            .filter(|entry| {
                entry.track.title.to_lowercase().contains(&query)
                    || entry.track.artist.to_lowercase().contains(&query)
                    || entry.track.id.to_lowercase().contains(&query)
            })
            .take(MAX_RESULTS)
            .map(|entry| entry.track.clone())
            .collect())
    }
}

impl StreamResolver for DirectProvider {
    fn resolve(&mut self, id: &str) -> Result<StreamTicket> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ProviderError::InvalidResponse)?
            .as_secs();
        self.resolve_at(id, now)
    }
}

fn field<'a>(record: &'a Value, key: &str, limit: usize) -> Result<&'a str> {
    record[key]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= limit && !s.chars().any(char::is_control))
        .ok_or(ProviderError::InvalidResponse)
}

fn optional_number(record: &Value, key: &str) -> Result<Option<u64>> {
    match record.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or(ProviderError::InvalidResponse),
    }
}

fn valid_url(value: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(value) else {
        return false;
    };
    let loopback = matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
    (url.scheme() == "https" || (url.scheme() == "http" && loopback))
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record(id: &str) -> Value {
        json!({"id":id,"title":"Piano tone","artist":"Fixture","url":"https://example.org/tone.wav"})
    }

    fn load(records: Vec<Value>) -> Result<DirectProvider> {
        DirectProvider::from_reader(json!({"version":1,"tracks":records}).to_string().as_bytes())
    }

    #[test]
    fn open_music_has_resolvable_https_entries() {
        let mut catalog = DirectProvider::open_music().unwrap();
        let ids: Vec<_> = catalog.tracks().map(|track| track.id.clone()).collect();
        assert!(!ids.is_empty());
        for id in ids {
            let ticket = catalog.resolve(&id).unwrap();
            assert!(ticket.url.starts_with("https://"));
            assert!(ticket.expires_at.is_none());
            assert!(ticket.headers.is_empty());
        }
    }

    #[test]
    fn search_is_bounded_and_case_insensitive() {
        let records = (0..30).map(|i| record(&format!("tone-{i}"))).collect();
        let mut provider = load(records).unwrap();
        assert_eq!(provider.search("PIANO").unwrap().len(), 20);
        assert_eq!(provider.search("missing").unwrap().len(), 0);
        assert!(provider.search("").is_err());
        assert!(matches!(
            provider.resolve("unknown"),
            Err(ProviderError::UnknownTrack)
        ));
    }

    #[test]
    fn rejects_expired_tickets_with_safety_margin() {
        let mut item = record("tone");
        item["expires_at"] = json!(1031);
        let provider = load(vec![item]).unwrap();
        assert_eq!(
            provider.resolve_at("tone", 1000).unwrap().expires_at,
            Some(1031)
        );
        assert!(matches!(
            provider.resolve_at("tone", 1001),
            Err(ProviderError::ExpiredTicket)
        ));
    }

    #[test]
    fn rejects_duplicate_oversized_and_unsafe_catalogs() {
        assert!(load(vec![record("same"), record("same")]).is_err());
        assert!(load((0..129).map(|i| record(&i.to_string())).collect()).is_err());
        assert!(matches!(
            DirectProvider::from_reader(vec![b' '; MAX_MANIFEST as usize + 1].as_slice()),
            Err(ProviderError::OversizedResponse)
        ));
        for url in [
            "http://example.org/x",
            "file:///etc/passwd",
            "https://u:p@example.org/x",
            "https://example.org/x#fragment",
        ] {
            let mut item = record("tone");
            item["url"] = json!(url);
            assert!(load(vec![item]).is_err());
        }
        assert!(valid_url("http://127.0.0.1:1234/tone"));
        assert!(valid_url("https://example.org/tone?ticket=private"));
    }

    #[test]
    fn rejects_wrong_version_and_malformed_expiry() {
        assert!(matches!(
            DirectProvider::from_reader(br#"{"version":2,"tracks":[]}"#.as_slice()),
            Err(ProviderError::UnsupportedCatalogVersion)
        ));
        let mut item = record("tone");
        item["expires_at"] = json!("tomorrow");
        assert!(load(vec![item]).is_err());
    }
}
