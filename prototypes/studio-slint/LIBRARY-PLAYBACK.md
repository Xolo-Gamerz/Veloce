# Library & Playback update

The Windows softbuffer partial repaint defect matches Slint #13537 / #13568.
Upgrade Slint from 1.15.1 to 1.19.1 (contains upstream repaint fix); retain software rendering and no permanent full-frame redraw loop. CI captures visible Windows client pixels after three minimize/restore cycles, in addition to native snapshot checks.

Collection playback replaces the queue with subsequent tracks (or the remaining
collection shuffled once), and supports up to 1024 pending metadata entries. Repeat
All rotates through the materialized order. History remains capped at 32. Main song
lists use 40-item pages and the drawer shows the first 32. Drag the grip to reorder
queue, liked songs, or a local playlist; use arrows/menu for smaller moves. Local
ordering persists. Remote collections are read-only. Remote playlist continuation
fetches bounded metadata, up to 1024 tracks per collection, in the existing worker.
Search still uses its original 20-track contract. Library fallback autoplay is
toggleable from On Deck and uses known or liked tracks not in recent history, not
a recommendation API. Clear queue disables autoplay to honor the explicit stop intent.
JSON storage remains bounded at 16 MiB, 1024 likes and tracks per local playlist.
No audio caching changes, no new rendering framework.

Library track views filter by title/artist and sort by title, artist or duration without changing saved manual order. Dragging is disabled in sorted or filtered views. Public collections can be copied into editable local mixes; menu actions move tracks across page boundaries. Custom artwork remains a separate feature.
