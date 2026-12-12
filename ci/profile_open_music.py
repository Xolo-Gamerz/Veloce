"""Live, openly licensed recording test; separate from offline core CI.

No download helper, temporary song copy, or synthetic fixture. The shipped
binary resolves its built-in catalog and reads actual HTTPS 206 audio to EOF.
"""
import re
import subprocess
import sys
from pathlib import Path

TRACKS = [
    ("piano", "emotional piano", 16),
    ("bitpop", "bitpop", 88),
    ("bach24", "Bach", 182),
]


def main():
    binary = Path(sys.argv[1]).resolve()

    def run(*args):
        return subprocess.run([binary, *args], capture_output=True, text=True,
                              encoding="utf-8", errors="replace", timeout=180)

    for track, query, _ in TRACKS:
        found = run("music-search", query)
        if found.returncode or not any(
            line.startswith(track + " | ") for line in found.stdout.splitlines()
        ):
            raise RuntimeError(f"built-in music search failed: {track}")

    result = run("music-profile", *(track for track, _, _ in TRACKS))
    print(result.stdout)
    if result.returncode:
        raise RuntimeError(f"live recording UNVERIFIED: {result.stderr}")
    rows = re.findall(r"rate=(\d+) channels=(\d+) samples=(\d+) peak=([0-9.]+)", result.stdout)
    markers = re.findall(r"catalog_track=(\d+)", result.stdout)
    if len(rows) != len(TRACKS) or markers != ["1", "2", "3"]:
        raise RuntimeError("missing full-track decoding evidence")
    for (track, _, expected), row in zip(TRACKS, rows):
        rate, channels, samples = map(int, row[:3])
        seconds = samples / (rate * channels)
        if abs(seconds - expected) > 2 or float(row[3]) <= 0.001:
            raise RuntimeError(f"unexpected decoded audio duration or silence: {track}: {seconds}")
        print(f"live_track=PASS id={track} decoded_seconds={seconds:.2f} samples={samples}")
    peaks = re.findall(r"working_peak=(\d+) commit_peak=(\d+) private=(\d+)", result.stdout)
    if len(peaks) != len(TRACKS) or any(max(int(a), int(b)) >= 90_000_000 for a,b,_ in peaks):
        raise RuntimeError("integrated memory budget failed or counters missing")
    print(f"live_open_music=PASS tracks={len(TRACKS)} "
          f"peak_rss_bytes={max(int(a) for a,_,_ in peaks)} "
          f"peak_commit_bytes={max(int(b) for _,b,_ in peaks)}")


if __name__ == "__main__":
    main()
