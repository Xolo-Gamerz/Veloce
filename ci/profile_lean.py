"""Real AAC fixture, live metadata/stream probes, and exact process peak gates.

Live provider failures are explicitly UNVERIFIED; --require-live fails acceptance.
A resource failure, missing
counters, fixture failure or unexpected exit always fails CI.
"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import re
import subprocess
import sys
import threading
import time

RSS_LIMIT = 40_000_000
COMMIT_LIMIT = 65_000_000
WINDOWS = sys.platform == "win32"


class Fixture(BaseHTTPRequestHandler):
    audio = b""

    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path == "/denied":
            self.send_error(403)
            return
        match = re.fullmatch(r"bytes=(\d+)-(\d+)", self.headers.get("Range", ""))
        if self.path != "/tone.m4a" or not match:
            self.send_error(400)
            return
        start, end = map(int, match.groups())
        end = min(end, len(self.audio) - 1)
        if not 0 <= start <= end or end - start >= 65536:
            self.send_error(416)
            return
        data = self.audio[start:end + 1]
        self.send_response(206)
        self.send_header("Content-Range", f"bytes {start}-{end}/{len(self.audio)}")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def counters(output: str, windows: bool) -> tuple[int, int | None]:
    matches = re.findall(r"(?m)^peak_rss_bytes=(\d+)(?: peak_commit_bytes=(\d+))?$", output)
    if len(matches) != 1:
        raise RuntimeError("missing or ambiguous OS memory counters")
    rss, commit = matches[0]
    if int(rss) <= 0 or (windows and (not commit or int(commit) <= 0)):
        raise RuntimeError("invalid OS memory counters")
    return int(rss), int(commit) if commit else None


def check_memory(rss: int, commit: int | None):
    if rss >= RSS_LIMIT or (commit is not None and commit >= COMMIT_LIMIT):
        raise RuntimeError(f"lean provider exceeded memory guard: RSS={rss}, commit={commit}")


def probe(binary, label, *args, required=True, denied=False):
    started = time.monotonic()
    proc = subprocess.run(
        [binary, *args], capture_output=True, text=True, encoding="utf-8",
        errors="replace", timeout=75,
    )
    # Child prints only sanitized provider error categories and track metadata.
    print(proc.stdout, end="")
    print(proc.stderr, end="")
    rss, commit = counters(proc.stdout, WINDOWS)
    check_memory(rss, commit)
    if denied:
        if proc.returncode != 1 or "PermissionDenied" not in proc.stderr:
            raise RuntimeError("403 not correctly surfaced")
        verdict = "PASS (expected denial)"
    elif proc.returncode == 0:
        if label in {"fixture", "fixed", "search-play"} and "verified_audio=pass" not in proc.stdout:
            raise RuntimeError("no actual decoded PCM evidence")
        if label == "search" and "catalog_results=" not in proc.stdout:
            raise RuntimeError("missing catalog evidence")
        verdict = "PASS"
    elif not required and proc.returncode == 1:
        verdict = "UNVERIFIED"
    else:
        raise RuntimeError(f"{label} exited {proc.returncode}")
    elapsed = round((time.monotonic() - started) * 1000)
    line = (f"lean_case={label} verdict={verdict} peak_rss_bytes={rss} "
            f"peak_commit_bytes={commit} elapsed_ms={elapsed}")
    print(line, flush=True)
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as stream:
            stream.write(f"- {line}\n")
    return verdict.startswith("PASS")


def youtube_acceptance(search_ok: bool, search_play_ok: bool) -> bool:
    """Only real YouTube search-selected audio can satisfy this gate."""
    return search_ok and search_play_ok


def main():
    # Hosted Windows console streams may default to cp1252. Real song titles
    # and artists can contain any Unicode character; never fail a RAM test
    # just because printing successfully decoded metadata is not representable.
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")
    binary = Path(sys.argv[1]).resolve()
    require_live = "--require-live" in sys.argv[2:]
    live = require_live or "--live" in sys.argv[2:]
    probe(binary, "init", "init")
    Fixture.audio = Path("tests/fixtures/tone.m4a").read_bytes()
    with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        base = f"http://127.0.0.1:{server.server_port}"
        try:
            probe(binary, "fixture", "fixture", base + "/tone.m4a")
            probe(binary, "denied", "fixture", base + "/denied", denied=True)
        finally:
            server.shutdown()
            thread.join()

    if live:
        search_ok = probe(binary, "search", "search", "Beethoven Moonlight Sonata", required=False)
        # The fixed-video probe is diagnostic; it is never acceptance evidence.
        probe(binary, "fixed", "fixed", "dQw4w9WgXcQ", required=False)
        search_play_ok = probe(binary, "search-play", "search-play", "Beethoven Moonlight Sonata", required=False)
        verdict = "PASS" if youtube_acceptance(search_ok, search_play_ok) else "UNVERIFIED"
    else:
        verdict = "NOT RUN"
    print(f"live_provider={verdict}")
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as stream:
            stream.write(f"\nLive provider verdict: **{verdict}**. Fixture PASS does not imply live playback.\n")
    if require_live and verdict != "PASS":
        raise SystemExit("YouTube playback acceptance FAILED: no verified search-selected audio")


if __name__ == "__main__":
    main()
