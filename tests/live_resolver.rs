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
    assert!(result.status.success(), "external live audio resolution/decode failed");
    let output = String::from_utf8(result.stdout).unwrap();
    assert!(output.contains("youtube_track=1"));
    assert!(output.contains("samples=") && output.contains("resolver_peak_commit="));
    let sample_line = output.lines().find(|line| line.starts_with("rate=")).unwrap();
    let sample_count: u64 = sample_line.split_whitespace()
        .find_map(|part| part.strip_prefix("samples=")).unwrap().parse().unwrap();
    assert!(sample_count > 4096);
    let peak: f32 = sample_line.split_whitespace()
        .find_map(|part| part.strip_prefix("peak=")).unwrap().parse().unwrap();
    assert!(peak.is_finite() && peak > 0.000_001);
    println!("{output}");
}
