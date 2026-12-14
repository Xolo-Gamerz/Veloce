//! Authoritative desktop queue; current, upcoming and history never share roles.
use crate::media::Entry;
use std::collections::VecDeque;

pub const LIMIT: usize = 32;
pub const QUEUE_LIMIT: usize = 10_000;

#[derive(Clone)]
pub struct Item {
    pub entry: Entry,
    pub title: String,
    pub subtitle: String,
    pub artwork: Option<String>,
    pub duration_ms: Option<u64>,
}

impl From<Entry> for Item {
    fn from(entry: Entry) -> Self {
        let (title, subtitle) = match &entry {
            Entry::File(path) => (
                std::path::Path::new(path)
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned(),
                "Local audio".to_owned(),
            ),
            Entry::Http(_) => ("HTTPS audio".to_owned(), "Authorized stream".to_owned()),
            Entry::External(_) => (
                "YouTube recording".to_owned(),
                "External resolver".to_owned(),
            ),
        };
        Self {
            entry,
            title,
            subtitle,
            artwork: None,
            duration_ms: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

impl Repeat {
    pub fn cycle(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }

    #[cfg(all(not(studio_frontend), feature = "legacy-gui"))]
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Repeat: off",
            Self::All => "Repeat: all",
            Self::One => "Repeat: one",
        }
    }
}

#[derive(Clone)]
pub struct Playlist {
    pub current: Option<Item>,
    pub upcoming: VecDeque<Item>,
    pub history: VecDeque<Item>,
    pub repeat: Repeat,
    pub shuffle: bool,
    enrolled: bool,
    rng: u64,
}

impl Default for Playlist {
    fn default() -> Self {
        let rng = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos() as u64)
            .max(1);
        Self {
            current: None,
            upcoming: VecDeque::new(),
            history: VecDeque::new(),
            repeat: Repeat::Off,
            shuffle: false,
            enrolled: false,
            rng,
        }
    }
}

impl Playlist {
    pub fn from_entries(entries: Vec<Entry>) -> Self {
        let mut list = Self::default();
        for entry in entries {
            list.add(entry.into());
        }
        list
    }

    #[cfg(studio_frontend)]
    pub fn restore_current(&mut self, item: Option<Item>, enrolled: bool) {
        self.current = item;
        self.enrolled = enrolled && self.current.is_some();
    }

    #[cfg(studio_frontend)]
    pub fn current_enrolled(&self) -> bool {
        self.enrolled
    }

    pub fn contains(&self, entry: &Entry) -> bool {
        self.current.as_ref().is_some_and(|i| &i.entry == entry)
            || self.upcoming.iter().any(|i| &i.entry == entry)
    }

    pub fn add(&mut self, item: Item) -> bool {
        if self.upcoming.len() >= QUEUE_LIMIT || self.contains(&item.entry) {
            return false;
        }
        self.upcoming.push_back(item);
        true
    }

    fn remember(&mut self, item: Item) {
        self.history.retain(|old| old.entry != item.entry);
        self.history.push_front(item);
        self.history.truncate(LIMIT);
    }

    pub fn play_now(&mut self, item: Item) -> bool {
        if self.current.as_ref().is_some_and(|i| i.entry == item.entry) {
            return false;
        }
        let queued = self.upcoming.iter().position(|i| i.entry == item.entry);
        let enrolled = queued.is_some();
        let item = queued
            .and_then(|index| self.upcoming.remove(index))
            .unwrap_or(item);
        if let Some(old) = self.current.take() {
            self.remember(old);
        }
        self.current = Some(item);
        self.enrolled = enrolled;
        true
    }

    pub fn remove(&mut self, entry: &Entry) -> bool {
        let Some(index) = self.upcoming.iter().position(|i| &i.entry == entry) else {
            return false;
        };
        self.upcoming.remove(index);
        true
    }

    #[cfg(all(not(studio_frontend), feature = "legacy-gui"))]
    pub fn select(&mut self, entry: &Entry) -> bool {
        let Some(item) = self.upcoming.iter().find(|i| &i.entry == entry).cloned() else {
            return false;
        };
        self.play_now(item)
    }

    pub fn set_shuffle(&mut self, enabled: bool) {
        if enabled && !self.shuffle {
            self.shuffle = true;
            self.shuffle_upcoming();
        } else {
            self.shuffle = enabled;
        }
    }

    fn random_index(&mut self, len: usize) -> usize {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng % len.max(1) as u64) as usize
    }

    fn shuffle_upcoming(&mut self) {
        for i in (1..self.upcoming.len()).rev() {
            let j = self.random_index(i + 1);
            self.upcoming.swap(i, j);
        }
    }

    /// Select a track from a collection and enqueue its successors. In shuffle
    /// mode the remaining collection is shuffled exactly once, not per advance.
    #[cfg(any(studio_frontend, test))]
    pub fn play_context(&mut self, items: Vec<Item>, start: usize, shuffle: bool) -> bool {
        let Some(first) = items.get(start).cloned() else {
            return false;
        };
        self.upcoming.clear();
        let switched = self.play_now(first);
        self.enrolled = true;
        let include_prefix = shuffle || self.repeat == Repeat::All;
        let mut seen = std::collections::HashSet::new();
        if let Some(current) = &self.current {
            seen.insert(current.entry.clone());
        }
        let (prefix, suffix) = items.split_at(start + 1);
        for item in suffix
            .iter()
            .chain(prefix[..start].iter().filter(|_| include_prefix))
        {
            if self.upcoming.len() >= QUEUE_LIMIT {
                break;
            }
            if seen.insert(item.entry.clone()) {
                self.upcoming.push_back(item.clone());
            }
        }
        self.shuffle = shuffle;
        if shuffle {
            self.shuffle_upcoming();
        }
        switched
    }

    #[cfg(any(studio_frontend, test))]
    pub fn play_all(&mut self, items: Vec<Item>, shuffle: bool) -> bool {
        let start = if shuffle {
            self.random_index(items.len())
        } else {
            0
        };
        self.play_context(items, start, shuffle)
    }

    /// Move an existing item by an arbitrary signed offset, preserving all
    /// intervening items and never touching the current track.
    #[cfg(any(studio_frontend, test))]
    pub fn move_upcoming(&mut self, entry: &Entry, delta: i32) -> bool {
        let Some(from) = self.upcoming.iter().position(|i| &i.entry == entry) else {
            return false;
        };
        let to = (from as i64 + i64::from(delta)).clamp(0, self.upcoming.len() as i64 - 1) as usize;
        if from == to {
            return false;
        }
        if let Some(item) = self.upcoming.remove(from) {
            self.upcoming.insert(to, item);
            true
        } else {
            false
        }
    }

    pub fn discard_failed(&mut self) {
        self.current = self.upcoming.pop_front();
        self.enrolled = self.current.is_some();
    }

    pub fn advance(&mut self, natural: bool) -> bool {
        if natural
            && self.current.is_some()
            && (self.repeat == Repeat::One
                || (self.repeat == Repeat::All && self.upcoming.is_empty()))
        {
            return true;
        }
        if let Some(old) = self.current.take() {
            if self.repeat == Repeat::All
                && (self.enrolled || natural)
                && self.upcoming.len() < QUEUE_LIMIT
            {
                self.upcoming.push_back(old.clone());
            }
            self.remember(old);
        }
        self.current = self.upcoming.pop_front();
        self.enrolled = self.current.is_some();
        self.current.is_some()
    }

    pub fn previous(&mut self) -> bool {
        let Some(item) = self.history.pop_front() else {
            return false;
        };
        // Going backwards is explicit history navigation, not a new queue insertion.
        if let Some(index) = self.upcoming.iter().position(|i| i.entry == item.entry) {
            self.upcoming.remove(index);
        }
        self.current = Some(item);
        self.enrolled = false;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(id: &str) -> Item {
        Entry::External(id.to_owned()).into()
    }

    #[test]
    fn play_now_does_not_enqueue_and_queue_consumes() {
        let mut p = Playlist::default();
        assert!(p.play_now(item("AAAAAAAAAAA")));
        assert!(p.upcoming.is_empty());
        assert!(!p.add(item("AAAAAAAAAAA")));
        assert!(p.add(item("BBBBBBBBBBB")));
        assert!(!p.add(item("BBBBBBBBBBB")));
        assert!(p.add(item("CCCCCCCCCCC")));
        assert!(p.play_now(item("DDDDDDDDDDD")));
        assert_eq!(p.upcoming.len(), 2);
        assert!(p.advance(true));
        assert_eq!(p.current.as_ref().unwrap().entry, item("BBBBBBBBBBB").entry);
        assert_eq!(p.upcoming.len(), 1);
        assert!(p.advance(true));
        assert!(!p.advance(true));
        assert!(p.current.is_none() && p.upcoming.is_empty());
        assert!(p.previous());
        assert_eq!(p.current.as_ref().unwrap().entry, item("CCCCCCCCCCC").entry);
        assert!(p.upcoming.is_empty());
    }

    #[test]
    fn repeat_one_and_all_are_distinct() {
        let mut p =
            Playlist::from_entries(vec![item("AAAAAAAAAAA").entry, item("BBBBBBBBBBB").entry]);
        assert!(p.advance(false));
        p.repeat = Repeat::One;
        assert!(p.advance(true));
        assert_eq!(p.upcoming.len(), 1);
        assert!(p.advance(false));
        p.repeat = Repeat::All;
        assert!(p.advance(true));
        assert_eq!(p.upcoming.len(), 0);
        assert_eq!(p.current.as_ref().unwrap().entry, item("BBBBBBBBBBB").entry);
        assert!(p.play_now(item("CCCCCCCCCCC")));
        assert!(p.advance(true));
        assert_eq!(p.current.as_ref().unwrap().entry, item("CCCCCCCCCCC").entry);
        assert!(p.upcoming.is_empty());
        p.repeat = Repeat::Off;
        assert!(!p.advance(true));
    }

    #[test]
    fn repeat_all_includes_directly_selected_track_without_duplicates() {
        let mut p = Playlist::default();
        assert!(p.play_now(item("AAAAAAAAAAA")));
        p.repeat = Repeat::All;
        assert!(p.advance(true));
        assert_eq!(p.current.as_ref().unwrap().entry, item("AAAAAAAAAAA").entry);
        assert!(p.upcoming.is_empty());
        assert!(p.add(item("BBBBBBBBBBB")));
        assert!(p.advance(true));
        assert_eq!(p.current.as_ref().unwrap().entry, item("BBBBBBBBBBB").entry);
        assert_eq!(p.upcoming.len(), 1);
        assert_eq!(p.upcoming[0].entry, item("AAAAAAAAAAA").entry);
        assert!(p.advance(true));
        assert_eq!(p.current.as_ref().unwrap().entry, item("AAAAAAAAAAA").entry);
        assert_eq!(p.upcoming.len(), 1);
        p.repeat = Repeat::One;
        assert!(p.advance(true));
        assert_eq!(p.current.as_ref().unwrap().entry, item("AAAAAAAAAAA").entry);
        assert_eq!(p.upcoming.len(), 1);
    }

    #[test]
    fn collection_playback_and_move_preserve_order_beyond_32() {
        let tracks: Vec<_> = (0..100).map(|i| item(&format!("{i:011}"))).collect();
        let mut p = Playlist::default();
        assert!(p.play_context(tracks.clone(), 10, false));
        assert_eq!(p.upcoming.len(), 89);
        assert!(p.move_upcoming(&tracks[90].entry, -79));
        assert_eq!(p.upcoming[0].entry, tracks[90].entry);
        assert_eq!(p.upcoming[1].entry, tracks[11].entry);
        assert!(p.advance(true));
        assert_eq!(p.current.as_ref().unwrap().entry, tracks[90].entry);
        let mut count = 1;
        while p.advance(true) {
            count += 1;
        }
        assert_eq!(count, 89);
    }

    #[test]
    fn failed_track_is_not_repeated() {
        let tracks: Vec<_> = (0..3).map(|i| item(&format!("{i:011}"))).collect();
        let mut p = Playlist {
            repeat: Repeat::All,
            ..Playlist::default()
        };
        assert!(p.play_context(tracks.clone(), 0, false));
        p.discard_failed();
        assert_eq!(p.current.as_ref().unwrap().entry, tracks[1].entry);
        assert!(!p.contains(&tracks[0].entry));
        assert!(p.advance(true));
        assert_eq!(p.current.as_ref().unwrap().entry, tracks[2].entry);
        assert!(p.advance(true));
        assert_eq!(p.current.as_ref().unwrap().entry, tracks[1].entry);
    }

    #[test]
    fn collection_capacity_reaches_ten_thousand() {
        let tracks: Vec<_> = (0..10_000).map(|i| item(&format!("{i:011}"))).collect();
        let mut p = Playlist::default();
        assert!(p.play_all(tracks, false));
        assert_eq!(p.upcoming.len(), 9999);
        assert_eq!(p.history.len(), 0);
    }

    #[test]
    fn repeat_all_context_wraps_after_the_end() {
        let tracks: Vec<_> = (0..6).map(|i| item(&format!("{i:011}"))).collect();
        let mut p = Playlist {
            repeat: Repeat::All,
            ..Playlist::default()
        };
        assert!(p.play_context(tracks.clone(), 3, false));
        for i in [4, 5, 0, 1, 2, 3] {
            assert!(p.advance(true));
            assert_eq!(p.current.as_ref().unwrap().entry, tracks[i].entry);
        }
    }

    #[test]
    fn repeat_all_shuffle_replays_complete_cycles() {
        let tracks: Vec<_> = (0..60).map(|i| item(&format!("{i:011}"))).collect();
        let mut p = Playlist {
            repeat: Repeat::All,
            ..Playlist::default()
        };
        assert!(p.play_all(tracks, true));
        let mut first = Vec::new();
        for _ in 0..60 {
            first.push(p.current.as_ref().unwrap().entry.clone());
            assert!(p.advance(true));
        }
        for i in 0..first.len() {
            assert!(!first[..i].contains(&first[i]));
        }
        for entry in first {
            assert_eq!(p.current.as_ref().unwrap().entry, entry);
            assert!(p.advance(true));
        }
    }

    #[test]
    fn shuffle_preserves_membership_and_does_not_duplicate() {
        let mut p = Playlist::default();
        for i in 0..LIMIT {
            assert!(p.add(item(&format!("{i:011}"))));
        }
        p.set_shuffle(true);
        let mut seen = Vec::new();
        while p.advance(true) {
            seen.push(p.current.as_ref().unwrap().entry.clone());
        }
        assert_eq!(seen.len(), LIMIT);
        for (i, entry) in seen.iter().enumerate() {
            assert!(!seen[..i].contains(entry));
        }
        assert_eq!(p.history.len(), LIMIT);
    }
}
