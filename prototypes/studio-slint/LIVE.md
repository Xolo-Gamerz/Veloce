# Live Studio integration

The production candidate is now built from the same Studio markup as the approved preview.
The live executable is compiled from the existing root src/main.rs, with a build-time
Studio frontend configuration. All existing command-line operations, catalog subprocess
protocol, playback engine, indexed seeking, disk cache, queue and old GUI are retained.
Default launch opens Slint; `gui-legacy` opens egui for comparison. The old root build
remains untouched until this PR is accepted.

```powershell
cd prototypes/studio-slint
cargo build --release --bin veloce --features live,catalog
./target/release/veloce.exe
```

Real search is submit-on-Enter or search button, with one in-flight bounded worker.
Artwork uses three workers, shared HTTP client, validated hosts, bounded response/decode,
96/160/256-pixel rounded RGBA textures, 4 MiB cache target (not total process RSS).
Controls are connected to GuiPlayback, not simulated timers. No WebView.
Albums show discovered tracks grouped by album and artist, not complete remote album results.
Named local playlists and likes store only public music IDs/metadata under LOCALAPPDATA;
local files and authorized URLs can be played but aren't persisted. Save current to a
playlist from its detail page. Queue remains separate and bounded at 32 items.
Live YouTube Music search/playback still depends on the existing resolver setup and upstream.
The full remote collection API, visual comparison, and memory/latency profiling remain
separate acceptance criteria. The fixture preview stays available as a separate binary.
