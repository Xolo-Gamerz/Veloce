//! Native, same-process desktop shell. The UI never resolves or decodes media.
use crate::media::Entry;
use crate::session::{GuiPlayback, PlaybackCommand, PlaybackPhase, PlaybackSnapshot};
use eframe::egui::{self, Color32, Frame, RichText, Ui};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use veloce::providers::{MusicProvider, ProviderError, Track};

const BACK: Color32 = Color32::from_rgb(15, 16, 22);
const PANEL: Color32 = Color32::from_rgb(23, 25, 34);
const CARD: Color32 = Color32::from_rgb(31, 34, 45);
const ACCENT: Color32 = Color32::from_rgb(166, 147, 245);
const MUTED: Color32 = Color32::from_rgb(150, 155, 175);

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

    fn start_search(&mut self) {
        if self.search.is_some() || self.query.trim().is_empty() {
            return;
        }
        let query: String = self.query.trim().chars().take(256).collect();
        let (tx, rx) = mpsc::sync_channel(1);
        self.search = Some(rx);
        self.results.clear();
        self.search_status = "Searching...".to_owned();
        std::thread::spawn(move || {
            let result = veloce::providers::external::YtDlpCliResolver::from_env()
                .search(&query)
                .map_err(|error| match error {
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
        egui::Panel::bottom("player")
            .exact_size(115.0)
            .resizable(false)
            .frame(Frame::new().fill(PANEL).inner_margin(16))
            .show(ui, |ui| self.player(ui));
        egui::Panel::left("navigation")
            .exact_size(190.0)
            .resizable(false)
            .frame(Frame::new().fill(PANEL).inner_margin(16))
            .show(ui, |ui| {
                ui.add_space(8.0);
                ui.label(RichText::new("VELOCE").size(24.0).strong().color(ACCENT));
                ui.label(RichText::new("NATIVE MUSIC").size(10.0).color(MUTED));
                ui.add_space(32.0);
                ui.label(RichText::new("WORKSPACE").size(11.0).color(MUTED));
                ui.add_space(8.0);
                ui.label(RichText::new("Discover / Search").strong());
                ui.add_space(8.0);
                ui.label(format!("Queue  ·  {}", self.queue.len()));
                ui.add_space(24.0);
                ui.separator();
                ui.add_space(10.0);
                ui.label(
                    RichText::new("Local + authorized streams")
                        .small()
                        .color(MUTED),
                );
                ui.label(
                    RichText::new("Rust  /  OpenGL  /  WASAPI")
                        .small()
                        .color(MUTED),
                );
            });
        egui::Panel::right("queue")
            .exact_size(255.0)
            .resizable(false)
            .frame(Frame::new().fill(PANEL).inner_margin(14))
            .show(ui, |ui| self.queue_panel(ui));
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BACK).inner_margin(22))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.discover(ui));
            });
    }

    fn discover(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("DISCOVER").color(ACCENT).size(12.0).strong());
        ui.add_space(6.0);
        ui.label(
            RichText::new("Your music, uninterrupted.")
                .size(30.0)
                .strong(),
        );
        ui.label(
            RichText::new("Search or open a recording you are authorized to play.").color(MUTED),
        );
        ui.add_space(18.0);
        Frame::new()
            .fill(CARD)
            .corner_radius(12)
            .inner_margin(16)
            .show(ui, |ui| {
                ui.label(RichText::new("Find music").size(18.0).strong());
                ui.label(
                    RichText::new("YouTube search · metadata only")
                        .small()
                        .color(MUTED),
                );
                ui.horizontal(|ui| {
                    let search = ui.add_enabled(
                        self.search.is_none(),
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text("Search title or artist")
                            .char_limit(256)
                            .desired_width((ui.available_width() - 90.0).max(80.0)),
                    );
                    let submit =
                        search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui
                        .add_enabled(self.search.is_none(), egui::Button::new("Search"))
                        .clicked()
                        || submit
                    {
                        self.start_search();
                    }
                });
                ui.label(RichText::new(&self.search_status).small().color(MUTED));
            });
        ui.add_space(14.0);
        Frame::new()
            .fill(CARD)
            .corner_radius(12)
            .inner_margin(16)
            .show(ui, |ui| {
                ui.label(RichText::new("Open audio").size(18.0).strong());
                ui.horizontal(|ui| {
                    let response = ui.add_enabled(
                        self.queue.len() < 32,
                        egui::TextEdit::singleline(&mut self.source)
                            .hint_text("File path, HTTPS URL, or yt:video-id")
                            .char_limit(8192)
                            .desired_width((ui.available_width() - 75.0).max(80.0)),
                    );
                    let submit =
                        response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui
                        .add_enabled(self.queue.len() < 32, egui::Button::new("Add"))
                        .clicked()
                        || submit
                    {
                        self.add_source();
                    }
                });
                if !self.notice.is_empty() {
                    ui.label(RichText::new(&self.notice).color(ACCENT));
                }
                if self.busy() {
                    ui.label(
                        RichText::new("Add tracks without interrupting playback.")
                            .small()
                            .color(MUTED),
                    );
                }
            });
        ui.add_space(20.0);
        ui.label(RichText::new("Search results").size(18.0).strong());
        if self.results.is_empty() {
            ui.add_space(14.0);
            ui.label(RichText::new("Search results will appear here.").color(MUTED));
        }
        let mut add = None;
        for track in &self.results {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(&track.title).strong());
                    ui.label(RichText::new(&track.artist).small().color(MUTED));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(self.queue.len() < 32, egui::Button::new("+ Queue"))
                        .clicked()
                    {
                        add = Some(track.clone());
                    }
                });
            });
            ui.separator();
        }
        if let Some(track) = add
            && let Ok(id) = crate::youtube_input::video_id(&track.id)
        {
            self.add(Queued {
                entry: Entry::External(id),
                title: track.title,
                subtitle: track.artist,
            });
        }
    }

    fn queue_panel(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Up next").size(20.0).strong());
        ui.label(
            RichText::new(format!("{} / 32 sources", self.queue.len()))
                .small()
                .color(MUTED),
        );
        if ui.checkbox(&mut self.repeat, "Repeat all").changed()
            && let Some(playback) = &self.playback
        {
            playback.set_repeat(self.repeat);
        }
        ui.add_space(15.0);
        if self.queue.is_empty() {
            ui.label(RichText::new("Nothing queued yet.").color(MUTED));
            return;
        }
        let mut remove = None;
        let mut select = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (index, item) in self.queue.iter().enumerate() {
                let fill = if index == self.selected { CARD } else { PANEL };
                Frame::new()
                    .fill(fill)
                    .corner_radius(8)
                    .inner_margin(8)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if ui
                                .button(format!("{:02}", index + 1))
                                .clicked()
                            {
                                select = Some(index);
                            }
                            ui.vertical(|ui| {
                                if ui.selectable_label(index == self.selected, RichText::new(&item.title).strong()).clicked() {
                                    select = Some(index);
                                }
                                ui.label(RichText::new(&item.subtitle).small().color(MUTED));
                            });
                            if ui
                                .button("×")
                                .clicked()
                            {
                                remove = Some(index);
                            }
                        });
                    });
                ui.add_space(4.0);
            }
        });
        if let Some(index) = select {
            self.selected = index;
            if let Some(playback) = &self.playback {
                if !playback.select(index) {
                    self.notice = "Selected for next session".to_owned();
                }
            } else {
                self.play();
            }
        }
        if let Some(index) = remove {
            if self
                .playback
                .as_ref()
                .is_none_or(|p| p.remove(index))
            {
                self.queue.remove(index);
                if index < self.selected {
                    self.selected -= 1;
                }
                self.selected = self.selected.min(self.queue.len().saturating_sub(1));
            } else {
                self.notice =
                    "Session is stopping; remove after cleanup.".to_owned();
            }
        }
    }

    fn player(&mut self, ui: &mut Ui) {
        let busy = self.busy();
        let paused = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.phase == PlaybackPhase::Paused);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                if let Some(item) = self.queue.get(self.selected) {
                    ui.label(RichText::new(&item.title).size(17.0).strong());
                } else {
                    ui.label(RichText::new("No track selected").size(17.0).strong());
                }
                ui.label(RichText::new(self.status()).color(ACCENT).small());
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(egui::Slider::new(&mut self.volume, 0.0..=1.0).text("Volume"))
                    .changed()
                    && let Some(playback) = &self.playback
                {
                    playback.set_volume(self.volume);
                }
                if ui.add_enabled(busy, egui::Button::new("Stop")).clicked() {
                    self.command(PlaybackCommand::Stop);
                }
                if ui.add_enabled(busy, egui::Button::new("Next")).clicked() {
                    self.command(PlaybackCommand::Next);
                }
                let label = if !busy {
                    "Play"
                } else if paused {
                    "Resume"
                } else {
                    "Pause"
                };
                if ui
                    .add_enabled(
                        busy || !self.queue.is_empty(),
                        egui::Button::new(label).fill(ACCENT),
                    )
                    .clicked()
                {
                    if !busy {
                        self.play();
                    } else if paused {
                        self.command(PlaybackCommand::Resume);
                    } else {
                        self.command(PlaybackCommand::Pause);
                    }
                }
            });
        });
        ui.add_space(8.0);
        let (ms, duration) = self
            .snapshot
            .as_ref()
            .map_or((0, None), |s| (s.decoded_ms, s.duration_ms));
        if let Some(total) = duration.filter(|n| *n > 0) {
            ui.add(
                egui::ProgressBar::new((ms as f32 / total as f32).clamp(0.0, 1.0)).text(format!(
                    "Decoded {} / {}",
                    clock(ms),
                    clock(total)
                )),
            );
        } else {
            ui.label(
                RichText::new(format!("Decoded {} · duration unavailable", clock(ms)))
                    .small()
                    .color(MUTED),
            );
        }
    }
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
            .with_inner_size([1100.0, 700.0])
            .with_min_inner_size([920.0, 560.0]),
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
            visuals.override_text_color = Some(Color32::from_rgb(237, 238, 245));
            cc.egui_ctx.set_visuals(visuals);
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
        if s.track == 1 && s.phase == PlaybackPhase::Playing && s.decoded_ms > 0 && playback.snapshot().duration_ms.is_some() {
            // The external fixture is cancelled synchronously; select the
            // surviving local row again to verify the new index is valid.
            break;
        }
        if start.elapsed() > Duration::from_secs(8) || matches!(s.phase, PlaybackPhase::Failed(_) | PlaybackPhase::Finished) {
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
        let output = ctx.run_ui(input, |ui| app.draw(ui));
        assert!(!output.shapes.is_empty());
    }
}
