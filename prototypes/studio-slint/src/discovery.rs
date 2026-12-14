// Metadata stays on this device. Source identity, not a title match, determines equality.
use super::{Entry, Item, State, catalog};
use std::collections::{HashMap, HashSet};

const SCAN_LIMIT: usize = 32_768;

pub(super) fn open_music() -> veloce::providers::Result<Vec<Item>> {
    use veloce::providers::{StreamResolver, direct::DirectProvider};

    let mut provider = DirectProvider::open_music()?;
    let tracks: Vec<_> = provider.tracks().cloned().collect();
    tracks
        .into_iter()
        .map(|track| {
            let ticket = provider.resolve(&track.id)?;
            Ok(Item {
                entry: Entry::Http(ticket.url),
                title: track.title,
                subtitle: track.artist,
                artwork: None,
                duration_ms: None,
            })
        })
        .collect()
}

fn rank(item: &Item, query: &str) -> Option<u8> {
    let title = item.title.to_lowercase();
    if title == query {
        return Some(0);
    }
    if title.starts_with(query) {
        return Some(1);
    }
    let artist = item.subtitle.to_lowercase();
    if artist == query {
        return Some(2);
    }
    query
        .split_whitespace()
        .all(|part| title.contains(part) || artist.contains(part))
        .then_some(3)
}

pub(super) fn search(state: &State, query: &str) -> (Vec<Item>, bool) {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (Vec::new(), false);
    }
    let open = open_music().unwrap_or_default();
    let mut candidates = state
        .likes
        .iter()
        .chain(&open)
        .chain(&state.list.history)
        .chain(&state.list.upcoming)
        .chain(state.playlists.iter().flat_map(|list| &list.items));
    let mut matches = Vec::new();
    let mut seen = HashSet::new();
    for (index, item) in candidates.by_ref().take(SCAN_LIMIT).enumerate() {
        if let Some(score) = rank(item, &query)
            && seen.insert(&item.entry)
        {
            matches.push((score, index, item));
        }
    }
    let truncated = candidates.next().is_some() || matches.len() > catalog::MAX_SEARCH_RESULTS;
    matches.sort_unstable_by_key(|&(score, index, _)| (score, index));
    let hits = matches
        .into_iter()
        .take(catalog::MAX_SEARCH_RESULTS)
        .map(|(_, _, item)| item.clone())
        .collect();
    (hits, truncated)
}

// Prefer saved tracks, then known tracks. Reward artists in recent history,
// while rotating away from the most recently heard artist when possible.
pub(super) fn next(state: &State) -> Option<Item> {
    let mut affinity = HashMap::new();
    let mut recent = HashSet::new();
    for (index, item) in state.list.history.iter().enumerate() {
        recent.insert(&item.entry);
        if matches!(item.entry, Entry::External(_)) && !item.subtitle.is_empty() {
            *affinity.entry(item.subtitle.as_str()).or_insert(0_i32) += 8 - (index / 4) as i32;
        }
    }
    let previous = state.list.history.front().map(|i| i.subtitle.as_str());
    let liked = state.likes.iter().map(|item| (item, 24));
    let known = state.known.iter().map(|record| (&record.item, 0));
    liked
        .chain(known)
        .filter(|(item, _)| {
            !recent.contains(&item.entry) && !state.autoplay_seen.contains(&item.entry)
        })
        .enumerate()
        .max_by_key(|(index, (item, base))| {
            let artist = item.subtitle.as_str();
            let score = affinity.get(artist).copied().unwrap_or(0).min(16);
            let repeat = if previous == Some(artist) { 18 } else { 0 };
            (base + score - repeat, std::cmp::Reverse(*index))
        })
        .map(|(_, (item, _))| item.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, title: &str, artist: &str) -> Item {
        let mut item: Item = Entry::External(id.into()).into();
        item.title = title.into();
        item.subtitle = artist.into();
        item
    }

    #[test]
    fn search_keeps_recording_versions_and_orders_exact_matches_first() {
        let mut state = State::new(Vec::new(), true);
        let live = track("AAAAAAAAAAA", "Alo live", "Artist");
        let studio = track("BBBBBBBBBBB", "Alo", "Artist");
        state.likes = vec![live.clone(), studio.clone()];
        state.list.history.push_front(studio.clone());
        let (hits, truncated) = search(&state, "ALO");
        assert!(!truncated);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].entry, studio.entry);
        assert_eq!(hits[1].entry, live.entry);
        assert_eq!(search(&state, "artist LIVE").0.len(), 1);
        assert_eq!(
            rank(&track("CCCCCCCCCCC", "আলো", "বাংলা"), "বাংলা আলো"),
            Some(3)
        );
    }

    #[test]
    fn autoplay_uses_real_signals_and_never_repeats_seen_entries() {
        let mut state = State::new(Vec::new(), true);
        assert!(next(&state).is_none());
        let first = track("AAAAAAAAAAA", "One", "A");
        let second = track("BBBBBBBBBBB", "Two", "B");
        state.likes = vec![first.clone(), second.clone()];
        state
            .list
            .history
            .push_front(track("CCCCCCCCCCC", "Three", "A"));
        assert_eq!(next(&state).unwrap().entry, second.entry);
        state.autoplay_seen.insert(second.entry);
        assert_eq!(next(&state).unwrap().entry, first.entry);
        state.autoplay_seen.insert(first.entry);
        assert!(next(&state).is_none());
    }
}
