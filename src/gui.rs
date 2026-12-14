//! Native, same-process desktop shell. The UI never resolves or decodes media.
use crate::media::Entry;
use crate::playlist::{Item as Queued, Playlist, Repeat};
use crate::session::{GuiPlayback, PlaybackCommand, PlaybackPhase, PlaybackSnapshot};
use eframe::egui::{self, Align, Color32, Frame, Layout, RichText, Ui, vec2};
#[path = "gui_art.rs"]
mod art;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use veloce::providers::{MusicProvider, ProviderError, catalog::Song};

// Studio design reference: logical pixels, no runtime HTML renderer.
const BACK: Color32 = Color32::from_rgb(16, 17, 20);
const PANEL: Color32 = Color32::from_rgb(20, 22, 27);
const CARD: Color32 = Color32::from_rgb(27, 29, 36);
const HOVER: Color32 = Color32::from_rgb(41, 45, 56);
const LINE: Color32 = Color32::from_rgb(41, 43, 51);
const ACCENT: Color32 = Color32::from_rgb(197, 184, 255);
const ON_ACCENT: Color32 = Color32::from_rgb(40, 33, 63);
const MUTED: Color32 = Color32::from_rgb(185, 187, 199);
const TEXT: Color32 = Color32::from_rgb(243, 241, 248);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Discover,
    Search,
    Queue,
    History,
    Liked,
    Sources,
}

#[derive(Clone, Copy)]
enum Glyph {
    Play,
    Pause,
    Previous,
    Next,
    Stop,
    Repeat,
    Shuffle,
    Plus,
    Close,
    Search,
    Panel,
    Heart,
    Home,
    Queue,
    History,
    Folder,
}

fn icon_button(
    ui: &mut Ui,
    glyph: Glyph,
    label: &str,
    enabled: bool,
    accent: bool,
    size: f32,
) -> bool {
    let response = ui.add_enabled(
        enabled,
        egui::Button::new("")
            .min_size(vec2(size, size))
            .corner_radius((size / 2.0) as u8)
            .fill(if accent { ACCENT } else { Color32::TRANSPARENT }),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let center = response.rect.center();
    let color = if !enabled {
        MUTED.gamma_multiply(0.45)
    } else if accent {
        ON_ACCENT
    } else {
        TEXT
    };
    let p = ui.painter();
    let stroke = egui::Stroke::new(1.8, color);
    let point = |x, y| center + vec2(x, y);
    let triangle = |direction: f32, shift: f32| {
        p.add(egui::Shape::convex_polygon(
            vec![
                point(shift - 5.0 * direction, -7.0),
                point(shift + 7.0 * direction, 0.0),
                point(shift - 5.0 * direction, 7.0),
            ],
            color,
            egui::Stroke::NONE,
        ));
    };
    match glyph {
        Glyph::Play => triangle(1.0, 0.0),
        Glyph::Pause => {
            for x in [-4.5, 4.5] {
                p.rect_filled(
                    egui::Rect::from_center_size(point(x, 0.0), vec2(3.5, 14.0)),
                    1,
                    color,
                );
            }
        }
        Glyph::Previous | Glyph::Next => {
            let d = if matches!(glyph, Glyph::Next) {
                1.0
            } else {
                -1.0
            };
            triangle(d, -2.0 * d);
            p.line_segment([point(8.0 * d, -7.0), point(8.0 * d, 7.0)], stroke);
        }
        Glyph::Stop => {
            p.rect_filled(
                egui::Rect::from_center_size(center, vec2(12.0, 12.0)),
                2,
                color,
            );
        }
        Glyph::Repeat => {
            p.line_segment([point(-7.0, -4.0), point(7.0, -4.0)], stroke);
            p.line_segment([point(7.0, -4.0), point(3.0, -8.0)], stroke);
            p.line_segment([point(7.0, -4.0), point(3.0, 0.0)], stroke);
            p.line_segment([point(7.0, 4.0), point(-7.0, 4.0)], stroke);
            p.line_segment([point(-7.0, 4.0), point(-3.0, 0.0)], stroke);
            p.line_segment([point(-7.0, 4.0), point(-3.0, 8.0)], stroke);
        }
        Glyph::Shuffle => {
            p.line_segment([point(-8.0, -6.0), point(7.0, 6.0)], stroke);
            p.line_segment([point(-8.0, 6.0), point(7.0, -6.0)], stroke);
            for y in [-6.0, 6.0] {
                p.line_segment([point(7.0, y), point(2.0, y)], stroke);
                p.line_segment([point(7.0, y), point(7.0, y * 0.2)], stroke);
            }
        }
        Glyph::Plus => {
            p.line_segment([point(-6.0, 0.0), point(6.0, 0.0)], stroke);
            p.line_segment([point(0.0, -6.0), point(0.0, 6.0)], stroke);
        }
        Glyph::Close => {
            p.line_segment([point(-5.0, -5.0), point(5.0, 5.0)], stroke);
            p.line_segment([point(-5.0, 5.0), point(5.0, -5.0)], stroke);
        }
        Glyph::Search => {
            p.circle_stroke(point(-2.0, -2.0), 5.5, stroke);
            p.line_segment([point(2.0, 2.0), point(8.0, 8.0)], stroke);
        }
        Glyph::Panel => {
            p.rect_stroke(
                egui::Rect::from_center_size(center, vec2(17.0, 15.0)),
                2,
                stroke,
                egui::StrokeKind::Inside,
            );
            p.line_segment([point(2.0, -7.0), point(2.0, 7.0)], stroke);
        }
        Glyph::Heart => {
            p.add(egui::Shape::line(
                vec![
                    point(0.0, 8.0),
                    point(-8.0, 0.0),
                    point(-8.0, -5.0),
                    point(-4.0, -8.0),
                    point(0.0, -4.0),
                    point(4.0, -8.0),
                    point(8.0, -5.0),
                    point(8.0, 0.0),
                    point(0.0, 8.0),
                ],
                stroke,
            ));
        }
        Glyph::Home => {
            p.add(egui::Shape::line(
                vec![
                    point(-8.0, 0.0),
                    point(0.0, -8.0),
                    point(8.0, 0.0),
                    point(6.0, 0.0),
                    point(6.0, 8.0),
                    point(-6.0, 8.0),
                    point(-6.0, 0.0),
                    point(-8.0, 0.0),
                ],
                stroke,
            ));
        }
        Glyph::Queue => {
            for y in [-6.0, 0.0, 6.0] {
                p.line_segment([point(-8.0, y), point(8.0, y)], stroke);
            }
        }
        Glyph::History => {
            p.circle_stroke(center, 8.0, stroke);
            p.line_segment([center, point(0.0, -5.0)], stroke);
            p.line_segment([center, point(4.0, 2.0)], stroke);
        }
        Glyph::Folder => {
            p.add(egui::Shape::line(
                vec![
                    point(-8.0, 7.0),
                    point(-8.0, -7.0),
                    point(-2.0, -7.0),
                    point(1.0, -4.0),
                    point(8.0, -4.0),
                    point(8.0, 7.0),
                    point(-8.0, 7.0),
                ],
                stroke,
            ));
        }
    }
    response.on_hover_text(label).clicked()
}

fn heading(ui: &mut Ui, title: &str, detail: &str) {
    ui.label(RichText::new(title).size(30.0).strong().color(TEXT));
    ui.label(RichText::new(detail).size(12.0).color(MUTED));
}

fn clipped(ui: &mut Ui, text: &str, size: f32, color: Color32, strong: bool) {
    let label = RichText::new(text).size(size).color(color);
    ui.add(egui::Label::new(if strong { label.strong() } else { label }).truncate());
}

fn cover_key(item: &Queued) -> Option<String> {
    item.artwork
        .clone()
        .or_else(|| cover_id(&item.entry).map(str::to_owned))
}

fn cover_id(entry: &Entry) -> Option<&str> {
    match entry {
        Entry::External(id) => Some(id),
        _ => None,
    }
}

struct Desktop {
    list: Playlist,
    page: Page,
    artwork: art::ArtworkCache,
    drawer: bool,
    drawer_history: bool,
    liked: Vec<Queued>,
    playback: Option<GuiPlayback>,
    snapshot: Option<PlaybackSnapshot>,
    source: String,
    query: String,
    results: Vec<Song>,
    search: Option<mpsc::Receiver<Result<Vec<Song>, String>>>,
    search_status: String,
    notice: String,
    volume: f32,
    smoke: Option<Instant>,
    smoke_frames: u32,
}

impl Desktop {
    fn new(entries: Vec<Entry>, smoke: bool) -> Self {
        Self {
            list: Playlist::from_entries(entries),
            page: Page::Discover,
            artwork: art::ArtworkCache::default(),
            drawer: true,
            drawer_history: false,
            liked: Vec::new(),
            playback: None,
            snapshot: None,
            source: String::new(),
            query: String::new(),
            results: Vec::new(),
            search: None,
            search_status: String::new(),
            notice: String::new(),
            volume: 0.8,
            smoke: smoke.then(Instant::now),
            smoke_frames: 0,
        }
    }

    fn busy(&self) -> bool {
        self.playback.is_some()
    }

    fn edit_list(&mut self, switch: bool, change: impl FnOnce(&mut Playlist) -> bool) -> bool {
        if let Some(playback) = &self.playback {
            if let Some(list) = playback.edit(switch, change) {
                self.list = list;
                true
            } else {
                self.notice = "Session is stopping; try again after cleanup.".to_owned();
                false
            }
        } else {
            change(&mut self.list);
            true
        }
    }

    fn add(&mut self, item: Queued) {
        let mut added = false;
        if self.edit_list(false, |list| {
            added = list.upcoming.len() < crate::playlist::LIMIT && list.add(item);
            added
        }) {
            self.notice = if added {
                "Added to queue"
            } else {
                "Already playing, queued, or queue full"
            }
            .to_owned();
        }
    }

    fn add_source(&mut self) {
        let value = self.source.trim();
        if value.is_empty() {
            return;
        }
        match Entry::parse(value.into()) {
            Ok(entry) => {
                self.add(entry.into());
                self.source.clear();
            }
            Err(_) => {
                self.notice =
                    "Invalid source. Use a local path, HTTPS URL or yt:video-id.".to_owned()
            }
        }
    }

    fn play(&mut self) {
        if self.busy() {
            return;
        }
        if self.list.current.is_none() {
            self.list.advance(false);
        }
        if self.list.current.is_none() {
            return;
        }
        self.playback = Some(GuiPlayback::start(self.list.clone(), self.volume, false));
        self.snapshot = None;
        self.notice.clear();
    }

    fn command(&mut self, command: PlaybackCommand) {
        if let Some(playback) = &self.playback {
            playback.command(command);
            self.list = (*playback.snapshot().list).clone();
        } else if command == PlaybackCommand::Previous && self.list.previous() {
            self.play();
        }
    }

    fn select(&mut self, entry: Entry) {
        if self.edit_list(true, |list| list.select(&entry)) {
            self.play();
        }
    }

    fn play_result(&mut self, track: Song, immediate: bool) {
        let Ok(id) = crate::youtube_input::video_id(&track.id) else {
            return;
        };
        let item = Queued {
            entry: Entry::External(id),
            title: track.title,
            subtitle: track.artist,
            artwork: track.artwork,
            duration_ms: track.duration_ms,
        };
        if immediate {
            if self.edit_list(true, |list| list.play_now(item)) {
                self.play();
            }
        } else {
            self.add(item);
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(playback) = &self.playback {
            let snapshot = playback.snapshot();
            if snapshot.skipped > 0
                && self
                    .snapshot
                    .as_ref()
                    .is_none_or(|old| snapshot.skipped > old.skipped)
            {
                self.notice = "Unavailable track skipped".to_owned();
            }
            self.list = (*snapshot.list).clone();
            let terminal = matches!(
                snapshot.phase,
                PlaybackPhase::Finished | PlaybackPhase::Failed(_)
            );
            self.snapshot = Some(snapshot);
            if terminal {
                self.playback.take();
            } else {
                ctx.request_repaint_after(Duration::from_millis(125));
            }
        }
        if let Some(rx) = &self.search {
            match rx.try_recv() {
                Ok(Ok(tracks)) => {
                    self.search_status = format!("{} results", tracks.len());
                    self.results = tracks;
                    self.search = None;
                }
                Ok(Err(error)) => {
                    self.search_status = error;
                    self.search = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.search_status = "Search worker stopped".to_owned();
                    self.search = None;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(250))
                }
            }
        }
    }

    fn poll_artwork(&mut self, ctx: &egui::Context) {
        if self.smoke.is_some() {
            return;
        }
        self.artwork.poll(ctx);
    }

    fn start_search(&mut self) {
        if self.search.is_some() || self.query.trim().is_empty() {
            return;
        }
        let query: String = self.query.trim().chars().take(256).collect();
        let (tx, rx) = mpsc::sync_channel(1);
        self.search = Some(rx);
        self.page = Page::Search;
        self.results.clear();
        self.search_status = "Searching...".to_owned();
        std::thread::spawn(move || {
            let result =
                veloce::providers::external::search_music(&query, false).map(|report| report.songs);
            let result = result.map_err(|error| match error {
                ProviderError::UnsupportedCatalogVersion => {
                    "This build does not include the music catalog.".to_owned()
                }
                ProviderError::ResolverMissing => {
                    "Search unavailable: yt-dlp.exe not found".to_owned()
                }
                ProviderError::HttpForbidden
                | ProviderError::HttpUnauthorized
                | ProviderError::BotVerificationRequired
                | ProviderError::LoginRequired
                | ProviderError::RateLimited => {
                    format!("Search rejected by provider ({error:?})")
                }
                _ => format!("Search unavailable: {error:?}"),
            });
            let _ = tx.send(result);
        });
    }

    fn status(&self) -> String {
        match self.snapshot.as_ref().map(|s| &s.phase) {
            Some(PlaybackPhase::Opening) => "Opening audio".into(),
            Some(PlaybackPhase::Playing) => "Playing".into(),
            Some(PlaybackPhase::Paused) => "Paused".into(),
            Some(PlaybackPhase::Recovering) => "Recovering connection".into(),
            Some(PlaybackPhase::Stopping) => "Stopping".into(),
            Some(PlaybackPhase::Finished) => "Session ended".into(),
            Some(PlaybackPhase::Failed(reason)) => format!("Playback failed: {reason}"),
            None if self.busy() => "Starting".into(),
            None => "Ready".into(),
        }
    }

    fn draw(&mut self, ui: &mut Ui) {
        let bounds = ui.available_rect_before_wrap();
        let mut panes = ShellRects::new(bounds);
        if !self.drawer {
            panes.main.max.x = bounds.right();
            panes.side = None;
        }
        self.artwork
            .begin_frame(self.list.current.as_ref().and_then(cover_key).as_deref());
        ui.painter().rect_filled(bounds, 0, BACK);
        pane(ui, "top", panes.top, PANEL, 8.0, |ui| self.top_bar(ui));
        pane(ui, "navigation", panes.nav, PANEL, 13.0, |ui| {
            self.navigation(ui)
        });
        if let Some(side) = panes.side {
            pane(ui, "now-playing", side, PANEL, 16.0, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("side-scroll")
                    .show(ui, |ui| self.now_playing(ui));
            });
        }
        pane(ui, "main", panes.main, BACK, 24.0, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("main-scroll", self.page as u8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    match self.page {
                        Page::Discover => self.home(ui),
                        Page::Search => self.discover(ui),
                        Page::Queue => {
                            heading(ui, "Your queue", "Play or remove any track, at any time.");
                            ui.add_space(18.0);
                            self.queue_panel(ui);
                        }
                        Page::History => self.history_panel(ui),
                        Page::Liked => self.liked_panel(ui),
                        Page::Sources => self.sources(ui),
                    }
                });
        });
        pane(ui, "transport", panes.footer, PANEL, 12.0, |ui| {
            self.player(ui)
        });
        self.poll_artwork(ui.ctx());
    }

    fn top_bar(&mut self, ui: &mut Ui) {
        ui.horizontal_centered(|ui| {
            ui.add_space(10.0);
            let (rect, _) = ui.allocate_exact_size(vec2(28.0, 28.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 9, ACCENT);
            let p = rect.center();
            for (x, h) in [(-7.0, 4.0), (-2.0, 9.0), (3.0, 6.0), (8.0, 3.0)] {
                ui.painter()
                    .line_segment([p + vec2(x, -h), p + vec2(x, h)], (2.5, ON_ACCENT));
            }
            ui.label(RichText::new("veloce.").size(19.0).strong().color(TEXT));
            ui.add_space(22.0);
            let width = (ui.available_width() - 120.0).clamp(120.0, 440.0);
            let search = ui.add_sized(
                [width, 38.0],
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text("Search songs, artists, albums")
                    .char_limit(256),
            );
            if ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::K)) {
                search.request_focus();
            }
            let submit = search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if icon_button(
                ui,
                Glyph::Search,
                "Search",
                self.search.is_none(),
                false,
                34.0,
            ) || submit
            {
                self.start_search();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, Glyph::Panel, "Now playing", true, self.drawer, 34.0) {
                    self.drawer = !self.drawer;
                }
            });
        });
    }

    fn navigation(&mut self, ui: &mut Ui) {
        let compact = ui.available_width() < 100.0;
        ui.add_space(9.0);
        for (section, links) in [
            (
                "DISCOVER",
                &[
                    (Page::Discover, "Home", Glyph::Home),
                    (Page::Search, "Search", Glyph::Search),
                ][..],
            ),
            (
                "YOUR MUSIC",
                &[
                    (Page::Queue, "Your queue", Glyph::Queue),
                    (Page::History, "History", Glyph::History),
                    (Page::Liked, "Liked songs", Glyph::Heart),
                    (Page::Sources, "Open audio", Glyph::Folder),
                ][..],
            ),
        ] {
            if !compact {
                ui.label(RichText::new(section).size(10.0).color(MUTED).strong());
                ui.add_space(6.0);
            }
            for &(page, label, glyph) in links {
                let active = self.page == page;
                if compact {
                    if icon_button(ui, glyph, label, true, active, 38.0) {
                        self.page = page;
                    }
                } else if ui
                    .add_sized(
                        [ui.available_width(), 40.0],
                        egui::Button::new(RichText::new(label).size(14.0).color(if active {
                            ACCENT
                        } else {
                            TEXT
                        }))
                        .fill(if active { HOVER } else { Color32::TRANSPARENT })
                        .corner_radius(24),
                    )
                    .clicked()
                {
                    self.page = page;
                }
                ui.add_space(2.0);
            }
            ui.add_space(20.0);
        }
        if !compact {
            ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                ui.label(
                    RichText::new("Native desktop / v0.1")
                        .size(10.0)
                        .color(MUTED),
                );
                ui.label(RichText::new("Veloce Desktop").size(12.0).strong());
            });
        }
    }

    fn home(&mut self, ui: &mut Ui) {
        heading(ui, "Discover", "A little music goes a long way.");
        ui.add_space(20.0);
        let recent = self
            .list
            .current
            .as_ref()
            .or_else(|| self.list.history.front())
            .cloned();
        let mut play = false;
        Frame::new()
            .fill(CARD)
            .corner_radius(18)
            .inner_margin(20)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    self.artwork
                        .cover(ui, recent.as_ref().and_then(cover_key).as_deref(), 124.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new("BACK TO YOUR MUSIC").size(10.0).color(ACCENT));
                        clipped(
                            ui,
                            recent
                                .as_ref()
                                .map_or("Find your next favourite", |i| &i.title),
                            24.0,
                            TEXT,
                            true,
                        );
                        ui.label(
                            RichText::new("Continue where you left off.")
                                .size(12.0)
                                .color(MUTED),
                        );
                        ui.add_space(8.0);
                        play = ui
                            .add(
                                egui::Button::new(
                                    RichText::new(if recent.is_some() {
                                        "Play"
                                    } else {
                                        "Search music"
                                    })
                                    .color(ON_ACCENT)
                                    .strong(),
                                )
                                .fill(ACCENT)
                                .corner_radius(20),
                            )
                            .clicked();
                    });
                });
            });
        if play {
            if let Some(item) = recent {
                self.play_item(item);
            } else {
                self.page = Page::Search;
            }
        }
        ui.add_space(24.0);
        ui.label(RichText::new("Quick picks").size(20.0).strong().color(TEXT));
        ui.add_space(10.0);
        let items: Vec<_> = self.list.history.iter().take(4).cloned().collect();
        if items.is_empty() {
            ui.label(RichText::new("Your recently played songs will appear here.").color(MUTED));
        } else {
            let width = ((ui.available_width() - 36.0) / 4.0).clamp(64.0, 140.0);
            let mut selected = None;
            ui.horizontal_wrapped(|ui| {
                for item in items {
                    ui.allocate_ui_with_layout(
                        vec2(width, width + 42.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(width);
                            self.artwork.cover(ui, cover_key(&item).as_deref(), width);
                            if ui.button(RichText::new(&item.title).size(13.0)).clicked() {
                                selected = Some(item.clone());
                            }
                            clipped(ui, &item.subtitle, 11.0, MUTED, false);
                        },
                    );
                }
            });
            if let Some(item) = selected {
                self.play_item(item);
            }
        }
        ui.add_space(20.0);
        self.discover(ui);
    }

    fn play_item(&mut self, item: Queued) {
        if self.edit_list(true, |list| list.play_now(item)) {
            self.play();
        }
    }

    fn liked_panel(&mut self, ui: &mut Ui) {
        heading(ui, "Liked songs", "Saved in this session.");
        ui.add_space(12.0);
        let mut chosen = None;
        for item in &self.liked {
            ui.horizontal(|ui| {
                self.artwork.cover(ui, cover_key(item).as_deref(), 48.0);
                if ui.button(&item.title).clicked() {
                    chosen = Some(item.clone());
                }
                clipped(ui, &item.subtitle, 12.0, MUTED, false);
            });
        }
        if let Some(item) = chosen {
            self.play_item(item);
        }
        if self.liked.is_empty() {
            ui.label(RichText::new("Like a playing song to save it here.").color(MUTED));
        }
    }

    fn discover(&mut self, ui: &mut Ui) {
        if self.page == Page::Search {
            heading(ui, "Search", "Find music by song, artist or album title.");
        }
        ui.add_space(20.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Search results").size(19.0).strong());
            if self.search.is_some() {
                ui.spinner();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                clipped(ui, &self.search_status, 11.0, MUTED, false);
            });
        });
        ui.add_space(8.0);
        if self.results.is_empty() {
            ui.label(
                RichText::new(if self.search.is_some() {
                    "Finding recordings…"
                } else {
                    "Your results will appear here."
                })
                .color(MUTED),
            );
        }
        let mut chosen = None;
        for (index, track) in self.results.iter().enumerate() {
            ui.push_id(("search-row", index), |ui| {
                Frame::new()
                    .fill(if index % 2 == 0 { PANEL } else { BACK })
                    .corner_radius(10)
                    .inner_margin(8)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            self.artwork.cover(
                                ui,
                                Some(track.artwork.as_deref().unwrap_or(&track.id)),
                                48.0,
                            );
                            let width = (ui.available_width() - 88.0).max(36.0);
                            ui.allocate_ui_with_layout(
                                vec2(width, 48.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_width(width);
                                    clipped(ui, &track.title, 14.0, TEXT, true);
                                    let mut detail = track.artist.clone();
                                    if let Some(album) = &track.album {
                                        detail.push_str("  ·  ");
                                        detail.push_str(album);
                                    }
                                    if let Some(ms) = track.duration_ms {
                                        detail.push_str("  ·  ");
                                        detail.push_str(&clock(ms));
                                    }
                                    clipped(ui, &detail, 11.0, MUTED, false);
                                },
                            );
                            if icon_button(ui, Glyph::Play, "Play now", true, false, 32.0) {
                                chosen = Some((track.clone(), true));
                            }
                            if icon_button(
                                ui,
                                Glyph::Plus,
                                "Add to queue",
                                self.list.upcoming.len() < 32,
                                false,
                                32.0,
                            ) {
                                chosen = Some((track.clone(), false));
                            }
                        });
                    });
            });
            ui.add_space(3.0);
        }
        if let Some((track, immediate)) = chosen {
            self.play_result(track, immediate);
        }
        self.notice_line(ui);
    }

    fn sources(&mut self, ui: &mut Ui) {
        heading(
            ui,
            "Open audio",
            "Add a local recording or an authorized stream.",
        );
        ui.add_space(18.0);
        Frame::new()
            .fill(CARD)
            .corner_radius(14)
            .inner_margin(16)
            .show(ui, |ui| {
                ui.label(RichText::new("Source").strong());
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut self.source)
                            .hint_text("File path, HTTPS URL, or yt:video-id")
                            .char_limit(8192)
                            .desired_width((ui.available_width() - 78.0).max(60.0)),
                    );
                    let submit =
                        response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui
                        .add_enabled(
                            self.list.upcoming.len() < 32,
                            egui::Button::new(RichText::new("Add").color(BACK).strong())
                                .fill(ACCENT),
                        )
                        .clicked()
                        || submit
                    {
                        self.add_source();
                    }
                });
                ui.add_space(8.0);
                ui.label(
                    RichText::new("WAV / M4A · HTTPS · yt:VIDEO_ID")
                        .size(12.0)
                        .color(MUTED),
                );
            });
        self.notice_line(ui);
    }

    fn notice_line(&self, ui: &mut Ui) {
        if !self.notice.is_empty() {
            ui.add_space(8.0);
            ui.label(RichText::new(&self.notice).size(12.0).color(ACCENT));
        }
    }

    fn now_playing(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Now playing").size(15.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, Glyph::Close, "Close panel", true, false, 30.0) {
                    self.drawer = false;
                }
            });
        });
        ui.add_space(13.0);
        let size = ui.available_width().min(250.0);
        let item = self.list.current.as_ref();
        self.artwork
            .cover(ui, item.and_then(cover_key).as_deref(), size);
        ui.add_space(12.0);
        clipped(
            ui,
            item.map_or("Nothing playing", |q| q.title.as_str()),
            19.0,
            TEXT,
            true,
        );
        clipped(
            ui,
            item.map_or("Choose a track to begin", |q| q.subtitle.as_str()),
            12.0,
            MUTED,
            false,
        );
        ui.add_space(8.0);
        ui.label(
            RichText::new(self.status())
                .size(11.0)
                .color(ACCENT)
                .strong(),
        );
        ui.add_space(16.0);
        ui.separator();
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 8.0) / 2.0;
            for (history, label) in [(false, "Up next"), (true, "History")] {
                if ui
                    .add_sized(
                        [width, 30.0],
                        egui::Button::new(label)
                            .fill(if self.drawer_history == history {
                                HOVER
                            } else {
                                CARD
                            })
                            .corner_radius(20),
                    )
                    .clicked()
                {
                    self.drawer_history = history;
                }
            }
        });
        ui.add_space(8.0);
        if self.drawer_history {
            self.history_panel(ui);
        } else {
            self.queue_panel(ui);
        }
    }

    fn queue_panel(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Up next").size(17.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{}/32", self.list.upcoming.len()))
                        .size(11.0)
                        .color(MUTED),
                );
            });
        });
        ui.add_space(9.0);
        if self.list.upcoming.is_empty() {
            ui.label(
                RichText::new("Add a track from Discover.")
                    .size(12.0)
                    .color(MUTED),
            );
            return;
        }
        let mut remove = None;
        let mut select = None;
        for (index, item) in self.list.upcoming.iter().enumerate() {
            let active = false;
            ui.push_id(("queue-row", index), |ui| {
                Frame::new()
                    .fill(if active { CARD } else { PANEL })
                    .corner_radius(10)
                    .inner_margin(7)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            self.artwork.cover(ui, cover_key(item).as_deref(), 37.0);
                            let width = (ui.available_width() - 40.0).max(32.0);
                            ui.allocate_ui_with_layout(
                                vec2(width, 37.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_width(width);
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(&item.title)
                                                    .size(13.0)
                                                    .color(if active { ACCENT } else { TEXT })
                                                    .strong(),
                                            )
                                            .frame(false)
                                            .truncate(),
                                        )
                                        .on_hover_text(&item.title)
                                        .clicked()
                                    {
                                        select = Some(item.entry.clone());
                                    }
                                    clipped(ui, &item.subtitle, 10.0, MUTED, false);
                                },
                            );
                            if icon_button(ui, Glyph::Close, "Remove track", true, false, 25.0) {
                                remove = Some(item.entry.clone());
                            }
                        });
                    });
            });
            ui.add_space(3.0);
        }
        if let Some(entry) = select {
            self.select(entry);
        }
        if let Some(entry) = remove {
            self.edit_list(false, |list| list.remove(&entry));
        }
        self.notice_line(ui);
    }

    fn history_panel(&mut self, ui: &mut Ui) {
        heading(
            ui,
            "Recently played",
            "Session history is not part of Up next.",
        );
        ui.add_space(16.0);
        let mut chosen = None;
        for (index, item) in self.list.history.iter().enumerate() {
            ui.push_id(("history", index), |ui| {
                ui.horizontal(|ui| {
                    self.artwork.cover(ui, cover_key(item).as_deref(), 40.0);
                    if ui.button(&item.title).clicked() {
                        chosen = Some(item.clone());
                    }
                    clipped(ui, &item.subtitle, 11.0, MUTED, false);
                });
            });
        }
        if let Some(item) = chosen
            && self.edit_list(true, |list| list.play_now(item))
        {
            self.play();
        }
    }

    fn player(&mut self, ui: &mut Ui) {
        let busy = self.busy();
        let paused = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.phase == PlaybackPhase::Paused);
        let rect = ui.max_rect();
        let bar = TransportRects::new(rect);
        let item = self.list.current.as_ref();
        let mut metadata = child(ui, "track-info", bar.info);
        let mut like = false;
        let liked = item.is_some_and(|q| self.liked.iter().any(|i| i.entry == q.entry));
        metadata.horizontal(|ui| {
            self.artwork
                .cover(ui, item.and_then(cover_key).as_deref(), 56.0);
            let width = (ui.available_width() - 42.0).max(0.0);
            ui.vertical(|ui| {
                ui.set_width(width);
                clipped(
                    ui,
                    item.map_or("No track selected", |q| q.title.as_str()),
                    14.0,
                    TEXT,
                    true,
                );
                clipped(
                    ui,
                    item.map_or("Discover music", |q| q.subtitle.as_str()),
                    11.0,
                    MUTED,
                    false,
                );
            });
            like = icon_button(ui, Glyph::Heart, "Like song", item.is_some(), liked, 30.0);
        });
        if like && let Some(item) = item {
            if liked {
                self.liked.retain(|i| i.entry != item.entry);
            } else if self.liked.len() < 128 {
                self.liked.push(item.clone());
            }
        }
        let mut controls = child(ui, "transport-controls", bar.controls);
        controls.spacing_mut().item_spacing.x = 8.0;
        let mut previous = false;
        let mut toggle = false;
        let mut next = false;
        let mut stop = false;
        let mut repeat = false;
        let mut shuffle = false;
        controls.horizontal(|ui| {
            shuffle = icon_button(
                ui,
                Glyph::Shuffle,
                if self.list.shuffle {
                    "Shuffle: on"
                } else {
                    "Shuffle: off"
                },
                true,
                self.list.shuffle,
                30.0,
            );
            previous = icon_button(
                ui,
                Glyph::Previous,
                "Previous track",
                !self.list.history.is_empty(),
                false,
                34.0,
            );
            toggle = icon_button(
                ui,
                if busy && !paused {
                    Glyph::Pause
                } else {
                    Glyph::Play
                },
                if busy && !paused {
                    "Pause"
                } else {
                    "Play / resume"
                },
                busy || self.list.current.is_some() || !self.list.upcoming.is_empty(),
                true,
                48.0,
            );
            next = icon_button(ui, Glyph::Next, "Next track", busy, false, 34.0);
            repeat = icon_button(
                ui,
                Glyph::Repeat,
                self.list.repeat.label(),
                true,
                self.list.repeat != Repeat::Off,
                30.0,
            );
            stop = icon_button(ui, Glyph::Stop, "Stop playback", busy, false, 28.0);
            if self.list.repeat == Repeat::One {
                ui.label(RichText::new("1").size(11.0).color(ACCENT));
            }
        });
        let mut volume = child(ui, "volume", bar.volume);
        volume.horizontal(|ui| {
            ui.label(RichText::new("Volume").size(11.0).color(MUTED));
            ui.spacing_mut().slider_width = 76.0;
            if ui
                .add(egui::Slider::new(&mut self.volume, 0.0..=1.0).show_value(false))
                .on_hover_text("Volume")
                .changed()
                && let Some(playback) = &self.playback
            {
                playback.set_volume(self.volume);
            }
            ui.label(
                RichText::new(format!("{}%", (self.volume * 100.0).round() as u32))
                    .size(11.0)
                    .color(MUTED),
            );
        });
        if previous {
            self.command(PlaybackCommand::Previous);
        }
        if next {
            self.command(PlaybackCommand::Next);
        }
        if stop {
            self.command(PlaybackCommand::Stop);
        }
        if repeat {
            self.edit_list(false, |list| {
                list.repeat = list.repeat.cycle();
                true
            });
        }
        if shuffle {
            self.edit_list(false, |list| {
                list.set_shuffle(!list.shuffle);
                true
            });
        }
        if toggle {
            if !busy {
                self.play();
            } else if paused {
                self.command(PlaybackCommand::Resume);
            } else {
                self.command(PlaybackCommand::Pause);
            }
        }
        let mut status = child(ui, "transport-status", bar.status);
        clipped(&mut status, &self.status(), 10.0, MUTED, false);
        let mut progress = child(ui, "transport-progress", bar.progress);
        let (ms, duration) = self
            .snapshot
            .as_ref()
            .map_or((0, None), |s| (s.decoded_ms, s.duration_ms));
        let duration = duration.or_else(|| self.list.current.as_ref().and_then(|q| q.duration_ms));
        progress.horizontal(|ui| {
            ui.label(RichText::new(clock(ms)).size(11.0).color(MUTED));
            let width = (ui.available_width() - 58.0).max(0.0);
            let enabled = duration.is_some_and(|n| n > 0) && busy && width > 0.0;
            let sense = if enabled {
                egui::Sense::click_and_drag()
            } else {
                egui::Sense::hover()
            };
            let (hit, response) = ui.allocate_exact_size(vec2(width, 14.0), sense);
            let rect = egui::Rect::from_center_size(hit.center(), vec2(width, 6.0));
            ui.painter().rect_filled(rect, 3, CARD);
            if let Some(total) = duration.filter(|n| *n > 0) {
                let pointer = response.interact_pointer_pos().filter(|_| enabled);
                let fraction = pointer
                    .map(|p| ((p.x - hit.left()) / hit.width()).clamp(0.0, 1.0))
                    .unwrap_or_else(|| (ms as f32 / total as f32).clamp(0.0, 1.0));
                if pointer.is_some() && (response.clicked() || response.drag_stopped()) {
                    self.command(PlaybackCommand::Seek((fraction * total as f32) as u64));
                }
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(
                        rect.min,
                        vec2(rect.width() * fraction, rect.height()),
                    ),
                    3,
                    ACCENT,
                );
                ui.painter().circle_filled(
                    egui::pos2(rect.left() + rect.width() * fraction, rect.center().y),
                    6.5,
                    ACCENT,
                );
            }
            response.on_hover_text("Click or drag to seek");
            ui.label(
                RichText::new(duration.map_or("--:--".to_owned(), clock))
                    .size(11.0)
                    .color(MUTED),
            );
        });
    }
}

struct ShellRects {
    top: egui::Rect,
    nav: egui::Rect,
    main: egui::Rect,
    side: Option<egui::Rect>,
    footer: egui::Rect,
}

impl ShellRects {
    fn new(bounds: egui::Rect) -> Self {
        let top_bottom = bounds.top() + 56.0;
        let footer_top = (bounds.bottom() - 104.0).max(top_bottom);
        let rail = if bounds.width() < 900.0 { 66.0 } else { 206.0 };
        let nav_right = (bounds.left() + rail).min(bounds.right());
        let side_left = if bounds.width() >= 1120.0 {
            bounds.right() - 292.0
        } else {
            bounds.right()
        };
        let rect = |l, t, r, b| egui::Rect::from_min_max(egui::pos2(l, t), egui::pos2(r, b));
        Self {
            top: rect(bounds.left(), bounds.top(), bounds.right(), top_bottom),
            nav: rect(bounds.left(), top_bottom, nav_right, footer_top),
            main: rect(nav_right, top_bottom, side_left, footer_top),
            side: (side_left < bounds.right())
                .then(|| rect(side_left, top_bottom, bounds.right(), footer_top)),
            footer: rect(bounds.left(), footer_top, bounds.right(), bounds.bottom()),
        }
    }
}

struct TransportRects {
    info: egui::Rect,
    controls: egui::Rect,
    volume: egui::Rect,
    status: egui::Rect,
    progress: egui::Rect,
}

impl TransportRects {
    fn new(rect: egui::Rect) -> Self {
        let x = rect.center().x;
        let y = rect.top();
        let row = |left, top, right, bottom| {
            egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, bottom))
        };
        Self {
            info: row(rect.left(), y, x - 164.0, y + 56.0),
            controls: row(x - 148.0, y, x + 148.0, y + 50.0),
            volume: row(rect.right() - 178.0, y + 10.0, rect.right(), y + 48.0),
            status: row(rect.left(), y + 58.0, x - 164.0, rect.bottom()),
            progress: row(x - 158.0, y + 56.0, x + 158.0, rect.bottom()),
        }
    }
}

fn child(ui: &mut Ui, id: &str, rect: egui::Rect) -> Ui {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(id)
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
    );
    child.set_clip_rect(ui.clip_rect().intersect(rect));
    child.set_width(rect.width());
    child
}

fn pane(
    ui: &mut Ui,
    id: &str,
    rect: egui::Rect,
    fill: Color32,
    padding: f32,
    content: impl FnOnce(&mut Ui),
) {
    ui.painter().rect_filled(rect, 0, fill);
    if fill == PANEL {
        ui.painter()
            .rect_stroke(rect, 0, (1.0, LINE), egui::StrokeKind::Inside);
    }
    let mut inner = child(ui, id, rect.shrink(padding));
    content(&mut inner);
}

fn clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

impl eframe::App for Desktop {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
        if let Some(start) = self.smoke {
            self.smoke_frames += 1;
            if start.elapsed() >= Duration::from_millis(750) && self.smoke_frames >= 2 {
                println!("gui_frame=pass");
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
        }
    }
}

pub fn run(entries: Vec<Entry>, smoke: bool) -> crate::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1240.0, 780.0])
            .with_min_inner_size([820.0, 600.0]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Veloce",
        options,
        Box::new(move |cc| {
            let mut visuals = egui::Visuals::dark();
            visuals.panel_fill = BACK;
            visuals.window_fill = PANEL;
            visuals.selection.bg_fill = ACCENT.gamma_multiply(0.45);
            visuals.widgets.inactive.bg_fill = CARD;
            visuals.widgets.inactive.weak_bg_fill = CARD;
            visuals.widgets.hovered.bg_fill = HOVER;
            visuals.widgets.hovered.weak_bg_fill = HOVER;
            visuals.widgets.active.bg_fill = Color32::from_rgb(71, 60, 95);
            visuals.widgets.noninteractive.fg_stroke.color = TEXT;
            cc.egui_ctx.set_theme(egui::Theme::Dark);
            cc.egui_ctx.set_visuals(visuals);
            cc.egui_ctx.style_mut_of(egui::Theme::Dark, |style| {
                style.spacing.item_spacing = vec2(8.0, 6.0);
                style.spacing.button_padding = vec2(8.0, 5.0);
                style
                    .text_styles
                    .insert(egui::TextStyle::Body, egui::FontId::proportional(14.0));
            });
            Ok(Box::new(Desktop::new(entries, smoke)))
        }),
    )
    .map_err(|error| format!("native GUI initialization failed: {error}").into())
}

pub fn engine_smoke(entries: Vec<Entry>) -> crate::Result<()> {
    if entries.is_empty() || entries.len() > 32 {
        return Err("expected 1-32 media sources".into());
    }
    let playback = GuiPlayback::start(Playlist::from_entries(entries), 0.8, true);
    let start = Instant::now();
    let mut saw_pcm = false;
    loop {
        let snapshot = playback.snapshot();
        saw_pcm |= snapshot.decoded_ms > 0;
        match snapshot.phase {
            PlaybackPhase::Finished if saw_pcm => {
                println!("gui_engine=pass");
                return Ok(());
            }
            PlaybackPhase::Finished => return Err("GUI engine produced no PCM".into()),
            PlaybackPhase::Failed(reason) => return Err(reason.into()),
            _ if start.elapsed() > Duration::from_secs(30) => {
                return Err("GUI engine smoke timed out".into());
            }
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

// Real engine + fake external subprocess contract: the first download remains
// gated while metadata search must finish. Then append, skip and wrap.
pub fn live_queue_smoke(mut entries: Vec<Entry>) -> crate::Result<()> {
    if entries.len() != 2 {
        return Err("queue smoke expects two sources".into());
    }
    let second = entries.pop().unwrap();
    let first = entries.pop().unwrap();
    let mut list = Playlist::default();
    list.play_now(first.clone().into());
    let playback = GuiPlayback::start(list, 0.8, true);
    let wait = |entry: &Entry| -> crate::Result<()> {
        let start = Instant::now();
        loop {
            let s = playback.snapshot();
            if s.list.current.as_ref().is_some_and(|i| &i.entry == entry)
                && s.phase == PlaybackPhase::Playing
                && s.decoded_ms > 0
            {
                return Ok(());
            }
            if matches!(s.phase, PlaybackPhase::Failed(_) | PlaybackPhase::Finished)
                || start.elapsed() > Duration::from_secs(8)
            {
                return Err(format!("queue smoke failed: {:?}", s.phase).into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(&first)?;
    let mut resolver = veloce::providers::external::YtDlpCliResolver::from_env();
    let tracks = resolver.search("concurrent fixture")?;
    if tracks.len() != 1 || tracks[0].id != "AAAAAAAAAAA" {
        return Err("unexpected concurrent search result".into());
    }
    let list = playback
        .edit(false, |list| {
            assert!(list.add(second.clone().into()));
            assert!(!list.add(second.clone().into()));
            assert!(!list.add(first.clone().into()));
            true
        })
        .ok_or("queue edit rejected")?;
    assert_eq!(list.upcoming.len(), 1);
    playback
        .edit(true, |list| list.select(&second))
        .ok_or("direct selection failed")?;
    wait(&second)?;
    assert!(playback.snapshot().list.upcoming.is_empty());
    playback.command(PlaybackCommand::Previous);
    wait(&first)?;
    playback
        .edit(false, |list| list.add(second.clone().into()))
        .ok_or("append failed")?;
    playback.command(PlaybackCommand::Next);
    wait(&second)?;
    playback.command(PlaybackCommand::Next);
    let start = Instant::now();
    while playback.snapshot().phase != PlaybackPhase::Finished {
        if start.elapsed() > Duration::from_secs(8) {
            return Err("empty queue did not stop".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    println!("gui_live_queue=pass");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_limits_and_private_labels() {
        let mut app = Desktop::new(Vec::new(), false);
        for i in 0..35 {
            app.add(Entry::Http(format!("https://private.invalid/{i}?signature=secret")).into());
        }
        assert_eq!(app.list.upcoming.len(), 32);
        assert_eq!(app.list.upcoming[0].title, "HTTPS audio");
        assert!(!app.list.upcoming[0].subtitle.contains("secret"));
        assert_eq!(clock(272788), "4:32");
    }

    #[test]
    fn fixed_transport_rectangles_remain_inside_viewport() {
        for (width, height) in [
            (820.0, 600.0),
            (940.0, 600.0),
            (1240.0, 780.0),
            (1674.0, 896.0),
            (1920.0, 1080.0),
        ] {
            let viewport = egui::Rect::from_min_size(egui::pos2(0.0, 25.0), vec2(width, height));
            let panes = ShellRects::new(viewport);
            assert_eq!(panes.main.top(), panes.top.bottom());
            assert_eq!(panes.main.bottom(), panes.footer.top());
            assert_eq!(panes.nav.bottom(), panes.footer.top());
            let inner = panes.footer.shrink(12.0);
            let bar = TransportRects::new(inner);
            for r in [bar.info, bar.controls, bar.volume, bar.status, bar.progress] {
                assert!(inner.contains_rect(r), "{r:?} outside {inner:?}");
            }
            assert!(bar.controls.width() >= 204.0);
            assert!(bar.progress.height() >= 20.0);
        }
    }

    #[test]
    fn layout_builds_without_a_graphics_device() {
        let mut app = Desktop::new(vec![Entry::File("example.m4a".into())], true);
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1100.0, 700.0),
            )),
            ..Default::default()
        };
        app.results.push(Song {
            id: "AAAAAAAAAAA".into(),
            title: "Long title ".repeat(18),
            artist: "Fixture artist".into(),
            album: Some("Fixture album".into()),
            duration_ms: Some(180_000),
            artwork: None,
        });
        for page in [
            Page::Discover,
            Page::Search,
            Page::Queue,
            Page::History,
            Page::Liked,
            Page::Sources,
        ] {
            app.page = page;
            let output = ctx.run_ui(input.clone(), |ui| app.draw(ui));
            assert!(!output.shapes.is_empty());
        }
    }
}
