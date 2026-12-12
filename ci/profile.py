"""Exercise the shipped binary over trusted loopback HTTPS and local media."""
import contextlib
import io
import os
from pathlib import Path
import re
import ssl
import subprocess
import sys
import tempfile
import threading
import wave
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

binary = Path(sys.argv[1]).resolve()
windows = sys.platform == "win32"
cycles = 12
limit = 90_000_000

def wav():
    data = io.BytesIO()
    with wave.open(data, "wb") as stream:
        stream.setparams((1, 2, 48000, 0, "NONE", ""))
        stream.writeframes(b"\x00\x40\x00\xc0" * 48000)
    return data.getvalue()

audio = wav()

class Media(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def do_GET(self):
        match = re.fullmatch(r"bytes=(\d+)-(\d+)", self.headers.get("Range", ""))
        if not match:
            return self.send_error(400)
        start, end = map(int, match.groups())
        end = min(end, len(audio) - 1)
        if not 0 <= start <= end or end - start >= 65536:
            return self.send_error(416)
        if self.path == "/interrupted.wav" and start >= 65536:
            return self.send_error(503)
        data = audio[start:end + 1]
        self.send_response(206)
        self.send_header("Content-Range", f"bytes {start}-{end}/{len(audio)}")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

@contextlib.contextmanager
def https(directory):
    cert = str(directory / "localhost.crt")
    key = str(directory / "localhost.key")
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                    "-keyout", key, "-out", cert, "-days", "1", "-subj", "/CN=localhost",
                    "-addext", "subjectAltName=IP:127.0.0.1,DNS:localhost"],
                   check=True, stderr=subprocess.PIPE)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    with ThreadingHTTPServer(("127.0.0.1", 0), Media) as server:
        server.socket = context.wrap_socket(server.socket, server_side=True)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"https://127.0.0.1:{server.server_port}/tone.wav", cert
        finally:
            server.shutdown()
            thread.join()

def profile(label, source, **env):
    result = subprocess.run([binary, "profile", source, str(cycles)], text=True,
                            stdout=subprocess.PIPE, timeout=40, check=True, env={**os.environ, **env})
    log = result.stdout
    Path(f"{label}.log").write_text(log)
    if log.count("cycle=") != cycles:
        raise RuntimeError("Incomplete playback loop")
    if label != "aac" and log.count("rate=48000 channels=1 samples=96000 peak=0.500000") != cycles:
        raise RuntimeError("WAV render mismatch")
    if not windows:
        return
    stats = [tuple(map(int, row)) for row in re.findall(
        r"working_peak=(\d+) commit_peak=(\d+) private=(\d+)", log)]
    if len(stats) != cycles or "sqlite=ok" not in log:
        raise RuntimeError("Missing Windows counters or SQLite result")
    working, commit, private = zip(*stats)
    growth = private[-1] - private[3]
    line = f"| {label} | {max(working):,} | {max(commit):,} | {growth:+,} |"
    print(line)
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
        print(line, file=summary)
    if max(*working, *commit) >= limit or growth > 4_000_000:
        raise RuntimeError("Memory budget or post-warmup growth threshold exceeded")

if windows:
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
        print("### Headless playback · 12 cycles per source · bytes\n"
              "| Source | Peak working set | Peak commit | Private change, cycles 4–12 |\n"
              "|---|---:|---:|---:|", file=summary)
with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    local = root / "tone.wav"
    local.write_bytes(audio)
    profile("wav", local)
    profile("aac", "tests/fixtures/tone.m4a")
    with https(root) as (url, trust):
        profile("https", url, VELOCE_LOOPBACK_CA=trust)

        # Real shipped CLI queue: the next HTTPS reader opens concurrently
        # while the current local track decodes; only one lookahead is allowed.
        queue = subprocess.run(
            [binary, "profile-queue", str(local), url, "tests/fixtures/tone.m4a"],
            capture_output=True, text=True, timeout=40, check=True,
            env={**os.environ, "VELOCE_LOOPBACK_CA": trust},
        )
        if queue.stdout.count("queue_track=") != 3 or queue.stdout.count("rate=") != 3:
            raise RuntimeError("Native queue skipped or failed to decode a track")
        if windows:
            readings = [tuple(map(int, row)) for row in re.findall(
                r"working_peak=(\d+) commit_peak=(\d+) private=(\d+)", queue.stdout
            )]
            if len(readings) != 3 or max(max(x[0], x[1]) for x in readings) >= limit:
                raise RuntimeError(f"Queue memory budget exceeded or counters missing: {readings}")
        Path("queue.log").write_text(queue.stdout)

        queued_error = subprocess.run(
            [binary, "profile-queue", str(local),
             url.replace("/tone.wav", "/interrupted.wav")],
            capture_output=True, text=True, timeout=30,
            env={**os.environ, "VELOCE_LOOPBACK_CA": trust},
        )
        if queued_error.returncode == 0 or "queued media read failed" not in queued_error.stderr:
            raise RuntimeError("Queued stream failure was not propagated")

        interrupted = subprocess.run(
            [binary, "profile", url.replace("/tone.wav", "/interrupted.wav")],
            capture_output=True, text=True, timeout=20, env={**os.environ, "VELOCE_LOOPBACK_CA": trust})
        if interrupted.returncode == 0 or "media read failed" not in interrupted.stderr:
            raise RuntimeError(f"Expected a transport failure, got {interrupted!r}")
