# Veloce

Native Rust playback prototype for Windows x64. See the [development roadmap](ROADMAP.md) and [live issue tracker](https://github.com/Xolo-Gamerz/Veloce/issues/5) for milestone status. Download **veloce-windows-x64** from a successful Windows x64 Actions run and extract `veloce.exe`. Version tags publish the executable to GitHub Releases.

```powershell
.\veloce.exe play "C:\Music\example.m4a"
.\veloce.exe play "https://your-server.example/example.wav"
.\veloce.exe profile "C:\Music\example.m4a" 12
```

Inputs are local WAV or AAC-LC in MP4/M4A and direct HTTPS URLs with HTTP 206 byte range support. The player uses Rodio, Symphonia and the default Windows output device. One network block is 64 KiB and the player queues up to four quarter-second PCM blocks.

## Automated verification

Run `cargo test --release --locked` for transport and AAC decoding tests. The AAC fixture is a generated quarter-second 440 Hz sine wave at 44.1 kHz.

Windows CI runs the release executable through the decoder and Rodio mixer without a sound device. It exercises local WAV, AAC/M4A and a loopback HTTPS range server for 12 cycles each. It also tests interrupted streaming and executes a temporary SQL schema and query through Windows' winsqlite3.dll. The HTTPS fixture trusts its temporary certificate only on the loopback client.

The Actions summary lists process high-water marks and private commit growth. The playback-traces artifact contains per-cycle readings. The job fails at 90,000,000 bytes for peak working set or peak commit, or over 4,000,000 bytes of private growth from cycle 4 to 12. The growth limit is a regression heuristic. These accelerated runs exclude physical WASAPI playback, desktop graphics and future catalog workloads.

## Catalog feasibility

`cargo run --locked --features catalog --example catalog -- "Beethoven Moonlight Sonata"` runs the optional RustyPipe probe. It searches for an official song, resolves an AAC representation and checks a bounded MP4 range. This network-dependent diagnostic uses RustyPipe's QuickJS dependency and is excluded from the distributed player. The probe now verifies two bounded HTTP 206 ranges and attempts real PCM decoding through Veloce's native HTTPS range reader. RustyPipe can optionally invoke an external `rustypipe-botguard` executable for PO tokens; it is **not bundled** with Veloce. Set `VELOCE_BOTGUARD_BIN` to its executable path when needed. The catalog CI runs offline regression tests, then reports a separate non-gating live smoke verdict; a cloud IP restriction or HTTP 403 is reported as **unverified**, not a pass. The distributed player still accepts direct inputs only.

`veloce device-smoke` opens the default Windows audio output and plays a 250 ms low-volume test tone when an endpoint exists. Hosted CI reports **unverified** if no output device exists. An opened stream alone does not prove audible audio on Windows 10/11 physical speakers; see [#3](https://github.com/Xolo-Gamerz/Veloce/issues/3).
