# Veloce development roadmap

The live [issue tracker](https://github.com/Xolo-Gamerz/Veloce/issues/5) is the source of truth.
Changes are made via PRs; only checked items with supporting evidence are complete.

| Stage | Scope | Progress | Tracking |
| --- | --- | --- | --- |
| M1 | WAV/AAC decoder, native byte-range transport, Windows CI, memory profiling | Core implemented; provider and device checks open | [PR #1](https://github.com/Xolo-Gamerz/Veloce/pull/1) |
| M1 blocker | YouTube music search/stream + HTTP 403 | **Partial:** fixed-video HTTPS + PCM live verified; search-selected tracks still fail | [Issue #2](https://github.com/Xolo-Gamerz/Veloce/issues/2) |
| M1 blocker | Physical WASAPI output | **Unverified:** headless tests do not prove speaker output | [Issue #3](https://github.com/Xolo-Gamerz/Veloce/issues/3) |
| M2 | GPU-accelerated native Rust UI (no WebView) | Not started | [Issue #4](https://github.com/Xolo-Gamerz/Veloce/issues/4) |

## Test verdict rules

- **Pass:** actual successful test evidence in logs; CI cache success is not proof of functional output.
- **Fail:** deterministic regression fails; block merge.
- **Unverified:** missing physical device, upstream provider 403, no audio callback, or skipped external tests. Never interpret as pass.
- **Live provider tests:** separate, non-gating diagnostics with clear PASS/UNVERIFIED step summaries. Cloud IP blocks must not break unrelated deterministic builds.
- **Windows output:** separate physical-device path is needed to close #3. The current headless mixing and memory tests cover a different behavior.

## Performance and architectural constraints

Pure compiled native Rust on Windows 10/11 x64; no bundled Electron, Tauri, WebView, Python interpreter, browser simulation, or arbitrary background service. Preserve small peak working set and build times, and publish a downloadable x64 executable on successful CI.

Current CI links: [Windows](https://github.com/Xolo-Gamerz/Veloce/actions/workflows/windows.yml) and [Catalog diagnostics](https://github.com/Xolo-Gamerz/Veloce/actions/workflows/catalog.yml).
