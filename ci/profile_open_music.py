"""Live, openly licensed recording test; separate from offline core CI.

No download helper, temporary song copy, or synthetic fixture. The shipped
binary resolves its built-in catalog and reads actual HTTPS 206 audio to EOF.
"""
import re
import subprocess
import sys
from pathlib import Path


def main():
    binary = Path(sys.argv[1]).resolve()

    def run(*args):
        return subprocess.run([binary, *args], capture_output=True, text=True,
                              encoding="utf-8", errors="replace", timeout=180)

    found = run("music-search", "emotional piano")
    if found.returncode or "piano | Emotional piano | triangelx" not in found.stdout:
        raise RuntimeError("built-in music search failed")
    result = run("music-profile", "piano")
    print(result.stdout)
    if result.returncode:
        raise RuntimeError(f"live recording UNVERIFIED: {result.stderr}")
    rows = re.findall(r"rate=(\d+) channels=(\d+) samples=(\d+) peak=([0-9.]+)", result.stdout)
    if len(rows) != 1 or "catalog_track=1" not in result.stdout:
        raise RuntimeError("missing full-track decoding evidence")
    rate, channels, samples = map(int, rows[0][:3])
    seconds = samples / (rate * channels)
    if not 14 <= seconds <= 18 or float(rows[0][3]) <= 0.001:
        raise RuntimeError(f"unexpected decoded audio duration or silence: {seconds}")
    peaks = re.findall(r"working_peak=(\d+) commit_peak=(\d+) private=(\d+)", result.stdout)
    if not peaks or any(max(int(a), int(b)) >= 90_000_000 for a,b,_ in peaks):
        raise RuntimeError("integrated memory budget failed or counters missing")
    print(f"live_open_music=PASS decoded_seconds={seconds:.2f} samples={samples} "
          f"peak_rss_bytes={max(int(a) for a,_,_ in peaks)} "
          f"peak_commit_bytes={max(int(b) for _,b,_ in peaks)}")


if __name__ == "__main__":
    main()
