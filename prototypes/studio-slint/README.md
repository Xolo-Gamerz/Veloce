# Veloce Studio — native Slint prototype

This standalone crate is deliberately isolated from Veloce's working playback engine.
The production egui app is unchanged. The design is authored in ui/studio.slint,
not HTML at runtime. Exact Studio CSS palette, dimensions, typography, native vector
icons and synthetic gradient artwork are translated into native Slint components.
The eight tracks and two playlists are offline fixtures, not a catalog or stream.

Run on Windows:
```powershell
cd prototypes/studio-slint
cargo run --release
```

CI builds a separate executable and captures actual native window snapshots
(Home, Search, Albums, Playlists and narrow Home). No browser, audio, network,
or Veloce integration required. The preview uses the software renderer for a
deterministic baseline; a GPU renderer and the real core are separate experiments.
Do not merge until the user has compared the real window with Studio HTML.
Slint's license terms must be reviewed before shipping a combined app.

Known differences: native font rasterization, titlebar, scrollbar and
placeholder-art rendering may differ; collection screens are new design
extensions. The demo simulates controls; it does not decode or stream music.
