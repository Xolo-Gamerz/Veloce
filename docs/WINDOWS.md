# Windows desktop verification

Run commands from the repository root. Python 3.11 or newer is needed for the
local packaging helper. The profiler uses the standard library. Neither program
is a runtime dependency of the player.

## Reproduce the memory measurements

~~~powershell
python -m unittest discover -s ci -p "test_profile*.py"
python ci/profile_catalog.py .\yt-dlp.exe --ignore-config --version
python ci/profile_catalog.py .\prototypes\studio-slint\target\release\veloce.exe gui
~~~

The last command assumes the usual Cargo layout. For a portable build substitute
the full path to the staged executable. Close the player normally to finish.
Use the same release flags, Windows scale, library, audio fixture and duration
for both revisions. Run idle, playback, search and track switching as separate
workloads. Keep the same resolver and runtime configuration. Do not put private
media URLs, cookies or credentials on the command line.

The sampler takes a process snapshot then reads the native process and its
descendants. It sleeps 30 ms between passes. Working sets include shared pages,
so their sum can count those pages more than once. Private commit measures
private committed bytes, including pages that are not resident. Tree peaks
are maxima of per-pass sums. Means weight each sample equally. A nonzero
partial count indicates some descendants could not be read. The counters
cannot measure GPU allocations and can miss brief processes and spikes.
Wall time includes sampler overhead and exit detection, not time to first audio.

On Windows 11 build 26300, Core i5-13500H, 16 logical processors, Python 3.14,
one offline version query for yt-dlp 2026.12.12 yielded the following values.
The sampler collected 64 readings in 2,024 ms with no partial readings.

| Scope | Mean working set (bytes) | Peak working set (bytes) | Mean private commit (bytes) | Peak private commit (bytes) |
| --- | ---: | ---: | ---: | ---: |
| Resolver launcher | 7,761,088 | 8,458,240 | 1,356,800 | 1,437,696 |
| Launcher and descendants | 30,051,904 | 67,530,752 | 18,186,176 | 47,595,520 |

This workload contains no player, search, stream or audio device. It cannot
establish a desktop memory budget or an improvement over earlier releases.

## Reproduce desktop workloads

Use the same PC, display scale, output device and release configuration for
each comparison. The following commands accept a staged Windows GUI executable.

~~~powershell
python ci/profile_desktop.py .\sondle.exe idle --seconds 30
python ci/profile_desktop.py .\sondle.exe smoke
python ci/profile_desktop.py .\sondle.exe transition
~~~

The profiler uses a temporary local data directory and the Slint software
renderer. It samples the process tree every 50 ms plus sampling time. It reads
native process user and kernel CPU time across all threads, normalized to the
logical processor count. That CPU percentage excludes subprocesses. Working
set and private commit follow the accounting caveats above.

- **Idle** opens the desktop. Leave it untouched through the three-second
  warm-up and timed interval. Close the test window when prompted.
- **Smoke** exercises production callbacks, search fixtures, persistence,
  headless playback and transitions. The window is not presented.
- **Transition** plays two three-second test tones through the Windows audio
  device with an intentionally invalid file in between. Set a comfortable
  listening level first. This checks recovery and playback through an endpoint.
  It does not prove speaker audibility or measure a visible window.

For reproducible production UI captures, use a new folder and the software
renderer. The capture uses the embedded catalogue with an isolated empty library.
It does not request cover art or read your listening history.

~~~powershell
$env:SLINT_BACKEND = "winit-software"
$env:SLINT_SCALE_FACTOR = "1"
.\sondle.exe studio-snapshots .\SondleScreens
~~~

## Local portable candidate

Install stable x64 MSVC Rust with rustfmt and Clippy, Visual Studio C++ build
tools and a Windows SDK. Cargo needs registry access or a populated cache.
The live manifest resolves a separate lockfile on first build. Preserve it
when comparing revisions. The root lockfile alone does not pin Slint.

~~~powershell
python -m unittest discover -s ci -p "test_desktop*.py"
python ci/desktop_release.py
~~~

The helper stops on a failed check. It checks the root and Studio manifests,
builds both Studio binaries, runs the preview self-test, then runs the production
smoke test against a generated three-second WAV in a temporary directory.
The target directory is explicit to avoid selecting the legacy root executable.

Successful staging writes a new directory under
`prototypes/studio-slint/target/portable/<sha256>/` containing `sondle.exe`,
`LICENSE` and `SHA256SUMS`. The file name changes at staging only. Compare
`Get-FileHash .\sondle.exe -Algorithm SHA256` with the manifest. A digest verifies
file consistency. Publisher authentication requires a separate trusted signature.

This is a local testing candidate. Public distribution also requires checking
third-party notices and redistribution terms for the exact resolved build.
No resolver or JavaScript executable is included. Existing Windows CI remains
responsible for keyboard, screenshot, drag and transport probes. Check real
speaker output, device changes and long playback on physical Windows hardware.
No command above creates a tag or publishes a release.
