//! Single-output interactive streaming queue. At most one audio resolver job.
use crate::media::{self, Cancel, Entry};
use crate::queue::MediaInput;
use rodio::{Decoder, OutputStreamBuilder, Sink, Source, buffer::SamplesBuffer};
use serde_json::{Value, json};
use std::io::{self, Read};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Action {
    #[default]
    Run,
    Skip,
    Quit,
}

#[derive(Default)]
struct State {
    action: Action,
    paused: bool,
    track: usize,
    cancel: Option<Cancel>,
    decoded_ms: u64,
    duration_ms: Option<u64>,
    phase: &'static str,
    sink: Option<Arc<Sink>>,
}

#[derive(Default)]
struct Control {
    state: Mutex<State>,
    changed: Condvar,
    structured: bool,
    gui: bool,
    volume: Mutex<Option<f32>>,
}

impl Control {
    fn begin(&self, track: usize) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.action == Action::Quit {
            return false;
        }
        *state = State {
            track,
            phase: "opening",
            ..State::default()
        };
        true
    }

    fn attach_cancel(&self, cancel: Cancel) {
        let mut state = self.state.lock().unwrap();
        if state.action != Action::Run {
            cancel.cancel();
        }
        state.cancel = Some(cancel);
    }

    fn emit(&self, legacy: String, mut event: Value) {
        if self.gui {
            return;
        }
        if self.structured {
            event["version"] = json!(1);
            println!("{event}");
        } else {
            println!("{legacy}");
        }
    }

    fn invalid(&self) {
        self.emit(
            "session_command=invalid".into(),
            json!({"event":"command_rejected","reason":"invalid_command"}),
        );
    }

    fn attach_sink(&self, sink: Arc<Sink>) {
        let mut state = self.state.lock().unwrap();
        if state.action != Action::Run {
            sink.stop();
        } else if state.paused {
            sink.pause();
        }
        sink.set_volume(self.volume.lock().unwrap().unwrap_or(1.0));
        state.sink = Some(sink);
    }

    fn command(&self, command: &str, id: Option<u64>) {
        let mut state = self.state.lock().unwrap();
        match command {
            "quit" | "skip" => {
                if command == "quit" {
                    state.action = Action::Quit;
                } else if state.track != 0 && state.action == Action::Run {
                    state.action = Action::Skip;
                }
                state.paused = false;
                if let Some(sink) = &state.sink {
                    sink.stop();
                }
                if let Some(cancel) = &state.cancel {
                    cancel.cancel();
                }
            }
            "pause" | "resume" if state.track != 0 && state.action == Action::Run => {
                state.paused = command == "pause";
                if let Some(sink) = &state.sink {
                    if state.paused {
                        sink.pause();
                    } else {
                        sink.play();
                    }
                }
            }
            "pause" | "resume" | "status" => {}
            _ => {
                self.invalid();
                return;
            }
        }
        self.emit(
            format!("session_command={command} track={} paused={} action={:?}", state.track, state.paused, state.action),
            json!({"event":"command_ack","id":id,"command":command,"track":state.track,
                "paused":state.paused,"phase":if state.track == 0 {"idle"} else {state.phase},
                "action":format!("{:?}",state.action).to_lowercase(),"decoded_ms":state.decoded_ms}),
        );
        self.changed.notify_all();
    }

    fn action(&self) -> Action {
        self.state.lock().unwrap().action
    }

    fn wait_running(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        while state.paused && state.action == Action::Run {
            state = self.changed.wait(state).unwrap();
        }
        state.action == Action::Run
    }

    // A paced headless block consumes wall time only while not paused.
    fn wait_playback(&self, mut remaining: Duration) -> bool {
        let mut state = self.state.lock().unwrap();
        while state.action == Action::Run {
            if state.paused {
                state = self.changed.wait(state).unwrap();
            } else if remaining.is_zero() {
                return true;
            } else {
                let start = Instant::now();
                state = self.changed.wait_timeout(state, remaining).unwrap().0;
                remaining = remaining.saturating_sub(start.elapsed());
            }
        }
        false
    }

    fn end(&self) -> Action {
        let mut state = self.state.lock().unwrap();
        state.cancel = None;
        state.sink = None;
        state.track = 0;
        state.decoded_ms = 0;
        state.duration_ms = None;
        state.phase = "idle";
        state.paused = false;
        state.action
    }
}

fn read_commands(control: Arc<Control>) {
    // Bounded line parser: a malformed/long command cannot allocate unbounded RAM.
    let mut input = io::stdin().lock();
    let mut line = [0; 512];
    let mut used = 0;
    let mut overflow = false;
    let mut byte = [0];
    while matches!(input.read(&mut byte), Ok(1)) {
        if byte[0] == b'\n' {
            if !overflow {
                if let Ok(command) = std::str::from_utf8(&line[..used]) {
                    if control.structured {
                        match serde_json::from_str::<Value>(command) {
                            Ok(value) => match (value["cmd"].as_str(), value["id"].as_u64()) {
                                (Some(cmd), Some(id)) => control.command(cmd, Some(id)),
                                _ => control.invalid(),
                            },
                            Err(_) => control.invalid(),
                        }
                    } else {
                        control.command(command.trim(), None);
                    }
                    if control.action() == Action::Quit {
                        break;
                    }
                } else {
                    control.invalid();
                }
            } else {
                control.invalid();
            }
            used = 0;
            overflow = false;
        } else if used < line.len() {
            line[used] = byte[0];
            used += 1;
        } else {
            overflow = true;
        }
    }
    // EOF leaves the queue running; a process without stdin is still usable.
}

struct Decoded {
    seconds: f64,
    samples: u64,
    fingerprint: u64,
    declared_duration: Option<f64>,
}

fn play_track(
    control: &Control,
    reader: Box<dyn MediaInput>,
    byte_len: Option<u64>,
    hint: Option<&str>,
    device: Option<&rodio::mixer::Mixer>,
) -> crate::Result<Option<Decoded>> {
    let mut builder = Decoder::builder().with_data(reader);
    if let Some(byte_len) = byte_len {
        builder = builder.with_byte_len(byte_len);
    }
    if let Some(hint) = hint {
        builder = builder.with_hint(hint);
    }
    let mut source = builder.build()?;
    let declared_duration = source
        .total_duration()
        .map(|d| d.as_secs_f64())
        .filter(|d| *d > 0.0);
    control.state.lock().unwrap().duration_ms =
        declared_duration.map(|seconds| (seconds * 1000.0) as u64);
    let rate = source.sample_rate();
    let channels = source.channels();
    if !(1..=8).contains(&channels) || !(8_000..=192_000).contains(&rate) {
        return Err("unsupported sample rate or channel count".into());
    }
    let block = (rate as usize / 4) * usize::from(channels);
    let (mixer, mut rendered) = rodio::mixer::mixer(channels, rate);
    let sink = Arc::new(Sink::connect_new(device.unwrap_or(&mixer)));
    if device.is_some() {
        control.attach_sink(sink.clone());
    }
    let mut count = 0u64;
    let mut fingerprint = 0xcbf29ce484222325u64;
    loop {
        if !control.wait_running() {
            return Ok(None);
        }
        if device.is_some() && sink.len() >= 4 {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        let samples: Vec<_> = source.by_ref().take(block).collect();
        if !control.wait_running() {
            return Ok(None);
        }
        if samples.is_empty() {
            break;
        }
        let len = samples.len();
        for sample in &samples {
            if !sample.is_finite() {
                return Err("invalid PCM".into());
            }
            // A deterministic regression fingerprint, not a cryptographic digest.
            fingerprint = (fingerprint ^ u64::from(sample.to_bits())).wrapping_mul(0x100000001b3);
        }
        {
            let mut state = control.state.lock().unwrap();
            while state.paused && state.action == Action::Run {
                state = control.changed.wait(state).unwrap();
            }
            if state.action != Action::Run {
                return Ok(None);
            }
            sink.append(SamplesBuffer::new(channels, rate, samples));
            let first = count == 0;
            count += len as u64;
            state.decoded_ms =
                (count as f64 * 1000.0 / (f64::from(rate) * f64::from(channels))) as u64;
            state.phase = "playing";
            if first {
                control.emit("session_first_pcm=pass".into(), json!({"event":"first_pcm","track":state.track,"rate":rate,"channels":channels}));
            }
        }
        if device.is_none() {
            for _ in 0..len {
                rendered.next().ok_or("headless mixer stopped early")?;
            }
            let seconds = len as f64 / (f64::from(rate) * f64::from(channels));
            if !control.wait_playback(Duration::from_secs_f64(seconds)) {
                return Ok(None);
            }
        }
    }
    if device.is_some() {
        while !sink.empty() {
            if !control.wait_running() {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    if control.action() != Action::Run {
        return Ok(None);
    }
    if count == 0 {
        return Err("no audio decoded".into());
    }
    Ok(Some(Decoded {
        seconds: count as f64 / (f64::from(rate) * f64::from(channels)),
        samples: count,
        fingerprint,
        declared_duration,
    }))
}

fn run_track(
    control: &Control,
    entry: &Entry,
    device: Option<&rodio::mixer::Mixer>,
) -> crate::Result<Option<(Decoded, media::Finished)>> {
    let media::Prepared {
        reader,
        byte_len,
        hint,
        mut completion,
    } = media::open(entry, control.gui, |cancel| control.attach_cancel(cancel))?;
    let decoded = play_track(control, reader, byte_len, hint, device);
    if control.action() != Action::Run {
        return Ok(None);
    }
    let finished = completion.finish(matches!(&decoded, Ok(Some(_))))?;
    let Some(decoded) = decoded? else {
        return Ok(None);
    };
    if let Some(duration) = finished.expected_duration.or(decoded.declared_duration) {
        crate::validate_duration(duration, decoded.seconds)?;
    }
    Ok(Some((decoded, finished)))
}

pub fn run(ids: &[String], headless: bool) -> crate::Result<()> {
    let entries: Vec<_> = ids.iter().cloned().map(Entry::External).collect();
    run_entries(&entries, headless, false)
}

pub fn run_entries(entries: &[Entry], headless: bool, structured: bool) -> crate::Result<()> {
    let output = if headless {
        None
    } else {
        Some(OutputStreamBuilder::open_default_stream()?)
    };
    let device = output.as_ref().map(|stream| stream.mixer());
    let control = Arc::new(Control {
        structured,
        ..Control::default()
    });
    let input_control = control.clone();
    std::thread::spawn(move || read_commands(input_control));
    let mut completed = 0;
    let mut skipped = 0;
    let mode = if headless { "headless" } else { "device" };
    control.emit(
        format!("session_ready tracks={} mode={mode}", entries.len()),
        json!({"event":"ready","tracks":entries.len(),"mode":mode}),
    );
    for (index, entry) in entries.iter().enumerate() {
        let track = index + 1;
        if !control.begin(track) {
            break;
        }
        let started = Instant::now();
        control.emit(
            format!("session_track_open={track}"),
            json!({"event":"track_open","track":track,"source":entry.kind()}),
        );
        // The entire source adapter, decoder and sink are dropped before
        // acknowledging completion or opening another track.
        let result = run_track(&control, entry, device);
        let action = control.end();
        match action {
            Action::Quit => {
                control.emit(
                    format!("session_track_cancelled={track}"),
                    json!({"event":"track_cancelled","track":track}),
                );
                break;
            }
            Action::Skip => {
                skipped += 1;
                control.emit(
                    format!("session_track_skipped={track}"),
                    json!({"event":"track_skipped","track":track}),
                );
            }
            Action::Run => {
                let (decoded, finished) = match result {
                    Ok(Some(result)) => result,
                    Ok(None) => return Err("session ended without PCM".into()),
                    Err(error) => {
                        let kind = error
                            .downcast_ref::<io::Error>()
                            .map(|error| format!("{:?}", error.kind()));
                        control.emit(format!("session_track_error={track}"), json!({"event":"track_error","track":track,"source":entry.kind(),"io_kind":kind,"reason":"playback_failed"}));
                        return if structured {
                            Err("engine track failed".into())
                        } else {
                            Err(error)
                        };
                    }
                };
                completed += 1;
                let wall_ms = started.elapsed().as_millis();
                let verified = finished
                    .expected_duration
                    .or(decoded.declared_duration)
                    .is_some();
                control.emit(
                    format!("session_track_complete={track} decoded_seconds={:.3} wall_ms={wall_ms}",decoded.seconds),
                    json!({"event":"track_complete","track":track,"decoded_seconds":decoded.seconds,
                        "samples":decoded.samples,"pcm_fingerprint":format!("{:016x}",decoded.fingerprint),
                        "duration_verified":verified,"wall_ms":wall_ms,"transport":finished.metrics}),
                );
            }
        }
        if structured {
            control.emit(
                String::new(),
                json!({"event":"resources","track":track,"player":crate::windows::snapshot()?}),
            );
        }
    }
    let quit = control.action() == Action::Quit;
    control.emit(
        format!("session_finished completed={completed} skipped={skipped} quit={quit}"),
        json!({"event":"finished","completed":completed,"skipped":skipped,"quit":quit}),
    );
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackCommand {
    Pause,
    Resume,
    Next,
    Previous,
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaybackPhase {
    Opening,
    Playing,
    Paused,
    Recovering,
    Stopping,
    Finished,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct PlaybackSnapshot {
    pub track: usize,
    pub decoded_ms: u64,
    pub duration_ms: Option<u64>,
    pub phase: PlaybackPhase,
}

const MAX_GUI_QUEUE: usize = 32;

struct LiveQueue {
    entries: Vec<Entry>,
    current: usize,
    jump: Option<usize>,
    repeat: bool,
    accepting: bool,
}

impl LiveQueue {
    fn previous(&self) -> usize {
        let current = self.jump.unwrap_or(self.current);
        if current > 0 {
            current - 1
        } else if self.repeat {
            self.entries.len().saturating_sub(1)
        } else {
            0
        }
    }

    fn advance(&mut self) -> bool {
        if let Some(index) = self.jump.take() {
            self.current = index;
            return true;
        }
        if self.current + 1 < self.entries.len() {
            self.current += 1;
            true
        } else if self.repeat && !self.entries.is_empty() {
            self.current = 0;
            true
        } else {
            self.accepting = false;
            false
        }
    }

    fn append(&mut self, entry: Entry) -> bool {
        if !self.accepting || self.entries.len() >= MAX_GUI_QUEUE {
            return false;
        }
        self.entries.push(entry);
        true
    }

    // Return whether the current source was removed. The caller handles
    // cancellation and an explicit jump to the successor under the same lock.
    fn remove(&mut self, index: usize) -> Option<bool> {
        if !self.accepting || index >= self.entries.len() {
            return None;
        }
        let removed_current = index == self.current;
        self.entries.remove(index);
        self.jump = self.jump.and_then(|target| {
            if target == index {
                None
            } else {
                Some(target - usize::from(target > index))
            }
        });
        if index < self.current {
            self.current -= 1;
        }
        Some(removed_current)
    }
}

pub struct GuiPlayback {
    control: Arc<Control>,
    outcome: Arc<Mutex<Option<PlaybackPhase>>>,
    queue: Arc<Mutex<LiveQueue>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl GuiPlayback {
    pub fn start(
        mut entries: Vec<Entry>,
        start_index: usize,
        repeat: bool,
        volume: f32,
        headless: bool,
    ) -> Self {
        entries.truncate(MAX_GUI_QUEUE);
        let current = start_index.min(entries.len().saturating_sub(1));
        let queue = Arc::new(Mutex::new(LiveQueue {
            entries,
            current,
            jump: None,
            repeat,
            accepting: true,
        }));
        let control = Arc::new(Control {
            gui: true,
            volume: Mutex::new(Some(volume.clamp(0.0, 1.0))),
            ..Control::default()
        });
        let outcome = Arc::new(Mutex::new(None));
        let c = control.clone();
        let o = outcome.clone();
        let q = queue.clone();
        let worker = std::thread::spawn(move || {
            let result = run_gui_queue(&c, &q, headless);
            q.lock().unwrap().accepting = false;
            let phase = match result {
                Ok(()) => PlaybackPhase::Finished,
                Err(error) => {
                    let reason = if let Some(provider) =
                        error.downcast_ref::<veloce::providers::ProviderError>()
                    {
                        format!("{provider:?}")
                    } else if let Some(io) = error.downcast_ref::<io::Error>() {
                        format!("Media I/O: {:?}", io.kind())
                    } else {
                        "Audio source or output device unavailable".to_owned()
                    };
                    PlaybackPhase::Failed(reason)
                }
            };
            *o.lock().unwrap() = Some(phase);
        });
        Self {
            control,
            outcome,
            queue,
            worker: Some(worker),
        }
    }

    pub fn append(&self, entry: Entry) -> bool {
        self.queue.lock().unwrap().append(entry)
    }

    // Queue -> control is the lock order used by both the worker and UI.
    // Selection is an explicit transition, not a separate playback session.
    pub fn select(&self, index: usize) -> bool {
        let mut queue = self.queue.lock().unwrap();
        if !queue.accepting || index >= queue.entries.len() || self.control.action() == Action::Quit
        {
            return false;
        }
        if self.control.state.lock().unwrap().track == 0 {
            queue.current = index;
            queue.jump = None;
        } else {
            queue.jump = Some(index);
            self.control.command("skip", None);
        }
        true
    }

    pub fn remove(&self, index: usize) -> bool {
        let mut queue = self.queue.lock().unwrap();
        if self.control.action() == Action::Quit {
            return false;
        }
        let Some(removed_current) = queue.remove(index) else {
            return false;
        };
        if removed_current {
            if queue.entries.is_empty()
                || (queue.current >= queue.entries.len() && !queue.repeat && queue.jump.is_none())
            {
                queue.accepting = false;
                queue.current = queue.entries.len().saturating_sub(1);
                self.control.command("quit", None);
            } else {
                let target = queue
                    .jump
                    .take()
                    .unwrap_or(if queue.current < queue.entries.len() {
                        queue.current
                    } else {
                        0
                    });
                queue.current = target;
                if self.control.state.lock().unwrap().track != 0 {
                    queue.jump = Some(target);
                    self.control.command("skip", None);
                }
            }
        }
        true
    }

    pub fn set_repeat(&self, repeat: bool) {
        self.queue.lock().unwrap().repeat = repeat;
    }

    pub fn command(&self, command: PlaybackCommand) {
        if command == PlaybackCommand::Previous {
            let mut queue = self.queue.lock().unwrap();
            if queue.accepting && !queue.entries.is_empty() && self.control.action() != Action::Quit
            {
                let index = queue.previous();
                if self.control.state.lock().unwrap().track == 0 {
                    queue.current = index;
                    queue.jump = None;
                } else {
                    queue.jump = Some(index);
                    self.control.command("skip", None);
                }
            }
            return;
        }
        self.control.command(
            match command {
                PlaybackCommand::Pause => "pause",
                PlaybackCommand::Resume => "resume",
                PlaybackCommand::Next => "skip",
                PlaybackCommand::Previous => unreachable!(),
                PlaybackCommand::Stop => "quit",
            },
            None,
        );
    }

    pub fn set_volume(&self, value: f32) {
        let state = self.control.state.lock().unwrap();
        let value = value.clamp(0.0, 1.0);
        *self.control.volume.lock().unwrap() = Some(value);
        if let Some(sink) = &state.sink {
            sink.set_volume(value);
        }
    }

    pub fn snapshot(&self) -> PlaybackSnapshot {
        let queue = self.queue.lock().unwrap();
        let state = self.control.state.lock().unwrap();
        let phase = self.outcome.lock().unwrap().clone().unwrap_or_else(|| {
            if state.action == Action::Quit {
                PlaybackPhase::Stopping
            } else if state.action == Action::Skip {
                PlaybackPhase::Opening
            } else if state.paused {
                PlaybackPhase::Paused
            } else if state.cancel.as_ref().is_some_and(Cancel::recovering) {
                PlaybackPhase::Recovering
            } else if state.phase == "playing" {
                PlaybackPhase::Playing
            } else {
                PlaybackPhase::Opening
            }
        });
        PlaybackSnapshot {
            track: if state.track == 0 || queue.entries.is_empty() {
                0
            } else {
                queue.current + 1
            },
            decoded_ms: state.decoded_ms,
            duration_ms: state.duration_ms,
            phase,
        }
    }
}

impl Drop for GuiPlayback {
    fn drop(&mut self) {
        self.command(PlaybackCommand::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run_gui_queue(control: &Control, queue: &Mutex<LiveQueue>, headless: bool) -> crate::Result<()> {
    let output = if headless {
        None
    } else {
        Some(OutputStreamBuilder::open_default_stream()?)
    };
    let device = output.as_ref().map(|stream| stream.mixer());
    loop {
        let entry = {
            let q = queue.lock().unwrap();
            let Some(entry) = q.entries.get(q.current) else {
                break;
            };
            if !control.begin(q.current + 1) {
                break;
            }
            entry.clone()
        };
        let result = run_track(control, &entry, device);
        let mut q = queue.lock().unwrap();
        match control.end() {
            Action::Quit => break,
            Action::Skip => {}
            Action::Run => {
                let Some(_) = result? else {
                    return Err("track ended without PCM".into());
                };
            }
        }
        if !q.advance() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutable_queue_wraps_and_adjusts_indices() {
        let mut queue = LiveQueue {
            entries: vec![Entry::File("a.wav".into()), Entry::File("b.wav".into())],
            current: 0,
            jump: None,
            repeat: true,
            accepting: true,
        };
        assert_eq!(queue.previous(), 1);
        queue.repeat = false;
        assert_eq!(queue.previous(), 0);
        queue.repeat = true;
        assert!(queue.append(Entry::File("c.wav".into())));
        assert_eq!(queue.remove(1), Some(false));
        assert!(queue.advance());
        assert_eq!(queue.current, 1);
        assert!(matches!(&queue.entries[1], Entry::File(path) if path == "c.wav"));
        assert!(queue.advance());
        assert_eq!(queue.current, 0);
        queue.repeat = false;
        assert!(queue.advance());
        assert!(!queue.advance());
        assert!(!queue.append(Entry::File("late.wav".into())));
        let mut queue = LiveQueue {
            entries: vec![
                Entry::File("a.wav".into()),
                Entry::File("b.wav".into()),
                Entry::File("c.wav".into()),
            ],
            current: 1,
            jump: Some(2),
            repeat: true,
            accepting: true,
        };
        assert_eq!(queue.remove(0), Some(false));
        assert_eq!(queue.current, 0);
        assert_eq!(queue.jump, Some(1));
        assert!(queue.advance());
        assert_eq!(queue.current, 1);
        assert!(matches!(&queue.entries[1], Entry::File(path) if path == "c.wav"));
    }

    #[test]
    fn skip_is_track_scoped_but_quit_is_session_scoped() {
        let control = Control::default();
        assert!(control.begin(1));
        control.command("pause", None);
        assert!(control.state.lock().unwrap().paused);
        control.command("resume", None);
        assert!(control.wait_running());
        control.command("skip", None);
        assert!(!control.wait_running());
        assert_eq!(control.end(), Action::Skip);
        assert!(control.begin(2));
        assert!(control.wait_running());
        control.command("quit", None);
        assert_eq!(control.end(), Action::Quit);
        assert!(!control.begin(3));
    }
}
