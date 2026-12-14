use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{cell::RefCell, rc::Rc, time::Duration};

slint::include_modules!();

fn clock(seconds: i32) -> SharedString {
    format!("{}:{:02}", seconds / 60, seconds % 60).into()
}

fn fixtures() -> Vec<Track> {
    [
        ("After Hours", "The Weeknd", "After Hours", 352),
        ("Nights", "Frank Ocean", "Blonde", 307),
        ("Pink + White", "Frank Ocean", "Blonde", 184),
        ("Midnight City", "M83", "Hurry Up, We're Dreaming", 244),
        ("Instant Crush", "Daft Punk", "Random Access Memories", 337),
        ("505", "Arctic Monkeys", "Favourite Worst Nightmare", 253),
        ("Space Song", "Beach House", "Depression Cherry", 320),
        ("The Less I Know the Better", "Tame Impala", "Currents", 216),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (title, artist, album, seconds))| Track {
        id: i as i32,
        title: title.into(),
        artist: artist.into(),
        album: album.into(),
        duration: clock(seconds),
        seconds,
        art: i as i32,
        queued: false,
        ..Default::default()
    })
    .collect()
}

struct State {
    tracks: Vec<Track>,
    current: i32,
    queue: Vec<i32>,
    history: Vec<i32>,
    likes: Vec<i32>,
    playlists: Vec<(String, Vec<i32>)>,
    detail: Option<(String, Vec<i32>)>,
}

impl State {
    fn select(&mut self, id: i32) {
        if id < 0 || id as usize >= self.tracks.len() {
            return;
        }
        if self.current != id {
            self.history.retain(|x| *x != self.current);
            self.history.insert(0, self.current);
        }
        self.current = id;
        self.queue.retain(|x| *x != id);
    }
    fn queue(&mut self, id: i32) {
        if id != self.current && !self.queue.contains(&id) && self.queue.len() < 32 {
            self.queue.push(id);
        }
    }
    fn row(&self, id: i32) -> Track {
        let mut row = self.tracks[id as usize].clone();
        row.queued = self.queue.contains(&id);
        row.liked = self.likes.contains(&id);
        row
    }
    fn rows(&self, ids: impl IntoIterator<Item = i32>) -> ModelRc<Track> {
        ModelRc::new(VecModel::from(
            ids.into_iter().map(|id| self.row(id)).collect::<Vec<_>>(),
        ))
    }
    fn albums(&self) -> Vec<Collection> {
        let mut albums: Vec<Collection> = Vec::new();
        for t in &self.tracks {
            if !albums.iter().any(|a| a.title == t.album) {
                albums.push(Collection {
                    id: t.id,
                    title: t.album.clone(),
                    subtitle: t.artist.clone(),
                    art: t.art,
                    ..Default::default()
                });
            }
        }
        albums
    }
    fn refresh(&self, ui: &Studio) {
        let all = || self.tracks.iter().map(|t| t.id).collect::<Vec<_>>();
        let page = ui.get_page();
        let query = ui.get_query().to_lowercase();
        let ids = match page {
            1 => self
                .tracks
                .iter()
                .filter(|t| {
                    format!("{} {} {}", t.title, t.artist, t.album)
                        .to_lowercase()
                        .contains(&query)
                })
                .map(|t| t.id)
                .collect(),
            2 => self.queue.clone(),
            3 => self.history.clone(),
            4 => self.likes.clone(),
            5 | 6 => vec![],
            7 => self
                .detail
                .as_ref()
                .map(|(_, ids)| ids.clone())
                .unwrap_or_default(),
            _ => all(),
        };
        let (heading, desc, list) = match page {
            1 => ("Search", "Music-only results.", "Songs"),
            2 => (
                "Your queue",
                "Only upcoming songs, no duplicates.",
                "Up next",
            ),
            3 => ("History", "Your recently played music.", "Recently played"),
            4 => (
                "Liked songs",
                "Your favourite tracks, all in one place.",
                "Songs",
            ),
            5 => ("Albums", "Explore albums in the preview library.", ""),
            6 => ("Playlists", "Your music, your collections.", ""),
            7 => (
                self.detail
                    .as_ref()
                    .map_or("Collection", |(title, _)| title.as_str()),
                "Collection detail · fixture tracks",
                "Tracks",
            ),
            _ => ("Discover", "A little music goes a long way.", "For you"),
        };
        ui.set_heading(heading.into());
        ui.set_description(desc.into());
        ui.set_list_title(list.into());
        ui.set_songs(self.rows(ids));
        ui.set_top_result(Track {
            id: -1,
            ..Default::default()
        });
        ui.set_picks(self.rows([0, 1, 2, 3]));
        ui.set_drawer_songs(self.rows(if ui.get_history_tab() {
            self.history.clone()
        } else {
            self.queue.clone()
        }));
        ui.set_current(self.row(self.current));
        ui.set_hero(self.row(self.current));
        ui.set_next_song(self.queue.first().map_or_else(
            || Track {
                id: -1,
                art: -1,
                ..Default::default()
            },
            |id| self.row(*id),
        ));
        ui.set_queue_count(self.queue.len() as i32);
        ui.set_like_count(self.likes.len() as i32);
        ui.set_detail_count(self.detail.as_ref().map_or(0, |(_, ids)| ids.len()) as i32);
        ui.set_detail_art(
            self.detail
                .as_ref()
                .and_then(|(_, ids)| ids.first())
                .map_or_else(
                    || Track {
                        id: -1,
                        art: -1,
                        ..Default::default()
                    },
                    |id| self.row(*id),
                ),
        );
        ui.set_detail_minutes(self.detail.as_ref().map_or(0, |(_, ids)| {
            ids.iter()
                .map(|id| self.tracks[*id as usize].seconds)
                .sum::<i32>()
                / 60
        }));
        let shortcuts: Vec<_> = self
            .playlists
            .iter()
            .enumerate()
            .take(5)
            .map(|(i, (name, ids))| Collection {
                id: i as i32,
                title: name.as_str().into(),
                subtitle: format!("{} tracks", ids.len()).into(),
                art: ids.first().copied().unwrap_or(0),
                ..Default::default()
            })
            .collect();
        ui.set_shortcuts(ModelRc::new(VecModel::from(shortcuts.clone())));
        ui.set_shelf(ModelRc::new(VecModel::from(shortcuts)));
        ui.set_liked(self.likes.contains(&self.current));
        let collections = if page == 5 {
            self.albums()
        } else if page == 6 {
            self.playlists
                .iter()
                .enumerate()
                .map(|(i, (name, ids))| Collection {
                    id: i as i32,
                    title: name.as_str().into(),
                    subtitle: format!("{} songs", ids.len()).into(),
                    art: ids.first().copied().unwrap_or(0),
                    ..Default::default()
                })
                .collect()
        } else {
            Vec::new()
        };
        ui.set_collections(ModelRc::new(VecModel::from(collections)));
    }
}

fn reset_position(ui: &Studio) {
    ui.set_position(0.0);
    ui.set_elapsed("0:00".into());
    ui.set_playing(true);
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ui = Studio::new()?;
    let state = Rc::new(RefCell::new(State {
        tracks: fixtures(),
        current: 0,
        queue: vec![1, 2, 3],
        history: vec![],
        likes: vec![],
        playlists: vec![
            ("Late night".into(), vec![0, 1, 3, 6]),
            ("On repeat".into(), vec![2, 4, 5, 7]),
        ],
        detail: None,
    }));
    state.borrow().refresh(&ui);
    // All actions edit a tiny in-memory fixture model. No playback/network.
    macro_rules! bind {
        ($method:ident, |$s:ident, $w:ident $(, $arg:ident)*| $body:block) => {{
            let weak = ui.as_weak();
            let state = state.clone();
            ui.$method(move |$($arg),*| {
                if let Some($w) = weak.upgrade() {
                    let mut borrowed = state.borrow_mut();
                    let $s: &mut State = &mut *borrowed;
                    $body
                    $s.refresh(&$w);
                }
            });
        }};
    }
    ui.on_toggle_play({
        let weak = ui.as_weak();
        move || {
            if let Some(w) = weak.upgrade() {
                w.set_playing(!w.get_playing());
            }
        }
    });
    ui.on_toggle_shuffle({
        let weak = ui.as_weak();
        move || {
            if let Some(w) = weak.upgrade() {
                w.set_shuffle(!w.get_shuffle());
            }
        }
    });
    ui.on_cycle_repeat({
        let weak = ui.as_weak();
        move || {
            if let Some(w) = weak.upgrade() {
                w.set_repeat_mode((w.get_repeat_mode() + 1) % 3);
            }
        }
    });
    bind!(on_navigate, |s, w, p| {
        w.set_page(p);
        w.invoke_scroll_to_top();
        s.detail = None;
    });
    bind!(on_back, |s, w| {
        w.set_page(0);
        s.detail = None;
        w.invoke_scroll_to_top();
    });
    bind!(on_forward, |s, w| {
        w.set_page(1);
        s.detail = None;
        w.invoke_scroll_to_top();
    });
    bind!(on_open_shortcut, |s, w, id| {
        if let Some((name, ids)) = s.playlists.get(id as usize) {
            s.detail = Some((name.clone(), ids.clone()));
            w.set_page(7);
            w.invoke_scroll_to_top();
        }
    });
    bind!(on_open_shelf, |s, w, id| {
        if let Some((name, ids)) = s.playlists.get(id as usize) {
            s.detail = Some((name.clone(), ids.clone()));
            w.set_page(7);
            w.invoke_scroll_to_top();
        }
    });
    bind!(on_like_track, |s, w, id| {
        if s.likes.contains(&id) {
            s.likes.retain(|x| *x != id);
        } else if id >= 0 {
            s.likes.push(id);
        }
    });
    bind!(on_play_next, |s, w, id| {
        if id != s.current {
            s.queue.retain(|x| *x != id);
            s.queue.insert(0, id);
        }
    });
    bind!(on_clear_queue, |s, w| {
        s.queue.clear();
    });
    bind!(on_select_queued, |s, w, id| {
        s.select(id);
        reset_position(&w);
    });
    bind!(on_toggle_autoplay, |s, w| {
        w.set_autoplay(!w.get_autoplay());
    });
    bind!(on_cycle_sort, |s, w| {
        w.set_sort_mode((w.get_sort_mode() + 1) % 4);
    });
    bind!(on_filter_library, |s, w, value| {
        w.set_library_filter(value);
    });
    bind!(on_reorder_track, |s, w, id, step| {
        if let Some(i) = s.queue.iter().position(|x| *x == id) {
            let j = (i as i64 + i64::from(step)).clamp(0, s.queue.len() as i64 - 1) as usize;
            let item = s.queue.remove(i);
            s.queue.insert(j, item);
            if std::env::args().any(|x| x == "--drag-probe") {
                println!("preview_drag_order={:?}", s.queue);
            }
        }
    });
    bind!(on_move_queue, |s, w, id, step| {
        if let Some(i) = s.queue.iter().position(|x| *x == id)
            && let Some(j) = i.checked_add_signed(step.signum() as isize)
            && j < s.queue.len()
        {
            s.queue.swap(i, j);
        }
    });
    bind!(on_search, |s, w, q| {
        w.set_query(q);
        w.set_page(1);
        w.invoke_scroll_to_top();
        s.detail = None;
    });
    bind!(on_select_track, |s, w, id| {
        s.select(id);
        reset_position(&w);
    });
    bind!(on_queue_track, |s, w, id| {
        s.queue(id);
    });
    bind!(on_remove_track, |s, w, id| {
        s.queue.retain(|x| *x != id);
    });
    bind!(on_set_history, |s, w, value| {
        w.set_history_tab(value);
    });
    bind!(on_toggle_like, |s, w| {
        let id = s.current;
        if s.likes.contains(&id) {
            s.likes.retain(|x| *x != id);
        } else {
            s.likes.push(id);
        }
    });
    bind!(on_next_track, |s, w| {
        if w.get_repeat_mode() == 2 {
            reset_position(&w);
        } else if let Some(id) = if w.get_shuffle() {
            s.queue.last()
        } else {
            s.queue.first()
        }
        .copied()
        {
            s.select(id);
            reset_position(&w);
        } else {
            w.set_playing(false);
        }
    });
    bind!(on_previous_track, |s, w| {
        if w.get_position() * s.tracks[s.current as usize].seconds as f32 > 3.0 {
            reset_position(&w);
        } else if let Some(id) = s.history.first().copied() {
            s.history.remove(0);
            s.select(id);
            reset_position(&w);
        }
    });
    bind!(on_seek_relative, |s, w, seconds| {
        let total = s.tracks[s.current as usize].seconds as f32;
        if total > 0.0 {
            let next = (w.get_position() + seconds as f32 / total).clamp(0.0, 1.0);
            w.set_position(next);
            w.set_elapsed(clock((next * total).round() as i32));
        }
    });
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_seek(move |value| {
            if let Some(w) = weak.upgrade() {
                let s = state.borrow();
                let seconds = (value * s.tracks[s.current as usize].seconds as f32).round() as i32;
                w.set_elapsed(clock(seconds));
            }
        });
    }
    bind!(on_select_collection, |s, w, id| {
        if w.get_page() == 5 {
            if let Some(track) = s.tracks.get(id as usize) {
                let title = track.album.to_string();
                let ids = s
                    .tracks
                    .iter()
                    .filter(|t| t.album == track.album)
                    .map(|t| t.id)
                    .collect();
                s.detail = Some((title, ids));
                w.set_page(7);
                w.invoke_scroll_to_top();
            }
        } else if let Some((name, ids)) = s.playlists.get(id as usize) {
            s.detail = Some((name.clone(), ids.clone()));
            w.set_page(7);
            w.invoke_scroll_to_top();
        }
    });
    bind!(on_create_playlist, |s, w| {
        let n = s.playlists.len() + 1;
        let current = s.current;
        if n <= 20 {
            s.playlists
                .push((format!("New playlist {n}"), vec![current]));
        }
        w.set_page(6);
        w.invoke_scroll_to_top();
    });
    bind!(on_play_collection, |s, w| {
        if let Some((_, ids)) = s.detail.clone()
            && let Some(first) = ids.first().copied()
        {
            s.queue.clear();
            s.select(first);
            for id in ids.into_iter().skip(1) {
                s.queue(id);
            }
            reset_position(&w);
        }
    });
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).is_some_and(|x| x == "--self-test") {
        use slint::Model;
        ui.invoke_navigate(5);
        assert!(ui.get_collections().row_count() > 0);
        ui.invoke_select_collection(1);
        assert_eq!(ui.get_page(), 7);
        assert_eq!(ui.get_songs().row_count(), 2);
        ui.invoke_play_collection();
        assert_eq!(ui.get_current().id, 1);
        assert_eq!(ui.get_drawer_songs().row_count(), 1);
        ui.invoke_navigate(1);
        ui.invoke_search("midnight".into());
        assert_eq!(ui.get_songs().row_count(), 1);
        ui.invoke_queue_track(3);
        ui.invoke_queue_track(3);
        assert_eq!(ui.get_drawer_songs().row_count(), 2);
        ui.invoke_remove_track(3);
        assert_eq!(ui.get_drawer_songs().row_count(), 1);
        ui.invoke_toggle_like();
        ui.invoke_navigate(4);
        assert_eq!(ui.get_songs().row_count(), 1);
        ui.invoke_seek(0.5);
        assert_eq!(ui.get_elapsed(), clock(154));
        ui.invoke_create_playlist();
        assert_eq!(ui.get_page(), 6);
        assert_eq!(ui.get_collections().row_count(), 3);
        println!("studio_actions=PASS");
        return Ok(());
    }
    if args.get(1).is_some_and(|x| x == "--drag-probe") {
        ui.set_live(true);
        ui.set_drawer(false);
        ui.set_playing(false);
        ui.invoke_navigate(2);
        ui.window().set_size(slint::LogicalSize::new(820.0, 600.0));
        ui.run()?;
        return Ok(());
    }
    if args.get(1).is_some_and(|x| x == "--restore-probe") {
        ui.set_drawer(false);
        ui.set_playing(false);
        ui.window().set_size(slint::LogicalSize::new(820.0, 600.0));
        ui.run()?;
        return Ok(());
    }
    if args.get(1).is_some_and(|x| x == "--snapshot") {
        let page = args.get(3).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
        let width = args
            .get(4)
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(1240.0);
        let height = args
            .get(5)
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(780.0);
        ui.set_page(page);
        state.borrow().refresh(&ui);
        if args.get(6).is_some_and(|arg| arg == "liked-live") {
            ui.set_live(true);
            ui.set_liked(true);
            let mut track = ui.get_current();
            track.liked = true;
            ui.set_current(track);
        }
        if args.get(6).is_some_and(|arg| arg == "detail-live") {
            ui.set_live(true);
            ui.invoke_navigate(6);
            ui.invoke_select_collection(0);
            ui.set_playlist_detail(true);
            ui.set_detail_kind("PERSONAL MIX".into());
            ui.set_detail_name(ui.get_heading());
        }
        if args.get(6).is_some_and(|arg| arg == "empty-live") {
            ui.set_live(true);
            ui.set_picks(ModelRc::new(VecModel::<Track>::default()));
            ui.set_songs(ModelRc::new(VecModel::<Track>::default()));
            ui.set_collections(ModelRc::new(VecModel::<Collection>::default()));
            ui.set_shelf(ModelRc::new(VecModel::<Collection>::default()));
            ui.set_shortcuts(ModelRc::new(VecModel::<Collection>::default()));
        }
        if args.get(6).is_some_and(|arg| arg == "zoom-live") {
            ui.set_live(true);
            ui.set_ui_zoom(120);
        }
        if width < 1120.0 {
            ui.set_drawer(false);
        }
        ui.window().set_size(slint::LogicalSize::new(width, height));
        let path = args.get(2).cloned().unwrap_or_else(|| "studio.ppm".into());
        let weak = ui.as_weak();
        let result = Rc::new(RefCell::new(None));
        let captured = result.clone();
        slint::Timer::single_shot(Duration::from_millis(500), move || {
            let value = (|| -> Result<(), Box<dyn std::error::Error>> {
                let ui = weak.upgrade().ok_or("preview window closed")?;
                let pixels = ui.window().take_snapshot()?;
                use std::io::Write;
                let mut file = std::fs::File::create(path)?;
                write!(file, "P6\n{} {}\n255\n", pixels.width(), pixels.height())?;
                for p in pixels.as_slice() {
                    file.write_all(&[p.r, p.g, p.b])?;
                }
                Ok(())
            })();
            *captured.borrow_mut() = Some(value.map_err(|e| e.to_string()));
            let _ = slint::quit_event_loop();
        });
        ui.run()?;
        match result.borrow_mut().take() {
            Some(Ok(())) => Ok(()),
            Some(Err(e)) => Err(e.into()),
            None => Err("snapshot callback not reached".into()),
        }
    } else {
        let timer = slint::Timer::default();
        let weak = ui.as_weak();
        let state = state.clone();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_secs(1),
            move || {
                if let Some(w) = weak.upgrade()
                    && w.get_playing()
                {
                    let total = {
                        let s = state.borrow();
                        s.tracks[s.current as usize].seconds
                    };
                    let seconds = ((w.get_position() * total as f32).round() as i32 + 1).min(total);
                    w.set_position(seconds as f32 / total as f32);
                    w.set_elapsed(clock(seconds));
                    if seconds == total {
                        w.invoke_next_track();
                    }
                }
            },
        );
        ui.run()?;
        Ok(())
    }
}
