# Experimental `innertube-rs` provider benchmark (not shipped)

This is a **separate Cargo package** under `spikes/innertube`. The root
`veloce.exe` still compiles the original audio engine, with no `innertube-rs`,
QuickJS, or extra download helper in its dependency graph.

## Why this experiment exists

RustyPipe's existing optional provider diagnostics resolve a known video with
a Botguard sidecar but fail YouTube Music search-selected streams. This spike
tests `caya8205-2/innertube-rs` **0.14.1** (exact package version) instead.
It can execute YouTube player JS with an **in-process QuickJS C runtime**.
This is native code with no WebView/Node/Python subprocess; however, a
strict *100% Rust language* requirement would exclude its QuickJS C component.

## Acceptance bar (do not skip)

- Init, fixed-video and YouTube Music search probes must each remain **below
  65 MB sampled resolver-only RSS** on Windows and Linux. Veloce's complete
  target is 90 MB. A 65 MB provider limit reserves a *provisional* 25 MB for
  existing audio work and eventual UI; this does not prove combined-app fit.
- The fixed-video and real music-search probes must fetch two independent
  HTTP 206 ranges, including one **beyond byte 1,048,576**, and successfully
  decode **at least 4,096 non-silent finite PCM samples** with Veloce's
  exact `src/range.rs` transport. A resolved URL or green CI alone is not
  proof.
- An upstream provider failure is reported as `UNVERIFIED`. Any observed
  memory cap violation **fails the experimental CI job**.
- No signed URL, access cookie, visitor token, or provider error body is
  printed. HTTPS audio hosts are constrained to `*.googlevideo.com`.
- This experiment may not be adopted without checking its transitive
  dependencies and generating/committing a separate lockfile. The spike
  intentionally does not touch the production lockfile or Windows release.

## How to reproduce

```sh
cargo test --manifest-path spikes/innertube/Cargo.toml --release
cargo build --manifest-path spikes/innertube/Cargo.toml --release
python spikes/innertube/measure.py --case linux-init --max-mb 65 -- \
  spikes/innertube/target/release/veloce-provider-spike init
python spikes/innertube/measure.py --case linux-fixed --max-mb 65 -- \
  spikes/innertube/target/release/veloce-provider-spike fixed dQw4w9WgXcQ
python spikes/innertube/measure.py --case linux-music-search --max-mb 90 -- \
  spikes/innertube/target/release/veloce-provider-spike search 'Beethoven Moonlight Sonata'
python spikes/innertube/check_metrics.py --prefix linux
```

The Windows executable is `spikes/innertube/target/release/veloce-provider-spike.exe`.
`measure.py` uses Linux `VmRSS` or the Windows `GetProcessMemoryInfo`
working set, sampling every 25 ms. Peaks between samples may be missed.
`--max-mb 90` on search is **diagnostic only** to capture the full spike;
the adoption gate still uses **65 MB**.

`provider-spike.yml` runs on its own CI jobs and Rust cache; it does not
add dependencies to the regular production CI or Veloce's `.exe`.

YouTube's private streaming APIs are unsupported and may change without
notice. An official YouTube playback integration is a separate product and
policy decision; this experiment does not constitute authorized licensing.
