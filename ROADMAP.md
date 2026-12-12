# Veloce development roadmap

The live [issue tracker](https://github.com/Xolo-Gamerz/Veloce/issues/5) is the source of truth.
Changes are made via PRs; only checked items with supporting evidence are complete.

| Stage | Scope | Progress | Tracking |
| --- | --- | --- | --- |
| M1 | WAV/AAC decoder, native byte-range transport, Windows CI, memory profiling | Core implemented; provider and device checks open | [PR #1](https://github.com/Xolo-Gamerz/Veloce/pull/1) |
| M1 playable music | Built-in open music catalog | Implementation in PR; live acceptance required | [Issue #6](https://github.com/Xolo-Gamerz/Veloce/issues/6) |
| Separate provider blocker | YouTube music search/stream + HTTP 403 | **Partial:** fixed-video HTTPS + PCM live verified; search-selected tracks still fail | [Issue #2](https://github.com/Xolo-Gamerz/Veloce/issues/2) |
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

## Immediate P0

- #6: real licensed recordings through the normal Windows executable, complete non-silent decode and under 90 MB whole-process peak RSS/commit.
- #2: YouTube-specific authorized playback remains unresolved; not equivalent to open-music coverage.
- #3: physical audio endpoint evidence remains required; headless decode is not speaker verification.
- #4: native UI after core playback acceptance.

## Stage 2 pivot: external resolver experiment

- Catalog search and stream resolution are independent interfaces; the Windows executable can call a user-installed resolver for authorized recordings only.
- Core CI runs deterministic resolver, AAC/HTTP, queue and memory tests; live YouTube acceptance remains opt-in and UNVERIFIED until real decoded audio passes. The legacy direct endpoint and open-music live probes are manual diagnostics, not M1 acceptance.
- External executable and runtime are never bundled. One lookup per process, bounded output, 30 s deadline, assigned Windows job cleanup and child job peak commit reporting. No guarantee of sub-100 MB total memory, authorized stream availability or physical endpoint playback yet. Next-track timed prefetch and strict whole-process-tree RSS require follow-up.
