//! Native, same-process desktop shell. The UI never resolves or decodes media.
use crate::media::Entry;
use crate::session::{GuiPlayback, PlaybackCommand, PlaybackPhase, PlaybackSnapshot};
use eframe::egui::{self, Align, Color32, Frame, Layout, RichText, Ui, vec2};
#[path = "gui_art.rs"]
mod art;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use veloce::providers::{MusicProvider, ProviderError, Track};

const BACK: Color32 = Color32::from_rgb(15, 15, 21);
const PANEL: Color32 = Color32::from_rgb(22, 22, 30);
const CARD: Color32 = Color32::from_rgb(31, 30, 42);
const ACCENT: Color32 = Color32::from_rgb(192, 174, 255);
const MUTED: Color32 = Color32::from_rgb(155, 153, 173);
const TEXT: Color32 = Color32::from_rgb(245, 242, 252);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Discover,
    Queue,
    Sources,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CatalogMode {
    Songs,
    Videos,
}

#[derive(Clone, Copy)]
enum Glyph {
    Play,
    Pause,
    Previous,
    Next,
    Stop,
    Repeat,
    Plus,
    Close,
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
            .fill(if accent { ACCENT } else { CARD }),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let center = response.rect.center();
    let color = if !enabled {
        MUTED.gamma_multiply(0.45)
    } else if accent {
        BACK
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
        Glyph::Plus => {
            p.line_segment([point(-6.0, 0.0), point(6.0, 0.0)], stroke);
            p.line_segment([point(0.0, -6.0), point(0.0, 6.0)], stroke);
        }
        Glyph::Close => {
            p.line_segment([point(-5.0, -5.0), point(5.0, 5.0)], stroke);
            p.line_segment([point(-5.0, 5.0), point(5.0, -5.0)], stroke);
        }
    }
    response.on_hover_text(label).clicked()
}

fn heading(ui: &mut Ui, title: &str, detail: &str) {
    ui.label(RichText::new(title).size(27.0).strong().color(TEXT));
    ui.label(RichText::new(detail).size(12.0).color(MUTED));
}

fn clipped(ui: &mut Ui, text: &str, size: f32, color: Color32, strong: bool) {
    let label = RichText::new(text).size(size).color(color);
    ui.add(egui::Label::new(if strong { label.strong() } else { label }).truncate());
}

fn cover_id(entry: &Entry) -> Option<&str> {
    match entry {
        Entry::External(id) => Some(id),
        _ => None,
    }
}

#[derive(Clone)]
struct Queued {
    entry: Entry,
    title: String,
    subtitle: String,
}

impl From<Entry> for Queued {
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
        }
    }
}

struct Desktop {
    queue: Vec<Queued>,
    page: Page,
    catalog_mode: CatalogMode,
    artwork: art::ArtworkCache,
    selected: usize,
    repeat: bool,
    playback: Option<GuiPlayback>,
    snapshot: Option<PlaybackSnapshot>,
    source: String,
    query: String,
    results: Vec<Track>,
    search: Option<mpsc::Receiver<Result<Vec<Track>, String>>>,
    search_status: String,
    notice: String,
    volume: f32,
    smoke: Option<Instant>,
    smoke_frames: u32,
}

impl Desktop {
    fn new(entries: Vec<Entry>, smoke: bool) -> Self {
        Self {
            queue: entries.into_iter().map(Queued::from).collect(),
            page: Page::Discover,
            catalog_mode: CatalogMode::Songs,
            artwork: art::ArtworkCache::default(),
            selected: 0,
            repeat: true,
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

    fn add(&mut self, item: Queued) {
        if self.queue.len() >= 32 {
            self.notice = "Queue full (32 tracks). Remove an upcoming track.".to_owned();
            return;
        }
        let active = self
            .playback
            .as_ref()
            .is_none_or(|p| p.append(item.entry.clone()));
        self.queue.push(item);
        self.notice = if active {
            "Added to queue".to_owned()
        } else {
            "Added for the next playback session".to_owned()
        };
    }

    fn add_source(&mut self) {
        if self.queue.len() >= 32 {
            self.notice = "Queue full (32 tracks)".to_owned();
            return;
        }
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
        if self.busy() || self.queue.is_empty() {
            return;
        }
        self.selected = self.selected.min(self.queue.len() - 1);
        let entries = self.queue.iter().map(|q| q.entry.clone()).collect();
        self.playback = Some(GuiPlayback::start(
            entries,
            self.selected,
            self.repeat,
            self.volume,
            false,
        ));
        self.snapshot = None;
        self.notice.clear();
    }

    fn command(&self, command: PlaybackCommand) {
        if let Some(playback) = &self.playback {
            playback.command(command);
        }
    }

    fn select(&mut self, index: usize) {
        if index >= self.queue.len() {
            return;
        }
        self.selected = index;
        if let Some(playback) = &self.playback {
            if !playback.select(index) {
                self.notice = "Selected for next session".to_owned();
            }
        } else {
            self.play();
        }
    }

    fn play_result(&mut self, track: Track, immediate: bool) {
        let Ok(id) = crate::youtube_input::video_id(&track.id) else {
            return;
        };
        if immediate
            && let Some(index) = self
                .queue
                .iter()
                .position(|q| cover_id(&q.entry) == Some(id.as_str()))
        {
            self.select(index);
            return;
        }
        let index = self.queue.len();
        self.add(Queued {
            entry: Entry::External(id),
            title: track.title,
            subtitle: track.artist,
        });
        if immediate && self.queue.len() > index {
            self.select(index);
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(playback) = &self.playback {
            let snapshot = playback.snapshot();
            if snapshot.track > 0 {
                self.selected = (snapshot.track - 1).min(self.queue.len().saturating_sub(1));
            }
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
        self.results.clear();
        self.search_status = "Searching...".to_owned();
        let mode = self.catalog_mode;
        std::thread::spawn(move || {
            let result = match mode {
                CatalogMode::Songs => {
                    #[cfg(feature = "lean-provider")]
                    {
                        veloce::providers::youtube::LeanProvider::new()
                            .and_then(|mut provider| provider.search_songs(&query))
                    }
                    #[cfg(not(feature = "lean-provider"))]
                    {
                        Err(ProviderError::InvalidInput)
                    }
                }
                CatalogMode::Videos => {
                    veloce::providers::external::YtDlpCliResolver::from_env().search(&query)
                }
            };
            let result = result.map_err(|error| match error {
                    ProviderError::BootstrapMissing => "Music catalog configuration unavailable. Videos is a separate general search mode.".to_owned(),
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
        // Root geometry, not bottom-panel auto-sizing or nested column minima.
        // Each pane owns a disjoint clipping rectangle.
        let bounds = ui.available_rect_before_wrap();
        let panes = ShellRects::new(bounds);
        self.artwork.begin_frame(
            self.queue
                .get(self.selected)
                .and_then(|q| cover_id(&q.entry)),
        );
        ui.painter().rect_filled(bounds, 0, BACK);
        pane(ui, "navigation", panes.nav, PANEL, 18.0, |ui| {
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
                .id_salt("main-scroll")
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    match self.page {
                        Page::Discover => self.discover(ui),
                        Page::Queue => {
                            heading(ui, "Your queue", "Play or remove any track, at any time.");
                            ui.add_space(18.0);
                            self.queue_panel(ui);
                        }
                        Page::Sources => self.sources(ui),
                    }
                });
        });
        pane(ui, "transport", panes.footer, PANEL, 12.0, |ui| {
            self.player(ui)
        });
        self.poll_artwork(ui.ctx());
    }

    fn navigation(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(30.0, 30.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 9, ACCENT);
            let p = rect.center();
            ui.painter()
                .line_segment([p + vec2(-7.0, -5.0), p + vec2(0.0, 7.0)], (3.0, BACK));
            ui.painter()
                .line_segment([p + vec2(0.0, 7.0), p + vec2(8.0, -8.0)], (3.0, BACK));
            ui.label(RichText::new("veloce").size(23.0).strong().color(TEXT));
        });
        ui.add_space(36.0);
        ui.label(RichText::new("BROWSE").size(10.0).color(MUTED).strong());
        ui.add_space(8.0);
        for (page, label) in [
            (Page::Discover, "Discover"),
            (Page::Queue, "Your queue"),
            (Page::Sources, "Open audio"),
        ] {
            let active = self.page == page;
            if ui
                .add_sized(
                    [ui.available_width(), 38.0],
                    egui::Button::new(RichText::new(label).size(14.0).color(if active {
                        ACCENT
                    } else {
                        TEXT
                    }))
                    .selected(active)
                    .corner_radius(9),
                )
                .clicked()
            {
                self.page = page;
            }
            ui.add_space(4.0);
        }
        ui.add_space(28.0);
        ui.label(RichText::new("SESSION").size(10.0).color(MUTED).strong());
        ui.add_space(8.0);
        ui.label(RichText::new(format!("{} tracks queued", self.queue.len())).color(TEXT));
        ui.label(RichText::new(self.status()).size(11.0).color(MUTED));
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.label(
                RichText::new("Native desktop  /  v0.1")
                    .size(10.0)
                    .color(MUTED),
            );
            ui.separator();
        });
    }

    fn discover(&mut self, ui: &mut Ui) {
        heading(ui, "Discover", "Find something worth listening to.");
        ui.add_space(18.0);
        Frame::new()
            .fill(CARD)
            .corner_radius(14)
            .inner_margin(12)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let search = ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text("Search songs, artists, or titles")
                            .char_limit(256)
                            .font(egui::TextStyle::Body)
                            .desired_width((ui.available_width() - 90.0).max(60.0)),
                    );
                    let submit =
                        search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui
                        .add_enabled(
                            self.search.is_none(),
                            egui::Button::new(RichText::new("Search").color(BACK).strong())
                                .fill(ACCENT)
                                .corner_radius(10)
                                .min_size(vec2(76.0, 30.0)),
                        )
                        .clicked()
                        || submit
                    {
                        self.start_search();
                    }
                });
            });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let old = self.catalog_mode;
            ui.add_enabled_ui(self.search.is_none(), |ui| {
                ui.selectable_value(&mut self.catalog_mode, CatalogMode::Songs, "Songs");
                ui.selectable_value(&mut self.catalog_mode, CatalogMode::Videos, "Videos");
            });
            if old != self.catalog_mode {
                self.results.clear();
                self.search_status.clear();
                self.start_search();
            }
        });
        ui.label(
            RichText::new(match self.catalog_mode {
                CatalogMode::Songs => "Music catalog · audio tracks",
                CatalogMode::Videos => "General YouTube · videos and edits may appear",
            })
            .size(11.0)
            .color(MUTED),
        );
        ui.add_space(12.0);
        if self.results.is_empty() && self.search.is_none() && self.search_status.is_empty() {
            Frame::new()
                .fill(CARD)
                .corner_radius(18)
                .inner_margin(22)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        self.artwork.cover(ui, None, 108.0);
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new("Make it yours.")
                                    .size(23.0)
                                    .strong()
                                    .color(TEXT),
                            );
                            ui.label(
                                RichText::new(
                                    "Search for a recording, queue it, or play it immediately.",
                                )
                                .color(MUTED),
                            );
                            ui.add_space(8.0);
                            if ui.button("Open a local file or stream").clicked() {
                                self.page = Page::Sources;
                            }
                        });
                    });
                });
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
                            self.artwork.cover(ui, Some(&track.id), 48.0);
                            let width = (ui.available_width() - 88.0).max(36.0);
                            ui.allocate_ui_with_layout(
                                vec2(width, 48.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_width(width);
                                    clipped(ui, &track.title, 14.0, TEXT, true);
                                    clipped(ui, &track.artist, 11.0, MUTED, false);
                                },
                            );
                            if icon_button(ui, Glyph::Play, "Play now", true, false, 32.0) {
                                chosen = Some((track.clone(), true));
                            }
                            if icon_button(
                                ui,
                                Glyph::Plus,
                                "Add to queue",
                                self.queue.len() < 32,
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
                            self.queue.len() < 32,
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
        ui.label(
            RichText::new("NOW PLAYING")
                .size(11.0)
                .strong()
                .color(MUTED),
        );
        ui.add_space(13.0);
        let size = ui.available_width().min(250.0);
        let item = self.queue.get(self.selected);
        self.artwork
            .cover(ui, item.and_then(|q| cover_id(&q.entry)), size);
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
        if self.page != Page::Queue {
            self.queue_panel(ui);
        } else {
            ui.label(
                RichText::new(format!("{} tracks in your queue", self.queue.len())).color(MUTED),
            );
        }
    }

    fn queue_panel(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Up next").size(17.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{}/32", self.queue.len()))
                        .size(11.0)
                        .color(MUTED),
                );
            });
        });
        ui.add_space(9.0);
        if self.queue.is_empty() {
            ui.label(
                RichText::new("Add a track from Discover.")
                    .size(12.0)
                    .color(MUTED),
            );
            return;
        }
        let mut remove = None;
        let mut select = None;
        for (index, item) in self.queue.iter().enumerate() {
            let active = index == self.selected;
            ui.push_id(("queue-row", index), |ui| {
                Frame::new()
                    .fill(if active { CARD } else { PANEL })
                    .corner_radius(10)
                    .inner_margin(7)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            self.artwork.cover(ui, cover_id(&item.entry), 37.0);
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
                                        select = Some(index);
                                    }
                                    clipped(ui, &item.subtitle, 10.0, MUTED, false);
                                },
                            );
                            if icon_button(ui, Glyph::Close, "Remove track", true, false, 25.0) {
                                remove = Some(index);
                            }
                        });
                    });
            });
            ui.add_space(3.0);
        }
        if let Some(index) = select {
            self.select(index);
        }
        if let Some(index) = remove {
            if self.playback.as_ref().is_none_or(|p| p.remove(index)) {
                self.queue.remove(index);
                if index < self.selected {
                    self.selected -= 1;
                }
                self.selected = self.selected.min(self.queue.len().saturating_sub(1));
            } else {
                self.notice = "Session is stopping; remove after cleanup.".to_owned();
            }
        }
        self.notice_line(ui);
    }

    fn player(&mut self, ui: &mut Ui) {
        let busy = self.busy();
        let paused = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.phase == PlaybackPhase::Paused);
        let rect = ui.max_rect();
        let bar = TransportRects::new(rect);
        let item = self.queue.get(self.selected);
        let mut metadata = child(ui, "track-info", bar.info);
        metadata.horizontal(|ui| {
            self.artwork
                .cover(ui, item.and_then(|q| cover_id(&q.entry)), 48.0);
            let width = ui.available_width().max(0.0);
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
        });
        let mut controls = child(ui, "transport-controls", bar.controls);
        controls.spacing_mut().item_spacing.x = 8.0;
        let mut previous = false;
        let mut toggle = false;
        let mut next = false;
        let mut stop = false;
        let mut repeat = false;
        controls.horizontal(|ui| {
            previous = icon_button(ui, Glyph::Previous, "Previous track", busy, false, 34.0);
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
                busy || !self.queue.is_empty(),
                true,
                44.0,
            );
            next = icon_button(ui, Glyph::Next, "Next track", busy, false, 34.0);
            stop = icon_button(ui, Glyph::Stop, "Stop playback", busy, false, 30.0);
            repeat = icon_button(
                ui,
                Glyph::Repeat,
                if self.repeat {
                    "Repeat all: on"
                } else {
                    "Repeat all: off"
                },
                true,
                self.repeat,
                30.0,
            );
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
            self.repeat = !self.repeat;
            if let Some(playback) = &self.playback {
                playback.set_repeat(self.repeat);
            }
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
        progress.horizontal(|ui| {
            ui.label(RichText::new(clock(ms)).size(11.0).color(MUTED));
            let width = (ui.available_width() - 58.0).max(0.0);
            let (rect, response) = ui.allocate_exact_size(vec2(width, 5.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 3, CARD);
            if let Some(total) = duration.filter(|n| *n > 0) {
                let fraction = (ms as f32 / total as f32).clamp(0.0, 1.0);
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(
                        rect.min,
                        vec2(rect.width() * fraction, rect.height()),
                    ),
                    3,
                    ACCENT,
                );
            }
            response.on_hover_text("Decoded audio position — seeking is not available yet");
            ui.label(
                RichText::new(duration.map_or("--:--".to_owned(), clock))
                    .size(11.0)
                    .color(MUTED),
            );
        });
    }
}

struct ShellRects {
    nav: egui::Rect,
    main: egui::Rect,
    side: Option<egui::Rect>,
    footer: egui::Rect,
}

impl ShellRects {
    fn new(bounds: egui::Rect) -> Self {
        let footer_top = (bounds.bottom() - 120.0).max(bounds.top());
        let nav_right = (bounds.left() + 176.0).min(bounds.right());
        let side_left = if bounds.width() >= 1120.0 {
            bounds.right() - 290.0
        } else {
            bounds.right()
        };
        let rect = |l, t, r, b| egui::Rect::from_min_max(egui::pos2(l, t), egui::pos2(r, b));
        Self {
            nav: rect(bounds.left(), bounds.top(), nav_right, footer_top),
            main: rect(nav_right, bounds.top(), side_left, footer_top),
            side: (side_left < bounds.right())
                .then(|| rect(side_left, bounds.top(), bounds.right(), footer_top)),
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
            info: row(rect.left(), y, x - 120.0, y + 50.0),
            controls: row(x - 104.0, y, x + 104.0, y + 50.0),
            volume: row(rect.right() - 178.0, y + 10.0, rect.right(), y + 48.0),
            status: row(x - 104.0, y + 52.0, x + 104.0, y + 67.0),
            progress: row(rect.left(), y + 72.0, rect.right(), rect.bottom()),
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
            .with_min_inner_size([940.0, 600.0]),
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
            visuals.widgets.hovered.bg_fill = Color32::from_rgb(57, 50, 76);
            visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(57, 50, 76);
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
    let playback = GuiPlayback::start(entries, 0, false, 0.8, true);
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
    let playback = GuiPlayback::start(entries, 0, true, 0.8, true);
    let wait = |track: usize, pcm: bool| -> crate::Result<()> {
        let start = Instant::now();
        loop {
            let s = playback.snapshot();
            if s.track == track && (!pcm || s.decoded_ms > 0) {
                return Ok(());
            }
            if matches!(s.phase, PlaybackPhase::Failed(_) | PlaybackPhase::Finished)
                || start.elapsed() > Duration::from_secs(8)
            {
                return Err(format!(
                    "queue smoke failed waiting for track {track}: {:?}",
                    s.phase
                )
                .into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(1, true)?;
    let mut resolver = veloce::providers::external::YtDlpCliResolver::from_env();
    let tracks = resolver.search("concurrent fixture")?;
    if tracks.len() != 1 || tracks[0].id != "AAAAAAAAAAA" {
        return Err("unexpected concurrent search result".into());
    }
    if !playback.append(second) {
        return Err("live append rejected".into());
    }
    if !playback.select(1) {
        return Err("direct queue selection failed".into());
    }
    wait(2, true)?;
    playback.command(PlaybackCommand::Previous);
    wait(1, true)?;
    playback.command(PlaybackCommand::Previous);
    wait(2, true)?;
    playback.command(PlaybackCommand::Next);
    wait(1, true)?;
    if !playback.remove(0) {
        return Err("current track removal failed".into());
    }
    // Track 1 now denotes the previously appended local source. Wait for
    // its new PCM, then remove the last source and verify cleanup.
    let start = Instant::now();
    loop {
        let s = playback.snapshot();
        if s.track == 1 && s.phase == PlaybackPhase::Playing && s.decoded_ms > 0 {
            break;
        }
        if start.elapsed() > Duration::from_secs(8)
            || matches!(s.phase, PlaybackPhase::Failed(_) | PlaybackPhase::Finished)
        {
            return Err("current removal did not transition".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    playback.set_repeat(false);
    if !playback.remove(0) {
        return Err("last track removal failed".into());
    }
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
        for _ in 0..35 {
            app.add(Entry::Http("https://private.invalid/?signature=secret".to_owned()).into());
        }
        assert_eq!(app.queue.len(), 32);
        assert_eq!(app.queue[0].title, "HTTPS audio");
        assert!(!app.queue[0].subtitle.contains("secret"));
        assert_eq!(clock(272788), "4:32");
    }

    #[test]
    fn fixed_transport_rectangles_remain_inside_viewport() {
        for (width, height) in [
            (940.0, 600.0),
            (1240.0, 780.0),
            (1674.0, 896.0),
            (1920.0, 1080.0),
        ] {
            let viewport = egui::Rect::from_min_size(egui::pos2(0.0, 25.0), vec2(width, height));
            let panes = ShellRects::new(viewport);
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
        let mut app = Desktop::new(vec![Entry::File("example.m4a".into())], false);
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1100.0, 700.0),
            )),
            ..Default::default()
        };
        app.results.push(Track {
            id: "AAAAAAAAAAA".into(),
            title: "Long title ".repeat(18),
            artist: "Fixture artist".into(),
        });
        for page in [Page::Discover, Page::Queue, Page::Sources] {
            app.page = page;
            let output = ctx.run_ui(input.clone(), |ui| app.draw(ui));
            assert!(!output.shapes.is_empty());
        }
    }
}
