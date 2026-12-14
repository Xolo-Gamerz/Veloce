// The production player is a native Windows GUI. Keep the engine CLI and
// Rust test harness on the console subsystem for automation and diagnostics.
#![cfg_attr(
    all(windows, studio_frontend, not(test)),
    windows_subsystem = "windows"
)]

#[cfg(all(windows, not(studio_frontend), feature = "legacy-gui"))]
mod gui;
#[cfg(all(windows, studio_frontend))]
mod studio {
    include!("../prototypes/studio-slint/src/live.rs");
}
#[cfg(windows)]
mod media;
#[cfg(windows)]
mod playlist;
mod queue;
mod range;
#[cfg(windows)]
mod session;
#[cfg(any(windows, test))]
mod youtube_input;

use std::error::Error;
use std::ffi::OsStr;
use veloce::providers::{MusicProvider, StreamResolver, direct::DirectProvider};
#[cfg(windows)]
mod windows;

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("sondle: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let usage = "Sondle 0.1.0\nUsage: sondle gui [file|authorized-https-url|yt:authorized-id ...]\n       sondle play <WAV or M4A path or HTTPS URL>\n       sondle play-queue <input1> [input2 ... input32]\n       sondle profile-queue <input1> [input2 ... input32]\n       sondle profile <input> [cycles]\n       sondle resilient-play <authorized-https-url>\n       sondle resilient-profile <authorized-https-url>\n       sondle transport-probe <authorized-https-url>\n       sondle device-smoke\n       sondle catalog-search <manifest.json> <query>\n       sondle play-catalog <manifest.json> <track-id> [track-id ...]\n       sondle profile-catalog <manifest.json> <track-id> [track-id ...]\n       sondle music-search <query>\n       sondle music-play <track-id> [track-id ...]\n       sondle music-profile <track-id> [track-id ...]\n       sondle yt-search <query>\n       sondle resolver-version\n       sondle yt-external-search <query>\n       sondle songs-search <query>\n       sondle yt-resolve <video-id>\n       sondle yt-play <video-id-or-url> [video-id-or-url ...]\n       sondle yt-profile <video-id-or-url> [video-id-or-url ...]\n       sondle yt-recover-bench <authorized-video-id-or-url> [--fault-after-bytes N]\n       sondle yt-recover-bench-headless <authorized-video-id-or-url> [--fault-after-bytes N]\n       sondle yt-bench <authorized-video-id-or-url> [more ...]\n       sondle yt-bench-headless <authorized-video-id-or-url> [more ...]\n       sondle engine <file|authorized-https-url|yt:authorized-id> [more ...]\n       sondle engine-headless <file|authorized-https-url|yt:authorized-id> [more ...]\n       sondle yt-session <authorized-video-id-or-url> [more ...]\n       sondle yt-session-headless <authorized-video-id-or-url> [more ...]\n       sondle yt-direct-play <video-id-or-url> [more ...]\n       sondle yt-direct-profile <video-id-or-url> [more ...]\n       sondle yt-stream-probe <authorized-video-id-or-url>\n       sondle yt-fetch-play <authorized-video-id-or-url> [more ...]\n       sondle yt-fetch-profile <authorized-video-id-or-url> [more ...]\n       sondle yt-search-play <query> <result-number>\n       sondle yt-search-profile <query> <result-number>";
    let command = args.next();
    #[cfg(all(windows, any(studio_frontend, feature = "legacy-gui")))]
    if command.is_none() || command.as_deref() == Some(OsStr::new("gui")) {
        let entries = args
            .take(33)
            .map(media::Entry::parse)
            .collect::<Result<Vec<_>>>()?;
        if entries.len() > 32 {
            return Err("GUI supports at most 32 queued sources".into());
        }
        #[cfg(studio_frontend)]
        return studio::run(entries);
        #[cfg(not(studio_frontend))]
        return gui::run(entries, false);
    }
    #[cfg(windows)]
    if command.as_deref() == Some(OsStr::new("gui-prefetch-smoke")) {
        let entries = args.map(media::Entry::parse).collect::<Result<Vec<_>>>()?;
        return session::prefetch_smoke(entries);
    }
    if command.as_deref() == Some(OsStr::new("indexed-seek-smoke")) {
        let path = args.next().ok_or("missing fragmented audio fixture")?;
        return session::indexed_seek_smoke(&path);
    }
    #[cfg(all(windows, studio_frontend))]
    if command.as_deref() == Some(OsStr::new("studio-snapshots")) {
        return studio::snapshots(args.next().ok_or("missing new snapshot folder")?);
    }
    #[cfg(all(windows, studio_frontend))]
    if command.as_deref() == Some(OsStr::new("studio-keyboard-probe")) {
        let audio = args.next().ok_or("missing keyboard audio fixture")?;
        let report = args.next().ok_or("missing keyboard report path")?;
        return studio::keyboard_probe(audio, report);
    }
    #[cfg(all(windows, studio_frontend))]
    if command.as_deref() == Some(OsStr::new("studio-drag-probe")) {
        let path = args.next().ok_or("missing probe library path")?;
        return studio::drag_probe(path);
    }
    #[cfg(all(windows, studio_frontend))]
    if command.as_deref() == Some(OsStr::new("studio-transition-device")) {
        let path = args.next().ok_or("missing local audio fixture")?;
        return studio::transition_smoke(path, false);
    }
    #[cfg(all(windows, studio_frontend))]
    if command.as_deref() == Some(OsStr::new("studio-smoke")) {
        let path = args.next().ok_or("missing local audio fixture")?;
        return studio::smoke(path);
    }
    #[cfg(all(windows, not(studio_frontend), feature = "legacy-gui"))]
    if command.as_deref() == Some(OsStr::new("gui-legacy")) {
        let entries = args
            .take(32)
            .map(media::Entry::parse)
            .collect::<Result<Vec<_>>>()?;
        return gui::run(entries, false);
    }
    #[cfg(all(windows, not(studio_frontend), feature = "legacy-gui"))]
    if command.as_deref() == Some(OsStr::new("gui-smoke")) {
        return gui::run(Vec::new(), true);
    }
    #[cfg(all(windows, not(studio_frontend), feature = "legacy-gui"))]
    if command.as_deref() == Some(OsStr::new("gui-live-queue-smoke")) {
        let entries = args
            .take(3)
            .map(media::Entry::parse)
            .collect::<Result<Vec<_>>>()?;
        return gui::live_queue_smoke(entries);
    }
    #[cfg(all(windows, not(studio_frontend), feature = "legacy-gui"))]
    if command.as_deref() == Some(OsStr::new("gui-engine-smoke")) {
        let entries = args
            .take(33)
            .map(media::Entry::parse)
            .collect::<Result<Vec<_>>>()?;
        return gui::engine_smoke(entries);
    }
    #[cfg(windows)]
    if let Some(mode @ ("engine" | "engine-headless")) = command.as_deref().and_then(OsStr::to_str)
    {
        let entries = args
            .take(33)
            .map(media::Entry::parse)
            .collect::<Result<Vec<_>>>()?;
        if entries.is_empty() || entries.len() > 32 {
            return Err("engine requires 1-32 media sources".into());
        }
        return session::run_entries(&entries, mode == "engine-headless", true);
    }
    if let Some(mode @ ("resilient-play" | "resilient-profile" | "transport-probe")) =
        command.as_deref().and_then(OsStr::to_str)
    {
        let url = args.next().ok_or(usage)?;
        let url = url.to_str().ok_or("invalid media URL")?;
        if args.next().is_some() {
            return Err(usage.into());
        }
        let mut reader = veloce::transport::ResumableReader::open(
            url,
            veloce::transport::Cancellation::default(),
        )?;
        if mode == "transport-probe" {
            let bytes = std::io::copy(&mut reader, &mut std::io::stdout().lock())?;
            eprintln!(
                "transport_complete bytes={bytes} metrics={:?}",
                reader.metrics()
            );
        } else {
            let failure = reader.failure.clone();
            let result = process(reader, mode == "resilient-profile");
            if let Some(kind) = failure.get() {
                return Err(format!("resumable media read failed ({kind})").into());
            }
            result?;
        }
        return Ok(());
    }
    #[cfg(windows)]
    if let Some(worker @ ("collection-worker" | "collection-worker-fixture")) =
        command.as_deref().and_then(OsStr::to_str)
    {
        use veloce::providers::catalog;
        let mode = args.next().ok_or("missing collection mode")?;
        let value = args.next().ok_or("missing collection value")?;
        let value = value.to_str().ok_or("invalid collection value")?;
        if args.next().is_some() {
            return Err("expected exactly one collection value".into());
        }
        let fixture = worker == "collection-worker-fixture";
        match mode.to_str() {
            Some("albums" | "playlists") => {
                let album = mode == "albums";
                let result = if fixture {
                    Ok(catalog::collection_fixture(album))
                } else {
                    catalog::search_collections(value, album)
                };
                println!("{}", catalog::encode_collections(result));
            }
            Some("artists") => {
                let result = if fixture {
                    Ok(catalog::artist_fixture())
                } else {
                    catalog::search_artists(value)
                };
                println!("{}", catalog::encode_collections(result));
            }
            Some("song-album") => {
                let result = if fixture {
                    Ok(catalog::collection_fixture(true))
                } else {
                    catalog::song_album(value)
                };
                println!("{}", catalog::encode_collections(result));
            }
            Some("suggestions") => {
                let result = if fixture {
                    Ok(vec![format!("{value} music")])
                } else {
                    catalog::suggestions(value)
                };
                println!("{}", catalog::encode_suggestions(result));
            }
            Some("song-search") => {
                let result = if fixture {
                    catalog::fixture()
                } else {
                    catalog::search_more(value)
                };
                println!("{}", catalog::encode_collection_tracks(result));
            }
            Some("album-tracks" | "playlist-tracks" | "artist-tracks") => {
                let result = if fixture {
                    catalog::fixture()
                } else {
                    catalog::collection_tracks(value, mode == "album-tracks")
                };
                println!("{}", catalog::encode_collection_tracks(result));
            }
            _ => return Err("invalid collection mode".into()),
        }
        return Ok(());
    }
    #[cfg(windows)]
    if let Some(
        mode @ ("catalog-worker"
        | "catalog-worker-fixture"
        | "songs-search"
        | "songs-search-fixture"),
    ) = command.as_deref().and_then(OsStr::to_str)
    {
        let query = args.next().ok_or("missing query")?;
        let query = query.to_str().ok_or("invalid query")?;
        if args.next().is_some() {
            return Err("expected exactly one query".into());
        }
        if mode.starts_with("catalog-worker") {
            let started = std::time::Instant::now();
            let result = if mode == "catalog-worker-fixture" {
                veloce::providers::catalog::fixture()
            } else {
                veloce::providers::catalog::search(query)
            };
            let peak = windows::snapshot()
                .ok()
                .and_then(|s| s["peak_working_set_bytes"].as_u64());
            println!(
                "{}",
                veloce::providers::catalog::encode(result, peak, started.elapsed().as_millis())
            );
        } else {
            let report =
                veloce::providers::external::search_music(query, mode == "songs-search-fixture")?;
            for song in report.songs {
                println!(
                    "{} | {} | {} | {} | {}s | cover={}",
                    song.id,
                    song.title,
                    song.artist,
                    song.album.as_deref().unwrap_or("-"),
                    song.duration_ms.unwrap_or(0) / 1000,
                    song.artwork.is_some()
                );
            }
        }
        return Ok(());
    }
    #[cfg(windows)]
    if command.as_deref() == Some(OsStr::new("resolver-version")) {
        if args.next().is_some() {
            return Err("resolver-version takes no arguments".into());
        }
        let resolver = veloce::providers::external::YtDlpCliResolver::from_env();
        println!("yt-dlp {}", resolver.version()?);
        return Ok(());
    }
    #[cfg(windows)]
    if command.as_deref().and_then(OsStr::to_str) == Some("yt-external-search") {
        let query = args.next().ok_or("missing query")?;
        if args.next().is_some() {
            return Err("yt-external-search expects one query".into());
        }
        let mut catalog = veloce::providers::external::YtDlpCliResolver::from_env();
        for track in catalog.search(query.to_str().ok_or("invalid query")?)? {
            println!("{} | {} | {}", track.id, track.title, track.artist);
        }
        return Ok(());
    }
    #[cfg(feature = "lean-provider")]
    if command.as_deref().and_then(OsStr::to_str) == Some("yt-search") {
        let query = args.next().ok_or("missing query")?;
        if args.next().is_some() {
            return Err("yt-search expects one query".into());
        }
        let mut catalog = veloce::providers::youtube::LeanProvider::new()?;
        for track in catalog.search(query.to_str().ok_or("invalid query")?)? {
            println!("{} | {} | {}", track.id, track.title, track.artist);
        }
        return Ok(());
    }
    #[cfg(all(windows, feature = "lean-provider"))]
    if let Some(mode @ ("yt-search-play" | "yt-search-profile")) =
        command.as_deref().and_then(OsStr::to_str)
    {
        let query = args.next().ok_or("missing query")?;
        let selection = args.next().ok_or("missing result number (1-20)")?;
        let selection: usize = selection.to_str().ok_or("invalid result number")?.parse()?;
        if args.next().is_some() || !(1..=20).contains(&selection) {
            return Err("expected a query and result number (1-20)".into());
        }
        let mut catalog = veloce::providers::youtube::LeanProvider::new()?;
        let tracks = catalog.search(query.to_str().ok_or("invalid query")?)?;
        let track = tracks.get(selection - 1).ok_or("result not found")?;
        let id = youtube_input::video_id(&track.id)?;
        println!("selected_video_id={id}");
        drop(tracks);
        drop(catalog);
        return run_youtube_pipe(&[id], mode == "yt-search-profile", false, false);
    }
    #[cfg(windows)]
    if let Some(mode @ ("yt-recover-bench" | "yt-recover-bench-headless")) =
        command.as_deref().and_then(OsStr::to_str)
    {
        let id = args.next().ok_or("missing authorized recording ID")?;
        let id = youtube_input::video_id(id.to_str().unwrap_or_default())?;
        let fault = match args.next() {
            None => None,
            Some(flag) if flag == "--fault-after-bytes" => {
                let value = args.next().ok_or("missing fault byte offset")?;
                Some(
                    value
                        .to_str()
                        .ok_or("invalid fault byte offset")?
                        .parse::<u64>()?,
                )
            }
            _ => return Err("expected --fault-after-bytes N".into()),
        };
        if args.next().is_some() {
            return Err("unexpected recovery benchmark argument".into());
        }
        return run_recovery_bench(&id, mode == "yt-recover-bench-headless", fault);
    }
    #[cfg(windows)]
    if let Some(
        mode @ ("yt-resolve"
        | "yt-play"
        | "yt-profile"
        | "yt-direct-play"
        | "yt-direct-profile"
        | "yt-stream-probe"
        | "yt-fetch-play"
        | "yt-fetch-profile"
        | "yt-bench"
        | "yt-bench-headless"
        | "yt-session"
        | "yt-session-headless"),
    ) = command.as_deref().and_then(OsStr::to_str)
    {
        let ids: Vec<_> = args
            .take(33)
            .map(|arg| youtube_input::video_id(arg.to_str().unwrap_or_default()))
            .collect::<std::result::Result<_, _>>()?;
        if ids.is_empty()
            || ids.len() > 32
            || (matches!(mode, "yt-resolve" | "yt-stream-probe") && ids.len() != 1)
        {
            return Err("resolver requires 1-32 videos (one for yt-resolve)".into());
        }
        if matches!(mode, "yt-session" | "yt-session-headless") {
            return session::run(&ids, mode == "yt-session-headless");
        }
        if matches!(mode, "yt-fetch-play" | "yt-fetch-profile") {
            return run_youtube_staged(&ids, mode == "yt-fetch-profile");
        }
        if matches!(
            mode,
            "yt-play" | "yt-profile" | "yt-stream-probe" | "yt-bench" | "yt-bench-headless"
        ) {
            return run_youtube_pipe(
                &ids,
                !matches!(mode, "yt-play" | "yt-bench"),
                mode == "yt-stream-probe",
                matches!(mode, "yt-bench" | "yt-bench-headless"),
            );
        }
        return run_youtube(&ids, mode);
    }
    if let Some(
        mode @ ("catalog-search" | "play-catalog" | "profile-catalog" | "music-search"
        | "music-play" | "music-profile"),
    ) = command.as_deref().and_then(OsStr::to_str)
    {
        let mut provider = if mode.starts_with("music-") {
            DirectProvider::open_music()?
        } else {
            let manifest = args.next().ok_or("missing catalog manifest path")?;
            DirectProvider::open(manifest)?
        };
        if matches!(mode, "catalog-search" | "music-search") {
            let query = args.next().ok_or("missing catalog query")?;
            let query = query.to_str().ok_or("query must be Unicode")?;
            if args.next().is_some() {
                return Err("catalog-search expects one query".into());
            }
            for track in provider.search(query)? {
                println!("{} | {} | {}", track.id, track.title, track.artist);
            }
            return Ok(());
        }
        let ids: Vec<_> = args.take(33).collect();
        if ids.is_empty() || ids.len() > 32 {
            return Err("catalog playback requires 1-32 track IDs".into());
        }
        let profile = matches!(mode, "profile-catalog" | "music-profile");
        #[cfg(windows)]
        if profile {
            windows::sqlite_probe()?;
        }
        // Resolve only when needed, so an explicitly expiring ticket is
        // validated immediately before opening its audio stream.
        for (index, id) in ids.iter().enumerate() {
            let id = id.to_str().ok_or("invalid track ID")?;
            let ticket = provider.resolve(id)?;
            let block = if mode.starts_with("music-") {
                1024 * 1024
            } else {
                64 * 1024
            };
            play_ticket(ticket, block, profile)?;
            println!("catalog_track={}", index + 1);
            #[cfg(windows)]
            if profile {
                windows::memory()?;
            }
        }
        return Ok(());
    }
    if let Some("play-queue" | "profile-queue") = command.as_deref().and_then(OsStr::to_str) {
        let profile = command.as_deref().and_then(OsStr::to_str) == Some("profile-queue");
        let entries = queue::parse_entries(args)?;
        #[cfg(windows)]
        if profile {
            windows::sqlite_probe()?;
        }
        queue::play_queue(entries, |prepared| {
            let failure = prepared.failure.clone();
            let result = process(prepared.input, profile);
            if let Some(kind) = failure.as_ref().and_then(|flag| flag.get()) {
                return Err(format!("queued media read failed ({kind})").into());
            }
            result?;
            if profile {
                #[cfg(windows)]
                windows::memory()?;
            }
            Ok(())
        })?;
        return Ok(());
    }
    let profile = match command.as_deref().and_then(OsStr::to_str) {
        None | Some("--help" | "-h") => {
            println!("{usage}");
            return Ok(());
        }
        Some("--version" | "-V") => {
            println!("sondle {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("device-smoke") => {
            if args.next().is_some() {
                return Err(usage.into());
            }
            #[cfg(windows)]
            windows::device_smoke()?;
            #[cfg(not(windows))]
            return Err("device-smoke requires Windows".into());
            return Ok(());
        }
        Some("play") => false,
        Some("profile") => true,
        _ => return Err(usage.into()),
    };
    let input = args.next().ok_or(usage)?;
    let cycles = if profile {
        args.next()
            .map(|n| n.to_string_lossy().parse::<u32>())
            .transpose()?
            .unwrap_or(1)
    } else {
        1
    };
    if args.next().is_some() || !(1..=1000).contains(&cycles) {
        return Err(usage.into());
    }
    #[cfg(windows)]
    if profile {
        windows::sqlite_probe()?;
    }
    for cycle in 1..=cycles {
        if let Some(url) = input
            .to_str()
            .filter(|arg| arg.starts_with("https://") || arg.starts_with("http://"))
        {
            let reader = range::RangeReader::open(url)?;
            let failure = reader.failure.clone();
            let result = process(reader, profile);
            if let Some(kind) = failure.get() {
                return Err(format!("media read failed ({kind})").into());
            }
            result?;
        } else {
            process(std::fs::File::open(&input)?, profile)?;
        }
        if profile {
            println!("cycle={cycle}");
            #[cfg(windows)]
            windows::memory()?;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn run_youtube(ids: &[String], mode: &str) -> Result<()> {
    let mut resolver = veloce::providers::external::YtDlpCliResolver::from_env();
    let profile = mode == "yt-direct-profile";
    for (index, id) in ids.iter().enumerate() {
        let started = std::time::Instant::now();
        let ticket = resolver.resolve(id)?;
        println!(
            "resolver_peak_commit={}",
            resolver.last_peak_commit.unwrap_or(0)
        );
        println!("resolve_ms={}", started.elapsed().as_millis());
        ticket.ensure_fresh()?;
        if mode == "yt-resolve" {
            println!("resolver=pass format=140; audio=UNVERIFIED");
            return Ok(());
        }
        let duration = resolver
            .last_duration_secs
            .ok_or("missing expected recording duration")?;
        println!("expected_audio_seconds={duration:.3}");
        let result = play_ticket_with_duration(ticket, 64 * 1024, profile, Some(duration));
        if profile {
            windows::memory()?;
        }
        result?;
        println!("youtube_full_track=pass");
        println!("youtube_track={}", index + 1);
    }
    Ok(())
}

#[cfg(windows)]
fn run_recovery_bench(id: &str, headless: bool, fault: Option<u64>) -> Result<()> {
    let started = std::time::Instant::now();
    let mut pipe = veloce::providers::external::RecoveringAudio::open(id, fault)?;
    let reader = pipe.reader();
    let mut timing = PlaybackTiming::default();
    println!("transport=experimental-prefix-recovery");
    let result = rodio::Decoder::builder()
        .with_data(reader.clone())
        .with_hint("m4a")
        .with_seekable(false)
        .build()
        .map_err(|_| "stream is not decodable as forward-only M4A".into())
        .and_then(|source| {
            render_source_measured(
                source,
                headless,
                false,
                || {
                    println!("first_pcm_ms={}", started.elapsed().as_millis());
                    println!("first_pcm_before_pipe_eof={}", !reader.producer_eof());
                    pipe.mark_playing();
                },
                Some(&mut timing),
            )
        });
    timing.report(started, headless);
    reader.report();
    if let Ok(decoded) = &result {
        println!("decoded_audio_seconds={decoded:.3}");
    }
    if result.is_err() && !reader.producer_eof() {
        return result.map(|_| ());
    }
    let transfer = pipe.finish();
    drop(reader);
    drop(pipe);
    windows::memory()?;
    let (duration, peak) = transfer?;
    let decoded = result?;
    println!("resolver_peak_commit={peak}");
    println!("expected_audio_seconds={duration:.3}");
    validate_duration(duration, decoded)?;
    println!("youtube_full_track=pass");
    Ok(())
}

#[cfg(windows)]
fn run_youtube_pipe(ids: &[String], profile: bool, probe: bool, bench: bool) -> Result<()> {
    use std::io::Write;

    let resolver = veloce::providers::external::YtDlpCliResolver::from_env();
    for (index, id) in ids.iter().enumerate() {
        let started = std::time::Instant::now();
        let mut pipe = resolver.stream_authorized_audio(id)?;
        let reader = pipe.reader();
        let monitor = if bench { Some(pipe.monitor()?) } else { None };
        let mut timing = PlaybackTiming::default();
        if bench {
            println!(
                "benchmark_mode={}",
                if profile {
                    "headless-realtime"
                } else {
                    "windows-device"
                }
            );
        }
        println!("transport=incremental-pipe");
        let result = rodio::Decoder::builder()
            .with_data(reader.clone())
            .with_hint("m4a")
            .with_seekable(false)
            .build()
            .map_err(|_| "stream is not decodable as forward-only M4A".into())
            .and_then(|source| {
                render_source_measured(
                    source,
                    profile,
                    probe,
                    || {
                        println!("first_pcm_ms={}", started.elapsed().as_millis());
                        println!("first_pcm_before_pipe_eof={}", !reader.producer_eof());
                        if let Some(monitor) = &monitor {
                            monitor.mark_playing();
                        }
                        let _ = std::io::stdout().flush();
                    },
                    bench.then_some(&mut timing),
                )
            });
        if let Some(monitor) = monitor {
            monitor.finish();
            timing.report(started, profile);
        }
        if bench || result.is_err() {
            reader.report();
        }
        if let Ok(decoded) = &result {
            println!("decoded_audio_seconds={decoded:.3}");
        }
        if probe && result.is_ok() {
            drop(reader);
            drop(pipe);
            println!("stream_cancelled=pass");
            return Ok(());
        }
        // If the decoder failed before EOF, abort rather than consume the
        // remaining track. If EOF was reached, report the producer's status.
        if result.is_err() && !reader.producer_eof() {
            return result.map(|_| ());
        }
        let transfer = pipe.finish();
        drop(reader);
        drop(pipe);
        if profile {
            windows::memory()?;
        }
        let (duration, peak) = transfer?;
        let decoded = result?;
        println!("resolver_peak_commit={peak}");
        println!("expected_audio_seconds={duration:.3}");
        validate_duration(duration, decoded)?;
        println!("youtube_full_track=pass");
        println!("youtube_track={}", index + 1);
    }
    Ok(())
}

#[cfg(windows)]
fn run_youtube_staged(ids: &[String], profile: bool) -> Result<()> {
    let resolver = veloce::providers::external::YtDlpCliResolver::from_env();
    for (index, id) in ids.iter().enumerate() {
        let started = std::time::Instant::now();
        let audio = resolver.stage_authorized_audio(id)?;
        println!("transport=download-first");
        println!("transfer_ms={}", started.elapsed().as_millis());
        println!("transfer_peak_commit={}", audio.peak_commit);
        println!("staged_bytes={}", audio.bytes);
        println!("expected_audio_seconds={:.3}", audio.duration_secs);
        let result = process_with_duration(audio.open()?, profile, Some(audio.duration_secs));
        let cleanup = audio.cleanup();
        if profile {
            windows::memory()?;
        }
        result?;
        cleanup?;
        println!("temporary_audio=removed");
        println!("youtube_full_track=pass");
        println!("youtube_track={}", index + 1);
    }
    Ok(())
}

fn play_ticket(ticket: veloce::providers::StreamTicket, block: u64, profile: bool) -> Result<()> {
    play_ticket_with_duration(ticket, block, profile, None)
}

fn play_ticket_with_duration(
    ticket: veloce::providers::StreamTicket,
    block: u64,
    profile: bool,
    expected_duration: Option<f64>,
) -> Result<()> {
    ticket.ensure_fresh()?;
    let reader = range::RangeReader::open_with_headers(&ticket.url, block, ticket.headers)
        .map_err(|error| {
            std::io::Error::new(
                error.kind(),
                format!("could not open authorized catalog audio ({error})"),
            )
        })?;
    let failure = reader.failure.clone();
    let result = process_with_duration(reader, profile, expected_duration);
    if let Some(kind) = failure.get() {
        return Err(format!("catalog media read failed ({kind})").into());
    }
    result
}

fn process(
    input: impl std::io::Read + std::io::Seek + Send + Sync + 'static,
    profile: bool,
) -> Result<()> {
    process_with_duration(input, profile, None)
}

fn process_with_duration(
    input: impl std::io::Read + std::io::Seek + Send + Sync + 'static,
    profile: bool,
    expected_duration: Option<f64>,
) -> Result<()> {
    let source = rodio::Decoder::try_from(std::io::BufReader::new(input))?;
    let decoded = render_source(source, profile, false, || {})?;
    if let Some(expected) = expected_duration {
        println!("decoded_audio_seconds={decoded:.3}");
        validate_duration(expected, decoded)?;
    }
    Ok(())
}

fn render_source(
    source: impl rodio::Source,
    profile: bool,
    stop_after_first: bool,
    first_pcm: impl FnOnce(),
) -> Result<f64> {
    render_source_measured(source, profile, stop_after_first, first_pcm, None)
}

#[derive(Default)]
struct PlaybackTiming {
    first_decoded: Option<std::time::Instant>,
    first_submitted: Option<std::time::Instant>,
    max_decode_ms: u128,
    terminal_decode_ms: u128,
    decoded_samples: u64,
    decoded_seconds: f64,
    starvation_events: u64,
    max_queued_blocks: usize,
}

impl PlaybackTiming {
    #[cfg(windows)]
    fn report(&self, start: std::time::Instant, headless: bool) {
        println!(
            "bench_playback={}",
            serde_json::json!({
                "first_decoded_ms": self.first_decoded.map(|t| t.duration_since(start).as_millis()),
                "first_submitted_ms": self.first_submitted.map(|t| t.duration_since(start).as_millis()),
                "max_decode_block_ms": self.max_decode_ms,
                "terminal_decode_ms": self.terminal_decode_ms,
                "decoded_samples": self.decoded_samples,
                "decoded_seconds": self.decoded_seconds,
                "starvation_proxy_events": self.starvation_events,
                "max_pcm_queued_blocks": self.max_queued_blocks,
                "mode": if headless { "paced-mixer" } else { "device-sink" },
            })
        );
    }
}

fn render_source_measured(
    mut source: impl rodio::Source,
    profile: bool,
    stop_after_first: bool,
    first_pcm: impl FnOnce(),
    mut timing: Option<&mut PlaybackTiming>,
) -> Result<f64> {
    use rodio::{Sink, buffer::SamplesBuffer};
    use std::time::{Duration, Instant};

    let mut first_pcm = Some(first_pcm);
    let channels = source.channels();
    let rate = source.sample_rate();
    if !(1..=8).contains(&channels) || !(8_000..=192_000).contains(&rate) {
        return Err("unsupported sample rate or channel count".into());
    }
    let samples_per_block = (rate as usize / 4) * usize::from(channels);
    #[cfg(windows)]
    let output = if profile {
        None
    } else {
        Some(rodio::OutputStreamBuilder::open_default_stream()?)
    };
    #[cfg(not(windows))]
    if !profile {
        return Err("audio output requires Windows".into());
    }

    let (mixer, mut rendered) = rodio::mixer::mixer(channels, rate);
    #[cfg(windows)]
    let mixer = output
        .as_ref()
        .map(|device| device.mixer().clone())
        .unwrap_or(mixer);
    let sink = Sink::connect_new(&mixer);
    let mut count = 0_u64;
    let mut peak = 0_f32;
    loop {
        while !profile && sink.len() >= 4 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let decode_start = Instant::now();
        let samples: Vec<_> = source.by_ref().take(samples_per_block).collect();
        if samples.is_empty() {
            if let Some(stats) = timing.as_deref_mut() {
                stats.terminal_decode_ms = decode_start.elapsed().as_millis();
            }
            break;
        }
        let len = samples.len();
        if let Some(stats) = timing.as_deref_mut() {
            let now = Instant::now();
            stats.first_decoded.get_or_insert(now);
            stats.max_decode_ms = stats.max_decode_ms.max(decode_start.elapsed().as_millis());
            if profile {
                if let Some(first) = stats.first_submitted {
                    let deadline = first
                        + Duration::from_secs_f64(
                            count as f64 / (f64::from(rate) * f64::from(channels)),
                        );
                    if now > deadline + Duration::from_millis(20) {
                        stats.starvation_events += 1;
                    }
                    std::thread::sleep(deadline.saturating_duration_since(now));
                }
            } else if count != 0 && sink.empty() {
                stats.starvation_events += 1;
            }
        }
        sink.append(SamplesBuffer::new(channels, rate, samples));
        if let Some(stats) = timing.as_deref_mut() {
            stats.first_submitted.get_or_insert_with(Instant::now);
            stats.max_queued_blocks = stats.max_queued_blocks.max(sink.len());
        }
        count += len as u64;
        if let Some(stats) = timing.as_deref_mut() {
            stats.decoded_samples = count;
            stats.decoded_seconds = count as f64 / (f64::from(rate) * f64::from(channels));
        }
        if profile {
            for _ in 0..len {
                let sample = rendered.next().ok_or("mixer stopped early")?;
                if !sample.is_finite() {
                    return Err("invalid PCM".into());
                }
                peak = peak.max(sample.abs());
            }
        }
        if let Some(first) = first_pcm.take() {
            first();
        }
        if stop_after_first {
            break;
        }
    }
    if count == 0 {
        return Err("no audio decoded".into());
    }
    if profile {
        if let Some(first) = timing.and_then(|stats| stats.first_submitted) {
            let end = first
                + Duration::from_secs_f64(count as f64 / (f64::from(rate) * f64::from(channels)));
            std::thread::sleep(end.saturating_duration_since(Instant::now()));
        }
        println!("rate={rate} channels={channels} samples={count} peak={peak:.6}");
    } else {
        sink.sleep_until_end();
    }
    Ok(count as f64 / (f64::from(rate) * f64::from(channels)))
}

fn validate_duration(expected: f64, decoded: f64) -> Result<()> {
    // Small AAC encoder padding and rounded catalog durations are normal.
    let tolerance = (expected * 0.01).clamp(0.1, 2.0);
    if !decoded.is_finite() || (expected - decoded).abs() > tolerance {
        return Err("decoded duration differs from expected recording duration".into());
    }
    Ok(())
}

#[cfg(test)]
mod duration_tests {
    use super::validate_duration;

    #[test]
    fn rejects_a_minute_of_a_longer_recording() {
        assert!(validate_duration(596.0, 64.64).is_err());
        assert!(validate_duration(596.0, 595.5).is_ok());
        assert!(validate_duration(120.0, 126.0).is_err());
        assert!(validate_duration(0.5, 0.1).is_err());
        assert!(validate_duration(120.0, f64::NAN).is_err());
    }
}
