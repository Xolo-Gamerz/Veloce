//! Experimental private Music integration; no verification bypass or helper.
mod catalog;
mod protocol;
mod resolver;
mod session;

use super::{MusicProvider, ProviderError, Result, StreamResolver, StreamTicket, Track};
use catalog::{parse_search, valid_id};
use resolver::select_direct_audio;
use serde_json::json;
use session::Session;

const MAX_TRACKS: usize = 20;
const MAX_URL: usize = 8192;

pub struct LeanProvider {
    session: Session,
}

impl LeanProvider {
    pub fn new() -> Result<Self> {
        Ok(Self {
            session: Session::new()?,
        })
    }
}

impl MusicProvider for LeanProvider {
    fn search(&mut self, query: &str) -> Result<Vec<Track>> {
        if query.trim().is_empty() || query.len() > 128 {
            return Err(ProviderError::InvalidInput);
        }
        let value = self.session.request(
            "search",
            json!({"query": query, "params": "EgWKAQIIAQ%3D%3D"}),
        )?;
        parse_search(&value)
    }
}

impl StreamResolver for LeanProvider {
    fn resolve(&mut self, id: &str) -> Result<StreamTicket> {
        if !valid_id(id) {
            return Err(ProviderError::InvalidInput);
        }
        let value = self.session.request("player", json!({"videoId": id}))?;
        select_direct_audio(&value)
    }
}

#[cfg(test)]
mod tests;
