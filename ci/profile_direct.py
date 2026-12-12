"""End-to-end direct catalog playback, without upstream or licensed service secrets.

All 30 WAV tracks are different synthetic waveforms. One long track exercises
ranges beyond 1 MiB. The committed AAC fixture is tested separately.
"""
from array import array
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import math
import re
import subprocess
import sys
import tempfile
import threading
import wave
from pathlib import Path

RATE = 48000
LIMIT = 90_000_000


def tone(index, samples):
    buf = io.BytesIO()
    pcm = array("h", (int(12000 * math.sin(2 * math.pi * (220 + index * 17) * i / RATE))
                      for i in range(samples)))
    if sys.byteorder != "little":
        pcm.byteswap()
    with wave.open(buf, "wb") as out:
        out.setparams((1, 2, RATE, 0, "NONE", ""))
        out.writeframes(pcm.tobytes())
    return buf.getvalue()


class Media(BaseHTTPRequestHandler):
    assets = {}
    requests = []

    def log_message(self, *_):
        pass

    def do_GET(self):
        match = re.fullmatch(r"bytes=(\d+)-(\d+)", self.headers.get("Range", ""))
        name = self.path.split("?", 1)[0]
        self.requests.append((name, int(match.group(1)) if match else -1))
        if name == "/denied" or (name == "/mid-denied.wav" and match and int(match.group(1)) >= 1_048_576):
            return self.send_error(403)
        if name not in self.assets or not match:
            return self.send_error(400)
        asset = self.assets[name]
        start, end = map(int, match.groups())
        end = min(end, len(asset) - 1)
        if not 0 <= start <= end or end - start >= 65536:
            return self.send_error(416)
        data = asset[start:end + 1]
        self.send_response(206)
        self.send_header("Content-Range", f"bytes {start}-{end}/{len(asset)}")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def main():
    binary = Path(sys.argv[1]).resolve()
    counts = [600_000] + [12_000] * 29
    Media.assets = {f"/tone-{i}.wav": tone(i, count) for i, count in enumerate(counts)}
    Media.assets["/tone.m4a"] = Path("tests/fixtures/tone.m4a").read_bytes()
    Media.assets["/mid-denied.wav"] = Media.assets["/tone-0.wav"]
    with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(("127.0.0.1", 0), Media) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            base = f"http://127.0.0.1:{server.server_port}"
            ids = [f"tone-{i}" for i in range(30)] + ["aac"]
            tracks = [
                {"id": track, "title": f"Synthetic {track}", "artist": "Veloce CI",
                 "url": f"{base}/{track}.wav" if track != "aac" else base + "/tone.m4a"}
                for track in ids
            ]
            tracks.extend([
                {"id": "expired", "title": "Expired", "artist": "Fixture",
                 "url": base + "/expired?ticket=private-expiry", "expires_at": 1},
                {"id": "mid-denied", "title": "Mid-stream denial", "artist": "Fixture",
                 "url": base + "/mid-denied.wav?ticket=private-mid-denial"},
                {"id": "denied", "title": "Denied", "artist": "Fixture",
                 "url": base + "/denied?ticket=private-denial"},
            ])
            manifest = Path(folder) / "catalog.json"
            manifest.write_text(json.dumps({"version": 1, "tracks": tracks}), encoding="utf-8")

            def run(*args):
                return subprocess.run([binary, *args], capture_output=True, text=True,
                                      encoding="utf-8", errors="replace", timeout=90)

            found = run("catalog-search", str(manifest), "synthetic")
            if found.returncode or len(found.stdout.splitlines()) != 20:
                raise RuntimeError("catalog search did not return 20 bounded results")
            if Media.requests:
                raise RuntimeError("catalog search unexpectedly opened media")

            played = run("profile-catalog", str(manifest), *ids)
            if played.returncode:
                raise RuntimeError(f"authorized catalog playback failed: {played.stderr}")
            output = played.stdout
            if output.count("catalog_track=") != len(ids):
                raise RuntimeError("incomplete catalog playback")
            actual = [int(x) for x in re.findall(r"rate=\d+ channels=\d+ samples=(\d+)", output)]
            if actual != counts + [12288]:
                raise RuntimeError(f"decoded sample count mismatch: {actual}")
            if not any(path == "/tone-0.wav" and offset >= 1_048_576 for path, offset in Media.requests):
                raise RuntimeError("missing media range beyond 1 MiB")
            if sys.platform == "win32":
                peaks = [tuple(map(int, row)) for row in re.findall(
                    r"working_peak=(\d+) commit_peak=(\d+) private=(\d+)", output)]
                if len(peaks) != len(ids) or max(max(a, b) for a, b, _ in peaks) >= LIMIT:
                    raise RuntimeError("integrated player memory gate failed")
                print(f"direct_peak_rss_bytes={max(x[0] for x in peaks)} "
                      f"direct_peak_commit_bytes={max(x[1] for x in peaks)}")
            count_before = len(Media.requests)
            expired = run("profile-catalog", str(manifest), "expired")
            if expired.returncode == 0 or "ExpiredTicket" not in expired.stderr or len(Media.requests) != count_before:
                raise RuntimeError("expired ticket opened network or did not fail")
            denied = run("profile-catalog", str(manifest), "denied")
            if denied.returncode == 0 or len(Media.requests) != count_before + 1:
                raise RuntimeError("403 must fail after one request")
            if "HTTP 403" not in denied.stderr:
                raise RuntimeError("catalog playback lost sanitized HTTP status")
            if "private-denial" in denied.stderr or "private-expiry" in expired.stderr:
                raise RuntimeError("secret leaked in diagnostics")
            mid = run("profile-catalog", str(manifest), "mid-denied")
            if mid.returncode == 0 or "catalog_track=" in mid.stdout or "HTTP 403" not in mid.stderr:
                raise RuntimeError("mid-stream denial incorrectly reported success")
            blocked = [offset for path, offset in Media.requests
                       if path == "/mid-denied.wav" and offset >= 1_048_576]
            if blocked != [1_048_576] or "private-mid-denial" in mid.stderr:
                raise RuntimeError(f"denied request repeated or secret leaked: {blocked}")
            print("direct_catalog=pass wav_tracks=30 aac_tracks=1 later_range=pass expiry=pass denial=pass mid_denial=pass")
            Path("direct-catalog.log").write_text(output, encoding="utf-8")
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    main()
