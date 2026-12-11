use std::process::Command;
#[test]
fn decodes_aac_in_mp4() {
    let output = Command::new(env!("CARGO_BIN_EXE_veloce"))
        .args(["profile", "tests/fixtures/tone.m4a"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let line = String::from_utf8(output.stdout).unwrap();
    assert!(
        line.contains("rate=44100 channels=1 samples=12288"),
        "{line}"
    );

    let peak: f32 = line
        .split("peak=")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!((0.12..0.14).contains(&peak));
}
