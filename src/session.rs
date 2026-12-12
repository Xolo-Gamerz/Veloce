//! Single-output interactive streaming queue. No overlapping resolver jobs.
use rodio::{Decoder, OutputStreamBuilder, Sink, Source, buffer::SamplesBuffer};
use std::io::{self, Read};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use veloce::providers::external::{PipeAudioReader, YtDlpCliResolver};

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
    reader: Option<PipeAudioReader>,
    sink: Option<Arc<Sink>>,
}

#[derive(Default)]
struct Control {
    state: Mutex<State>,
    changed: Condvar,
}

impl Control {
    fn begin(&self, track: usize) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.action == Action::Quit {
            return false;
        }
        *state = State {
            track,
            ..State::default()
        };
        true
    }

    fn attach_reader(&self, reader: PipeAudioReader) {
        let mut state = self.state.lock().unwrap();
        if state.action != Action::Run {
            reader.cancel();
        }
        state.reader = Some(reader);
    }

    fn attach_sink(&self, sink: Arc<Sink>) {
        let mut state = self.state.lock().unwrap();
        if state.action != Action::Run {
            sink.stop();
        } else if state.paused {
            sink.pause();
        }
        state.sink = Some(sink);
    }

    fn command(&self, command: &str) {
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
                if let Some(reader) = &state.reader {
                    reader.cancel();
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
                println!("session_command=invalid");
                return;
            }
        }
        println!(
            "session_command={command} track={} paused={} action={:?}",
            state.track, state.paused, state.action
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
        state.reader = None;
        state.sink = None;
        state.track = 0;
        state.paused = false;
        state.action
    }
}

fn read_commands(control: Arc<Control>) {
    // Bounded line parser: a malformed/long command cannot allocate unbounded RAM.
    let mut input = io::stdin().lock();
    let mut line = [0; 64];
    let mut used = 0;
    let mut overflow = false;
    let mut byte = [0];
    while matches!(input.read(&mut byte), Ok(1)) {
        if byte[0] == b'\n' {
            if !overflow {
                if let Ok(command) = std::str::from_utf8(&line[..used]) {
                    control.command(command.trim());
                    if control.action() == Action::Quit {
                        break;
                    }
                }
            } else {
                println!("session_command=invalid");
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

fn play_track(
    control: &Control,
    reader: PipeAudioReader,
    device: Option<&rodio::mixer::Mixer>,
) -> crate::Result<Option<f64>> {
    let mut source = Decoder::builder()
        .with_data(reader)
        .with_hint("m4a")
        .with_seekable(false)
        .build()?;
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
        if samples.iter().any(|s| !s.is_finite()) {
            return Err("invalid PCM".into());
        }
        {
            let state = control.state.lock().unwrap();
            if state.action != Action::Run {
                return Ok(None);
            }
            sink.append(SamplesBuffer::new(channels, rate, samples));
        }
        if count == 0 {
            println!("session_first_pcm=pass");
        }
        count += len as u64;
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
    Ok(Some(count as f64 / (f64::from(rate) * f64::from(channels))))
}

pub fn run(ids: &[String], headless: bool) -> crate::Result<()> {
    let output = if headless {
        None
    } else {
        Some(OutputStreamBuilder::open_default_stream()?)
    };
    let device = output.as_ref().map(|stream| stream.mixer());
    let control = Arc::new(Control::default());
    let input_control = control.clone();
    std::thread::spawn(move || read_commands(input_control));
    let resolver = YtDlpCliResolver::from_env();
    let mut completed = 0;
    let mut skipped = 0;
    println!(
        "session_ready tracks={} mode={}",
        ids.len(),
        if headless { "headless" } else { "device" }
    );
    for (index, id) in ids.iter().enumerate() {
        if !control.begin(index + 1) {
            break;
        }
        let started = Instant::now();
        println!("session_track_open={}", index + 1);
        let mut pipe = resolver.stream_authorized_audio(id)?;
        let reader = pipe.reader();
        control.attach_reader(reader.clone());
        let result = play_track(&control, reader, device);
        // A command can interrupt decoder probing, active reads or PCM draining.
        // Never drain a cancelled stream, and never resolve a successor before
        // the previous job has been killed/reaped.
        let transfer = if control.action() == Action::Run {
            match &result {
                Ok(Some(_)) => Some(pipe.finish()),
                Err(_) if pipe.reader().producer_eof() => Some(pipe.finish()),
                _ => None,
            }
        } else {
            None
        };
        drop(pipe);
        match control.end() {
            Action::Quit => {
                println!("session_track_cancelled={}", index + 1);
                break;
            }
            Action::Skip => {
                skipped += 1;
                println!("session_track_skipped={}", index + 1);
            }
            Action::Run => {
                let duration = match transfer {
                    Some(result) => result?.0,
                    None => {
                        return Err(result
                            .err()
                            .unwrap_or_else(|| "session ended without transfer completion".into()));
                    }
                };
                let decoded = result?.ok_or("session ended without PCM")?;
                crate::validate_duration(duration, decoded)?;
                completed += 1;
                println!(
                    "session_track_complete={} decoded_seconds={decoded:.3} wall_ms={}",
                    index + 1,
                    started.elapsed().as_millis()
                );
            }
        }
    }
    println!(
        "session_finished completed={completed} skipped={skipped} quit={}",
        control.action() == Action::Quit
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_is_track_scoped_but_quit_is_session_scoped() {
        let control = Control::default();
        assert!(control.begin(1));
        control.command("pause");
        assert!(control.state.lock().unwrap().paused);
        control.command("resume");
        assert!(control.wait_running());
        control.command("skip");
        assert!(!control.wait_running());
        assert_eq!(control.end(), Action::Skip);
        assert!(control.begin(2));
        assert!(control.wait_running());
        control.command("quit");
        assert_eq!(control.end(), Action::Quit);
        assert!(!control.begin(3));
    }
}
