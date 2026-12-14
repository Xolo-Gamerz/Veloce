# Sondle roadmap

## Windows release gate

1. Resolve and retain the separate Studio lockfile. Run root and Studio formatting, Clippy, tests and release builds. Check the resolved dependency graph against current advisories and review third-party notices.
2. Run the deterministic CLI resolver, HTTP recovery, engine, native keyboard, drag, restore and screenshot suites. Confirm that 401, 403 and 429 responses remain terminal.
3. Use an authorised recording to verify full playback, pause, seek, switching and device changes on physical Windows hardware. Record stream opening, decoded PCM, completion and audibility separately.
4. Compare release builds on the same Windows host with fixed display scale, library, media and resolver configuration. Record working set, private commit, CPU, launch, search and switch latency. Include idle, artwork-heavy navigation and 30-minute and two-hour playback.
5. Verify a clean installation, missing optional tools, legacy library preservation and checksum integrity before considering signing, an installer or a release tag.

## Product priorities

- Keep library queries usable without a remote service. Evaluate indexing against measured load and update times before adopting SQLite.
- Prioritise additional native audio formats using licensed fixtures and audited feature changes. Check binary size, decoding, seeking, malformed inputs and playback duration for each.
- Make recording identity explicit across providers. Keep studio, live and cover versions distinct. Never replace an unavailable recording solely by title.
- Check keyboard focus, screen-reader output, narrow windows and high-DPI layouts against actual desktop captures.

## Evidence

[Windows measurement guide](docs/WINDOWS.md) records a resolver-only run. A successful cache restore or headless decode cannot certify a desktop release. Mark skipped or unavailable checks explicitly.

[Earlier Veloce development history](https://github.com/anurag-05-cmd/sondle/blob/126598249f576bb8049987565ab854abb7ad061cde81be9b6e08a401cb208551/ROADMAP.md) includes prior milestones and playback diagnostics.
