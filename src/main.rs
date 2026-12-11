mod range;

use std::error::Error;
use std::ffi::OsStr;
use std::path::Path;

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("veloce: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let usage = "Veloce 0.1.0\nUsage: veloce play <file.wav|https://host/file.wav>";
    match args.next().as_deref().and_then(OsStr::to_str) {
        None | Some("--help" | "-h") => println!("{usage}"),
        Some("--version" | "-V") => println!("veloce {}", env!("CARGO_PKG_VERSION")),
        Some("play") => {
            let input = args.next().ok_or("play requires a WAV file or URL")?;
            if args.next().is_some() {
                return Err("play accepts one input".into());
            }
            if let Some(url) = input
                .to_str()
                .filter(|arg| arg.starts_with("https://") || arg.starts_with("http://"))
            {
                play(range::RangeReader::open(url)?)?;
            } else {
                play(std::fs::File::open(Path::new(&input))?)?;
            }
        }
        _ => return Err(usage.into()),
    }
    Ok(())
}

#[cfg(windows)]
fn play(
    input: impl std::io::Read + std::io::Seek + Send + Sync + 'static,
) -> Result<(), Box<dyn Error>> {
    use rodio::{Decoder, OutputStreamBuilder, Sink, Source, buffer::SamplesBuffer};
    use std::time::Duration;

    let mut source = Decoder::try_from(std::io::BufReader::new(input))?;
    let channels = source.channels();
    let rate = source.sample_rate();
    if !(1..=8).contains(&channels) || !(8_000..=192_000).contains(&rate) {
        return Err("unsupported WAV sample rate or channel count".into());
    }
    let samples_per_block = (rate as usize / 4) * usize::from(channels);
    let output = OutputStreamBuilder::open_default_stream()?;
    let sink = Sink::connect_new(output.mixer());

    loop {
        while sink.len() >= 4 {
            std::thread::sleep(Duration::from_millis(20));
        }
        let samples: Vec<_> = source.by_ref().take(samples_per_block).collect();
        if samples.is_empty() {
            break;
        }
        sink.append(SamplesBuffer::new(channels, rate, samples));
    }
    sink.sleep_until_end();
    Ok(())
}

#[cfg(not(windows))]
fn play(_input: impl std::io::Read + std::io::Seek) -> Result<(), Box<dyn Error>> {
    Err("audio output requires Windows".into())
}
