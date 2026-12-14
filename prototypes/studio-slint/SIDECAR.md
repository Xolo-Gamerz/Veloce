# SIGNAL / SIDECAR native contract
Approved source: veloce_signal_sidecar.html, final CSS override. Header 58, left rail 210
(186 <=900), right 278 docked >=1120 otherwise overlay, dock 92, main padding 24/18,
max content 980; stage 196 high, art <=160; collection tiles <=152; track rows 62,
titles 15, metadata 13, control targets 38 and glyphs 20. Segoe UI.
Palette #111216 #17181d #1c1e24 #30323a #f1eee9 #b7b7c2 #9799a5 #d4c6ff #ff627b.
Native UI shares the existing playback, catalog, artwork and library implementation.
Static layered record sleeves are used instead of CSS rotation and blur, and no new
dependencies are added. The queue menu supports move up/down, play next and clear
confirmation; no drag-reorder or pointer-anchored context menu yet. Playlist name and description use modal editors and persist in the existing JSON. Navigation restores local collections by name rather than stale index. No fabricated artwork
palette or recommendations in live mode. Settings, sorting,
Ctrl+K/Space shortcuts, inline queue when closed, and complete pixel parity remain follow-ups.
Screenshot acceptance includes 1240, 820 and 1920 widths, detail, focus, likes, empty states.
