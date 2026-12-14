# Sondle desktop architecture

The production Windows application is built from [the Studio manifest](prototypes/studio-slint/Cargo.toml) with `live,catalog`. The shared [entry point](src/main.rs) selects the Slint adapter under `studio_frontend`. Studio disables root default features to avoid linking egui. The legacy root target and the separate fixture preview retain their roles in CI.

## Data flow

- [Studio](prototypes/studio-slint/ui/studio.slint) owns layout and interaction. [The live adapter](prototypes/studio-slint/src/live.rs) translates actions into playlist edits, playback commands and bounded models.
- [Session](src/session.rs) coordinates the Windows audio worker. [Media](src/media.rs) separates files, HTTP byte ranges and external resolver pipes. Playback uses the same queue and controls across sources.
- [The catalogue](src/providers/catalog.rs) validates metadata from the worker. [The direct provider](src/providers/direct.rs) validates supplied manifests. A stream ticket stays separate from a catalogue record.
- [Artwork](prototypes/studio-slint/src/live_art.rs) uses bounded background work and a reusable HTTP client. The 4 MiB decoded cache budget excludes renderer allocations, active image handles, compressed data and temporary decode buffers.
- Library and session files use local JSON. Local paths and direct stream URLs are excluded from persisted track lists. Catalogue searches and remote artwork can contact third-party servers. Resolver diagnostics must omit private URLs.

## Design and verification

Use dark neutral surfaces, lavender selection accents and warm light text. Keep the dock visible, preserve useful keyboard focus and avoid continuous decorative animation. Test with the native software renderer at narrow, standard, wide and scaled laptop sizes. Verify keyboard, drag and window restoration separately. A fixture screenshot covers the component layout only.

See the [Windows verification guide](docs/WINDOWS.md) and the [historical egui design brief](https://github.com/anurag-05-cmd/sondle/blob/126598249f576bb8049987565ab854abb7ad061cde81be9b6e08a401cb208551/STUDIO.md).
