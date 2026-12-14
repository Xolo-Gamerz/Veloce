// Production adapter for the exact approved Studio component.
// No second playback engine, no network requests on the UI thread.
mod live_art {
    include!("live_art.rs");
}

use crate::media::Entry;
use crate::playlist::{Item, Playlist, Repeat};
use crate::session::{GuiPlayback, PlaybackCommand, PlaybackPhase, PlaybackSnapshot};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::Read;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use veloce::providers::catalog::Song;

slint::include_modules!();

const MAX_LIKES: usize = 64;
const MAX_PLAYLISTS: usize = 20;
const MAX_KNOWN: usize = 128;
const MAX_LIBRARY_BYTES: u64 = 512 * 1024;

type SearchResult = Result<Vec<Song>, String>;
type SearchTask = (String, mpsc::Receiver<SearchResult>);

#[derive(Clone)]
struct Record {
    item: Item,
    album: String,
}

#[derive(Clone)]
struct SavedList {
    name: String,
    items: Vec<Item>,
}

#[derive(Clone)]
struct Group {
    name: String,
    subtitle: String,
    items: Vec<Item>,
    saved: Option<usize>,
}

fn clock(ms: u64) -> SharedString {
    let sec = ms / 1000;
    format!("{}:{:02}", sec / 60, sec % 60).into()
}

fn repeat_mode(repeat: Repeat) -> i32 {
    match repeat { Repeat::Off => 0, Repeat::All => 1, Repeat::One => 2 }
}

fn same_items(a: &VecDeque<Item>, b: &VecDeque<Item>) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.entry == b.entry)
}

fn same_list(a: &Playlist, b: &Playlist) -> bool {
    a.current.as_ref().map(|i| &i.entry) == b.current.as_ref().map(|i| &i.entry)
        && same_items(&a.upcoming, &b.upcoming)
        && same_items(&a.history, &b.history)
        && a.repeat == b.repeat && a.shuffle == b.shuffle
}

fn cover_key(item: &Item) -> Option<String> {
    item.artwork.as_ref()
        .filter(|url| veloce::providers::catalog::artwork_url(url).is_some())
        .cloned()
        .or_else(|| match &item.entry {
            Entry::External(id) => Some(id.clone()),
            _ => None,
        })
}

fn to_json(item: &Item) -> Option<serde_json::Value> {
    // Never persist local private paths or expiring/signed stream URLs.
    let Entry::External(id) = &item.entry else { return None };
    Some(serde_json::json!({
        "id": id, "title": item.title, "artist": item.subtitle,
        "artwork": item.artwork, "duration_ms": item.duration_ms
    }))
}

fn from_json(v: &serde_json::Value) -> Option<Item> {
    let id = v["id"].as_str()?;
    if !veloce::providers::catalog::valid_id(id) { return None; }
    Some(Item {
        entry: Entry::External(id.to_owned()),
        title: v["title"].as_str()?.chars().take(256).collect(),
        subtitle: v["artist"].as_str().unwrap_or("").chars().take(256).collect(),
        artwork: v["artwork"].as_str()
            .filter(|url| veloce::providers::catalog::artwork_url(url).is_some())
            .map(str::to_owned),
        duration_ms: v["duration_ms"].as_u64(),
    })
}

fn read_items(v: &serde_json::Value, cap: usize) -> Vec<Item> {
    v.as_array().into_iter().flatten().take(cap).filter_map(from_json).collect()
}

struct State {
    list: Playlist,
    playback: Option<GuiPlayback>,
    snapshot: Option<PlaybackSnapshot>,
    volume: f32,
    results: Vec<Record>,
    known: VecDeque<Record>,
    likes: Vec<Item>,
    playlists: Vec<SavedList>,
    groups: Vec<Group>,
    detail: Option<Group>,
    registry: Vec<Item>,
    artwork: live_art::Art,
    search: Option<SearchTask>,
    wanted_query: Option<String>,
    search_status: String,
    notice_until: Option<Instant>,
    seek_pending: Option<(u64, Instant)>,
    library_path: Option<PathBuf>,
    fixture: bool,
}

impl State {
    fn new(entries: Vec<Entry>, fixture: bool) -> Self {
        let library_path = if fixture { None } else {
            std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Veloce").join("library.json"))
        };
        let mut state = Self {
            list: Playlist::from_entries(entries), playback: None, snapshot: None, volume: 0.8,
            results: Vec::new(), known: VecDeque::new(), likes: Vec::new(), playlists: Vec::new(),
            groups: Vec::new(), detail: None, registry: Vec::new(), artwork: Default::default(),
            search: None, wanted_query: None, search_status: "Search for songs, artists or albums.".into(),
            notice_until: None, seek_pending: None, library_path, fixture,
        };
        state.load_library();
        state
    }

    fn load_library(&mut self) {
        let Some(path) = &self.library_path else { return };
        let Ok(file) = std::fs::File::open(path) else { return };
        let mut bytes = Vec::new();
        if file.take(MAX_LIBRARY_BYTES + 1).read_to_end(&mut bytes).is_err()
            || bytes.len() as u64 > MAX_LIBRARY_BYTES { return; }
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else { return };
        self.likes = read_items(&v["likes"], MAX_LIKES);
        self.playlists = v["playlists"].as_array().into_iter().flatten().take(MAX_PLAYLISTS)
            .filter_map(|p| Some(SavedList {
                name: p["name"].as_str()?.chars().take(64).collect(),
                items: read_items(&p["items"], crate::playlist::LIMIT),
            })).collect();
    }

    fn save_library(&self) -> crate::Result<()> {
        let Some(path) = &self.library_path else { return Ok(()) };
        let likes: Vec<_> = self.likes.iter().filter_map(to_json).collect();
        let playlists: Vec<_> = self.playlists.iter().map(|p| serde_json::json!({
            "name": p.name, "items": p.items.iter().filter_map(to_json).collect::<Vec<_>>(),
        })).collect();
        let bytes = serde_json::to_vec(&serde_json::json!({"likes":likes,"playlists":playlists}))?;
        if bytes.len() as u64 > MAX_LIBRARY_BYTES { return Err("library exceeds size limit".into()); }
        if let Some(parent) = path.parent() { std::fs::create_dir_all(parent)?; }
        let temp = path.with_extension("tmp");
        std::fs::write(&temp, bytes)?;
        std::fs::rename(temp, path)?;
        Ok(())
    }

    fn notice(&mut self, ui: &Studio, text: &str) {
        ui.set_notice(text.into());
        self.notice_until = Some(Instant::now() + Duration::from_secs(3));
    }

    fn save(&mut self, ui: &Studio) {
        if self.save_library().is_err() {
            self.notice(ui, "Could not save library; changes remain in this session.");
        }
    }

    fn edit(&mut self, switch: bool, change: impl FnOnce(&mut Playlist) -> bool) -> bool {
        if let Some(playback) = &self.playback {
            let Some(list) = playback.edit(switch, change) else { return false };
            self.list = list;
        } else {
            change(&mut self.list);
        }
        true
    }

    fn start(&mut self) {
        if self.playback.is_some() { return; }
        if self.list.current.is_none() { self.list.advance(false); }
        if self.list.current.is_none() { return; }
        self.playback = Some(GuiPlayback::start(self.list.clone(), self.volume, self.fixture));
        self.snapshot = None;
        self.seek_pending = None;
    }

    fn play_item(&mut self, item: Item) {
        if self.list.current.as_ref().is_some_and(|i| i.entry == item.entry) {
            if let Some(playback) = &self.playback { playback.command(PlaybackCommand::Resume); }
            else { self.start(); }
            return;
        }
        if self.edit(true, |list| list.play_now(item)) { self.start(); }
    }

    fn command(&mut self, command: PlaybackCommand) {
        if let Some(playback) = &self.playback {
            playback.command(command);
            self.list = playback.snapshot().list;
        } else if command == PlaybackCommand::Previous {
            if self.list.previous() { self.start(); }
        } else if command == PlaybackCommand::Next {
            self.list.advance(false);
            self.start();
        }
    }

    fn toggle_play(&mut self) {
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

    fn duration(&self) -> Option<u64> {
        self.list.current.as_ref()?;
        self.snapshot.as_ref().filter(|s| s.list.current.as_ref().map(|i| &i.entry) == self.list.current.as_ref().map(|i| &i.entry)).and_then(|s| s.duration_ms)
            .filter(|n| *n > 0)
            .or_else(|| self.list.current.as_ref().and_then(|i| i.duration_ms))
    }

    fn search(&mut self, ui: &Studio, query: String) {
        let query: String = query.trim().chars().take(256).collect();
        if query.is_empty() { return; }
        ui.set_page(1);
        ui.invoke_scroll_to_top();
        self.results.clear();
        self.search_status = "Searching music...".into();
        self.wanted_query = Some(query);
        self.launch_search();
    }

    fn launch_search(&mut self) {
        if self.search.is_some() { return; }
        let Some(query) = self.wanted_query.clone() else { return };
        let (tx, rx) = mpsc::sync_channel(1);
        let fixture = self.fixture;
        let request = query.clone();
        self.search = Some((query, rx));
        std::thread::spawn(move || {
            let result = veloce::providers::external::search_music(&request, fixture)
                .map(|r| r.songs).map_err(|e| format!("Music search unavailable: {e:?}"));
            let _ = tx.send(result);
        });
    }

    fn apply_search(&mut self, tracks: Vec<Song>) {
        self.results.clear();
        for song in tracks.into_iter().take(veloce::providers::catalog::MAX_SONGS) {
            let Ok(id) = crate::youtube_input::video_id(&song.id) else { continue };
            let item = Item {
                entry: Entry::External(id), title: song.title, subtitle: song.artist,
                artwork: song.artwork, duration_ms: song.duration_ms,
            };
            let record = Record { item, album: song.album.unwrap_or_default() };
            self.known.retain(|r| r.item.entry != record.item.entry);
            self.known.push_front(record.clone());
            self.results.push(record);
        }
        self.known.truncate(MAX_KNOWN);
        self.search_status = format!("{} songs found", self.results.len());
    }

    fn register(&mut self, item: &Item) -> i32 {
        if let Some(i) = self.registry.iter().position(|r| r.entry == item.entry) { return i as i32; }
        self.registry.push(item.clone());
        self.registry.len() as i32 - 1
    }

    fn row(&mut self, item: &Item, edge: u32) -> Track {
        let id = self.register(item);
        let cover = if self.fixture { None } else { self.artwork.get(cover_key(item), edge) };
        let album = self.known.iter().find(|r| r.item.entry == item.entry).map_or("", |r| r.album.as_str());
        Track {
            id, title: item.title.as_str().into(), artist: item.subtitle.as_str().into(),
            album: album.into(), duration: item.duration_ms.map_or_else(|| "—".into(), clock),
            seconds: (item.duration_ms.unwrap_or(0) / 1000).min(i32::MAX as u64) as i32,
            art: -1, queued: self.list.upcoming.iter().any(|i| i.entry == item.entry),
            has_cover: cover.is_some(), cover: cover.unwrap_or_default(),
        }
    }

    fn rows(&mut self, items: Vec<Item>, edge: u32) -> ModelRc<Track> {
        ModelRc::new(VecModel::from(items.iter().map(|i| self.row(i, edge)).collect::<Vec<_>>()))
    }

    fn albums(&self) -> Vec<Group> {
        // These are explicitly discovered album tracks, not a full remote discography.
        let mut groups: Vec<Group> = Vec::new();
        for r in &self.known {
            if r.album.is_empty() { continue; }
            if let Some(g) = groups.iter_mut().find(|g| g.name == r.album && g.subtitle == r.item.subtitle) {
                if g.items.len() < crate::playlist::LIMIT { g.items.push(r.item.clone()); }
            } else if groups.len() < 24 {
                groups.push(Group { name: r.album.clone(), subtitle: r.item.subtitle.clone(), items: vec![r.item.clone()], saved: None });
            }
        }
        groups
    }

    fn render(&mut self, ui: &Studio) {
        self.artwork.begin();
        self.registry.clear();
        let page = ui.get_page();
        let current_item = self.list.current.clone();
        let current = current_item.as_ref().map_or_else(
            || Track { id: -1, art: -1, title: "Nothing playing".into(), artist: "Choose a song".into(), duration: "0:00".into(), ..Default::default() },
            |item| self.row(item, 256),
        );
        ui.set_current(current);
        let recent = current_item.clone().or_else(|| self.list.history.front().cloned())
            .or_else(|| self.results.first().map(|r| r.item.clone()));
        let hero = recent.as_ref().map_or_else(
            || Track { id: -1, art: -1, title: "Find your next favourite".into(), artist: "Search the music catalog".into(), ..Default::default() },
            |item| self.row(item, 160),
        );
        ui.set_hero(hero);
        let drawer: Vec<_> = if ui.get_history_tab() { self.list.history.iter().cloned().collect() }
            else { self.list.upcoming.iter().cloned().collect() };
        ui.set_drawer_songs(self.rows(drawer, 96));
        let picks: Vec<_> = self.list.history.iter().take(4).cloned().collect();
        ui.set_picks(self.rows(picks, 160));
        let items = match page {
            1 => self.results.iter().map(|r| r.item.clone()).collect(),
            2 | 8 => self.list.upcoming.iter().cloned().collect(),
            3 => self.list.history.iter().cloned().collect(),
            4 => self.likes.clone(),
            5 | 6 => Vec::new(),
            7 => self.detail.as_ref().map_or_else(Vec::new, |g| g.items.clone()),
            _ => self.list.history.iter().cloned().collect(),
        };
        ui.set_songs(self.rows(items, 96));
        self.groups = match page {
            5 => self.albums(),
            6 => self.playlists.iter().enumerate().map(|(i, p)| Group {
                name: p.name.clone(), subtitle: format!("{} songs", p.items.len()), items: p.items.clone(), saved: Some(i),
            }).collect(),
            _ => Vec::new(),
        };
        let groups = self.groups.clone();
        let collections: Vec<_> = groups.iter().enumerate().map(|(i, g)| {
            let cover = if self.fixture { None } else {
                self.artwork.get(g.items.first().and_then(cover_key), 160)
            };
            Collection {
                id: i as i32, title: g.name.as_str().into(), subtitle: g.subtitle.as_str().into(),
                art: -1, has_cover: cover.is_some(), cover: cover.unwrap_or_default(),
            }
        }).collect();
        ui.set_collections(ModelRc::new(VecModel::from(collections)));
        let (heading, desc, title) = match page {
            1 => ("Search", self.search_status.as_str(), "Songs"),
            2 => ("Your queue", "Upcoming tracks only.", "Up next"),
            3 => ("History", "Recently played songs.", "Recently played"),
            4 => ("Liked songs", "Saved music.", "Songs"),
            5 => ("Albums", "Albums from discovered tracks; full remote albums are not loaded.", ""),
            6 => ("Playlists", "Create and manage your local playlists.", ""),
            7 => (self.detail.as_ref().map_or("Collection", |g| g.name.as_str()),
                if self.detail.as_ref().is_some_and(|g| g.saved.is_some()) { "Your saved playlist." } else { "Discovered album tracks — not necessarily the full album." }, "Tracks"),
            8 => ("Open audio", "Play a local file or authorized stream.", "Queue"),
            _ => ("Discover", "A little music goes a long way.", "Recently played"),
        };
        ui.set_heading(heading.into());
        ui.set_description(desc.into());
        ui.set_list_title(title.into());
        ui.set_playlist_detail(self.detail.as_ref().is_some_and(|g| g.saved.is_some()));
        ui.set_liked(current_item.as_ref().is_some_and(|q| self.likes.iter().any(|i| i.entry == q.entry)));
        ui.set_shuffle(self.list.shuffle);
        ui.set_repeat_mode(repeat_mode(self.list.repeat));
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
            Some(PlaybackPhase::Failed(reason)) => reason,
            None if self.playback.is_some() => "Opening audio",
            None => "Ready",
        };
        ui.set_status(status.into());
        ui.set_playing(self.playback.is_some() && !matches!(phase, Some(PlaybackPhase::Paused | PlaybackPhase::Failed(_) | PlaybackPhase::Finished)));
        let total = self.duration().unwrap_or(0);
        let ms = self.snapshot.as_ref().filter(|s| s.list.current.as_ref().map(|i| &i.entry) == self.list.current.as_ref().map(|i| &i.entry) && self.list.current.is_some()).map_or(0, |s| s.decoded_ms);
        let mut current = ui.get_current();
        let duration = if total > 0 { clock(total) } else { "—".into() };
        if current.duration != duration {
            current.duration = duration;
            ui.set_current(current);
        }
        if self.seek_pending.is_some_and(|(target, when)| ms.abs_diff(target) < 750 || when.elapsed() > Duration::from_secs(2)) {
            self.seek_pending = None;
        }
        if !ui.get_seeking() && self.seek_pending.is_none() {
            ui.set_elapsed(clock(ms));
            ui.set_position(if total > 0 { (ms as f64 / total as f64).clamp(0.0, 1.0) as f32 } else { 0.0 });
        }
    }

    fn poll(&mut self, ui: &Studio) {
        let mut dirty = false;
        if let Some(playback) = &self.playback {
            let snapshot = playback.snapshot();
            dirty |= !same_list(&self.list, &snapshot.list);
            if self.list.current.as_ref().map(|i| &i.entry) != snapshot.list.current.as_ref().map(|i| &i.entry) {
                self.seek_pending = None;
            }
            self.list = snapshot.list.clone();
            let terminal = matches!(snapshot.phase, PlaybackPhase::Finished | PlaybackPhase::Failed(_));
            self.snapshot = Some(snapshot);
            if terminal { self.playback.take(); dirty = true; }
        }
        let result = self.search.as_ref().and_then(|(query, rx)| match rx.try_recv() {
            Ok(result) => Some((query.clone(), result)),
            Err(mpsc::TryRecvError::Disconnected) => Some((query.clone(), Err("Search worker stopped".into()))),
            Err(mpsc::TryRecvError::Empty) => None,
        });
        if let Some((query, result)) = result {
            self.search = None;
            if self.wanted_query.as_ref() == Some(&query) {
                self.wanted_query = None;
                match result { Ok(tracks) => self.apply_search(tracks), Err(e) => self.search_status = e }
                dirty = true;
            }
            self.launch_search();
        }
        if !self.fixture { dirty |= self.artwork.poll(); }
        if dirty { self.render(ui); } else { self.transport(ui); }
        if self.notice_until.is_some_and(|t| Instant::now() >= t) {
            self.notice_until = None;
            ui.set_notice("".into());
        }
    }

    fn item(&self, id: i32) -> Option<Item> {
        usize::try_from(id).ok().and_then(|i| self.registry.get(i)).cloned()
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
    action!(on_navigate, |s,w,page| {
        w.set_page(page); w.invoke_scroll_to_top(); s.detail = None;
    });
    action!(on_search, |s,w,query| { s.search(&w, query.to_string()); });
    action!(on_select_track, |s,w,id| { if let Some(item) = s.item(id) { s.play_item(item); } });
    action!(on_queue_track, |s,w,id| {
        if let Some(item) = s.item(id) {
            let mut added = false;
            s.edit(false, |list| { added = list.add(item); added });
            s.notice(&w, if added { "Added to queue" } else { "Already queued, playing or queue full" });
        }
    });
    action!(on_remove_track, |s,w,id| {
        if let Some(item) = s.item(id) { s.edit(false, |list| list.remove(&item.entry)); }
    });
    action!(on_toggle_play, |s,w| { s.toggle_play(); });
    action!(on_next_track, |s,w| { s.command(PlaybackCommand::Next); s.seek_pending = None; });
    action!(on_previous_track, |s,w| { s.command(PlaybackCommand::Previous); s.seek_pending = None; });
    action!(on_toggle_shuffle, |s,w| { s.edit(false, |l| { l.shuffle = !l.shuffle; true }); });
    action!(on_cycle_repeat, |s,w| {
        if s.edit(false, |l| { l.repeat = l.repeat.cycle(); true }) {
            let label = s.list.repeat.label();
            s.notice(&w, label);
        } else {
            s.notice(&w, "Playback is finishing; try again");
        }
    });
    action!(on_set_history, |s,w,value| { w.set_history_tab(value); });
    action!(on_toggle_like, |s,w| {
        if let Some(item) = s.list.current.clone() {
            if s.likes.iter().any(|i| i.entry == item.entry) { s.likes.retain(|i| i.entry != item.entry); }
            else if s.likes.len() < MAX_LIKES { s.likes.push(item); }
            s.save(&w);
        }
    });
    action!(on_select_collection, |s,w,id| {
        if let Some(g) = usize::try_from(id).ok().and_then(|i| s.groups.get(i)).cloned() {
            s.detail = Some(g); w.set_page(7); w.invoke_scroll_to_top();
        }
    });
    action!(on_create_playlist, |s,w| {
        if w.get_page() != 6 { w.set_page(6); w.invoke_scroll_to_top(); }
        else {
            let name: String = w.get_playlist_name().trim().chars().take(64).collect();
            if name.is_empty() { s.notice(&w, "Enter a playlist name"); }
            else if s.playlists.len() >= MAX_PLAYLISTS { s.notice(&w, "Playlist limit reached"); }
            else if s.playlists.iter().any(|p| p.name == name) { s.notice(&w, "Playlist already exists"); }
            else { s.playlists.push(SavedList { name, items: Vec::new() }); w.set_playlist_name("".into()); s.save(&w); }
        }
    });
    action!(on_save_to_playlist, |s,w| {
        if let Some(index) = s.detail.as_ref().and_then(|g| g.saved) && let Some(item) = s.list.current.clone() {
            let p = &mut s.playlists[index];
            if p.items.len() < crate::playlist::LIMIT && !p.items.iter().any(|i| i.entry == item.entry) {
                p.items.push(item);
                if let Some(detail) = &mut s.detail { detail.items = p.items.clone(); }
                s.save(&w);
                s.notice(&w, "Saved to playlist");
            } else { s.notice(&w, "Already saved or playlist full"); }
        }
    });
    action!(on_play_collection, |s,w| {
        if let Some(g) = s.detail.clone() && let Some(first) = g.items.first().cloned() {
            s.edit(true, |list| {
                list.upcoming.clear();
                let switched = list.play_now(first);
                for item in g.items.into_iter().skip(1) { list.add(item); }
                switched
            });
            s.start();
        }
    });
    action!(on_open_source, |s,w,value,play| {
        let source: String = value.trim().chars().take(8192).collect();
        if !source.is_empty() {
            match Entry::parse(source.into()) {
                Ok(entry) => {
                    if play { s.play_item(entry.into()); }
                    else { s.edit(false, |l| l.add(entry.into())); }
                    w.set_source_path("".into());
                }
                Err(_) => s.notice(&w, "Invalid audio source"),
            }
        }
    });
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_seek(move |fraction| {
            if let Some(w) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if let Some(total) = s.duration() && let Some(playback) = &s.playback {
                    let target = (fraction.clamp(0.0, 1.0) as f64 * total as f64) as u64;
                    playback.command(PlaybackCommand::Seek(target));
                    s.seek_pending = Some((target, Instant::now()));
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
            if let Some(playback) = &s.playback { playback.set_volume(s.volume); }
        });
    }
}

fn setup(entries: Vec<Entry>, fixture: bool) -> crate::Result<(Studio, Rc<RefCell<State>>)> {
    let ui = Studio::new()?;
    ui.set_live(true);
    ui.set_playing(false);
    ui.set_position(0.0);
    ui.set_volume(0.8);
    let state = Rc::new(RefCell::new(State::new(entries, fixture)));
    state.borrow_mut().render(&ui);
    bind(&ui, &state);
    Ok((ui, state))
}

pub fn run(entries: Vec<Entry>) -> crate::Result<()> {
    let (ui, state) = setup(entries, false)?;
    let weak = ui.as_weak();
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(125), move || {
        if let Some(ui) = weak.upgrade() { state.borrow_mut().poll(&ui); }
    });
    ui.run()?;
    Ok(())
}

pub fn smoke(path: OsString) -> crate::Result<()> {
    use slint::Model;
    let (ui, state) = setup(Vec::new(), true)?;
    ui.invoke_search("fixture".into());
    let started = Instant::now();
    while ui.get_songs().row_count() == 0 {
        state.borrow_mut().poll(&ui);
        if started.elapsed() > Duration::from_secs(10) { return Err("catalog fixture timed out".into()); }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(ui.get_songs().row_count(), 1);
    let track = ui.get_songs().row_data(0).unwrap();
    assert_eq!(track.title.as_str(), "Fixture song");
    ui.invoke_queue_track(track.id);
    ui.invoke_navigate(2);
    let id = ui.get_songs().row_data(0).unwrap().id;
    ui.invoke_queue_track(id);
    assert_eq!(ui.get_songs().row_count(), 1);
    ui.invoke_remove_track(id);
    assert_eq!(ui.get_songs().row_count(), 0);
    ui.invoke_navigate(5);
    assert_eq!(ui.get_collections().row_count(), 1);
    ui.invoke_navigate(6);
    ui.set_playlist_name("Fixture playlist".into());
    ui.invoke_create_playlist();
    assert_eq!(ui.get_collections().row_count(), 1);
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
                    assert!(s.list.history.iter().any(|i| matches!(&i.entry, Entry::File(_))));
                    break;
                }
                Some(PlaybackPhase::Failed(reason)) => return Err(format!("native audio: {reason}").into()),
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
        if started.elapsed() > Duration::from_secs(15) { return Err("repeat/local audio fixture timed out".into()); }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("studio_repeat_all_one_off=PASS");
    println!("studio_real_catalog_queue_audio=PASS");
    println!("studio_memory={}", crate::windows::snapshot()?);
    Ok(())
}
