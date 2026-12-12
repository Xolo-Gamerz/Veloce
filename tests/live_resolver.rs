//! Manual acceptance only: requires an authorized recording and installed resolver.
#![cfg(windows)]

#[test]
#[ignore = "requires user-supplied yt-dlp/QuickJS and authorized YouTube media"]
fn external_youtube_audio() {
    let id = std::env::var("VELOCE_YOUTUBE_VIDEO_ID").expect("set authorized video ID");
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_veloce"))
        .args(["yt-profile", &id])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "external live audio resolution/decode failed"
    );
    let output = String::from_utf8(result.stdout).unwrap();
    assert!(output.contains("youtube_track=1"));
    assert!(output.contains("youtube_full_track=pass"));
    assert!(output.contains("transport=incremental-pipe"));
    assert!(output.contains("first_pcm_before_pipe_eof=true"));
    assert!(output.contains("samples=") && output.contains("resolver_peak_commit="));
    let sample_line = output
        .lines()
        .find(|line| line.starts_with("rate="))
        .unwrap();
    let sample_count: u64 = sample_line
        .split_whitespace()
        .find_map(|part| part.strip_prefix("samples="))
        .unwrap()
        .parse()
        .unwrap();
    assert!(sample_count > 4096);
    let peak: f32 = sample_line
        .split_whitespace()
        .find_map(|part| part.strip_prefix("peak="))
        .unwrap()
        .parse()
        .unwrap();
    assert!(peak.is_finite() && peak > 0.000_001);
    let child_peak: u64 = output
        .lines()
        .find_map(|line| line.strip_prefix("resolver_peak_commit="))
        .unwrap()
        .parse()
        .unwrap();
    let player = output
        .lines()
        .find(|line| line.starts_with("working_peak="))
        .unwrap();
    let player_commit: u64 = player
        .split_whitespace()
        .find_map(|part| part.strip_prefix("commit_peak="))
        .unwrap()
        .parse()
        .unwrap();
    assert!(child_peak > 0 && player_commit > 0);
    // This sum of separate high-water marks is a conservative commit bound,
    // not a simultaneous measurement or a whole-process-tree RSS measurement.
    assert!(
        child_peak + player_commit < 100_000_000,
        "conservative total commit bound exceeds 100 MB"
    );
    println!("{output}");
}
