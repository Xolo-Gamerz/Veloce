//! Authoritative desktop queue; current, upcoming and history never share roles.
use crate::media::Entry;
use std::collections::VecDeque;

pub const LIMIT: usize = 32;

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

    pub fn contains(&self, entry: &Entry) -> bool {
        self.current.as_ref().is_some_and(|i| &i.entry == entry)
            || self.upcoming.iter().any(|i| &i.entry == entry)
    }

    pub fn add(&mut self, item: Item) -> bool {
        if self.upcoming.len() >= LIMIT || self.contains(&item.entry) {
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

    pub fn select(&mut self, entry: &Entry) -> bool {
        let Some(item) = self.upcoming.iter().find(|i| &i.entry == entry).cloned() else {
            return false;
        };
        self.play_now(item)
    }

    fn next_index(&mut self) -> usize {
        if !self.shuffle || self.upcoming.len() < 2 {
            return 0;
        }
        // Local, non-cryptographic random choice; no new dependency.
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng % self.upcoming.len() as u64) as usize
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
                && self.upcoming.len() < LIMIT
            {
                self.upcoming.push_back(old.clone());
            }
            self.remember(old);
        }
        let index = self.next_index();
        self.current = self.upcoming.remove(index);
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
    fn shuffle_preserves_membership_and_does_not_duplicate() {
        let mut p = Playlist {
            shuffle: true,
            ..Playlist::default()
        };
        for i in 0..LIMIT {
            assert!(p.add(item(&format!("{i:011}"))));
        }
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
