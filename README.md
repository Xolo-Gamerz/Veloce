# Veloce

Native Rust music player for Windows x64 with the Slint / Signal interface. See the [development roadmap](ROADMAP.md) and [live issue tracker](https://github.com/Xolo-Gamerz/Veloce/issues/5) for milestone status.

**Download:** open a successful [Windows x64 build](https://github.com/Xolo-Gamerz/Veloce/actions/workflows/windows.yml) on `main` and download the unarchived `veloce.exe` artifact. This is the production Slint player, built from `prototypes/studio-slint/Cargo.toml` with `live,catalog`. The `core-test-binary` artifact is an internal legacy executable for engine regression tests, and `studio-native-preview` is a design fixture; neither is the app download. Version tags publish the tested Slint executable to [GitHub Releases](https://github.com/Xolo-Gamerz/Veloce/releases).

```powershell
.\veloce.exe play "C:\Music\example.m4a"
.\veloce.exe play "https://your-server.example/example.wav"
.\veloce.exe profile "C:\Music\example.m4a" 12
```

Inputs are local WAV or AAC-LC in MP4/M4A and direct HTTPS URLs with HTTP 206 byte range support. The player uses Rodio, Symphonia and the default Windows output device. One network block is 64 KiB and the player queues up to four quarter-second PCM blocks.

## Automated verification

Run `cargo test --release --locked` for transport and AAC decoding tests. The AAC fixture is a generated quarter-second 440 Hz sine wave at 44.1 kHz.

Windows CI runs the release executable through the decoder and Rodio mixer without a sound device. It exercises local WAV, AAC/M4A and a loopback HTTPS range server for 12 cycles each. It also tests interrupted streaming and executes a temporary SQL schema and query through Windows' winsqlite3.dll. The HTTPS fixture trusts its temporary certificate only on the loopback client.

The Actions summary lists process high-water marks and private commit growth. The playback-traces artifact contains per-cycle readings. The job fails at 90,000,000 bytes for peak working set or peak commit, or over 4,000,000 bytes of private growth from cycle 4 to 12. The growth limit is a regression heuristic. These accelerated runs exclude physical WASAPI playback, desktop graphics and future catalog workloads.

## Catalog feasibility

`cargo run --locked --features catalog --example catalog -- "Beethoven Moonlight Sonata"` runs the optional RustyPipe probe. It searches for an official song, resolves an AAC representation and checks a bounded MP4 range. This network-dependent diagnostic uses RustyPipe's QuickJS dependency and is excluded from the distributed player. The probe now verifies two bounded HTTP 206 ranges and attempts real PCM decoding through Veloce's native HTTPS range reader. RustyPipe can optionally invoke an external `rustypipe-botguard` executable for PO tokens; it is **not bundled** with Veloce. Set `VELOCE_BOTGUARD_BIN` to its executable path when needed. The catalog CI runs offline regression tests, then reports a separate non-gating live smoke verdict; a cloud IP restriction or HTTP 403 is reported as **unverified**, not a pass. The distributed player still accepts direct inputs only.

`veloce device-smoke` opens the default Windows audio output and plays a 250 ms low-volume test tone when an endpoint exists. Hosted CI reports **unverified** if no output device exists. An opened stream alone does not prove audible audio on Windows 10/11 physical speakers; see [#3](https://github.com/Xolo-Gamerz/Veloce/issues/3).


## Catalog resource limits and CI speed

Catalog resolution is **optional diagnostic code**, not part of the shipped `veloce.exe`. One RustyPipe client owns metadata lookup and the upstream signature / PO-token logic. Veloce does **not** run a second decipherer or token generator. An external `rustypipe-botguard` helper is needed for some live videos and is never packaged with the native Windows player.

The catalog uses an **in-memory only** cache of at most eight signed HTTPS media tickets (each URL at most 8 KiB). Tickets are kept for at most five minutes, invalidated at least 30 seconds before any `expire` timestamp in the URL, and are evicted on failed playback verification. Entries without an expiry last at most 45 seconds. No signed media URL or token is written to our cache on disk or printed in logs. RustyPipe may separately persist its **non-media** metadata / JavaScript caches.

A green catalog workflow means the **offline unit tests passed**, not that YouTube Music is fully supported. The job reports independent, non-gating live verdicts for a fixed video and a search-selected music track. The catalog workflow uses a single Linux runner, one Cargo cache restore, and Node 24-based `actions/cache@v5`; the Windows workflow builds only code relevant to the distributed executable. Installing Bun or Node is unnecessary for a Rust/Cargo build.

**Limits:** Veloce currently has no GUI/queue/prefetch path to consume the cache across tracks, and the optional Botguard helper has not been included in whole-process Windows resource measurements. General search-selected YouTube Music playback remains blocked by outdated upstream signature extraction on some tracks (issue #2). Do not interpret the cache or fixed-video live pass as a full native-only YouTube integration.

## Native playback queue (Windows .exe)

The shipped executable supports a bounded, **one-track-ahead native queue** using local WAV/M4A or direct HTTPS audio sources:

```powershell
.\veloce.exe play-queue "C:\Music\first.m4a" "https://your-server.example/second.m4a" "C:\Music\third.wav"
.\veloce.exe profile-queue "C:\Music\first.m4a" "C:\Music\third.wav"
```

The queue accepts **1–32 inputs**, opens exactly one upcoming media source on a background thread, and buffers a maximum of one 64 KiB HTTP block for that next source. It does not download complete songs, open multiple audio devices at once, or spawn a second JavaScript / token generator. The queue detects a failed network read after decoding and returns a non-zero process exit code. CI plays a local WAV → loopback HTTPS WAV → AAC sequence and injects an interrupted HTTP-range stream, checking output and the 90 MB process budget. This is a sequential queue, **not gapless playback or catalog-based prefetch**.

**YouTube Music limitation:** The official YouTube API policies do not provide an unrestricted audio-only streaming API. Our optional RustyPipe diagnostic can resolve and decode a fixed video with the separate Botguard helper, but search-selected tracks still fail signature deciphering or CI access controls. The helper is not shipped in `veloce.exe`, and native, reliable YouTube Music playback has **not** been completed. Follow [issue #2](https://github.com/Xolo-Gamerz/Veloce/issues/2) for supported provider options and the remaining blocker.


## Lean native provider experiment

The `lean-provider` feature builds a separate experimental example with one reusable blocking HTTP client and bounded JSON parsing (1 MiB API responses, 2 MiB bootstrap, 20 compact search results). It contains no RustyPipe, QuickJS, Botguard, Node.js, WebView or external downloader. The production `veloce.exe` remains unchanged. The rejected heavier `innertube-rs` benchmark now runs only by manual workflow dispatch.

```sh
cargo test --locked --release --features lean-provider --example lean_catalog
cargo run --locked --release --features lean-provider --example lean_catalog -- search "Beethoven Moonlight Sonata"
cargo run --locked --release --features lean-provider --example lean_catalog -- search-play "Beethoven Moonlight Sonata"
```

The anonymous private Music endpoint is **unsupported and experimental**. It accepts only provider-returned direct, non-DRM AAC HTTPS streams. Cipher-only formats, authentication requirements and HTTP 403/429 are explicit failures; there is no token generator or device-identity rotation. A missing public client-version field can optionally use an explicitly configured `VELOCE_MUSIC_CLIENT_VERSION`; the CI pin is taken from the prior reference library and is not a guarantee of compatibility. Do not distribute an audio-only YouTube integration without appropriate authorization.

The dedicated [lean provider CI](https://github.com/Xolo-Gamerz/Veloce/actions/workflows/lean-provider.yml) gates **40 MB peak RSS** and, on Windows, **65 MB peak commit** using OS-maintained high-water marks, and runs actual AAC fixture decoding and a denied-request test. It reports live metadata and live audio verdicts separately. A green fixture/memory job does not establish live YouTube playback. Integration into the default executable still requires successful live music coverage and a combined application memory benchmark (issue #2).

## Supported direct audio catalogs

Veloce now provides a native manifest-backed provider in the regular executable. Supply your own authorized HTTPS audio URLs (WAV or AAC/M4A, HTTP 206 ranges supported). No browser, account credentials, proxy service, or extractor is required. Example `catalog.json`:

```json
{"version":1,"tracks":[{"id":"demo","title":"My recording","artist":"Me","url":"https://your-server.example/recording.m4a"}]}
```

```powershell
.\\veloce.exe catalog-search catalog.json recording
.\\veloce.exe play-catalog catalog.json demo
.\\veloce.exe profile-catalog catalog.json demo
```

Optional `bitrate` (bits/sec) and `expires_at` (Unix seconds) are supported. Explicit expiry is checked 30 seconds early just before playback; update the manifest to obtain refreshed tickets from your authorized source. Signed URLs must be kept private: the app does not log them or copy them to a new cache. The user-supplied manifest itself may contain secrets. Limit: 512 KiB manifest, 128 records, 20 search results and 32 queued IDs. Catalog playback currently resolves sequentially (not gapless and not catalog prefetch). HTTPS is required outside loopback fixture tests.

Provider contract: `src/providers/mod.rs`; direct manifest adapter: `src/providers/direct.rs`; experimental YouTube catalog/session/protocol/resolver isolated under `src/providers/youtube/`. The legacy RustyPipe and innertube-rs workflows are manual comparisons, not default player dependencies. The daily lean compatibility workflow runs after it is merged to the default branch. Its live verdict remains separate from deterministic build and memory tests. No supported YouTube native audio authorization has been established.

## Built-in open music starter catalog

No manifest setup or account required:

```powershell
.\veloce.exe music-search piano
.\veloce.exe music-search Bach
.\veloce.exe music-play piano
.\veloce.exe music-play bitpop bach24
.\veloce.exe music-profile piano
```

Three CC0 recordings from Wikimedia Commons, with source and author metadata in [assets/open-music.json](assets/open-music.json). The original WAV recordings are streamed over HTTPS in bounded 1 MiB ranges (ordinary direct URLs retain 64 KiB blocks); no files are bundled into the executable. The catalog is intentionally small and does not include arbitrary YouTube songs or mainstream commercial music. The remote provider can be unavailable; live recording acceptance runs separately from offline fixture tests. See #6; #2 remains open for supported YouTube authorization.

## YouTube M1 acceptance (required)

The YouTube-specific CI uses `--require-live`. Its live acceptance fails unless a music search succeeds **and** the search-selected stream yields verified PCM with bounded memory; fixed-video probes, local fixtures and open-music catalogs cannot satisfy this gate. This is the minimum live smoke gate, not complete-track or 30-track coverage. The native player authorization remains blocked by upstream verification (#2). No new unofficial extraction or authorization mechanism is introduced by this change. A supported native stream authorization path remains a prerequisite for shipping YouTube audio.

## Stage 2: user-installed external resolver experiment (current architecture)

This section supersedes older native resolver/required-cloud-live acceptance descriptions above. Native catalog search and StreamResolver are separate. The Windows executable can invoke a separately installed current yt-dlp and optional QuickJS (qjs.exe) for media you have permission to access. No WebView, FFmpeg, Python or QuickJS is linked into Veloce, and no external binaries are shipped. Standard resolver options request direct AAC format 140; no cookies, custom client profiles, plugins, token generation or verification bypass are implemented. Authorization failures remain terminal. Install the tools independently; set VELOCE_YT_DLP and optionally VELOCE_QUICKJS to executable paths if not on PATH.

```powershell
.\veloce.exe yt-search "search text"
.\veloce.exe yt-resolve <authorized-video-id>
.\veloce.exe yt-profile <authorized-video-id>
.\veloce.exe yt-play <authorized-video-id>
$env:VELOCE_YOUTUBE_VIDEO_ID = "<authorized-video-id>"
cargo test --locked --release --test live_resolver -- --ignored --nocapture
```

Resolver success alone is not audio success. The ignored test runs the full native decode path, requires non-silent PCM, and prints the child job peak commit and player OS memory counters. It is not a complete catalog acceptance test or combined RSS measurement. The 150 MB combined transient and 30 MB native steady-state budgets are **targets, not measurements**. The process is assigned to a Windows kill-on-close job immediately after spawn; this is not an atomic sandbox. Direct manifest playback remains the deterministic HTTP fixture resolver; the regular CI does not call live external sources. The old lean direct diagnostic is manual opt-in. Next-track timed prefetch, combined tree RSS and multi-track live proof remain outstanding. See #2 and the roadmap tracker.

### Play an authorized YouTube link or a search result

```powershell
.\veloce.exe yt-play "https://music.youtube.com/watch?v=<video-id>"
.\veloce.exe yt-search "query"
.\veloce.exe yt-search-play "query" 1
.\veloce.exe yt-search-profile "query" 1
```

Search-play selects the explicit 1-based result (1–20); search results can change, so use a known video ID or link when identity matters. Links are reduced to validated video IDs before any subprocess starts; playlists are not expanded. The catalog HTTP client is dropped before resolving audio. The resolver reports its elapsed milliseconds and child job peak commit separately. Live playback requires a user-installed yt-dlp/QuickJS, authorized audio and an available Windows output device; a successful profile verifies decoded PCM, not audible speakers. The opt-in Windows live CI accepts the repository variable `VELOCE_AUTHORIZED_YOUTUBE_ID` for a recording you have permission to stream. It is independent of the release gates and never retries provider denial. Without this variable the live job is skipped, not passed.

### Download the Windows build directly

The Windows x64 workflow uploads the production Slint `veloce.exe` as a single unarchived artifact (no ZIP extraction), after its native UI and playback checks. Download it from a successful run on `main` while signed in to GitHub. The separately archived `core-test-binary` is used only by engine integration tests; it is not the desktop app. Tagged releases depend on both the production UI workflow and core checks. Historical artifacts may still contain the old egui frontend.

### Full-track acceptance and the 1 MiB provider denial

The desktop test decoded 5,701,632 stereo PCM samples at 44.1 kHz (64.64 seconds), then HTTP 403 at byte 1,048,576. A separate curl request at that offset also received 403 (ticket expiry not excluded). A similar historical provider-side serving limit was reported in https://github.com/philippe44/LMS-YouTube/issues/90; this does not identify the exact client or cause of the desktop failure. Changing the native buffer or retrying a denied request is not a verified remedy. `yt-profile` now requires a finite resolver-reported recording duration and compares it with decoded duration; it prints player memory counters even after media failure. Only a clean full-track decode emits `youtube_full_track=pass`. The historical live experiment is manual-only; the current opt-in Windows live acceptance is preserved. No client overrides, verification bypass, or denial retries are introduced. The full-track provider blocker remains open.

### Explicit authorized download-first experiment

The desktop download of the authorized test recording produced 24,059,904 stereo samples at 44.1 kHz (272.788 seconds), with no FFmpeg and a native player peak working set of 10.28 MB. This proves full-file decoding; it is not proof of incremental streaming. For content you have permission to download, `yt-fetch-profile <id>` and `yt-fetch-play <id>` invoke the ordinary external downloader, wait for a complete M4A, decode locally with the existing native engine, and remove the per-track temporary directory. No automatic fallback on denied direct requests, custom authorization, or credentials. The subprocess has a 120 s timeout, no download/fragment/extractor retries, and a 64 MiB yt-dlp maximum-size setting plus final file size validation (not a hard in-flight disk quota). File cleanup is checked on success and best-effort on error; abrupt termination may leave temporary files. Peak transfer commit and player metrics are reported separately. The offline fixture exercises download success, denial, missing file, duration mismatch, and cleanup; real integrated desktop acceptance is still required. Existing `yt-play` / `yt-profile` remain direct-stream experiments.

### Incremental stdout streaming (current playback experiment)

`yt-play` and `yt-profile` now select the explicit authorized incremental subprocess path, as do search-play/profile. The older independent range transport remains available as `yt-direct-play` and `yt-direct-profile`; `yt-fetch-*` is only a diagnostic full-file alternative, never an automatic fallback. The subprocess uses standard stdout output, direct HTTPS AAC format 140, no retries or custom authorization, and separate bounded stderr metadata. Eight 32 KiB channel slots plus one producer and one reader chunk provide backpressure (320 KiB media chunks, excluding OS pipe, decoder and PCM buffers). No temporary audio files. A non-seekable Rodio/Symphonia decoder requires a streamable M4A layout; arbitrary seeking is unavailable. `yt-stream-probe` decodes one PCM block and cancels the child without claiming full-track success. A 20-second idle read timeout does not expire during normal playback backpressure. Complete acceptance requires subprocess success, expected duration, and clean decode. CI builds a fragmented AAC fixture from the committed tone packets (no FFmpeg dependency) and uses a producer gated on first PCM, plus denial/cancellation tests. Actual upstream pipe playback and combined live memory remain unverified.

### Milestone: real-time benchmark

Run `veloce.exe yt-bench <authorized-id>` for full-track actual Windows device playback and opt-in metrics, or `yt-bench-headless <authorized-id>` for a paced software mixer (no audio device). Both use the same incremental pipe, no media files. JSON lines `bench_resources` and `bench_playback` report 100 ms Windows job process-list working-set/private-memory sampling (summed working sets can double-count shared pages; peaks between samples may be missed), incomplete samples, playback-phase mean, cumulative CPU time and one-logical-core-normalized CPU percentages, first decoded/submitted timestamps, maximum PCM queue depth, and starvation proxy counts. A proxy is an empty Rodio sink before replenishing it, or a >20 ms late block in the paced mixer; it is not a hardware underrun counter. First submitted is not measured speaker latency. CPU/job sampling starts just after spawning the child and stops after playback, before transfer status validation; final full-track marker is required. Headless timing test uses a short real AAC fixture; live RAM/CPU targets require a desktop run. No new runtime dependencies.

#### Real-time failure reporting

Desktop benchmark on the 273 s test recording ended after 141.5 s with generic ResolverFailed, despite earlier successful accelerated decode. The real-time RAM target was not met (109.05 MB sampled combined peak WS; 92.03 MB mean playback WS); native peak WS was 14.66 MB. Cause of incomplete transfer is not yet established. This update preserves the existing streaming policy and adds decoded duration even on failed transfer, pipe byte count/EOF/read-error state, terminal decoder read time, child exit code, and sanitized timeout/incomplete-transfer/connection-loss categories. Paced fixture tests inject mid-track failures and clean premature EOF. No retry after denial, transport override, or larger media buffer is introduced.

### Bounded buffer reliability experiment

The second real-time desktop run decoded 161.727 s before the downloader exited with connection loss. Native pipe error was None; there is no evidence yet that buffering caused the upstream failure. The fixed-slot channel is replaced by an exact byte-bounded FIFO with condition-variable backpressure and explicit cancellation. Set `VELOCE_PIPE_KIB` to 32–2048, in multiples of 32 (default 256); e.g. PowerShell `$env:VELOCE_PIPE_KIB = "1024"`. This caps the compressed queue itself; the producer has one additional 32 KiB chunk and OS pipe/decoder/PCM memory is separate. Playback starts as soon as decodable packets arrive; it does not wait for a full buffer. `bench_transport` reports capacity, high water, bytes received/consumed, completed producer block counts/durations, first stdout byte and EOF timings. Timing starts when the pipe queue is created, slightly after process spawn; it measures local stdout backpressure, not TCP server behavior. A short recording may fit in the bounded queue, but no full-track staging is required or used. No automatic resizing, retries, signed URL changes, or denial fallback. Compare 256, 1024 and 2048 KiB under the same real-time workload; do not infer a reliability fix solely from local tests.

### Playback session milestone

The successful desktop 2 MiB experiment is now the provisional default (override `VELOCE_PIPE_KIB=256` for the earlier budget). This is a policy choice from one successful recording, not a proven universal reliability fix. The 2 MiB cap remains hard. `yt-bench` and `yt-bench-headless` accept up to 32 recordings sequentially, reporting per-track metrics and stopping on failure. Benchmark samples now distinguish playback after the Windows resolver job has no active processes from playback with a live resolver; timestamps are sampled, not exact process exit times.

`veloce.exe yt-session <authorized-id> [more ...]` opens one Windows audio output stream for the queue. Type `pause`, `resume`, `skip`, `status`, or `quit` followed by Enter. Tracks are resolved sequentially and a skipped job is cancelled and reaped before the successor opens. EOF on stdin leaves the queue running. A transfer failure stops the queue; no denial bypass, automatic retry, seek or prefetch yet. Pausing can prolong network backpressure and does not guarantee remote session survival. `yt-session-headless` uses a paced software mixer and is tested in CI on different-length AAC recordings, pause/resume and skip/quit. This does not verify physical Windows output control or long-duration upstream reliability.

### Strict native resumable transport (separate prototype)

`resilient-play <authorized-https-url>` and `resilient-profile <authorized-https-url>` use a separate 64 KiB atomic-range reader. It requires a strong ETag and consistent Content-Range, length and identity; sends If-Range on subsequent requests; never publishes partial blocks. At most two retries per block and 16 per reader, only on transient request/body failures or selected 5xx; 401/403/429, ignored ranges, changed identity and malformed responses terminate. Requests time out after five seconds. Cancellation drops an in-flight async request, checked at 10 ms intervals; the API is tested but not yet wired into the interactive session. `transport-probe` emits exact bytes to stdout for synthetic fixture testing, with metrics on stderr. No disk media staging, no automatic fallback, no YouTube resolver integration or change to the existing yt-* modes. Requires a compatible authorized HTTP source; strong ETag is deliberately mandatory, so many media servers may not qualify. CI injects faults into synthetic 8 MiB responses and verifies SHA-256 plus a real AAC decode. The 64 KiB application block excludes HTTP library and decoder buffering; not a measurement of total RAM. Existing session remains unchanged.

### Unified engine v1

`engine <file|authorized-https-url|yt:authorized-id> [more ...]` and `engine-headless` run the same persistent session. Local files and compatible strong-ETag HTTP sources are seekable to the decoder; the external pipe is forward-only. Sources are opened sequentially, no concurrent prefetch. JSON lines on stdout have `version:1`, `event`, track index when applicable, and never contain input paths or signed URLs. Send JSON lines such as `{"cmd":"pause","id":1}`, `{"cmd":"resume","id":2}`, `{"cmd":"status","id":3}`, `{"cmd":"skip","id":4}`, `{"cmd":"quit","id":5}`. Commands have unsigned numeric correlation IDs; malformed lines are rejected, EOF leaves playback running. Decoded position is not audible playback position. Completion events include PCM sample count, noncryptographic regression fingerprint, duration-verification flag, per-source transfer metrics; resource snapshots after track cleanup report player WS/private/peak/handle count. HTTP cancellation is registered before open; local regular-file I/O is checked between calls, not forcibly interrupted. The old yt-session commands use the same controller with legacy output. This is a CLI engine protocol, not yet an embeddable public API or GUI. YouTube transport policy is unchanged; synthetic mixed-source testing does not establish upstream compatibility.

### Experimental YouTube connection-loss recovery

`yt-recover-bench <authorized-id>` and `yt-recover-bench-headless <authorized-id>` are separate opt-in experiments. The ordinary `yt-*` transports remain unchanged. A single fresh ordinary transfer may be attempted after a classified transient connection loss/timeout/incomplete transfer, only after the first job is reaped, valid duration metadata was observed and the already-published prefix is nonempty and at most 64 MiB. No retries on authorization, login, bot/age verification, rate limiting, malformed metadata, local read errors or unknown failure. Upstream retries remain disabled. A SHA-256 digest of all published compressed bytes must match the new stream's entire prefix before any new suffix is released; no replay bytes enter the decoder. Short or different prefixes fail. Final duration metadata must agree and decoded duration is checked. SHA-256 proves prefix equality to cryptographic confidence, not identity of the unseen suffix or proof of uninterrupted audible playback. This is not an upstream access workaround. No signed URL manipulation, disk staging or new external runtime. One 2 MiB FIFO, one 32 KiB inner FIFO, and fixed-size scratch/digest state; HTTP library and process memory excluded. `bench_recovery` reports attempts, replayed bytes, verified prefix, published bytes and maximum observed per-attempt job peak commit; this is not combined working-set telemetry. Live compatibility remains unverified; existing normal benchmark is unchanged. CI uses synthetic AAC and fake downloader faults.

#### Deterministic recovery benchmark

Opt in with `veloce.exe yt-recover-bench <authorized-id> --fault-after-bytes 1048576`. Exactly at the specified published compressed byte count, deliberately terminate the first still-running downloader job and discard its unpublished inner-queue bytes. Require valid initial metadata and the explicit injected exit code; known upstream access denials stay terminal. The ordinary one-retry prefix verification path then handles the restart. A missed injection is a failed experiment, not a successful recovery claim. This simulates process loss, not a real network failure. `bench_recovery` includes injection flag, queued bytes at fault and elapsed time until prefix verification. `bench_resources` samples player and both sequential jobs over the session, sums cumulative child CPU, and counts post-exit playback only when no further attempts can start. Sampled combined working set may double-count shared pages; instantaneous peaks may be missed. No changes to standard yt-play or yt-bench retry behavior.

#### Resource acceptance and startup diagnostics

The current combined sampled working-set peak target is below **150,000,000 bytes (150 MB)**, replacing the old 100 MB target; native post-final-resolver-exit mean working set remains below **30,000,000 bytes**. The opt-in conservative sum-of-commit-peaks check uses 150 MB as a separate proxy, not a working-set measurement. Benchmarks expose both working-set targets and sampled comparisons; absent samples produce null. These are measurement targets, not runtime memory limits or guarantees against unsampled spikes. The 2 MiB compressed FIFO is unchanged. A desktop forced-interruption run completed one authorized recording with two attempts, a verified 1 MiB prefix, 4.134 s recovery, zero software starvation proxies, 115.87 MB combined sampled peak and 16.54 MB post-exit mean native WS. Intermittent startup access rejection and broader catalog reliability remain unresolved.

On downloader nonzero exit, `resolver_failure=` on stderr contains only fixed labels and numeric values: phase hint, before_dl marker presence/validity, media bytes received, exit code, classified reason, explicitly reported HTTP error status phrases and extraction/download error hints. It does not emit raw stderr, URLs, headers, tokens or IDs. Absence of the marker does not establish the exact upstream request that failed; a status phrase is evidence from stderr, not independent HTTP observation. Existing retry/denial policy is unchanged. A denied request is terminal.

## Native desktop preview (M4.1)

Run `veloce.exe gui` or launch without arguments on Windows. The first native egui/eframe Glow preview uses a compact dark layout, source entry, real catalog search, up-to-32-item queue, play/pause/resume/next/stop, volume, status and decoded-time progress. Queue editing and search are disabled during a running session to prevent conflicting resolver work and preserve a bounded first milestone. The GUI owns a typed same-process controller; the engine worker owns the audio device and reuses the existing decoder and local/HTTP adapters. GUI external sources opt into verified prefix recovery; existing CLI engine behavior is deliberately preserved for regression coverage. No WebView or local web server. Use `yt:VIDEO_ID` for media you are authorized to stream, or a local WAV/M4A path. Search and playback use existing provider restrictions. Album art, previous/seek, persistence, native file picker, dynamic queue mutation and visual refinement are subsequent milestones. Time shown is submitted/decoded position, not speaker time. Physical audio, interactive graphics and full application memory need desktop measurements; hosted CI graphics smoke is non-gating. `gui-engine-smoke` exercises the actual same-process controller with paced headless audio and no GUI window.

### Desktop catalog provider

The experimental native Music bootstrap depends on private page configuration fields and may return `BootstrapMissing` when the page no longer exposes them. The desktop preview now selects the installed yt-dlp standard metadata-only YouTube search command upfront (flat results, maximum 20, no media download, no automatic fallback or access-denial retry). It uses the same bounded subprocess supervisor as the resolver and only retains IDs, titles and channel/uploader labels. This is general YouTube search, not a verified YouTube Music songs-only index. Search availability and playback authorization are separate. Search and playback are mutually exclusive in this preview to avoid overlapping external jobs. CLI `yt-external-search "query"` exercises the same catalog path; the old `yt-search` remains a private-bootstrap diagnostic. Search is not a workaround for an access denial; respect service restrictions. Offline tests use a fake subprocess, not live search.

The catalog output template is shared with the real pinned upstream executable contract test. yt-dlp comma-separated field alternatives select one value; dictionary projection `%(.{id,title,channel,uploader})j` returns the JSON object expected by Veloce. The upstream experiment verifies the actual production template on local metadata fixtures, including Unicode and missing optional fields. No live provider access is needed for this contract test.

### Mutable desktop queue and concurrent discovery

The GUI retains a bounded 32-track list and passes a live queue to the same-process engine. Tracks can be appended during playback and upcoming entries removed; current and previously played entries are protected until stopped. Repeat all defaults on and can be changed live: Next and natural completion wrap at the end when enabled, otherwise the session finishes. Failed tracks remain terminal (no retry loop on denial). Search uses a separate bounded single-flight gate, so one metadata-only process can coexist with one audio resolver; this is not prefetching audio. The 150 MB combined peak WS target is unchanged but has not been validated during concurrent discovery and may be exceeded by a temporary second process. The GUI can start playback while searching. The headless integration fixture holds a streaming child open, verifies that metadata search completes concurrently, appends a source, skips to it, wraps back and stops. The CLI benchmark and non-GUI queue semantics are unchanged.

### Queue row interaction and CI cache refresh

Click a queue title or number to play that entry immediately, including while another source is playing. Selection cancels the old track and reuses the same output session. Any queue entry can be removed during playback; removing the current track selects its successor (wraps when repeat is on), and removing the last track stops the session. All indices are adjusted under the queue lock. During final shutdown, an edit may be rejected with a status message rather than corrupt the queue. Tests exercise direct selection, wrap, current removal and empty-queue stop. Windows release cache namespace rotated after measured stale cache hits rebuilt GUI dependencies. All release and integration checks remain gating; the first fresh-cache build is expected to be cold, and subsequent runs must be measured before claiming a speedup.

### Native desktop visual revamp (phase 1)

Veloce now uses a charcoal/lavender native egui shell with functional Discover, Queue and Open audio navigation, an artwork-led now-playing sidebar, compact search rows with play-now and add actions, a custom vector transport bar (previous/play/pause/next/stop/repeat) and volume. The queue panel remains usable during playback; clicking an already queued search result's play action selects it instead of duplicating it. Previous wraps when repeat-all is enabled, otherwise restarts the first track. The progress line is deliberately read-only and denotes decoded audio, not audible position; seeking and accurate position remain phase 2.

Artwork is a public video thumbnail, not necessarily official album cover art, fetched only from a fixed HTTPS thumbnail host with validated IDs and no redirects. One worker, 512 KiB input cap, 1024px dimension cap, 256px output textures and 12-entry cache; at most six search thumbnails plus the selected track are requested. Failed artwork uses a vector placeholder, without blocking playback or search. JPEG support activates existing locked image dependencies. The first build after changing the lockfile may be cold. No change to playback authorization or recovery policy. Full-window rendering, concurrent resource budget and physical appearance still require desktop validation; layout and actual JPEG decode tests are included.

### Desktop layout and music catalog corrections

The transport is reserved as a fixed 120px bottom region with explicitly disjoint metadata, controls, volume, status and progress rectangles. Navigation, content and now-playing use separately clipped regions. Rows fill the available width rather than shrinking around title text. Artwork requests are now based on actually visible cover rectangles, including scrolled search results and queue rows, with the selected track first. The cache is capped at 32 256px textures (at most 8 MiB raw RGBA pixels, excluding renderer overhead), one worker, no unbounded prefetch.

Discover defaults to Songs (existing native Music adapter, server-side song filter and explicit audio-track renderer typing). Videos is a separately selected general YouTube search mode. No automatic provider fallback on failure or access denial. The previously observed BootstrapMissing remains possible; nested public bootstrap configuration is now recognized in addition to legacy keys. Strict typing can omit legitimate recordings with missing metadata, and live music catalog availability is unverified. Metrolist's typed/filter-specific catalog architecture informed this distinction; no source copied. See https://github.com/MetrolistGroup/Metrolist/blob/main/shared/src/commonMain/kotlin/com/metrolist/shared/api/YouTubeSearchOperations.kt . Playback architecture unchanged. Geometry tests exercise multiple viewport sizes; actual display still requires desktop validation.

### Song catalog worker (experimental live acceptance)

The shipped Windows build now enables the existing locked RustyPipe 0.11.4 catalog feature. Discover searches songs only. A short-lived self-spawned `catalog-worker` calls only `music_search_tracks`, accepts typed official audio tracks, and emits a bounded versioned JSON metadata envelope. The GUI never calls the old page-bootstrap search or general video search. The native audio resolver/engine is unchanged. Metadata includes artists, album, duration and allowlisted public cover URLs, with existing bounded image loading; no signed stream URLs or audio in the catalog IPC. The existing job supervisor limits worker lifetime/output and logs elapsed time, worker peak WS and job peak commit; these are not a combined player+resolver memory measurement. No automatic fallback or client rotation is implemented in Veloce. RustyPipe is an unofficial provider. This worker explicitly disables authentication, persistent storage and report files, and selects one HTTP attempt. Live reliability still needs verification. `veloce.exe songs-search "montagem coma"` runs the exact GUI catalog path without playing anything. `songs-search-fixture fixture` validates the real typed model projection and IPC offline, including video/podcast exclusion and duplicate removal. Build locally with `cargo build --release --locked --features catalog`; lean builds keep the experimental provider independent. The official Windows artifact includes catalog support, with no separate executable required. The 150 MB combined target remains subject to measurement during concurrent playback and search. 

### Consumable queue and playback history

Desktop Play Now sets the current item directly; + Queue adds unique upcoming sources (32 max). Current is never shown in Up next. Natural completion and Next consume the queue, with repeat off by default. Repeat One repeats only on natural completion; Repeat All cycles deliberately queued tracks only, not arbitrary Play Now selections. Shuffle chooses among upcoming tracks, without duplicates. A separate 32-item session history supports Previous and history-page playback; no disk persistence. The same-process engine owns this model under its existing queue/control lock order. No change to the audio resolver or forward-only streaming transport. Seeking and accurate rendered timestamps remain a separate transport milestone. Offline tests cover queue consumption, duplicate rejection, history, repeat modes and shuffle, with a paced engine test for live search and transitions.

### Windows installation and updates
Download `VeloceSetup.exe` from a successful Windows CI run or a stable tagged GitHub Release. The per-user setup installs Veloce and automatically fetches pinned, SHA-256-verified yt-dlp and QuickJS binaries from upstream. No PATH setup is required. Internet is required during installation; the installer does not redistribute the upstream executables. Library and session data remain under `%LOCALAPPDATA%\\Veloce`, outside the installation directory. In-app **Updates** checks stable GitHub Releases on demand and verifies the release asset digest and byte length before launching the interactive installer. Release tags must use `vX.Y.Z`. The raw EXE remains available for portable use with resolver tools beside it. The current build is unsigned; hashes verify integrity, not independent publisher identity.
