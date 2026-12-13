//! Ephemeral, bounded cache for provider-resolved HTTPS audio tickets.
//! Never log, persist, or Debug-print signed URLs or PO-token-bearing query strings.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_TICKETS: usize = 8;
const MAX_URL_BYTES: usize = 8192;
const MAX_TTL_SECS: u64 = 300;
const UNKNOWN_TTL_SECS: u64 = 45;
const EXPIRY_MARGIN_SECS: u64 = 30;

#[derive(Clone)]
pub struct AudioTicket {
    pub url: String,
    pub bitrate: String,
}

struct Entry {
    ticket: AudioTicket,
    expires_at: u64,
    last_access: u64,
}

/// One bounded cache, shared across all candidate/client fallback attempts.
/// Entries contain signed URLs and must be dropped when the catalog probe exits.
#[derive(Default)]
pub struct TicketCache {
    entries: HashMap<String, Entry>,
    access_clock: u64,
}

impl TicketCache {
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return only still-valid URLs. Accesses update the LRU order.
    pub fn get(&mut self, key: &str, now: u64) -> Option<AudioTicket> {
        self.entries.retain(|_, entry| entry.expires_at > now);
        let entry = self.entries.get_mut(key)?;
        self.access_clock = self.access_clock.saturating_add(1);
        entry.last_access = self.access_clock;
        Some(entry.ticket.clone())
    }

    pub fn remove(&mut self, key: &str) {
        self.entries.remove(key);
    }

    /// Reject invalid, long, nearly-expired or insecure media addresses.
    /// Signed URLs without an explicit expiry receive a conservative TTL.
    pub fn insert(&mut self, key: &str, url: &str, bitrate: &str, now: u64) -> bool {
        if key.len() != 11
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || url.len() > MAX_URL_BYTES
            || url.is_empty()
        {
            return false;
        }
        let Ok(parsed) = reqwest::Url::parse(url) else {
            return false;
        };
        if parsed.scheme() != "https"
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return false;
        }
        let explicit_expiry = parsed
            .query_pairs()
            .find(|(key, _)| key == "expire" || key == "expires")
            .map(|(_, value)| value.parse::<u64>());
        let expires_at = match explicit_expiry {
            Some(Ok(ts)) if ts > now.saturating_add(EXPIRY_MARGIN_SECS) => ts
                .saturating_sub(EXPIRY_MARGIN_SECS)
                .min(now.saturating_add(MAX_TTL_SECS)),
            Some(_) => return false,
            None => now.saturating_add(UNKNOWN_TTL_SECS),
        };
        self.entries.retain(|_, entry| entry.expires_at > now);
        if !self.entries.contains_key(key)
            && self.entries.len() >= MAX_TICKETS
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_access)
                .map(|(key, _)| key.clone())
        {
            self.entries.remove(&oldest);
        }
        self.access_clock = self.access_clock.saturating_add(1);
        self.entries.insert(
            key.to_owned(),
            Entry {
                ticket: AudioTicket {
                    url: url.to_owned(),
                    bitrate: bitrate.to_owned(),
                },
                expires_at,
                last_access: self.access_clock,
            },
        );
        true
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "AAAAAAAAAAA";

    fn signed_url(expire: u64) -> String {
        format!("https://r1.googlevideo.com/videoplayback?expire={expire}&sig=private")
    }

    #[test]
    fn hits_and_expires_before_signed_url() {
        let mut cache = TicketCache::default();
        assert!(cache.insert(ID, &signed_url(1_500), "128000", 1_000));
        assert_eq!(cache.get(ID, 1_000).unwrap().bitrate, "128000");
        assert!(cache.get(ID, 1_301).is_none());
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn refuses_expired_urls_and_invalid_expiry() {
        let mut cache = TicketCache::default();
        assert!(!cache.insert(ID, &signed_url(1_029), "128000", 1_000));
        assert!(!cache.insert(
            ID,
            "https://r1.googlevideo.com/videoplayback?expire=bad",
            "128000",
            1_000,
        ));
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn refuses_insecure_credentials_and_oversized_urls() {
        let mut cache = TicketCache::default();
        assert!(!cache.insert(ID, "http://r1.googlevideo.com/x", "1", 1));
        assert!(!cache.insert(ID, "https://user:pass@r1.googlevideo.com/x", "1", 1));
        assert!(!cache.insert(
            ID,
            &format!("https://example.com/{}", "x".repeat(9000)),
            "1",
            1
        ));
        assert!(!cache.insert("not-a-video-id", "https://example.com/x", "1", 1));
    }

    #[test]
    fn unknown_expiry_is_short_lived() {
        let mut cache = TicketCache::default();
        assert!(cache.insert(ID, "https://r1.googlevideo.com/x", "1", 1_000));
        assert!(cache.get(ID, 1_044).is_some());
        assert!(cache.get(ID, 1_045).is_none());
    }

    #[test]
    fn least_recently_used_eviction_stays_bounded() {
        let mut cache = TicketCache::default();
        for i in 0..8 {
            assert!(cache.insert(
                &format!("{i:011}"),
                "https://r1.googlevideo.com/x",
                "1",
                100
            ));
        }
        assert!(cache.get("00000000000", 101).is_some());
        assert!(cache.insert("00000000008", "https://r1.googlevideo.com/x", "1", 101));
        assert_eq!(cache.len(), 8);
        assert!(cache.get("00000000001", 101).is_none());
        assert!(cache.get("00000000000", 101).is_some());
    }

    #[test]
    fn invalidation_forces_new_resolution() {
        let mut cache = TicketCache::default();
        assert!(cache.insert(ID, &signed_url(2000), "1", 100));
        cache.remove(ID);
        assert!(cache.get(ID, 100).is_none());
    }
}
