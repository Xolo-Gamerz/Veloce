<img src="prototypes/studio-slint/ui/assets/sondle.svg" width="68" alt="Sondle symbol">

# Sondle

Sondle is a native music player for Windows x64. Play a local WAV or AAC-LC recording in an M4A/MP4 container, open an authorised HTTPS stream, or explore the small [open music catalogue](assets/open-music.json). The Rust player uses Slint, Rodio and Symphonia. Local playback needs no account or resolver.

**Development status** — A verified Windows release is pending. The project descends from Veloce. Cargo package names, several commands and CI artefacts retain that name for compatibility.

## Build the desktop player

Install stable x64 MSVC Rust with Clippy and rustfmt, the Visual Studio C++ build tools, a Windows SDK and Python 3.11+. From the repository root run the following in PowerShell.

```powershell
python ci/desktop_release.py
```

The [Windows guide](docs/WINDOWS.md) explains the checks, toolchain and checksum. On success the helper prints a directory containing `sondle.exe`. Open it to start the player. For local development the equivalent production target is built separately from the root engine.

```powershell
Push-Location prototypes/studio-slint
if (!(Test-Path Cargo.lock)) { cargo generate-lockfile }
cargo build --release --locked --features live,catalog --bin veloce
if ($LASTEXITCODE -eq 0) { .\target\release\veloce.exe gui }
Pop-Location
```

The [Windows workflow](https://github.com/anurag-05-cmd/sondle/actions/workflows/windows.yml) names its production Slint artefact `veloce.exe`. The root binary exercises the legacy GUI and engine. The preview binary uses design fixtures. Neither substitutes for the live desktop build.

## Play music

Double-click **sondle.exe** to open the player. Choose **Open audio**, then **Browse**. Select a recording and choose **Play now** or **Add to queue**. You can also paste an authorised audio URL or file path. Press **Ctrl+O** to open this screen and again to browse. The desktop HTTPS transport checks byte ranges and a strong ETag to guard against mixing different versions during recovery. Servers that ignore range requests or require authentication can fail. A missing resolver does not prevent local playback.

From a staged candidate directory, try these commands.

```powershell
.\sondle.exe gui "C:\Music\example.m4a"
.\sondle.exe music-search Bach
.\sondle.exe music-play bach24
.\sondle.exe device-smoke
```

The bundled manifest lists three CC0 recordings with their artist, source and licence. It contains metadata only. Playback contacts the host. Device smoke plays a brief test tone when a Windows output endpoint is available.

### Optional catalogue and resolver

Online discovery uses a separate RustyPipe metadata worker. Treat this integration as experimental. Upstream changes can disrupt discovery. A matching result does not establish permission or guarantee that a recording will play.

For media you have permission to play, supply a trusted copy of yt-dlp. A compatible QuickJS runtime may be required. Verify both independently and set paths before launching from the same PowerShell session.

```powershell
$env:VELOCE_YT_DLP = (Resolve-Path .\yt-dlp.exe).Path
$env:VELOCE_QUICKJS = (Resolve-Path .\qjs.exe).Path
.\sondle.exe gui
```

Omit the second line if QuickJS is unavailable. The player does not distribute these tools. Respect access denials, copyright and provider terms. Do not include media URLs with signatures, tokens, private paths or personal listening data in bug reports.

## Engineering

- [Studio architecture](STUDIO.md) describes the native desktop, bounded artwork and playback surfaces.
- [Windows verification](docs/WINDOWS.md) separates resolver memory from player memory and documents repeatable probes.
- [Roadmap](ROADMAP.md) lists the outstanding validation work.
- [Keyboard shortcuts](prototypes/studio-slint/KEYBOARD.md) apply to the focused desktop window.
- [Historical implementation notes](https://github.com/anurag-05-cmd/sondle/blob/126598249f576bb8049987565ab854abb7ad061cde81be9b6e08a401cb208551/README.md) preserve the earlier command reference, experiments and measurement context.

Keep deterministic tests independent of live services. Check formatting, Clippy with warnings denied, locked tests and a release build for each affected manifest. Avoid adding a decoder or runtime without measuring the impact. Preserve the direct input path, resolver process limits and signed URL redaction.

## Attribution

Based on [Veloce](https://github.com/Xolo-Gamerz/Veloce) by Xolo, copyright 2026. See the [MIT licence](LICENSE). Dependencies and externally installed tools have their own terms. Review the resolved dependency licences before redistribution.
