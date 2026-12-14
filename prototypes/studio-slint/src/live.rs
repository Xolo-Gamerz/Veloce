// Production adapter for the exact approved Studio component.
// No second playback engine, no network requests on the UI thread.
mod live_art {
    include!("live_art.rs");
}
mod desktop {
    include!("desktop.rs");
}
mod discovery {
    include!("discovery.rs");
}
mod storage {
    include!("storage.rs");
}

use storage::Document;

use crate::media::Entry;
use crate::playlist::{Item, Playlist, Repeat};
use crate::session::{GuiPlayback, PlaybackCommand, PlaybackPhase, PlaybackSnapshot};
use sha2::Digest;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use veloce::providers::catalog::{self, CollectionRef, Song};

slint::include_modules!();

const MAX_LIKES: usize = 10_000;
const MAX_PLAYLIST_TRACKS: usize = crate::playlist::QUEUE_LIMIT;
const DRAWER_PAGE: usize = 32;
const MAX_PLAYLISTS: usize = 256;
const MAX_SAVED_COLLECTIONS: usize = 1024;
const LIBRARY_PAGE: usize = 40;
const COLLECTION_PAGE: usize = 16;
const MAX_KNOWN: usize = 128;
const MAX_LIBRARY_BYTES: u64 = 64 * 1024 * 1024;

type SearchResult = Result<Vec<Song>, String>;
type SearchTask = (String, bool, mpsc::Receiver<SearchResult>);

#[derive(Clone)]
struct Record {
    item: Item,
    album: String,
}

#[derive(Clone)]
struct SavedList {
    name: String,
    description: String,
    cover: Option<String>,
    items: Vec<Item>,
}

#[derive(Clone)]
struct Group {
    name: String,
    subtitle: String,
    items: Vec<Item>,
    saved: Option<usize>,
    remote: Option<CollectionRef>,
}

impl Group {
    fn summary(&self) -> Self {
        Self {
            name: self.name.clone(),
            subtitle: self.subtitle.clone(),
            items: Vec::new(),
            saved: self.saved,
            remote: self.remote.clone(),
        }
    }
}

fn clock(ms: u64) -> SharedString {
    let sec = ms / 1000;
    format!("{}:{:02}", sec / 60, sec % 60).into()
}

fn repeat_mode(repeat: Repeat) -> i32 {
    match repeat {
        Repeat::Off => 0,
        Repeat::All => 1,
        Repeat::One => 2,
    }
}

fn same_items(a: &VecDeque<Item>, b: &VecDeque<Item>) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.entry == b.entry)
}

fn same_list(a: &Playlist, b: &Playlist) -> bool {
    a.current.as_ref().map(|i| &i.entry) == b.current.as_ref().map(|i| &i.entry)
        && same_items(&a.upcoming, &b.upcoming)
        && same_items(&a.history, &b.history)
        && a.repeat == b.repeat
        && a.shuffle == b.shuffle
}

fn cover_key(item: &Item) -> Option<String> {
    item.artwork
        .as_ref()
        .filter(|url| veloce::providers::catalog::artwork_url(url).is_some())
        .cloned()
        .or_else(|| match &item.entry {
            Entry::External(id) => Some(id.clone()),
            _ => None,
        })
}

fn to_json(item: &Item) -> Option<serde_json::Value> {
    // Never persist local private paths or expiring/signed stream URLs.
    let Entry::External(id) = &item.entry else {
        return None;
    };
    Some(serde_json::json!({
        "id": id, "title": item.title, "artist": item.subtitle,
        "artwork": item.artwork, "duration_ms": item.duration_ms
    }))
}

fn from_json(v: &serde_json::Value) -> Option<Item> {
    let id = v["id"].as_str()?;
    if !veloce::providers::catalog::valid_id(id) {
        return None;
    }
    Some(Item {
        entry: Entry::External(id.to_owned()),
        title: v["title"].as_str()?.chars().take(256).collect(),
        subtitle: v["artist"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(256)
            .collect(),
        artwork: v["artwork"]
            .as_str()
            .filter(|url| veloce::providers::catalog::artwork_url(url).is_some())
            .map(str::to_owned),
        duration_ms: v["duration_ms"]
            .as_u64()
            .filter(|ms| (1..=86_400_000).contains(ms)),
    })
}

fn read_items(v: &serde_json::Value, cap: usize) -> Vec<Item> {
    v.as_array()
        .into_iter()
        .flatten()
        .take(cap)
        .filter_map(from_json)
        .collect()
}

struct State {
    list: Playlist,
    playback: Option<GuiPlayback>,
    snapshot: Option<PlaybackSnapshot>,
    resume_ms: u64,
    last_checkpoint: Instant,
    checkpoint_digest: Option<[u8; 32]>,
    checkpoint_pending: bool,
    volume: f32,
    ui_zoom: i32,
    results: Vec<Record>,
    local_hits: Vec<Item>,
    local_status: String,
    known: VecDeque<Record>,
    likes: Vec<Item>,
    playlists: Vec<SavedList>,
    saved_collections: Vec<CollectionRef>,
    remote_results: Vec<CollectionRef>,
    remote_job: Option<(String, String, mpsc::Receiver<Result<Vec<u8>, String>>)>,
    remote_pending: Option<(String, String)>,
    remote_cache: VecDeque<(String, String, Instant, Vec<u8>)>,
    detail_status: String,
    library_page: usize,
    library_filter: String,
    sort_mode: i32,
    playlist_item: Option<Item>,
    cover_job: Option<(String, mpsc::Receiver<Option<String>>)>,
    deferred_render: bool,
    autoplay: bool,
    autoplay_seen: HashSet<Entry>,
    shelf_groups: Vec<Group>,
    back_pages: Vec<(i32, Option<Group>)>,
    forward_pages: Vec<(i32, Option<Group>)>,
    groups: Vec<Group>,
    detail: Option<Group>,
    registry: Vec<Item>,
    artwork: live_art::Art,
    search: Option<SearchTask>,
    wanted_query: Option<String>,
    search_expand: bool,
    search_expanded: bool,
    search_cache: VecDeque<(String, bool, Instant, Vec<Song>)>,
    recent_searches: Vec<String>,
    suggest_due: Option<(String, Instant)>,
    suggest_job: Option<(String, mpsc::Receiver<Result<Vec<u8>, String>>)>,
    search_suggestions: Vec<String>,
    search_status: String,
    notice_until: Option<Instant>,
    seek_pending: Option<(u64, Instant)>,
    library_path: Option<PathBuf>,
    library_blocked: bool,
    session_blocked: bool,
    fixture: bool,
}

impl State {
    fn new(entries: Vec<Entry>, fixture: bool) -> Self {
        let library_path = if fixture {
            None
        } else {
            std::env::var_os("LOCALAPPDATA")
                .map(|p| PathBuf::from(p).join("Sondle").join("library.json"))
        };
        let mut state = Self {
            list: Playlist::from_entries(entries),
            playback: None,
            snapshot: None,
            resume_ms: 0,
            last_checkpoint: Instant::now(),
            checkpoint_digest: None,
            checkpoint_pending: false,
            volume: 0.8,
            ui_zoom: if fixture { 100 } else { 120 },
            results: Vec::new(),
            local_hits: Vec::new(),
            local_status: String::new(),
            known: VecDeque::new(),
            likes: Vec::new(),
            playlists: Vec::new(),
            groups: Vec::new(),
            detail: None,
            registry: Vec::new(),
            artwork: Default::default(),
            saved_collections: Vec::new(),
            remote_results: Vec::new(),
            remote_job: None,
            remote_pending: None,
            remote_cache: VecDeque::new(),
            detail_status: String::new(),
            library_page: 0,
            library_filter: String::new(),
            sort_mode: 0,
            playlist_item: None,
            cover_job: None,
            deferred_render: false,
            autoplay: !fixture,
            autoplay_seen: HashSet::new(),
            shelf_groups: Vec::new(),
            back_pages: Vec::new(),
            forward_pages: Vec::new(),
            search: None,
            wanted_query: None,
            search_expand: false,
            search_expanded: false,
            search_cache: VecDeque::new(),
            recent_searches: Vec::new(),
            suggest_due: None,
            suggest_job: None,
            search_suggestions: Vec::new(),
            search_status: "Search for songs, artists or albums.".into(),
            notice_until: None,
            seek_pending: None,
            library_path,
            fixture,
            library_blocked: false,
            session_blocked: false,
        };
        state.load_library();
        state.load_session();
        state
    }

    fn load_library(&mut self) {
        let Some(path) = &self.library_path else {
            return;
        };
        let v = match Document::Library.load(path, !self.fixture) {
            Ok(Some(value)) => value,
            Ok(None) => return,
            Err(_) => {
                self.library_blocked = true;
                return;
            }
        };
        self.likes = read_items(&v["likes"], MAX_LIKES);
        self.list.history = read_items(&v["history"], crate::playlist::LIMIT).into();
        self.saved_collections = v["collections"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_SAVED_COLLECTIONS)
            .filter_map(CollectionRef::from_json)
            .collect();
        self.volume = v["volume"]
            .as_f64()
            .map_or(0.8, |n| n.clamp(0.0, 1.0) as f32);
        if let Some(zoom) = v["ui_zoom"]
            .as_i64()
            .filter(|z| matches!(*z, 100 | 110 | 120 | 130 | 140))
        {
            self.ui_zoom = zoom as i32;
        }
        self.autoplay = v["autoplay"].as_bool().unwrap_or(!self.fixture);
        self.recent_searches = v["recent_searches"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_str())
            .filter(|x| catalog::valid_query(x))
            .take(20)
            .map(|x| x.chars().take(160).collect())
            .collect();
        self.playlists = v["playlists"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_PLAYLISTS)
            .filter_map(|p| {
                Some(SavedList {
                    name: p["name"].as_str()?.chars().take(64).collect(),
                    description: p["description"]
                        .as_str()
                        .unwrap_or("")
                        .chars()
                        .take(256)
                        .collect(),
                    cover: p["cover"]
                        .as_str()
                        .filter(|x| live_art::valid_cover_key(x))
                        .map(str::to_owned),
                    items: read_items(&p["items"], MAX_PLAYLIST_TRACKS),
                })
            })
            .collect();
    }

    fn save_library(&self) -> crate::Result<()> {
        let Some(path) = &self.library_path else {
            return Ok(());
        };
        if self.library_blocked {
            return Err("Library is read-only".into());
        }
        // Move the large arrays into the document. Passing prebuilt Value trees
        // through json! again duplicates every playlist and track string.
        use serde_json::{Value, json};
        let mut document = json!({
            "version": 2,
            "volume": self.volume,
            "ui_zoom": self.ui_zoom,
            "autoplay": self.autoplay,
            "recent_searches": self.recent_searches,
        });
        document["likes"] = Value::Array(self.likes.iter().filter_map(to_json).collect());
        document["history"] = Value::Array(self.list.history.iter().filter_map(to_json).collect());
        document["collections"] = Value::Array(
            self.saved_collections
                .iter()
                .map(CollectionRef::to_json)
                .collect(),
        );
        document["playlists"] = Value::Array(
            self.playlists
                .iter()
                .map(|playlist| {
                    let mut value = json!({
                        "name": playlist.name,
                        "description": playlist.description,
                        "cover": playlist.cover,
                    });
                    value["items"] =
                        Value::Array(playlist.items.iter().filter_map(to_json).collect());
                    value
                })
                .collect(),
        );
        let bytes = serde_json::to_vec(&document)?;
        drop(document);
        Document::Library.save(path, &bytes)?;
        Ok(())
    }

    fn session_path(&self) -> Option<PathBuf> {
        self.library_path
            .as_ref()
            .map(|p| p.with_file_name("session.json"))
    }

    fn load_session(&mut self) {
        let Some(path) = self.session_path() else {
            return;
        };
        let v = match Document::Session.load(&path, !self.fixture) {
            Ok(Some(value)) => value,
            Ok(None) => return,
            Err(_) => {
                self.session_blocked = true;
                return;
            }
        };
        if !self.fixture && (self.list.current.is_some() || !self.list.upcoming.is_empty()) {
            return;
        }
        self.list.upcoming = read_items(&v["upcoming"], crate::playlist::QUEUE_LIMIT).into();
        let current = from_json(&v["current"]);
        if let Some(item) = &current {
            self.list.upcoming.retain(|i| i.entry != item.entry);
        }
        self.list
            .restore_current(current, v["enrolled"].as_bool().unwrap_or(false));
        self.list.repeat = match v["repeat"].as_i64() {
            Some(1) => Repeat::All,
            Some(2) => Repeat::One,
            _ => Repeat::Off,
        };
        self.list.shuffle = v["shuffle"].as_bool().unwrap_or(false);
        self.resume_ms = if let Some(item) = &self.list.current {
            v["position_ms"]
                .as_u64()
                .unwrap_or(0)
                .min(item.duration_ms.unwrap_or(86_400_000))
                .min(86_400_000)
        } else {
            0
        };
        self.checkpoint_digest = None;
    }

    fn position_ms(&self) -> u64 {
        if self.list.current.is_none() {
            return 0;
        }
        if let Some((target, _)) = self.seek_pending {
            return target;
        }
        self.snapshot
            .as_ref()
            .filter(|s| {
                self.list.current.is_some()
                    && s.list.current.as_ref().map(|i| &i.entry)
                        == self.list.current.as_ref().map(|i| &i.entry)
                    && s.decoded_ms > 0
            })
            .map_or(self.resume_ms, |s| s.decoded_ms)
    }

    fn checkpoint(&mut self) -> crate::Result<()> {
        self.last_checkpoint = Instant::now();
        self.checkpoint_pending = false;
        let Some(path) = self.session_path() else {
            return Ok(());
        };
        if self.session_blocked {
            return Err("Session is read-only".into());
        }
        let mut current = self.list.current.as_ref().and_then(to_json);
        if let Some(v) = &mut current
            && let Some(duration) = self.duration()
        {
            v["duration_ms"] = serde_json::json!(duration);
        }
        let mut document = serde_json::json!({
            "version": 1, "current": current,
            "position_ms": if current.is_some() { self.position_ms() } else { 0 },
            "enrolled": self.list.current_enrolled(), "shuffle": self.list.shuffle,
            "repeat": repeat_mode(self.list.repeat),
        });
        document["upcoming"] =
            serde_json::Value::Array(self.list.upcoming.iter().filter_map(to_json).collect());
        let bytes = serde_json::to_vec(&document)?;
        drop(document);
        let digest: [u8; 32] = sha2::Sha256::digest(&bytes).into();
        if self.checkpoint_digest == Some(digest) {
            return Ok(());
        }
        Document::Session.save(&path, &bytes)?;
        self.checkpoint_digest = Some(digest);
        Ok(())
    }

    fn notice(&mut self, ui: &Studio, text: &str) {
        ui.set_notice(text.into());
        self.notice_until = Some(Instant::now() + Duration::from_secs(3));
    }

    fn save(&mut self, ui: &Studio) {
        if self.save_library().is_err() {
            self.notice(
                ui,
                "Could not save library; changes remain in this session.",
            );
        }
    }

    fn edit(&mut self, switch: bool, change: impl FnOnce(&mut Playlist) -> bool) -> bool {
        self.checkpoint_pending = true;
        let before = self.list.current.as_ref().map(|i| i.entry.clone());
        let mut change = Some(change);
        if let Some(playback) = &self.playback {
            if let Some(list) = playback.edit(switch, |list| change.take().unwrap()(list)) {
                self.list = list;
                if before.as_ref() != self.list.current.as_ref().map(|i| &i.entry) {
                    self.resume_ms = 0;
                    self.snapshot = None;
                    self.seek_pending = None;
                }
                return true;
            }
            // A click racing the end of a session must not be silently lost.
            self.list = (*playback.snapshot().list).clone();
            self.playback.take();
            self.snapshot = None;
        }
        if let Some(change) = change {
            change(&mut self.list);
        }
        if before.as_ref() != self.list.current.as_ref().map(|i| &i.entry) {
            self.resume_ms = 0;
            self.snapshot = None;
            self.seek_pending = None;
        }
        true
    }

    fn start(&mut self) {
        if self.playback.is_some() {
            return;
        }
        if self.list.current.is_none() {
            self.list.advance(false);
        }
        if self.list.current.is_none() {
            return;
        }
        if let Some(item) = &self.list.current
            && !self.autoplay_seen.contains(&item.entry)
            && self.autoplay_seen.len() < MAX_LIKES
        {
            self.autoplay_seen.insert(item.entry.clone());
        }
        self.playback = Some(if self.resume_ms > 0 {
            GuiPlayback::start_at(self.list.clone(), self.volume, self.fixture, self.resume_ms)
        } else {
            GuiPlayback::start(self.list.clone(), self.volume, self.fixture)
        });
        self.snapshot = None;
        self.seek_pending = None;
    }

    fn play_item(&mut self, item: Item) {
        if self.playback.as_ref().is_some_and(|p| {
            matches!(
                p.snapshot().phase,
                PlaybackPhase::Finished | PlaybackPhase::Failed(_)
            )
        }) {
            self.playback.take();
            self.snapshot = None;
        }
        if self
            .list
            .current
            .as_ref()
            .is_some_and(|i| i.entry == item.entry)
        {
            if let Some(playback) = &self.playback {
                playback.command(PlaybackCommand::Resume);
            } else {
                self.start();
            }
            return;
        }
        if self.edit(true, |list| list.play_now(item)) {
            self.start();
        }
    }

    fn command(&mut self, command: PlaybackCommand) {
        if matches!(command, PlaybackCommand::Next | PlaybackCommand::Previous) {
            self.resume_ms = 0;
            self.snapshot = None;
            self.seek_pending = None;
        }
        if let Some(playback) = &self.playback {
            playback.command(command);
            self.list = (*playback.snapshot().list).clone();
        } else if command == PlaybackCommand::Previous {
            if self.list.previous() {
                self.start();
            }
        } else if command == PlaybackCommand::Next {
            self.list.advance(false);
            self.start();
        }
    }

    fn toggle_play(&mut self) {
        if self.playback.as_ref().is_some_and(|p| {
            matches!(
                p.snapshot().phase,
                PlaybackPhase::Finished | PlaybackPhase::Failed(_)
            )
        }) {
            self.playback.take();
            self.snapshot = None;
        }
        if let Some(playback) = &self.playback {
            let cmd = if playback.snapshot().phase == PlaybackPhase::Paused {
                PlaybackCommand::Resume
            } else {
                PlaybackCommand::Pause
            };
            playback.command(cmd);
            self.snapshot = Some(playback.snapshot());
        } else {
            self.start();
        }
    }

    fn seek_to(&mut self, target: u64) {
        self.checkpoint_pending = true;
        let target = self.duration().map_or(target, |d| target.min(d));
        if let Some(playback) = &self.playback {
            playback.command(PlaybackCommand::Seek(target));
            self.seek_pending = Some((target, Instant::now()));
        } else if self.list.current.is_some() {
            self.resume_ms = target;
            self.snapshot = None;
            self.seek_pending = None;
        }
    }

    fn duration(&self) -> Option<u64> {
        self.list.current.as_ref()?;
        self.snapshot
            .as_ref()
            .filter(|s| {
                s.list.current.as_ref().map(|i| &i.entry)
                    == self.list.current.as_ref().map(|i| &i.entry)
            })
            .and_then(|s| s.duration_ms)
            .filter(|n| *n > 0)
            .or_else(|| self.list.current.as_ref().and_then(|i| i.duration_ms))
    }

    fn search(&mut self, ui: &Studio, query: String) {
        let query: String = query.trim().chars().take(256).collect();
        self.dismiss_search(ui);
        if ui.get_page() == 13 {
            self.wanted_query = None;
            self.remote_pending = None;
            self.library_page = 0;
            ui.invoke_scroll_to_top();
            if query.is_empty() {
                self.local_hits.clear();
                match discovery::open_music() {
                    Ok(items) => {
                        self.local_hits = items;
                        self.local_status = "Open music from Wikimedia Commons. Search here to include your library.".into();
                    }
                    Err(_) => self.local_status = "Open music catalog unavailable.".into(),
                }
                return;
            }
            let (hits, limited) = discovery::search(self, &query);
            self.local_status = if limited {
                format!("Showing {} matches within the search limit", hits.len())
            } else {
                format!("{} matches on this device", hits.len())
            };
            self.local_hits = hits;
            return;
        }
        if query.is_empty() {
            self.wanted_query = None;
            self.remote_pending = None;
            self.results.clear();
            self.remote_results.clear();
            self.search_status = "Enter a search to find music.".into();
            return;
        }
        self.recent_searches
            .retain(|q| !q.eq_ignore_ascii_case(&query));
        self.recent_searches.insert(0, query.clone());
        self.recent_searches.truncate(20);
        // Search history is flushed alongside the next library edit or on close.
        self.detail = None;
        self.library_page = 0;
        if matches!(ui.get_page(), 9 | 10 | 12) {
            self.remote_results.clear();
            self.search_status = "Searching collections...".into();
            self.request_remote(
                match ui.get_page() {
                    9 => "albums",
                    12 => "artists",
                    _ => "playlists",
                },
                &query,
            );
            ui.invoke_scroll_to_top();
            return;
        }
        ui.set_page(1);
        ui.invoke_scroll_to_top();
        self.remote_pending = None;
        self.results.clear();
        self.search_expand = false;
        self.search_expanded = false;
        if let Some((_, expanded, _, songs)) = self
            .search_cache
            .iter()
            .rev()
            .find(|(q, _, at, _)| {
                q.eq_ignore_ascii_case(&query) && at.elapsed() < Duration::from_secs(300)
            })
            .cloned()
        {
            self.wanted_query = None;
            self.search_expanded = expanded;
            self.apply_search(songs);
            return;
        }
        self.search_status = "Searching music...".into();
        self.wanted_query = Some(query);
        self.launch_search();
    }

    fn launch_search(&mut self) {
        if self.search.is_some() {
            return;
        }
        let Some(query) = self.wanted_query.clone() else {
            return;
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let fixture = self.fixture;
        let request = query.clone();
        let expand = self.search_expand;
        self.search = Some((query, expand, rx));
        std::thread::spawn(move || {
            let started = Instant::now();
            let report = if expand {
                veloce::providers::external::collection_request("song-search", &request, fixture)
                    .and_then(|bytes| catalog::decode_collection_tracks(&bytes))
            } else {
                veloce::providers::external::search_music(&request, fixture)
            };
            let result = report
                .map(|r| r.songs)
                .map_err(|e| format!("Music search unavailable: {e:?}"));
            eprintln!(
                "studio_search_ms={} expanded={expand}",
                started.elapsed().as_millis()
            );
            let _ = tx.send(result);
        });
    }

    fn dismiss_search(&mut self, ui: &Studio) {
        self.suggest_due = None;
        self.search_suggestions.clear();
        ui.invoke_dismiss_search();
    }

    fn show_suggestions(&self, ui: &Studio, query: &str) {
        let lower = query.to_lowercase();
        let mut rows = Vec::<SharedString>::new();
        for term in self
            .recent_searches
            .iter()
            .filter(|s| s.to_lowercase().contains(&lower))
            .chain(self.search_suggestions.iter())
        {
            if rows.len() >= 6 {
                break;
            }
            if !rows.iter().any(|s| s.as_str().eq_ignore_ascii_case(term)) {
                rows.push(term.as_str().into());
            }
        }
        ui.set_suggestions(ModelRc::new(VecModel::from(rows)));
    }

    fn suggest(&mut self, ui: &Studio, query: String) {
        self.search_suggestions.clear();
        self.show_suggestions(ui, &query);
        ui.set_suggestions_open(true);
        let query: String = query.trim().chars().take(160).collect();
        self.suggest_due =
            (ui.get_page() != 13 && query.chars().count() >= 2 && catalog::valid_query(&query))
                .then(|| (query, Instant::now() + Duration::from_millis(350)));
    }

    fn poll_suggestions(&mut self, ui: &Studio) {
        if let Some((query, result)) =
            self.suggest_job
                .as_ref()
                .and_then(|(query, rx)| match rx.try_recv() {
                    Ok(r) => Some((query.clone(), r)),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        Some((query.clone(), Err("Suggestion worker stopped".into())))
                    }
                    Err(mpsc::TryRecvError::Empty) => None,
                })
        {
            self.suggest_job = None;
            if ui.get_page() != 13 && ui.get_suggestions_open() && ui.get_query().trim() == query {
                self.search_suggestions = result
                    .ok()
                    .and_then(|b| catalog::decode_suggestions(&b).ok())
                    .unwrap_or_default();
                self.show_suggestions(ui, &query);
            }
        }
        if self.suggest_job.is_none()
            && ui.get_suggestions_open()
            && ui.get_page() != 13
            && self.search.is_none()
            && self.remote_job.is_none()
            && !matches!(
                self.snapshot.as_ref().map(|s| &s.phase),
                Some(PlaybackPhase::Opening | PlaybackPhase::Recovering)
            )
            && self
                .suggest_due
                .as_ref()
                .is_some_and(|(_, due)| Instant::now() >= *due)
        {
            let Some((query, _)) = self.suggest_due.take() else {
                return;
            };
            let request = query.clone();
            let fixture = self.fixture;
            let (tx, rx) = mpsc::sync_channel(1);
            self.suggest_job = Some((query, rx));
            std::thread::spawn(move || {
                let _ = tx.send(
                    veloce::providers::external::collection_request(
                        "suggestions",
                        &request,
                        fixture,
                    )
                    .map_err(|e| e.to_string()),
                );
            });
        }
    }

    fn request_remote(&mut self, mode: &str, value: &str) {
        self.remote_pending = Some((mode.to_owned(), value.to_owned()));
        self.launch_remote();
    }

    fn launch_remote(&mut self) {
        if self.remote_job.is_some() {
            return;
        }
        let Some((mode, value)) = self.remote_pending.clone() else {
            return;
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let fixture = self.fixture;
        let request = (mode.clone(), value.clone());
        self.remote_job = Some((mode, value, rx));
        if let Some((_, _, _, bytes)) = self.remote_cache.iter().rev().find(|(m, v, at, _)| {
            m == &request.0 && v == &request.1 && at.elapsed() < Duration::from_secs(300)
        }) {
            let _ = tx.send(Ok(bytes.clone()));
            return;
        }
        std::thread::spawn(move || {
            let result =
                veloce::providers::external::collection_request(&request.0, &request.1, fixture)
                    .map_err(|e| format!("Collection unavailable: {e:?}"));
            let _ = tx.send(result);
        });
    }

    fn poll_remote(&mut self, ui: &Studio) -> bool {
        let result = self
            .remote_job
            .as_ref()
            .and_then(|(mode, value, rx)| match rx.try_recv() {
                Ok(r) => Some((mode.clone(), value.clone(), r)),
                Err(mpsc::TryRecvError::Disconnected) => Some((
                    mode.clone(),
                    value.clone(),
                    Err("Collection worker stopped".into()),
                )),
                Err(mpsc::TryRecvError::Empty) => None,
            });
        let Some((mode, value, result)) = result else {
            return false;
        };
        self.remote_job = None;
        if matches!(
            mode.as_str(),
            "albums" | "artists" | "playlists" | "song-album"
        ) && let Ok(bytes) = &result
            && bytes.len() <= 32 * 1024
            && catalog::decode_collections(bytes).is_ok()
        {
            self.remote_cache
                .retain(|(m, v, _, _)| m != &mode || v != &value);
            self.remote_cache.push_back((
                mode.clone(),
                value.clone(),
                Instant::now(),
                bytes.clone(),
            ));
            while self.remote_cache.len() > 8 {
                self.remote_cache.pop_front();
            }
        }
        let latest = self
            .remote_pending
            .as_ref()
            .is_some_and(|p| p.0 == mode && p.1 == value);
        if latest {
            self.remote_pending = None;
            if mode == "song-album" {
                match result
                    .and_then(|b| catalog::decode_collections(&b).map_err(|e| e.to_string()))
                {
                    Ok(rows) => {
                        if let Some(r) = rows.first() {
                            self.open_group(ui, Self::remote_group(r));
                        } else {
                            self.notice(ui, "Album unavailable for this song");
                        }
                    }
                    Err(e) => self.notice(ui, &e),
                }
            } else if matches!(mode.as_str(), "albums" | "playlists" | "artists") {
                let page = match mode.as_str() {
                    "albums" => 9,
                    "artists" => 12,
                    _ => 10,
                };
                if ui.get_page() == page {
                    match result
                        .and_then(|b| catalog::decode_collections(&b).map_err(|e| e.to_string()))
                    {
                        Ok(rows) => {
                            self.remote_results = rows;
                            self.search_status =
                                format!("{} collections found", self.remote_results.len());
                        }
                        Err(e) => self.search_status = e,
                    }
                }
            } else if ui.get_page() == 7
                && self
                    .detail
                    .as_ref()
                    .and_then(|g| g.remote.as_ref())
                    .is_some_and(|r| r.id == value)
            {
                match result
                    .and_then(|b| catalog::decode_collection_tracks(&b).map_err(|e| e.to_string()))
                {
                    Ok(report) => {
                        let items: Vec<_> = report
                            .songs
                            .into_iter()
                            .map(|song| {
                                let item = Item {
                                    entry: Entry::External(song.id),
                                    title: song.title,
                                    subtitle: song.artist,
                                    artwork: song.artwork,
                                    duration_ms: song.duration_ms,
                                };
                                let record = Record {
                                    item: item.clone(),
                                    album: song.album.unwrap_or_default(),
                                };
                                self.known.retain(|r| r.item.entry != item.entry);
                                self.known.push_front(record);
                                item
                            })
                            .collect();
                        self.known.truncate(MAX_KNOWN);
                        self.detail_status = format!(
                            "{} available songs{}",
                            items.len(),
                            if items.len() >= catalog::MAX_COLLECTION_TRACKS {
                                " · collection safety limit reached"
                            } else {
                                ""
                            }
                        );
                        let fallback = items.iter().find_map(|i| i.artwork.clone());
                        let mut updated = None;
                        if let Some(g) = &mut self.detail {
                            if let Some(r) = &mut g.remote
                                && r.artwork.is_none()
                                && fallback.is_some()
                            {
                                r.artwork = fallback;
                                updated = Some(r.clone());
                            }
                            g.items = items;
                        }
                        if let Some(r) = updated {
                            if let Some(saved) = self
                                .saved_collections
                                .iter_mut()
                                .find(|x| x.id == r.id && x.album == r.album)
                            {
                                saved.artwork = r.artwork.clone();
                                self.save(ui);
                            }
                            if let Some(row) = self
                                .remote_results
                                .iter_mut()
                                .find(|x| x.id == r.id && x.album == r.album)
                            {
                                row.artwork = r.artwork;
                            }
                        }
                    }
                    Err(e) => self.detail_status = e,
                }
            }
        }
        self.launch_remote();
        latest
    }

    fn apply_search(&mut self, tracks: Vec<Song>) {
        self.results.clear();
        for song in tracks.into_iter().take(catalog::MAX_SEARCH_RESULTS) {
            let Ok(id) = crate::youtube_input::video_id(&song.id) else {
                continue;
            };
            let item = Item {
                entry: Entry::External(id),
                title: song.title,
                subtitle: song.artist,
                artwork: song.artwork,
                duration_ms: song.duration_ms,
            };
            let record = Record {
                item,
                album: song.album.unwrap_or_default(),
            };
            self.known.retain(|r| r.item.entry != record.item.entry);
            self.known.push_front(record.clone());
            self.results.push(record);
        }
        self.known.truncate(MAX_KNOWN);
        self.search_status = format!("{} songs found", self.results.len());
    }

    fn register(&mut self, item: &Item) -> i32 {
        if let Some(i) = self.registry.iter().position(|r| r.entry == item.entry) {
            return i as i32;
        }
        self.registry.push(item.clone());
        self.registry.len() as i32 - 1
    }

    fn row(&mut self, item: &Item, edge: u32) -> Track {
        let id = self.register(item);
        let cover = if self.fixture {
            None
        } else {
            self.artwork.get(cover_key(item), edge)
        };
        let album = self
            .known
            .iter()
            .find(|r| r.item.entry == item.entry)
            .map_or("", |r| r.album.as_str());
        Track {
            id,
            title: item.title.as_str().into(),
            artist: item.subtitle.as_str().into(),
            album: album.into(),
            duration: item.duration_ms.map_or_else(|| "—".into(), clock),
            seconds: (item.duration_ms.unwrap_or(0) / 1000).min(i32::MAX as u64) as i32,
            art: -1,
            queued: self.list.upcoming.iter().any(|i| i.entry == item.entry),
            liked: self.likes.iter().any(|i| i.entry == item.entry),
            has_cover: cover.is_some(),
            cover: cover.unwrap_or_default(),
        }
    }

    fn rows(&mut self, items: Vec<Item>, edge: u32) -> ModelRc<Track> {
        ModelRc::new(VecModel::from(
            items.iter().map(|i| self.row(i, edge)).collect::<Vec<_>>(),
        ))
    }

    fn remote_group(r: &CollectionRef) -> Group {
        Group {
            name: r.title.clone(),
            subtitle: r.artist.clone(),
            items: Vec::new(),
            saved: None,
            remote: Some(r.clone()),
        }
    }

    fn toggle_item_like(&mut self, ui: &Studio, item: Item) {
        if self.likes.iter().any(|i| i.entry == item.entry) {
            self.likes.retain(|i| i.entry != item.entry);
        } else if !matches!(&item.entry, Entry::External(_)) {
            self.notice(ui, "Only catalog songs can be saved permanently");
            return;
        } else if self.likes.len() >= MAX_LIKES {
            self.notice(ui, "Liked-song limit reached");
            return;
        } else {
            self.likes.insert(0, item);
        }
        if ui.get_page() == 4 {
            self.library_page = self.library_page.min(self.page_count(4) - 1);
        }
        self.save(ui);
    }

    fn add_to_playlist(&mut self, ui: &Studio, index: usize, item: Item) {
        if !matches!(&item.entry, Entry::External(_)) {
            self.notice(ui, "Only catalog songs can be saved permanently");
            return;
        }
        let Some(p) = self.playlists.get_mut(index) else {
            return;
        };
        if p.items.len() >= MAX_PLAYLIST_TRACKS || p.items.iter().any(|i| i.entry == item.entry) {
            self.notice(ui, "Already saved or playlist full");
            return;
        }
        p.items.push(item);
        if let Some(g) = &mut self.detail
            && g.saved == Some(index)
        {
            g.items = p.items.clone();
        }
        self.save(ui);
    }

    fn library_items(&self, page: i32) -> &[Item] {
        match page {
            4 => &self.likes,
            7 => self.detail.as_ref().map_or(&[], |g| g.items.as_slice()),
            _ => &[],
        }
    }

    fn matches_filter(&self, item: &Item) -> bool {
        self.library_filter.is_empty()
            || item.title.to_lowercase().contains(&self.library_filter)
            || item.subtitle.to_lowercase().contains(&self.library_filter)
    }

    fn library_view_refs(&self, page: i32) -> Vec<&Item> {
        let mut items: Vec<_> = self
            .library_items(page)
            .iter()
            .filter(|i| self.matches_filter(i))
            .collect();
        match self.sort_mode {
            1 => items.sort_by_cached_key(|i| i.title.to_lowercase()),
            2 => items.sort_by_cached_key(|i| (i.subtitle.to_lowercase(), i.title.to_lowercase())),
            3 => items.sort_by_key(|i| i.duration_ms.unwrap_or(u64::MAX)),
            _ => {}
        }
        items
    }

    fn library_view(&self, page: i32) -> Vec<Item> {
        self.library_view_refs(page).into_iter().cloned().collect()
    }

    fn reset_view(&mut self, ui: &Studio) {
        self.library_page = 0;
        self.library_filter.clear();
        self.sort_mode = 0;
        ui.set_library_filter("".into());
        ui.set_sort_mode(0);
    }

    fn filtered_count(&self, page: i32) -> usize {
        let items = self.library_items(page);
        if self.library_filter.is_empty() {
            items.len()
        } else {
            items.iter().filter(|i| self.matches_filter(i)).count()
        }
    }

    fn page_count(&self, page: i32) -> usize {
        match page {
            13 => self.local_hits.len().div_ceil(LIBRARY_PAGE),
            1 => self.results.len().div_ceil(LIBRARY_PAGE),
            2 | 8 => self.list.upcoming.len().div_ceil(LIBRARY_PAGE),
            4 | 7 => self.filtered_count(page).div_ceil(LIBRARY_PAGE),
            5 => self
                .saved_collections
                .iter()
                .filter(|r| r.album)
                .count()
                .div_ceil(COLLECTION_PAGE),
            6 => (self.playlists.len()
                + self.saved_collections.iter().filter(|r| !r.album).count())
            .div_ceil(COLLECTION_PAGE),
            _ => 1,
        }
        .max(1)
    }

    fn group_cover(&self, g: &Group) -> Option<String> {
        g.saved
            .and_then(|i| self.playlists.get(i))
            .and_then(|p| p.cover.as_ref())
            .map(|id| format!("mix:{id}"))
            .or_else(|| g.remote.as_ref().and_then(|r| r.artwork.clone()))
            .or_else(|| g.items.first().and_then(cover_key))
    }

    fn import_cover(&mut self, ui: &Studio, path: String) {
        let Some(index) = self.detail.as_ref().and_then(|g| g.saved) else {
            return;
        };
        if self.cover_job.is_some() {
            self.notice(ui, "Cover import already running");
            return;
        }
        let Some(dir) = self
            .library_path
            .as_ref()
            .and_then(|p| p.parent())
            .map(|p| p.join("covers"))
        else {
            self.notice(ui, "Library storage unavailable");
            return;
        };
        let name = self.playlists[index].name.clone();
        let path = PathBuf::from(path.trim().trim_matches('"'));
        let (tx, rx) = mpsc::sync_channel(1);
        self.cover_job = Some((name, rx));
        std::thread::spawn(move || {
            let _ = tx.send(live_art::import_cover(&path, &dir));
        });
        ui.set_cover_dialog(false);
        self.notice(ui, "Importing playlist artwork…");
    }

    fn remove_cover_file(&self, key: Option<String>) {
        if let Some(key) = key.filter(|key| live_art::valid_cover_key(key))
            && !self
                .playlists
                .iter()
                .any(|p| p.cover.as_ref() == Some(&key))
        {
            if let Some(dir) = self.library_path.as_ref().and_then(|p| p.parent()) {
                let _ = std::fs::remove_file(dir.join("covers").join(format!("{key}.jpg")));
            }
        }
    }

    fn poll_cover(&mut self, ui: &Studio) -> bool {
        let result = self
            .cover_job
            .as_ref()
            .and_then(|(name, rx)| match rx.try_recv() {
                Ok(r) => Some((name.clone(), r)),
                Err(mpsc::TryRecvError::Disconnected) => Some((name.clone(), None)),
                Err(mpsc::TryRecvError::Empty) => None,
            });
        let Some((name, result)) = result else {
            return false;
        };
        self.cover_job = None;
        if let Some(key) = result {
            if let Some(p) = self.playlists.iter_mut().find(|p| p.name == name) {
                let old = p.cover.replace(key);
                self.save(ui);
                self.remove_cover_file(old);
                self.notice(ui, "Artwork updated");
                return true;
            }
            self.remove_cover_file(Some(key));
        }
        self.notice(ui, "Choose a valid JPEG image, up to 4 MB");
        false
    }

    fn group_image(&mut self, g: &Group) -> Option<slint::Image> {
        let key = self.group_cover(g);
        self.artwork.get(key.clone(), 160).or_else(|| {
            let fallback = g.items.first().and_then(cover_key);
            if fallback != key {
                self.artwork.get(fallback, 160)
            } else {
                None
            }
        })
    }

    fn group_row(&mut self, id: i32, g: &Group) -> Collection {
        let cover = if self.fixture {
            None
        } else {
            self.group_image(g)
        };
        Collection {
            id,
            title: g.name.as_str().into(),
            subtitle: g.subtitle.as_str().into(),
            art: -1,
            has_cover: cover.is_some(),
            cover: cover.unwrap_or_default(),
        }
    }

    fn open_group(&mut self, ui: &Studio, g: Group) {
        let g = g.saved.and_then(|i| self.local_group(i)).unwrap_or(g);
        self.remember_page(ui);
        self.remote_pending = None;
        self.dismiss_search(ui);
        if let Some(remote) = &g.remote {
            self.detail_status = "Loading collection...".into();
            self.request_remote(
                if remote.is_artist() {
                    "artist-tracks"
                } else if remote.album {
                    "album-tracks"
                } else {
                    "playlist-tracks"
                },
                &remote.id,
            );
        }
        ui.set_detail_name(g.name.as_str().into());
        self.detail = Some(g);
        self.reset_view(ui);
        ui.set_page(7);
        ui.invoke_scroll_to_top();
    }

    fn remember_page(&mut self, ui: &Studio) {
        let detail = self.detail.as_ref().map(Group::summary);
        self.back_pages.push((ui.get_page(), detail));
        if self.back_pages.len() > 24 {
            self.back_pages.remove(0);
        }
        self.forward_pages.clear();
    }

    fn restore_page(&mut self, ui: &Studio, forward: bool) {
        self.dismiss_search(ui);
        let old_detail = self.detail.as_ref().map(Group::summary);
        let current = (ui.get_page(), old_detail);
        let target = if forward {
            self.forward_pages.pop()
        } else {
            self.back_pages.pop()
        };
        if let Some((mut page, mut detail)) = target {
            if let Some(g) = &detail
                && g.saved.is_some()
            {
                // Resolve by the unique name, never by a stale index after delete/reorder.
                detail = self
                    .playlists
                    .iter()
                    .position(|p| p.name == g.name)
                    .and_then(|i| self.local_group(i));
                if detail.is_none() {
                    page = 6;
                }
            }
            if forward {
                self.back_pages.push(current);
            } else {
                self.forward_pages.push(current);
            }
            self.detail = detail;
            self.reset_view(ui);
            self.remote_pending = None;
            if let Some(g) = &self.detail {
                ui.set_detail_name(g.name.as_str().into());
                if let Some(r) = g.remote.clone() {
                    self.detail_status = format!("{} available songs", g.items.len());
                    if g.items.is_empty() {
                        self.request_remote(
                            if r.is_artist() {
                                "artist-tracks"
                            } else if r.album {
                                "album-tracks"
                            } else {
                                "playlist-tracks"
                            },
                            &r.id,
                        );
                    }
                }
            }
            ui.set_page(page);
            ui.invoke_scroll_to_top();
        }
    }

    fn local_summary(&self, index: usize) -> Option<Group> {
        let p = self.playlists.get(index)?;
        Some(Group {
            name: p.name.clone(),
            subtitle: format!("{} tracks", p.items.len()),
            items: p.items.first().cloned().into_iter().collect(),
            saved: Some(index),
            remote: None,
        })
    }

    fn local_group(&self, index: usize) -> Option<Group> {
        let p = self.playlists.get(index)?;
        Some(Group {
            name: p.name.clone(),
            subtitle: format!("{} tracks", p.items.len()),
            items: p.items.clone(),
            saved: Some(index),
            remote: None,
        })
    }

    fn play_items(&mut self, ui: &Studio, items: Vec<Item>, shuffle: bool) {
        if items.is_empty() {
            return;
        }
        self.autoplay_seen.clear();
        if self.edit(true, |list| list.play_all(items, shuffle)) {
            if let Some(item) = &self.list.current {
                self.autoplay_seen.insert(item.entry.clone());
            }
            if let Some(playback) = &self.playback {
                playback.command(PlaybackCommand::Resume);
            }
            self.start();
            self.save(ui);
        }
    }

    fn play_context(&mut self, ui: &Studio, items: Vec<Item>, index: usize, shuffle: bool) {
        if index >= items.len() {
            return;
        }
        self.autoplay_seen.clear();
        let same = self
            .list
            .current
            .as_ref()
            .is_some_and(|c| c.entry == items[index].entry);
        if self.edit(true, |list| list.play_context(items, index, shuffle)) {
            if let Some(item) = &self.list.current {
                self.autoplay_seen.insert(item.entry.clone());
            }
            if same {
                if let Some(playback) = &self.playback {
                    playback.command(PlaybackCommand::Resume);
                }
            }
            self.start();
            self.save(ui);
        }
    }

    fn select_visible(&mut self, ui: &Studio, item: Item) {
        let items = self.library_view(ui.get_page());
        if let Some(index) = items.iter().position(|i| i.entry == item.entry) {
            let shuffle = self.list.shuffle;
            self.play_context(ui, items, index, shuffle);
        } else {
            self.autoplay_seen.clear();
            self.play_item(item);
            self.save(ui);
        }
    }

    fn move_saved(items: &mut Vec<Item>, entry: &Entry, delta: i32) -> bool {
        let Some(from) = items.iter().position(|i| &i.entry == entry) else {
            return false;
        };
        let to = (from as i64 + i64::from(delta)).clamp(0, items.len() as i64 - 1) as usize;
        if from == to {
            return false;
        }
        let item = items.remove(from);
        items.insert(to, item);
        true
    }

    fn reorder_visible(&mut self, ui: &Studio, id: i32, delta: i32) {
        let Some(item) = self.item(id) else { return };
        if matches!(ui.get_page(), 4 | 7)
            && (self.sort_mode != 0 || !self.library_filter.is_empty())
        {
            self.notice(
                ui,
                "Choose Manual order and clear the filter to move tracks",
            );
            return;
        }
        match ui.get_page() {
            2 | 8 => {
                self.edit(false, |list| list.move_upcoming(&item.entry, delta));
            }
            4 => {
                if Self::move_saved(&mut self.likes, &item.entry, delta) {
                    self.save(ui);
                }
            }
            7 => {
                if delta != 0
                    && self.detail.as_ref().is_some_and(|g| {
                        g.remote.as_ref().is_some_and(|r| !r.is_artist()) && !g.items.is_empty()
                    })
                {
                    if !self.copy_remote(ui) {
                        return;
                    }
                    self.notice(ui, "Created editable local mix");
                }
                if let Some(index) = self.detail.as_ref().and_then(|g| g.saved) {
                    if Self::move_saved(&mut self.playlists[index].items, &item.entry, delta) {
                        if let Some(g) = &mut self.detail {
                            g.items = self.playlists[index].items.clone();
                        }
                        self.save(ui);
                    }
                }
            }
            _ => {}
        }
    }

    fn copy_remote(&mut self, ui: &Studio) -> bool {
        let Some(g) = self
            .detail
            .clone()
            .filter(|g| g.remote.is_some() && !g.items.is_empty())
        else {
            self.notice(ui, "Load the collection before making a copy");
            return false;
        };
        if self.playlists.len() >= MAX_PLAYLISTS {
            self.notice(ui, "Playlist storage limit reached");
            return false;
        }
        let stem: String = g.name.chars().take(46).collect();
        let mut name = format!("{stem} · copy");
        let mut n = 2;
        while self.playlists.iter().any(|p| p.name == name) {
            name = format!("{stem} · copy {n}");
            n += 1;
        }
        self.playlists.push(SavedList {
            name,
            description: format!("Local copy of {}", g.name)
                .chars()
                .take(256)
                .collect(),
            cover: None,
            items: g.items,
        });
        let page = self.library_page;
        if let Some(local) = self.local_group(self.playlists.len() - 1) {
            self.open_group(ui, local);
        }
        self.library_page = page;
        self.save(ui);
        true
    }

    // Opt-in/end-of-queue fallback uses actual known library tracks only, never
    // fabricates recommendations and never repeats an item during this run.
    fn continue_from_library(&mut self) {
        if self.autoplay_seen.len() < MAX_LIKES
            && let Some(item) = discovery::next(self)
        {
            self.autoplay_seen.insert(item.entry.clone());
            self.play_item(item);
        }
    }

    fn render(&mut self, ui: &Studio) {
        if ui.get_reordering() {
            self.deferred_render = true;
            return;
        }
        self.deferred_render = false;
        self.artwork.begin();
        let menu_item = if ui.get_song_menu() {
            self.item(ui.get_menu_track().id)
        } else {
            None
        };
        self.registry.clear();
        let page = ui.get_page();
        self.library_page = self.library_page.min(self.page_count(page) - 1);
        let current_item = self.list.current.clone();
        let current = current_item.as_ref().map_or_else(
            || Track {
                id: -1,
                art: -1,
                title: "Nothing playing".into(),
                artist: "Choose a song".into(),
                duration: "0:00".into(),
                ..Default::default()
            },
            |item| self.row(item, 256),
        );
        ui.set_current(current);
        let recent = current_item
            .clone()
            .or_else(|| self.list.history.front().cloned())
            .or_else(|| self.results.first().map(|r| r.item.clone()));
        let hero = recent.as_ref().map_or_else(
            || Track {
                id: -1,
                art: -1,
                title: "Find your music".into(),
                artist: "Search by song, artist or album".into(),
                ..Default::default()
            },
            |item| self.row(item, 160),
        );
        ui.set_hero(hero);
        let next = self.list.upcoming.front().cloned().map_or_else(
            || Track {
                id: -1,
                art: -1,
                ..Default::default()
            },
            |item| self.row(&item, 96),
        );
        ui.set_next_song(next);
        ui.set_queue_count(self.list.upcoming.len() as i32);
        ui.set_autoplay(self.autoplay);
        ui.set_like_count(self.likes.len() as i32);
        ui.set_can_back(!self.back_pages.is_empty());
        ui.set_can_forward(!self.forward_pages.is_empty());
        let drawer: Vec<_> = if ui.get_history_tab() {
            self.list.history.iter().cloned().collect()
        } else {
            self.list
                .upcoming
                .iter()
                .take(DRAWER_PAGE)
                .cloned()
                .collect()
        };
        ui.set_drawer_songs(self.rows(drawer, 96));
        let mut picks = Vec::<Item>::new();
        if page == 0 {
            for i in self.list.history.iter().chain(self.likes.iter()) {
                if picks.len() == 6 {
                    break;
                }
                if !picks.iter().any(|x| x.entry == i.entry)
                    && !current_item.as_ref().is_some_and(|c| c.entry == i.entry)
                {
                    picks.push(i.clone());
                }
            }
        }
        ui.set_picks(self.rows(picks, 96));
        let items = match page {
            13 => self
                .local_hits
                .iter()
                .skip(self.library_page * LIBRARY_PAGE)
                .take(LIBRARY_PAGE)
                .cloned()
                .collect(),
            1 => self
                .results
                .iter()
                .skip(self.library_page * LIBRARY_PAGE)
                .take(LIBRARY_PAGE)
                .map(|r| r.item.clone())
                .collect(),
            2 | 8 => self
                .list
                .upcoming
                .iter()
                .skip(self.library_page * LIBRARY_PAGE)
                .take(LIBRARY_PAGE)
                .cloned()
                .collect(),
            3 => self.list.history.iter().cloned().collect(),
            4 | 7 if self.sort_mode == 0 && self.library_filter.is_empty() => self
                .library_items(page)
                .iter()
                .skip(self.library_page * LIBRARY_PAGE)
                .take(LIBRARY_PAGE)
                .cloned()
                .collect(),
            4 | 7 => self
                .library_view_refs(page)
                .into_iter()
                .skip(self.library_page * LIBRARY_PAGE)
                .take(LIBRARY_PAGE)
                .cloned()
                .collect(),
            0 | 5 | 6 | 9 | 10 | 11 | 12 => Vec::new(),
            _ => self.list.history.iter().cloned().collect(),
        };
        ui.set_songs(self.rows(items, 96));
        let top = if page == 1 {
            self.results.first().map(|r| r.item.clone())
        } else {
            None
        };
        ui.set_top_result(top.as_ref().map_or_else(
            || Track {
                id: -1,
                ..Default::default()
            },
            |i| self.row(i, 96),
        ));
        self.groups = match page {
            5 => self
                .saved_collections
                .iter()
                .filter(|r| r.album)
                .skip(self.library_page * COLLECTION_PAGE)
                .take(COLLECTION_PAGE)
                .map(Self::remote_group)
                .collect(),
            6 => self
                .playlists
                .iter()
                .enumerate()
                .map(|(i, p)| Group {
                    name: p.name.clone(),
                    subtitle: format!("{} songs", p.items.len()),
                    items: p.items.first().cloned().into_iter().collect(),
                    saved: Some(i),
                    remote: None,
                })
                .chain(
                    self.saved_collections
                        .iter()
                        .filter(|r| !r.album)
                        .map(Self::remote_group),
                )
                .skip(self.library_page * COLLECTION_PAGE)
                .take(COLLECTION_PAGE)
                .collect(),
            9 | 10 | 12 => self
                .remote_results
                .iter()
                .filter(|r| {
                    if page == 12 {
                        r.is_artist()
                    } else {
                        !r.is_artist() && r.album == (page == 9)
                    }
                })
                .map(Self::remote_group)
                .collect(),
            _ => Vec::new(),
        };
        let groups = self.groups.clone();
        let collections: Vec<_> = groups
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let cover = if self.fixture {
                    None
                } else {
                    self.group_image(g)
                };
                Collection {
                    id: i as i32,
                    title: g.name.as_str().into(),
                    subtitle: g.subtitle.as_str().into(),
                    art: -1,
                    has_cover: cover.is_some(),
                    cover: cover.unwrap_or_default(),
                }
            })
            .collect();
        ui.set_collections(ModelRc::new(VecModel::from(collections)));
        let shortcuts: Vec<_> = (0..self.playlists.len().min(5))
            .filter_map(|i| self.local_summary(i).map(|g| (i, g)))
            .collect();
        let shortcut_rows: Vec<_> = shortcuts
            .iter()
            .map(|(i, g)| self.group_row(*i as i32, g))
            .collect();
        ui.set_shortcuts(ModelRc::new(VecModel::from(shortcut_rows)));
        self.shelf_groups = if page == 0 {
            (0..self.playlists.len())
                .filter_map(|i| self.local_summary(i))
                .chain(self.saved_collections.iter().map(Self::remote_group))
                .take(6)
                .collect()
        } else {
            Vec::new()
        };
        let shelf = self.shelf_groups.clone();
        let shelf_rows: Vec<_> = shelf
            .iter()
            .enumerate()
            .map(|(i, g)| self.group_row(i as i32, g))
            .collect();
        ui.set_shelf(ModelRc::new(VecModel::from(shelf_rows)));
        let detail = self.detail.as_ref();
        let detail_art = if let Some(g) = detail {
            let cover = if self.fixture {
                None
            } else {
                let key = self.group_cover(g);
                let fallback = g.items.first().and_then(cover_key);
                self.artwork.get(key.clone(), 160).or_else(|| {
                    if fallback != key {
                        self.artwork.get(fallback, 160)
                    } else {
                        None
                    }
                })
            };
            Track {
                id: -1,
                art: -1,
                has_cover: cover.is_some(),
                cover: cover.unwrap_or_default(),
                ..Default::default()
            }
        } else {
            Track {
                id: -1,
                art: -1,
                ..Default::default()
            }
        };
        ui.set_detail_art(detail_art);
        ui.set_detail_description(
            detail
                .as_ref()
                .and_then(|g| g.saved)
                .and_then(|i| self.playlists.get(i))
                .map_or("", |p| p.description.as_str())
                .into(),
        );
        let detail_items = if page == 4 {
            self.likes.as_slice()
        } else {
            detail.as_ref().map_or(&[][..], |g| g.items.as_slice())
        };
        ui.set_detail_count(detail_items.len() as i32);
        ui.set_detail_minutes(
            (detail_items
                .iter()
                .filter_map(|i| i.duration_ms)
                .sum::<u64>()
                / 60000)
                .min(i32::MAX as u64) as i32,
        );
        ui.set_detail_kind(
            if detail.as_ref().is_some_and(|g| g.saved.is_some()) {
                "PERSONAL MIX"
            } else if detail
                .as_ref()
                .and_then(|g| g.remote.as_ref())
                .is_some_and(|r| r.is_artist())
            {
                "ARTIST / TOP TRACKS"
            } else if detail
                .as_ref()
                .and_then(|g| g.remote.as_ref())
                .is_some_and(|r| r.album)
            {
                "ALBUM / LINER NOTES"
            } else {
                "PUBLIC PLAYLIST"
            }
            .into(),
        );
        let (heading, desc, title) = match page {
            13 => ("Library search", self.local_status.as_str(), "Songs"),
            1 => ("Explore", self.search_status.as_str(), "Songs"),
            2 => (
                "Queue",
                "Change the order without interrupting the current song.",
                "Up next",
            ),
            3 => ("History", "Recently played songs.", "Recently played"),
            4 => ("Liked songs", "Saved music.", "Songs"),
            5 => ("Albums", "Records worth returning to.", ""),
            6 => (
                "Playlists",
                "Personal mixes and public collections, together.",
                "",
            ),
            9 => ("Search albums", self.search_status.as_str(), ""),
            10 => ("Search playlists", self.search_status.as_str(), ""),
            12 => ("Search artists", self.search_status.as_str(), ""),
            7 => (
                self.detail
                    .as_ref()
                    .map_or("Collection", |g| g.name.as_str()),
                if let Some(p) = self
                    .detail
                    .as_ref()
                    .and_then(|g| g.saved)
                    .and_then(|i| self.playlists.get(i))
                {
                    if p.description.is_empty() {
                        "Your saved playlist."
                    } else {
                        p.description.as_str()
                    }
                } else {
                    self.detail_status.as_str()
                },
                "Tracks",
            ),
            8 => (
                "Open audio",
                "Play a local file or authorized stream.",
                "Queue",
            ),
            _ => (
                "Discover",
                "A little music goes a long way.",
                "Recently played",
            ),
        };
        ui.set_heading(heading.into());
        ui.set_description(desc.into());
        ui.set_list_title(title.into());
        ui.set_playlist_detail(self.detail.as_ref().is_some_and(|g| g.saved.is_some()));
        let remote = self.detail.as_ref().and_then(|g| g.remote.as_ref());
        ui.set_remote_detail(remote.is_some());
        ui.set_artist_detail(remote.is_some_and(|r| r.is_artist()));
        ui.set_collection_saved(remote.is_some_and(|r| {
            self.saved_collections
                .iter()
                .any(|x| x.id == r.id && x.album == r.album)
        }));
        ui.set_library_page(self.library_page as i32);
        ui.set_library_pages(self.page_count(page) as i32);
        ui.set_can_expand_search(
            page == 1
                && !self.search_expanded
                && !self.results.is_empty()
                && self.wanted_query.is_none(),
        );
        ui.set_song_total(match page {
            2 | 8 => self.list.upcoming.len(),
            4 | 7 => self.filtered_count(page),
            1 => self.results.len(),
            13 => self.local_hits.len(),
            3 => self.list.history.len(),
            _ => 0,
        } as i32);
        ui.set_playlist_choices(ModelRc::new(VecModel::from(
            self.playlists
                .iter()
                .map(|p| SharedString::from(p.name.as_str()))
                .collect::<Vec<_>>(),
        )));
        ui.set_liked(
            current_item
                .as_ref()
                .is_some_and(|q| self.likes.iter().any(|i| i.entry == q.entry)),
        );
        ui.set_shuffle(self.list.shuffle);
        ui.set_repeat_mode(repeat_mode(self.list.repeat));
        if let Some(item) = menu_item {
            let track = self.row(&item, 96);
            ui.set_menu_track(track);
        }
        self.transport(ui);
    }

    fn transport(&mut self, ui: &Studio) {
        let phase = self.snapshot.as_ref().map(|s| &s.phase);
        let status = match phase {
            Some(PlaybackPhase::Opening) => "Opening audio",
            Some(PlaybackPhase::Playing) => "Playing",
            Some(PlaybackPhase::Paused) => "Paused",
            Some(PlaybackPhase::Recovering) => "Recovering connection",
            Some(PlaybackPhase::Stopping) => "Stopping",
            Some(PlaybackPhase::Finished) => "Session ended",
            Some(PlaybackPhase::Failed(reason)) => match reason.as_str() {
                "ResolverMissing" => "Install yt-dlp or open a local file",
                "ResolverTimeout" => "Audio provider timed out",
                "HttpForbidden" | "HttpUnauthorized" | "LoginRequired" => {
                    "Access denied by provider"
                }
                "RateLimited" => "Provider rate limit reached",
                "ResolverConnectionLost" => "Connection lost",
                "ResolverTransferIncomplete" => "Audio transfer incomplete",
                _ => reason,
            },
            None if self.playback.is_some() => "Opening audio",
            None if self.list.current.is_some() => "Ready · paused",
            None => "Ready",
        };
        ui.set_status(status.into());
        ui.set_playing(
            self.playback.is_some()
                && !matches!(
                    phase,
                    Some(
                        PlaybackPhase::Paused | PlaybackPhase::Failed(_) | PlaybackPhase::Finished
                    )
                ),
        );
        let total = self.duration().unwrap_or(0);
        let ms = if self.list.current.is_some() {
            self.position_ms()
        } else {
            0
        };
        let mut current = ui.get_current();
        let duration = if total > 0 {
            clock(total)
        } else {
            "—".into()
        };
        if current.duration != duration {
            current.duration = duration;
            ui.set_current(current);
        }
        if self.seek_pending.is_some_and(|(target, when)| {
            self.snapshot
                .as_ref()
                .is_some_and(|s| s.decoded_ms.abs_diff(target) < 750)
                || when.elapsed() > Duration::from_secs(2)
        }) {
            self.seek_pending = None;
        }
        if !ui.get_seeking() && self.seek_pending.is_none() {
            ui.set_elapsed(clock(ms));
            ui.set_position(if total > 0 {
                (ms as f64 / total as f64).clamp(0.0, 1.0) as f32
            } else {
                0.0
            });
        }
    }

    fn poll(&mut self, ui: &Studio) {
        let mut dirty = false;
        if let Some(playback) = &self.playback {
            let snapshot = playback.snapshot();
            let changed = self
                .snapshot
                .as_ref()
                .is_none_or(|old| !std::sync::Arc::ptr_eq(&old.list, &snapshot.list));
            dirty |= changed && !same_list(&self.list, &snapshot.list);
            if snapshot.skipped > self.snapshot.as_ref().map_or(0, |s| s.skipped) {
                ui.set_notice("Track unavailable · playing next".into());
                self.notice_until = Some(Instant::now() + Duration::from_secs(4));
            }
            if self.list.current.as_ref().map(|i| &i.entry)
                != snapshot.list.current.as_ref().map(|i| &i.entry)
            {
                self.seek_pending = None;
                self.resume_ms = 0;
                if let Some(item) = &snapshot.list.current
                    && !self.autoplay_seen.contains(&item.entry)
                    && self.autoplay_seen.len() < MAX_LIKES
                {
                    self.autoplay_seen.insert(item.entry.clone());
                }
            }
            let history_changed =
                changed && !same_items(&self.list.history, &snapshot.list.history);
            if changed {
                self.list = (*snapshot.list).clone();
            }
            if history_changed {
                self.save(ui);
            }
            let finished = matches!(snapshot.phase, PlaybackPhase::Finished);
            let terminal = finished || matches!(snapshot.phase, PlaybackPhase::Failed(_));
            if snapshot.decoded_ms > 0 {
                self.resume_ms = 0;
            }
            self.snapshot = Some(snapshot);
            if terminal {
                self.checkpoint_pending = true;
                self.playback.take();
                dirty = true;
                if finished
                    && self.autoplay
                    && self.list.current.is_none()
                    && self.list.upcoming.is_empty()
                {
                    self.continue_from_library();
                }
            }
        }
        let result = self
            .search
            .as_ref()
            .and_then(|(query, expand, rx)| match rx.try_recv() {
                Ok(result) => Some((query.clone(), *expand, result)),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some((query.clone(), *expand, Err("Search worker stopped".into())))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            });
        if let Some((query, expand, result)) = result {
            self.search = None;
            if let Ok(tracks) = &result {
                self.search_cache
                    .retain(|(q, _, _, _)| !q.eq_ignore_ascii_case(&query));
                self.search_cache.push_back((
                    query.clone(),
                    expand,
                    Instant::now(),
                    tracks.clone(),
                ));
                while self.search_cache.len() > 8 {
                    self.search_cache.pop_front();
                }
            }
            if self.wanted_query.as_ref() == Some(&query) && self.search_expand == expand {
                self.wanted_query = None;
                if ui.get_page() == 1 {
                    match result {
                        Ok(tracks) => {
                            self.search_expanded = expand;
                            self.apply_search(tracks);
                        }
                        Err(e) => self.search_status = e,
                    }
                }
                dirty = true;
            }
            self.launch_search();
        }
        self.poll_suggestions(ui);
        dirty |= self.poll_cover(ui);
        dirty |= self.poll_remote(ui);
        if !self.fixture {
            dirty |= self.artwork.poll();
        }
        if dirty || self.deferred_render {
            self.render(ui);
        }
        if (self.playback.is_some() || self.seek_pending.is_some())
            && (ui.get_reordering() || (!dirty && !self.deferred_render))
        {
            self.transport(ui);
        }
        if !self.session_blocked
            && (self.checkpoint_pending || self.playback.is_some())
            && self.last_checkpoint.elapsed() >= Duration::from_secs(10)
            && self.checkpoint().is_err()
        {
            self.notice(ui, "Could not save playback session");
        }
        if self.notice_until.is_some_and(|t| Instant::now() >= t) {
            self.notice_until = None;
            ui.set_notice("".into());
        }
    }

    fn item(&self, id: i32) -> Option<Item> {
        usize::try_from(id)
            .ok()
            .and_then(|i| self.registry.get(i))
            .cloned()
    }
}

fn bind(ui: &Studio, state: &Rc<RefCell<State>>) {
    macro_rules! action {
        ($method:ident, |$s:ident, $w:ident $(, $arg:ident)*| $body:block) => {{
            let weak = ui.as_weak();
            let state = state.clone();
            ui.$method(move |$($arg),*| {
                if let Some($w) = weak.upgrade() {
                    let mut borrowed = state.borrow_mut();
                    let $s: &mut State = &mut borrowed;
                    $body
                    $s.render(&$w);
                }
            });
        }};
    }
    action!(on_navigate, |s, w, page| {
        if page != w.get_page() {
            s.remember_page(&w);
        }
        w.set_page(page);
        w.invoke_scroll_to_top();
        s.detail = None;
        s.reset_view(&w);
        s.remote_pending = None;
        s.wanted_query = None;
        s.dismiss_search(&w);
        w.set_playlist_picker(false);
        w.set_confirm_delete(false);
        w.set_playlist_form(0);
        w.set_song_menu(false);
    });
    action!(on_search, |s, w, query| {
        if !matches!(w.get_page(), 1 | 9 | 10 | 12 | 13) {
            s.remember_page(&w);
        }
        w.set_query(query.clone());
        s.search(&w, query.to_string());
    });
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_query_edited(move |q| {
            if let Some(w) = weak.upgrade() {
                state.borrow_mut().suggest(&w, q.to_string());
            }
        });
    }
    action!(on_clear_search_history, |s, w| {
        s.recent_searches.clear();
        s.search_suggestions.clear();
        s.show_suggestions(&w, w.get_query().as_str());
        s.save(&w);
    });
    action!(on_open_track_album, |s, w, id| {
        if let Some(item) = s.item(id) {
            if let Entry::External(id) = item.entry {
                s.request_remote("song-album", &id);
                s.notice(&w, "Looking up album…");
            }
        }
    });
    action!(on_back, |s, w| {
        s.restore_page(&w, false);
    });
    action!(on_forward, |s, w| {
        s.restore_page(&w, true);
    });
    action!(on_open_shortcut, |s, w, id| {
        if let Some(g) = usize::try_from(id).ok().and_then(|i| s.local_group(i)) {
            s.open_group(&w, g);
        }
    });
    action!(on_open_shelf, |s, w, id| {
        if let Some(g) = usize::try_from(id)
            .ok()
            .and_then(|i| s.shelf_groups.get(i))
            .cloned()
        {
            s.open_group(&w, g);
        }
    });
    action!(on_play_next, |s, w, id| {
        if let Some(item) = s.item(id) {
            s.edit(false, |list| {
                if list.current.as_ref().is_some_and(|i| i.entry == item.entry) {
                    return false;
                }
                if let Some(pos) = list.upcoming.iter().position(|i| i.entry == item.entry) {
                    list.upcoming.remove(pos);
                } else if list.upcoming.len() >= crate::playlist::QUEUE_LIMIT {
                    return false;
                }
                list.upcoming.push_front(item);
                true
            });
        }
    });
    action!(on_move_queue, |s, w, id, step| {
        if let Some(item) = s.item(id) {
            s.edit(false, |list| list.move_upcoming(&item.entry, step));
        }
    });
    action!(on_reorder_track, |s, w, id, step| {
        s.reorder_visible(&w, id, step);
    });
    action!(on_select_queued, |s, w, id| {
        if let Some(item) = s.item(id) {
            s.play_item(item);
            s.save(&w);
        }
    });
    action!(on_toggle_autoplay, |s, w| {
        s.autoplay = !s.autoplay;
        s.autoplay_seen.clear();
        s.save(&w);
    });
    action!(on_clear_queue, |s, w| {
        s.edit(false, |list| {
            list.upcoming.clear();
            true
        });
        s.autoplay = false;
        s.save(&w);
    });
    action!(on_play_liked, |s, w, shuffle| {
        let items = s.library_view(4);
        s.play_items(&w, items, shuffle);
    });
    action!(on_shuffle_collection, |s, w| {
        let items = s.library_view(7);
        s.play_items(&w, items, true);
    });
    action!(on_cycle_zoom, |s, w| {
        s.ui_zoom = match s.ui_zoom {
            100 => 110,
            110 => 120,
            120 => 130,
            130 => 140,
            _ => 100,
        };
        w.set_ui_zoom(s.ui_zoom);
        s.save(&w);
    });
    action!(on_expand_search, |s, w| {
        let query = w.get_query().trim().to_owned();
        if w.get_page() == 1 && !query.is_empty() && !s.search_expanded && s.wanted_query.is_none()
        {
            s.search_expand = true;
            s.wanted_query = Some(query);
            s.search_status = "Loading more songs…".into();
            s.launch_search();
        }
    });
    action!(on_search_kind, |s, w, kind| {
        s.dismiss_search(&w);
        s.wanted_query = None;
        w.set_page(match kind {
            1 => 9,
            2 => 10,
            3 => 12,
            4 => 13,
            _ => 1,
        });
        s.detail = None;
        s.remote_pending = None;
        s.remote_results.clear();
        s.search_status = "Enter a search to find music.".into();
        s.search(&w, w.get_query().to_string());
    });
    action!(on_filter_library, |s, w, value| {
        s.library_filter = value
            .trim()
            .chars()
            .take(128)
            .collect::<String>()
            .to_lowercase();
        s.library_page = 0;
    });
    action!(on_cycle_sort, |s, w| {
        s.sort_mode = (s.sort_mode + 1) % 4;
        w.set_sort_mode(s.sort_mode);
        s.library_page = 0;
    });
    action!(on_library_step, |s, w, step| {
        s.library_page = (s.library_page as i32 + step)
            .clamp(0, (s.page_count(w.get_page()) - 1) as i32) as usize;
        w.invoke_scroll_to_top();
    });
    action!(on_select_track, |s, w, id| {
        if let Some(item) = s.item(id) {
            s.select_visible(&w, item);
        }
    });
    action!(on_queue_track, |s, w, id| {
        if let Some(item) = s.item(id) {
            let mut added = false;
            s.edit(false, |list| {
                added = list.add(item);
                added
            });
            s.notice(
                &w,
                if added {
                    "Added to queue"
                } else {
                    "Already queued, playing or queue full"
                },
            );
        }
    });
    action!(on_remove_track, |s, w, id| {
        if let Some(item) = s.item(id) {
            s.edit(false, |list| list.remove(&item.entry));
        }
    });
    action!(on_toggle_play, |s, w| {
        s.toggle_play();
    });
    action!(on_next_track, |s, w| {
        s.command(PlaybackCommand::Next);
        s.seek_pending = None;
        s.save(&w);
    });
    action!(on_previous_track, |s, w| {
        s.command(PlaybackCommand::Previous);
        s.seek_pending = None;
        s.save(&w);
    });
    action!(on_toggle_shuffle, |s, w| {
        s.edit(false, |l| {
            l.set_shuffle(!l.shuffle);
            true
        });
    });
    action!(on_cycle_repeat, |s, w| {
        s.edit(false, |l| {
            l.repeat = l.repeat.cycle();
            true
        });
    });
    action!(on_set_history, |s, w, value| {
        w.set_history_tab(value);
    });
    action!(on_toggle_like, |s, w| {
        if let Some(item) = s.list.current.clone() {
            s.toggle_item_like(&w, item);
        }
    });
    action!(on_like_track, |s, w, id| {
        if let Some(item) = s.item(id) {
            s.toggle_item_like(&w, item);
        }
    });
    action!(on_choose_playlist, |s, w, id| {
        s.playlist_item = s.item(id);
        if s.playlists.is_empty() {
            s.notice(&w, "Create a playlist first");
        } else {
            w.set_playlist_picker(s.playlist_item.is_some());
        }
    });
    action!(on_add_to_playlist, |s, w, index| {
        if let Some(item) = s.playlist_item.take()
            && let Ok(index) = usize::try_from(index)
        {
            s.add_to_playlist(&w, index, item);
        }
        w.set_playlist_picker(false);
    });
    action!(on_select_collection, |s, w, id| {
        if let Some(g) = usize::try_from(id)
            .ok()
            .and_then(|i| s.groups.get(i))
            .cloned()
        {
            s.open_group(&w, g);
        }
    });
    action!(on_copy_collection, |s, w| {
        s.copy_remote(&w);
    });
    action!(on_import_cover, |s, w, path| {
        s.import_cover(&w, path.to_string());
    });
    action!(on_remove_cover, |s, w| {
        if let Some(i) = s.detail.as_ref().and_then(|g| g.saved) {
            let key = s.playlists[i].cover.take();
            s.save(&w);
            s.remove_cover_file(key);
        }
        w.set_cover_dialog(false);
    });
    action!(on_save_collection, |s, w| {
        if let Some(r) = s
            .detail
            .as_ref()
            .and_then(|g| g.remote.clone())
            .filter(|r| !r.is_artist())
        {
            if s.saved_collections
                .iter()
                .any(|x| x.id == r.id && x.album == r.album)
            {
                s.saved_collections
                    .retain(|x| x.id != r.id || x.album != r.album);
            } else if s.saved_collections.len() < MAX_SAVED_COLLECTIONS {
                s.saved_collections.push(r);
            } else {
                s.notice(&w, "Saved collection limit reached");
            }
            s.save(&w);
        }
    });
    action!(on_remove_playlist_track, |s, w, id| {
        if let Some(index) = s.detail.as_ref().and_then(|g| g.saved)
            && let Some(item) = s.item(id)
        {
            let p = &mut s.playlists[index];
            p.items.retain(|i| i.entry != item.entry);
            if let Some(g) = &mut s.detail {
                g.items = p.items.clone();
            }
            s.save(&w);
        }
    });
    action!(on_rename_playlist, |s, w| {
        let name: String = w.get_detail_name().trim().chars().take(64).collect();
        if let Some(index) = s.detail.as_ref().and_then(|g| g.saved) {
            if name.is_empty()
                || s.playlists
                    .iter()
                    .enumerate()
                    .any(|(i, p)| i != index && p.name == name)
            {
                s.notice(&w, "Choose a unique playlist name");
            } else {
                let old = s.playlists[index].name.clone();
                if let Some((pending, _)) = &mut s.cover_job
                    && *pending == old
                {
                    *pending = name.clone();
                }
                s.playlists[index].name = name.clone();
                s.playlists[index].description = w
                    .get_playlist_description()
                    .trim()
                    .chars()
                    .take(256)
                    .collect();
                for (_, detail) in s.back_pages.iter_mut().chain(s.forward_pages.iter_mut()) {
                    if let Some(g) = detail
                        && g.saved.is_some()
                        && g.name == old
                    {
                        g.name = name.clone();
                    }
                }
                if let Some(g) = &mut s.detail {
                    g.name = name;
                }
                w.set_playlist_form(0);
                s.save(&w);
            }
        }
    });
    action!(on_delete_playlist, |s, w| {
        if let Some(index) = s.detail.as_ref().and_then(|g| g.saved) {
            let removed = s.playlists.remove(index);
            let removed_cover = removed.cover.clone();
            s.back_pages.retain(|(_, g)| {
                !g.as_ref()
                    .is_some_and(|g| g.saved.is_some() && g.name == removed.name)
            });
            s.forward_pages.retain(|(_, g)| {
                !g.as_ref()
                    .is_some_and(|g| g.saved.is_some() && g.name == removed.name)
            });
            s.detail = None;
            w.set_page(6);
            w.invoke_scroll_to_top();
            s.save(&w);
            s.remove_cover_file(removed_cover);
        }
        w.set_confirm_delete(false);
    });
    action!(on_create_playlist, |s, w| {
        let name: String = w.get_playlist_name().trim().chars().take(64).collect();
        if name.is_empty() {
            s.notice(&w, "Enter a playlist name");
        } else if s.playlists.len() >= MAX_PLAYLISTS {
            s.notice(&w, "Playlist limit reached");
        } else if s.playlists.iter().any(|p| p.name == name) {
            s.notice(&w, "Playlist already exists");
        } else {
            let description = w
                .get_playlist_description()
                .trim()
                .chars()
                .take(256)
                .collect();
            s.playlists.push(SavedList {
                name,
                description,
                cover: None,
                items: Vec::new(),
            });
            w.set_playlist_name("".into());
            w.set_playlist_description("".into());
            w.set_playlist_form(0);
            if w.get_page() != 6 {
                s.remember_page(&w);
                w.set_page(6);
                w.invoke_scroll_to_top();
                s.detail = None;
            }
            s.library_page = s.page_count(6) - 1;
            s.save(&w);
        }
    });
    action!(on_save_to_playlist, |s, w| {
        if let Some(index) = s.detail.as_ref().and_then(|g| g.saved)
            && let Some(item) = s.list.current.clone()
        {
            s.add_to_playlist(&w, index, item);
        }
    });
    action!(on_play_collection, |s, w| {
        let items = s.library_view(7);
        s.play_items(&w, items, false);
    });
    {
        let weak = ui.as_weak();
        let state = Rc::downgrade(state);
        ui.on_browse_audio(move || {
            let Some(window) = weak.upgrade() else { return };
            if window.get_choosing_audio() {
                return;
            }
            window.set_choosing_audio(true);
            let dialog = rfd::AsyncFileDialog::new()
                .set_parent(&window.window().window_handle())
                .set_title("Choose audio for Sondle")
                .add_filter("Audio", &["wav", "m4a", "mp4"])
                .add_filter("All files", &["*"]);
            let target = weak.clone();
            let owner = state.clone();
            // Keep decoding while the native modal is open. Neither the window
            // nor its playback state is retained by the dialog.
            if slint::spawn_local(async move {
                let selection = dialog.pick_file().await;
                let Some(ui) = target.upgrade() else { return };
                ui.set_choosing_audio(false);
                if let Some(file) = selection {
                    if let Some(path) = file.path().to_str() {
                        ui.set_source_path(path.into());
                    } else if let Some(state) = owner.upgrade() {
                        state
                            .borrow_mut()
                            .notice(&ui, "This file name cannot be displayed");
                    }
                }
                ui.invoke_focus_player();
            })
            .is_err()
            {
                window.set_choosing_audio(false);
                if let Some(state) = state.upgrade() {
                    state
                        .borrow_mut()
                        .notice(&window, "Could not open the file picker");
                }
            }
        });
    }
    action!(on_open_source, |s, w, value, play| {
        let source = value.trim();
        if source.len() > 8192 || source.chars().any(char::is_control) {
            s.notice(&w, "The audio path or URL is invalid or too long");
        } else if !source.is_empty() {
            match Entry::parse(source.into()) {
                Ok(entry) => {
                    if play {
                        s.play_item(entry.into());
                    } else {
                        let mut added = false;
                        s.edit(false, |l| {
                            added = l.add(entry.into());
                            added
                        });
                        if !added {
                            s.notice(&w, "Already playing, queued or queue full");
                        }
                    }
                    w.set_source_path("".into());
                }
                Err(_) => s.notice(&w, "Invalid audio source"),
            }
        } else {
            s.notice(&w, "Choose an audio file or paste a URL first");
        }
    });
    action!(on_seek_relative, |s, w, seconds| {
        if s.list.current.is_some() {
            let target = s
                .position_ms()
                .saturating_add_signed(i64::from(seconds) * 1000);
            s.seek_to(target);
            s.transport(&w);
        }
    });
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_seek(move |fraction| {
            if let Some(w) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if let Some(total) = s.duration() {
                    let target = (fraction.clamp(0.0, 1.0) as f64 * total as f64) as u64;
                    s.seek_to(target);
                    w.set_elapsed(clock(target));
                }
            }
        });
    }
    {
        let state = state.clone();
        ui.on_volume_changed(move |value| {
            let mut s = state.borrow_mut();
            s.volume = value.clamp(0.0, 1.0);
            if let Some(playback) = &s.playback {
                playback.set_volume(s.volume);
            }
        });
    }
}

fn setup(entries: Vec<Entry>, fixture: bool) -> crate::Result<(Studio, Rc<RefCell<State>>)> {
    let ui = Studio::new()?;
    ui.set_live(true);
    ui.set_playing(false);
    ui.set_position(0.0);
    let state = Rc::new(RefCell::new(State::new(entries, fixture)));
    ui.set_volume(state.borrow().volume);
    ui.set_ui_zoom(state.borrow().ui_zoom);
    if state.borrow().library_blocked || state.borrow().session_blocked {
        state.borrow_mut().notice(
            &ui,
            "Saved data could not be read. Affected files are protected.",
        );
    }
    state.borrow_mut().render(&ui);
    bind(&ui, &state);
    Ok((ui, state))
}

pub fn run(entries: Vec<Entry>) -> crate::Result<()> {
    let (ui, state) = setup(entries, false)?;
    let weak = ui.as_weak();
    let save_on_exit = state.clone();
    ui.show()?;
    ui.invoke_focus_player();
    let mut media = None;
    let mut attempts = 0;
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(125),
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                s.poll(&ui);
                if media.is_none() && attempts < 12 {
                    attempts += 1;
                    media = desktop::Desktop::new(&ui);
                }
                if let Some(media) = &mut media {
                    media.poll(&ui, &mut s);
                }
            }
        },
    );
    ui.run()?;
    timer.stop();
    let mut s = save_on_exit.borrow_mut();
    if let Some(p) = &s.playback {
        let snapshot = p.snapshot();
        s.list = (*snapshot.list).clone();
        s.snapshot = Some(snapshot);
    }
    let session = if s.session_blocked {
        Ok(())
    } else {
        s.checkpoint()
    };
    if !s.library_blocked {
        s.save_library()?;
    }
    session?;
    Ok(())
}

/// Render the production component and its real embedded catalogue without
/// loading personal music, saved searches or paths into shareable screenshots.
pub fn snapshots(folder: OsString) -> crate::Result<()> {
    use image::ImageEncoder;
    use slint::Model;
    let folder = PathBuf::from(folder);
    std::fs::create_dir(&folder)?;
    let (ui, _state) = setup(Vec::new(), true)?;
    ui.set_ui_zoom(120);
    ui.window().set_size(slint::LogicalSize::new(1488.0, 840.0));
    ui.show()?;
    ui.invoke_focus_player();
    let weak = ui.as_weak();
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    slint::Timer::single_shot(Duration::from_millis(500), move || {
        let capture = || -> crate::Result<()> {
            let window = weak.upgrade().ok_or("player closed during capture")?;
            let save = |name: &str| -> crate::Result<()> {
                let frame = window.window().take_snapshot()?;
                let file = std::fs::File::create_new(folder.join(name))?;
                image::codecs::png::PngEncoder::new(file).write_image(
                    frame.as_bytes(),
                    frame.width(),
                    frame.height(),
                    image::ExtendedColorType::Rgba8,
                )?;
                Ok(())
            };
            save("Home.png")?;
            window.invoke_search_kind(4);
            save("Open-music.png")?;
            let songs = window.get_songs();
            for row in 0..songs.row_count() {
                let track = songs.row_data(row).ok_or("missing catalogue row")?;
                window.invoke_queue_track(track.id);
            }
            window.invoke_navigate(2);
            window.set_notice("".into());
            save("Queue.png")?;
            window.invoke_navigate(8);
            save("Open-audio.png")
        };
        *output.borrow_mut() = Some(capture());
        let _ = slint::quit_event_loop();
    });
    ui.run()?;
    result
        .borrow_mut()
        .take()
        .ok_or("snapshot timer did not run")?
}

// Isolated native Windows test: real keyboard events exercise the exact production
// bindings and headless audio worker; no user library or network is involved.
pub fn keyboard_probe(audio: OsString, report: OsString) -> crate::Result<()> {
    let second = PathBuf::from(&audio).with_extension("second.wav");
    std::fs::copy(&audio, &second)?;
    let (ui, state) = setup(
        vec![Entry::File(audio), Entry::File(second.into_os_string())],
        true,
    )?;
    {
        let mut s = state.borrow_mut();
        s.list.advance(false);
        if let Some(item) = &mut s.list.current {
            item.duration_ms = Some(30_000);
        }
        s.render(&ui);
    }
    ui.set_drawer(false);
    ui.window().set_size(slint::LogicalSize::new(1000.0, 700.0));
    ui.show()?;
    ui.invoke_focus_player();
    let weak = ui.as_weak();
    let timer = slint::Timer::default();
    let path = PathBuf::from(report);
    let mut last = String::new();
    timer.start(slint::TimerMode::Repeated,Duration::from_millis(75),move || {
        if let Some(w) = weak.upgrade() {
            let mut s = state.borrow_mut();
            s.poll(&w);
            let value = serde_json::json!({
                "playing":w.get_playing(),"position":s.position_ms(),"volume":s.volume,
                "shuffle":s.list.shuffle,"repeat":repeat_mode(s.list.repeat),
                "liked":w.get_liked(),"query":w.get_query().as_str(),
                "search_focused":w.get_search_focused(),"suggestions":w.get_suggestions_open(),
                "playlist_form":w.get_playlist_form(),"playlist_name":w.get_playlist_name().as_str(),
                "queue":s.list.upcoming.len(),"history":s.list.history.len()
            }).to_string();
            if value != last {
                let tmp = path.with_extension("tmp");
                if std::fs::write(&tmp,&value).is_ok() && std::fs::rename(&tmp,&path).is_ok() { last = value; }
            }
        }
    });
    ui.run()?;
    Ok(())
}

pub fn drag_probe(path: OsString) -> crate::Result<()> {
    let library = PathBuf::from(path);
    let report = library.with_file_name("geometry.json");
    let (ui, state) = setup(Vec::new(), true)?;
    {
        let mut s = state.borrow_mut();
        s.library_path = Some(library);
        s.playlists.push(SavedList {
            name: "Drag fixture".into(),
            description: "Manual order".into(),
            cover: None,
            items: ["AAAAAAAAAAA", "BBBBBBBBBBB"]
                .into_iter()
                .map(|id| {
                    let mut item: Item = Entry::External(id.into()).into();
                    item.title = id.into();
                    item
                })
                .collect(),
        });
        let group = s.local_group(0).unwrap();
        s.open_group(&ui, group);
        s.render(&ui);
        s.save_library()?;
    }
    ui.set_drawer(false);
    ui.window().set_size(slint::LogicalSize::new(820.0, 680.0));
    ui.show()?;
    ui.invoke_focus_player();
    let weak = ui.as_weak();
    let timer = slint::Timer::default();
    let mut last = String::new();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(50),
        move || {
            if let Some(ui) = weak.upgrade() {
                state.borrow_mut().poll(&ui);
                let data = serde_json::json!({
                    "x":ui.get_layout_song_x(),"top":ui.get_layout_song_top(),
                    "pitch":ui.get_layout_song_pitch(),"height":ui.get_layout_song_height(),
                    "zoom":ui.get_ui_zoom(),"dragging":ui.get_reordering(),
                    "rows":slint::Model::row_count(&ui.get_songs()),"page":ui.get_page()
                })
                .to_string();
                if data != last {
                    let temp = report.with_extension("tmp");
                    if std::fs::write(&temp, &data).is_ok()
                        && std::fs::rename(&temp, &report).is_ok()
                    {
                        last = data;
                    }
                }
            }
        },
    );
    ui.run()?;
    Ok(())
}

pub fn transition_smoke(path: OsString, headless: bool) -> crate::Result<()> {
    let (ui, state) = setup(Vec::new(), true)?;
    let second = std::env::temp_dir().join(format!("veloce-transition-{}.wav", std::process::id()));
    let bad = std::env::temp_dir().join(format!("veloce-invalid-{}.wav", std::process::id()));
    std::fs::copy(PathBuf::from(path.clone()), &second)?;
    std::fs::write(&bad, b"invalid wav")?;
    let second_entry = Entry::File(second.clone().into_os_string());
    {
        let mut s = state.borrow_mut();
        s.fixture = headless;
        s.playlists.push(SavedList {
            name: "Transitions".into(),
            description: String::new(),
            cover: None,
            items: vec![
                Entry::File(path).into(),
                Entry::File(bad.clone().into_os_string()).into(),
                second_entry.clone().into(),
            ],
        });
        let group = s.local_group(0).unwrap();
        s.open_group(&ui, group);
        s.render(&ui);
    }
    ui.invoke_play_collection();
    let start = Instant::now();
    let mut played = false;
    let mut skipped = false;
    loop {
        state.borrow_mut().poll(&ui);
        let s = state.borrow();
        if let Some(snap) = &s.snapshot {
            if let PlaybackPhase::Failed(reason) = &snap.phase {
                return Err(format!("transition: {reason}").into());
            }
            skipped |= snap.skipped == 1;
            played |= snap
                .list
                .current
                .as_ref()
                .is_some_and(|i| i.entry == second_entry)
                && snap.decoded_ms >= 500;
        }
        if s.playback.is_none() && s.list.current.is_none() {
            assert!(
                played && skipped,
                "Play All did not advance through failed middle track"
            );
            break;
        }
        drop(s);
        if start.elapsed() > Duration::from_secs(15) {
            return Err("collection transition timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = std::fs::remove_file(second);
    let _ = std::fs::remove_file(bad);
    println!("sidecar_play_all_transition_and_failed_track=PASS headless={headless}");
    Ok(())
}

fn session_restore_smoke(path: &OsString) -> crate::Result<()> {
    let dir = std::env::temp_dir().join(format!("veloce-session-smoke-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let items: Vec<Item> = ["AAAAAAAAAAA", "BBBBBBBBBBB", "CCCCCCCCCCC"]
        .into_iter()
        .map(|id| {
            let mut item: Item = Entry::External(id.into()).into();
            item.duration_ms = Some(10_000);
            item
        })
        .collect();
    let mut s = State::new(Vec::new(), true);
    s.library_path = Some(dir.join("library.json"));
    assert!(s.list.play_context(items, 0, false));
    s.list.repeat = Repeat::All;
    s.list.shuffle = true;
    s.resume_ms = 1250;
    s.checkpoint()?;
    let mut loaded = State::new(Vec::new(), true);
    loaded.library_path = s.library_path.clone();
    loaded.load_session();
    assert_eq!(loaded.position_ms(), 1250);
    assert!(loaded.playback.is_none());
    assert_eq!(
        loaded.list.current.as_ref().unwrap().entry,
        Entry::External("AAAAAAAAAAA".into())
    );
    assert_eq!(
        loaded.list.upcoming[0].entry,
        Entry::External("BBBBBBBBBBB".into())
    );
    assert_eq!(
        loaded.list.upcoming[1].entry,
        Entry::External("CCCCCCCCCCC".into())
    );
    assert!(
        loaded.list.current_enrolled() && loaded.list.shuffle && loaded.list.repeat == Repeat::All
    );
    loaded.seek_to(1600);
    loaded.checkpoint()?;
    s.load_session();
    assert_eq!(s.position_ms(), 1600);
    let _ = std::fs::remove_dir_all(dir);
    let playback = GuiPlayback::start_at(
        Playlist::from_entries(vec![Entry::File(path.clone())]),
        0.7,
        true,
        1250,
    );
    let start = Instant::now();
    let mut resumed = false;
    loop {
        let snap = playback.snapshot();
        resumed |= snap.decoded_ms >= 1500 && matches!(snap.phase, PlaybackPhase::Playing);
        match snap.phase {
            PlaybackPhase::Finished => {
                assert!(resumed, "restore seek did not decode at saved position");
                break;
            }
            PlaybackPhase::Failed(reason) => return Err(format!("resume fixture: {reason}").into()),
            _ => {}
        }
        if start.elapsed() > Duration::from_secs(10) {
            return Err("resume fixture timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("sidecar_session_restore_and_initial_seek=PASS");
    Ok(())
}

pub fn smoke(path: OsString) -> crate::Result<()> {
    use slint::Model;
    let (ui, state) = setup(Vec::new(), true)?;
    ui.set_query("fixture".into());
    ui.invoke_search("fixture".into());
    let started = Instant::now();
    while ui.get_songs().row_count() == 0 {
        state.borrow_mut().poll(&ui);
        if started.elapsed() > Duration::from_secs(10) {
            return Err("catalog fixture timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(ui.get_songs().row_count(), 1);
    let track = ui.get_songs().row_data(0).unwrap();
    assert_eq!(track.title.as_str(), "Fixture song");
    assert_eq!(ui.get_top_result().title, track.title);
    assert_eq!(state.borrow().recent_searches[0], "fixture");
    assert!(ui.get_can_expand_search());
    ui.invoke_search("fixture".into());
    assert_eq!(ui.get_songs().row_count(), 1);
    assert!(state.borrow().search.is_none());
    ui.invoke_expand_search();
    let started = Instant::now();
    while state.borrow().search.is_some() {
        state.borrow_mut().poll(&ui);
        if started.elapsed() > Duration::from_secs(10) {
            return Err("expanded search timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(state.borrow().search_expanded);
    assert!(!ui.get_can_expand_search());
    println!("sidecar_fast_search_cache_expand=PASS");
    {
        let mut s = state.borrow_mut();
        let item = s.results[0].item.clone();
        s.likes.push(item);
    }
    ui.set_query("fixture".into());
    ui.invoke_search_kind(4);
    assert_eq!(ui.get_page(), 13);
    assert_eq!(ui.get_songs().row_count(), 1);
    ui.invoke_query_edited("fixture".into());
    assert!(state.borrow().suggest_due.is_none());
    assert!(state.borrow().search.is_none());
    state.borrow_mut().likes.clear();
    ui.invoke_search("".into());
    assert!(ui.get_songs().row_count() > 0);
    assert!(
        state
            .borrow()
            .local_hits
            .iter()
            .all(|i| matches!(i.entry, Entry::Http(_)))
    );
    ui.set_query("fixture".into());
    ui.invoke_search_kind(0);
    ui.set_query("fixture".into());
    ui.invoke_query_edited("fixture".into());
    let started = Instant::now();
    while ui.get_suggestions().row_count() < 2 {
        state.borrow_mut().poll(&ui);
        if started.elapsed() > Duration::from_secs(8) {
            return Err("suggestions fixture timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    ui.set_suggestions_open(false);
    ui.set_query("".into());
    ui.invoke_query_edited("".into());
    assert!(ui.get_suggestions_open());
    for kind in [1, 2, 3, 0] {
        ui.invoke_search_kind(kind);
        assert!(!ui.get_suggestions_open());
        assert!(!ui.get_search_focused());
    }
    assert!(state.borrow().suggest_due.is_none());
    println!("sidecar_search_category_focus=PASS");
    ui.set_query("fixture".into());
    ui.invoke_search("fixture".into());
    let started = Instant::now();
    while ui.get_songs().row_count() == 0 {
        state.borrow_mut().poll(&ui);
        if started.elapsed() > Duration::from_secs(10) {
            return Err("search fixture timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    ui.invoke_queue_track(ui.get_songs().row_data(0).unwrap().id);
    ui.invoke_navigate(2);
    let id = ui.get_songs().row_data(0).unwrap().id;
    ui.invoke_queue_track(id);
    assert_eq!(ui.get_songs().row_count(), 1);
    ui.invoke_remove_track(id);
    assert_eq!(ui.get_songs().row_count(), 0);
    ui.invoke_like_track(ui.get_current().id); // no active item yet
    ui.invoke_search_kind(1);
    let started = Instant::now();
    while ui.get_collections().row_count() == 0 {
        state.borrow_mut().poll(&ui);
        if started.elapsed() > Duration::from_secs(10) {
            return Err("album search fixture timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    ui.invoke_select_collection(0);
    let started = Instant::now();
    while ui.get_songs().row_count() == 0 {
        state.borrow_mut().poll(&ui);
        if started.elapsed() > Duration::from_secs(10) {
            return Err("album detail fixture timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        state
            .borrow()
            .detail
            .as_ref()
            .and_then(|g| g.remote.as_ref())
            .and_then(|r| r.artwork.as_ref())
            .is_some()
    );
    ui.invoke_save_collection();
    ui.invoke_like_track(ui.get_songs().row_data(0).unwrap().id);
    ui.invoke_navigate(5);
    assert_eq!(ui.get_collections().row_count(), 1);
    ui.invoke_search_kind(2);
    let started = Instant::now();
    while ui.get_collections().row_count() == 0 {
        state.borrow_mut().poll(&ui);
        if started.elapsed() > Duration::from_secs(10) {
            return Err("playlist search fixture timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    ui.invoke_select_collection(0);
    let started = Instant::now();
    while ui.get_songs().row_count() == 0 {
        state.borrow_mut().poll(&ui);
        if started.elapsed() > Duration::from_secs(10) {
            return Err("playlist detail fixture timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    ui.invoke_save_collection();
    ui.invoke_search_kind(3);
    let started = Instant::now();
    while ui.get_collections().row_count() == 0 {
        state.borrow_mut().poll(&ui);
        if started.elapsed() > Duration::from_secs(10) {
            return Err("artist search fixture timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    ui.invoke_select_collection(0);
    let started = Instant::now();
    while ui.get_songs().row_count() == 0 {
        state.borrow_mut().poll(&ui);
        if started.elapsed() > Duration::from_secs(10) {
            return Err("artist tracks fixture timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(ui.get_artist_detail());
    println!("sidecar_artist_and_suggestions=PASS");
    ui.invoke_navigate(6);
    assert_eq!(ui.get_collections().row_count(), 1);
    ui.set_playlist_name("Fixture playlist".into());
    ui.invoke_create_playlist();
    assert_eq!(ui.get_collections().row_count(), 2);
    ui.invoke_navigate(4);
    assert_eq!(ui.get_songs().row_count(), 1);
    ui.invoke_choose_playlist(ui.get_songs().row_data(0).unwrap().id);
    ui.invoke_add_to_playlist(0);
    ui.invoke_navigate(6);
    ui.invoke_select_collection(0);
    assert_eq!(ui.get_songs().row_count(), 1);
    ui.set_detail_name("Renamed fixture".into());
    ui.set_playlist_description("Saved liner notes".into());
    ui.invoke_rename_playlist();
    let temp =
        std::env::temp_dir().join(format!("veloce-library-smoke-{}.json", std::process::id()));
    {
        let mut s = state.borrow_mut();
        s.library_path = Some(temp.clone());
        s.ui_zoom = 120;
        s.save_library()?;
        s.save_library()?; // verify replacement, not just initial creation
        s.library_path = None;
    }
    let mut loaded = State::new(Vec::new(), true);
    loaded.library_path = Some(temp.clone());
    loaded.load_library();
    assert_eq!(loaded.likes.len(), 1);
    assert_eq!(loaded.saved_collections.len(), 2);
    assert_eq!(loaded.playlists[0].name, "Renamed fixture");
    assert_eq!(loaded.playlists[0].description, "Saved liner notes");
    assert_eq!(loaded.playlists[0].items.len(), 1);
    assert_eq!(loaded.recent_searches[0], "fixture");
    assert_eq!(loaded.ui_zoom, 120);
    assert!(
        loaded
            .saved_collections
            .iter()
            .any(|r| r.album && r.artwork.is_some())
    );
    let before = ui.get_layout_rail_width();
    ui.invoke_cycle_zoom();
    assert_eq!(ui.get_ui_zoom(), 130);
    assert!(ui.get_layout_rail_width() > before);
    state.borrow_mut().ui_zoom = 100;
    ui.set_ui_zoom(100);
    println!("sidecar_ui_zoom_persistence=PASS");
    live_art::format_smoke()?;
    let cover_dir = std::env::temp_dir().join(format!("veloce-cover-smoke-{}", std::process::id()));
    std::fs::create_dir_all(&cover_dir)?;
    let jpeg = cover_dir.join("source.jpg");
    let mut data = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut data).encode(
        &vec![130; 128 * 128 * 3],
        128,
        128,
        image::ExtendedColorType::Rgb8,
    )?;
    std::fs::write(&jpeg, data)?;
    let key = live_art::import_cover(&jpeg, &cover_dir).ok_or("cover fixture failed")?;
    assert!(live_art::valid_cover_key(&key));
    assert!(cover_dir.join(format!("{key}.jpg")).is_file());
    let _ = std::fs::remove_dir_all(cover_dir);
    println!("sidecar_cover_import=PASS");
    let _ = std::fs::remove_file(temp);
    ui.invoke_remove_playlist_track(ui.get_songs().row_data(0).unwrap().id);
    assert_eq!(ui.get_songs().row_count(), 0);
    ui.invoke_delete_playlist();
    assert_eq!(ui.get_collections().row_count(), 1);
    println!("studio_library_roundtrip=PASS");
    {
        let mut data: Vec<Item> = (0..90)
            .map(|i| Entry::External(format!("{i:011}")).into())
            .collect();
        let moved = data[75].entry.clone();
        assert!(State::move_saved(&mut data, &moved, -70));
        assert_eq!(data[5].entry, moved);
        let mut s = state.borrow_mut();
        s.likes = data;
        s.render(&ui);
    }
    ui.invoke_navigate(4);
    assert_eq!(ui.get_library_pages(), 3);
    let first = ui.get_songs().row_data(0).unwrap().id;
    ui.invoke_reorder_track(first, 80);
    assert_eq!(
        state.borrow().likes[80].entry,
        Entry::External("00000000000".into())
    );
    ui.invoke_filter_library("no-match".into());
    assert_eq!(ui.get_songs().row_count(), 0);
    ui.invoke_filter_library("".into());
    assert_eq!(ui.get_songs().row_count(), 40);
    ui.invoke_cycle_sort();
    assert_eq!(ui.get_sort_mode(), 1);
    {
        let path =
            std::env::temp_dir().join(format!("veloce-order-smoke-{}.json", std::process::id()));
        let mut s = state.borrow_mut();
        s.library_path = Some(path.clone());
        s.save_library()?;
        s.library_path = None;
        let mut loaded = State::new(Vec::new(), true);
        loaded.library_path = Some(path.clone());
        loaded.load_library();
        assert_eq!(loaded.likes.len(), 90);
        assert_eq!(
            loaded.likes[80].entry,
            Entry::External("00000000000".into())
        );
        let _ = std::fs::remove_file(path);
        s.likes.clear();
    }
    println!("sidecar_library_order_filter_pages=PASS");
    ui.invoke_navigate(1);
    ui.invoke_search("fixture".into());
    let started = Instant::now();
    while ui.get_songs().row_count() == 0 {
        state.borrow_mut().poll(&ui);
        if started.elapsed() > Duration::from_secs(10) {
            return Err("queue fixture timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    ui.invoke_queue_track(ui.get_songs().row_data(0).unwrap().id);
    // A missing source must give feedback without altering the queue.
    let queued = state.borrow().list.upcoming.len();
    ui.invoke_open_source("   ".into(), false);
    assert_eq!(
        ui.get_notice().as_str(),
        "Choose an audio file or paste a URL first"
    );
    assert_eq!(state.borrow().list.upcoming.len(), queued);
    ui.invoke_open_source(path.to_string_lossy().into_owned().into(), false);
    ui.invoke_navigate(2);
    assert_eq!(ui.get_songs().row_count(), 2);
    let second = ui.get_songs().row_data(1).unwrap().id;
    ui.invoke_move_queue(second, -1);
    assert!(matches!(
        &state.borrow().list.upcoming[0].entry,
        Entry::File(_)
    ));
    ui.invoke_clear_queue();
    assert_eq!(ui.get_songs().row_count(), 0);
    ui.invoke_navigate(11);
    ui.invoke_back();
    assert_eq!(ui.get_page(), 2);
    ui.invoke_forward();
    assert_eq!(ui.get_page(), 11);
    println!("sidecar_queue_and_navigation=PASS");
    ui.invoke_cycle_repeat();
    assert_eq!(ui.get_repeat_mode(), 1);
    ui.invoke_open_source(path.to_string_lossy().into_owned().into(), true);
    let started = Instant::now();
    let mut near_end = false;
    let mut loops = 0;
    loop {
        state.borrow_mut().poll(&ui);
        let mut restart = false;
        {
            let s = state.borrow();
            match s.snapshot.as_ref().map(|snap| &snap.phase) {
                Some(PlaybackPhase::Finished) => {
                    assert_eq!(loops, 2, "repeat stopped before both modes replayed");
                    assert!(
                        s.list
                            .history
                            .iter()
                            .any(|i| matches!(&i.entry, Entry::File(_)))
                    );
                    break;
                }
                Some(PlaybackPhase::Failed(reason)) => {
                    return Err(format!("native audio: {reason}").into());
                }
                _ => {}
            }
            if let Some(snap) = &s.snapshot {
                if near_end && snap.decoded_ms < 1000 && s.list.current.is_some() {
                    restart = true;
                    near_end = false;
                    assert!(s.list.upcoming.is_empty());
                } else if snap.decoded_ms >= 2250 {
                    near_end = true;
                }
            }
        }
        if restart && loops < 2 {
            loops += 1;
            ui.invoke_cycle_repeat();
            assert_eq!(ui.get_repeat_mode(), if loops == 1 { 2 } else { 0 });
        }
        if started.elapsed() > Duration::from_secs(15) {
            return Err("repeat/local audio fixture timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("studio_repeat_all_one_off=PASS");
    // Real library playback: click a liked song, naturally advance to the second,
    // then use the opt-in library fallback for a third distinct local fixture.
    let second = std::env::temp_dir().join(format!("veloce-next-{}.wav", std::process::id()));
    let third = std::env::temp_dir().join(format!("veloce-autoplay-{}.wav", std::process::id()));
    std::fs::copy(PathBuf::from(path.clone()), &second)?;
    std::fs::copy(PathBuf::from(path.clone()), &third)?;
    let second_entry = Entry::File(second.clone().into_os_string());
    let third_entry = Entry::File(third.clone().into_os_string());
    {
        let mut s = state.borrow_mut();
        s.likes = vec![
            Entry::File(path.clone()).into(),
            second_entry.clone().into(),
        ];
        s.known.clear();
        s.known.push_back(Record {
            item: third_entry.clone().into(),
            album: String::new(),
        });
        s.autoplay = true;
    }
    ui.invoke_navigate(4);
    ui.invoke_select_track(ui.get_songs().row_data(0).unwrap().id);
    assert_eq!(state.borrow().list.upcoming.len(), 1);
    assert_eq!(state.borrow().list.upcoming[0].entry, second_entry);
    let started = Instant::now();
    let mut seen_second = false;
    let mut seen_third = false;
    loop {
        state.borrow_mut().poll(&ui);
        let s = state.borrow();
        if let Some(snap) = &s.snapshot {
            if let Some(current) = &snap.list.current
                && snap.decoded_ms > 100
            {
                seen_second |= current.entry == second_entry;
                seen_third |= current.entry == third_entry;
            }
            if let PlaybackPhase::Failed(reason) = &snap.phase {
                return Err(format!("library playback: {reason}").into());
            }
        }
        if s.playback.is_none() && s.list.current.is_none() {
            assert!(
                seen_second && seen_third,
                "collection continuation or autoplay did not play audio"
            );
            break;
        }
        drop(s);
        if started.elapsed() > Duration::from_secs(16) {
            return Err("library playback timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = std::fs::remove_file(second);
    let _ = std::fs::remove_file(third);
    println!("sidecar_library_continuous_audio_autoplay=PASS");
    println!("studio_real_catalog_queue_audio=PASS");
    println!("studio_memory={}", crate::windows::snapshot()?);
    session_restore_smoke(&path)?;
    transition_smoke(path, true)?;
    Ok(())
}
