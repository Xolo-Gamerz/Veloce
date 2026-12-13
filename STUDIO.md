# Studio — approved desktop design
Source: user-approved interactive Studio HTML reference, 2026-12-13.
Native egui only. All dimensions logical points: rail 206, drawer 292, top 56, dock 104, content padding 24, row 64, list artwork 48, dock artwork 56, play 48, seek track 6 / thumb 13. Narrow windows: compact rail below 900; automatically hide drawer below 1120 to preserve content. Palette: #101114 background, #14161B rail, #1B1D24 surface, #292D38 hover, #292B33 border, #F3F1F8 foreground, #B9BBC7 secondary, #C5B8FF accent, #28213F accent foreground.
 
## Catalog extension (not yet implemented)
Keep songs, albums and playlists separate from the runtime queue. Add typed album/playlist IDs and paginated bounded metadata workers, collection detail pages with cover/title/artist/track listing, explicit play and enqueue actions, local named playlists and favorites persisted as metadata only. Do not treat a partial search result as a complete album. No made-up recommendation data. Do not change the playback engine or raise queue bounds without tests. Session likes are an interim UI feature only.

## Performance
No WebView, remote fonts, blur, or continuous decorative animations. Fixed top/footer geometry. Artwork up to three concurrent requests, reused HTTP client, visible requests only, 96/256 px textures, 4 MiB nominal RGBA cache budget (not process/GPU peak), backoff on failure. Existing audio cache and decoder unchanged. Test layouts at narrow and wide sizes, artwork byte cap, actual GUI startup, peak memory and interaction latency. No claim of pixel parity until native screenshots and manual interaction are verified.
