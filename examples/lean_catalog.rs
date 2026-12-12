//! Lean provider feasibility probe: uses the exact shipped range transport.
//! This example is not linked into the default Veloce executable.
#[path = "../src/lean_provider.rs"]
mod lean_provider;
#[path = "../src/range.rs"]
mod range;

use lean_provider::{LeanProvider, MusicProvider, ProviderError};
use std::io::{Read, Seek, SeekFrom};
use std::time::Duration;

fn verify(url: &str, require_mid_file: bool) -> Result<(), String> {
    use rodio::{Decoder, Source};

    let mut reader = range::RangeReader::open(url)
        .map_err(|err| format!("range open failed ({:?})", err.kind()))?;
    let mut header = [0; 8];
    reader
        .read_exact(&mut header)
        .map_err(|err| format!("header read failed ({:?})", err.kind()))?;
    if &header[4..8] != b"ftyp" {
        return Err("not an MP4 stream".into());
    }
    let total = reader
        .seek(SeekFrom::End(0))
        .map_err(|_| "invalid stream length")?;
    if require_mid_file {
        if total <= 1_048_576 {
            return Err("stream too short for later range verification".into());
        }
        let offset = (total / 2).max(1_048_576);
        reader
            .seek(SeekFrom::Start(offset))
            .map_err(|_| "seek failed")?;
        let mut bytes = [0; 64 * 1024];
        let expected = (total - offset).min(bytes.len() as u64) as usize;
        reader
            .read_exact(&mut bytes[..expected])
            .map_err(|err| format!("later range failed ({:?})", err.kind()))?;
    }
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|_| "rewind failed")?;
    let failure = reader.failure.clone();
    let decoder = Decoder::try_from(std::io::BufReader::new(reader))
        .map_err(|_| "AAC decoder rejected source")?;
    let channels = decoder.channels();
    let rate = decoder.sample_rate();
    if !(1..=8).contains(&channels) || !(8_000..=192_000).contains(&rate) {
        return Err("unsupported PCM format".into());
    }
    let mut peak = 0.0_f32;
    let mut samples = 0;
    for sample in decoder.take(16_384) {
        if !sample.is_finite() {
            return Err("non-finite PCM".into());
        }
        peak = peak.max(sample.abs());
        samples += 1;
    }
    if let Some(error) = failure.get() {
        return Err(format!("range decoder failed ({error:?})"));
    }
    if samples < 4096 || peak < 1e-7 {
        return Err("not enough non-silent PCM".into());
    }
    println!(
        "verified_audio=pass total_bytes={total} pcm_samples={samples} sample_rate={rate} channels={channels} later_range={require_mid_file}"
    );
    Ok(())
}

fn resolve_and_verify(provider: &mut impl MusicProvider, id: &str) -> Result<(), String> {
    let ticket = provider.resolve(id).map_err(|error| error.to_string())?;
    println!("direct_audio_bitrate={}", ticket.bitrate);
    verify(&ticket.url, true)
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().ok_or("expected a probe mode")?;
    let arg = args.next();
    if args.next().is_some() {
        return Err("unexpected arguments".into());
    }
    if mode == "fixture" {
        let url = arg.as_deref().ok_or("missing fixture URL")?;
        let parsed = reqwest::Url::parse(url).map_err(|_| "invalid fixture URL")?;
        if !matches!(parsed.host_str(), Some("127.0.0.1" | "[::1]")) {
            return Err("fixture must be loopback".into());
        }
        return verify(url, false);
    }
    let mut provider = LeanProvider::new().map_err(|error| error.to_string())?;
    match mode.as_str() {
        "init" => {
            println!("provider_init=pass network_requests=0");
            std::thread::sleep(Duration::from_millis(400));
            Ok(())
        }
        "search" | "search-play" => {
            let tracks = provider
                .search(arg.as_deref().ok_or("missing search text")?)
                .map_err(|error| error.to_string())?;
            println!("catalog_results={}", tracks.len());
            if tracks.is_empty() {
                return Err("no song metadata found".into());
            }
            if mode == "search" {
                for track in &tracks {
                    println!("{} | {} | {}", track.id, track.title, track.artist);
                }
                return Ok(());
            }
            for track in tracks.iter().take(3) {
                match provider.resolve(&track.id) {
                    Ok(ticket) => {
                        println!("direct_audio_bitrate={}", ticket.bitrate);
                        // Never re-resolve to work around a denied media request.
                        return verify(&ticket.url, true);
                    }
                    Err(ProviderError::NoDirectAudio) => println!("candidate=NoDirectAudio"),
                    Err(error) => return Err(error.to_string()),
                }
            }
            Err("no direct AAC format in the tested search results".into())
        }
        "fixed" => resolve_and_verify(&mut provider, arg.as_deref().ok_or("missing video ID")?),
        _ => Err("use init | search QUERY | search-play QUERY | fixed ID | fixture URL".into()),
    }
}

// Read OS-maintained high-water marks, not just 25 ms sampled RSS.
// That also captures short-lived allocations during parsing and decoding.
#[cfg(windows)]
fn report_memory() -> Result<(), String> {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    };
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = std::mem::size_of_val(&counters) as u32;
    counters.cb = size;
    // SAFETY: the pointer refers to a writable buffer of the declared size.
    let ok =
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut counters).cast(), size) };
    if ok == 0 {
        return Err("Windows memory counters unavailable".into());
    }
    println!(
        "peak_rss_bytes={} peak_commit_bytes={}",
        counters.PeakWorkingSetSize, counters.PeakPagefileUsage
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn report_memory() -> Result<(), String> {
    let status = std::fs::read_to_string("/proc/self/status")
        .map_err(|_| "Linux memory counters unavailable")?;
    let peak = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|line| line.split_whitespace().next())
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .ok_or("invalid Linux VmHWM")?;
    println!("peak_rss_bytes={}", peak * 1024);
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn report_memory() -> Result<(), String> {
    Err("OS memory counters not implemented".into())
}

fn main() -> std::process::ExitCode {
    let result = run();
    if let Err(error) = report_memory() {
        eprintln!("memory_unverified={error}");
        return std::process::ExitCode::from(87);
    }
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("lean_provider=unverified reason={error}");
            std::process::ExitCode::FAILURE
        }
    }
}
