"""Probe real upstream yt-dlp stdout recovery against synthetic loopback media.

This is an experiment, not a production retry policy. No YouTube calls.
"""
import hashlib
import http.server
import json
import re
import socket
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

PAYLOAD = hashlib.shake_256(b"veloce deterministic transport fixture").digest(256 * 1024)
SPLIT = len(PAYLOAD) // 2


def probe(binary, scenario, retries):
    requests = []

    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def do_GET(self):
            header = self.headers.get("Range")
            requests.append(header)
            if len(requests) == 1:
                self.send_response(200)
                self.send_header("Content-Length", str(len(PAYLOAD)))
                self.send_header("Content-Type", "audio/mp4")
                self.end_headers()
                self.wfile.write(PAYLOAD[:SPLIT])
                self.wfile.flush()
                self.close_connection = True
                self.connection.shutdown(socket.SHUT_WR)
                return
            if scenario == "denied":
                self.send_response(403)
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            if scenario == "ignored_range":
                offset = 0
                self.send_response(200)
            else:
                match = re.fullmatch(r"bytes=(\d+)-", header or "")
                if not match:
                    self.send_error(400)
                    return
                offset = int(match[1])
                self.send_response(206)
                self.send_header("Content-Range",
                                 f"bytes {offset}-{len(PAYLOAD)-1}/{len(PAYLOAD)}")
            self.send_header("Content-Type", "audio/mp4")
            self.send_header("Content-Length", str(len(PAYLOAD) - offset))
            self.end_headers()
            self.wfile.write(PAYLOAD[offset:])

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            with tempfile.TemporaryDirectory() as root:
                metadata = Path(root) / "fixture.json"
                url = f"http://127.0.0.1:{server.server_port}/fixture.m4a"
                metadata.write_text(json.dumps({
                    "id": "fixture", "title": "Synthetic test bytes",
                    "url": url, "ext": "m4a", "format_id": "140",
                    "protocol": "http", "vcodec": "none", "acodec": "mp4a.40.2",
                }), encoding="utf-8")
                proc = subprocess.run([
                    binary, "--ignore-config", "--no-plugin-dirs", "--no-remote-components",
                    "--no-cache-dir", "--no-progress", "--no-part", "--no-simulate",
                    "--fixup", "never", "--retries", str(retries), "--socket-timeout", "5",
                    "--load-info-json", str(metadata), "-o", "-"
                ], capture_output=True, timeout=30)
        finally:
            server.shutdown()
            thread.join()
    result = {
        "scenario": scenario, "retries": retries, "exit": proc.returncode,
        "requests": requests, "output_bytes": len(proc.stdout),
        "exact_output": proc.stdout == PAYLOAD,
        "prefix_only": PAYLOAD.startswith(proc.stdout),
        "restart_warning": b"unable to resume" in proc.stderr.lower(),
    }
    print(json.dumps(result), flush=True)
    if scenario == "resume" and retries == 0:
        assert proc.returncode != 0 and len(requests) == 1 and result["prefix_only"]
    elif scenario == "resume":
        assert proc.returncode == 0 and result["exact_output"] and len(requests) == 2
    elif scenario == "denied":
        assert proc.returncode != 0 and len(requests) == 2 and result["prefix_only"]
    else:
        assert len(requests) == 2
        # Document whether upstream replayed bytes or refused; never claim
        # the ignored-range behavior is safe merely because exit code is zero.
        print("ignored_range_stdout_safe=" + str(
            result["exact_output"] or (proc.returncode != 0 and result["prefix_only"])
        ).lower(), flush=True)



def paced_probe(binary):
    """Same genuine HTTP downloader, paced stdout reads, exact byte digest.
    Synthetic data only; the source is loopback, not a YouTube/CDN simulation.
    """
    import time

    payload = hashlib.shake_256(b"veloce paced loopback fixture").digest(4 * 1024 * 1024)
    expected = hashlib.sha256(payload).hexdigest()
    requests = []

    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def do_GET(self):
            requests.append(self.headers.get("Range"))
            self.send_response(200)
            self.send_header("Content-Length", str(len(payload)))
            self.send_header("Content-Type", "audio/mp4")
            self.end_headers()
            self.wfile.write(payload)
            self.wfile.flush()

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            with tempfile.TemporaryDirectory() as root:
                metadata = Path(root) / "fixture.json"
                metadata.write_text(json.dumps({
                    "id": "paced", "title": "Synthetic paced bytes",
                    "url": f"http://127.0.0.1:{server.server_port}/fixture.m4a",
                    "ext": "m4a", "format_id": "140", "protocol": "http",
                    "vcodec": "none", "acodec": "mp4a.40.2",
                }), encoding="utf-8")
                with tempfile.TemporaryFile() as stderr:
                    proc = subprocess.Popen([
                        binary, "--ignore-config", "--no-plugin-dirs", "--no-remote-components",
                        "--no-cache-dir", "--no-progress", "--no-part", "--no-simulate",
                        "--fixup", "never", "--retries", "0", "--socket-timeout", "15",
                        "--load-info-json", str(metadata), "-o", "-"
                    ], stdout=subprocess.PIPE, stderr=stderr)
                    watchdog = threading.Timer(60, proc.kill)
                    watchdog.start()
                    start = time.monotonic()
                    digest = hashlib.sha256()
                    total = 0
                    first = None
                    try:
                        while chunk := proc.stdout.read(32 * 1024):
                            if first is None:
                                first = time.monotonic() - start
                            total += len(chunk)
                            digest.update(chunk)
                            # ~128 KiB/s compressed: scaled test, not actual audio timing.
                            time.sleep(0.25)
                        code = proc.wait(timeout=5)
                    finally:
                        watchdog.cancel()
                        if proc.poll() is None:
                            proc.kill()
                            proc.wait()
                    elapsed = time.monotonic() - start
        finally:
            server.shutdown()
            thread.join()
    assert code == 0 and total == len(payload) and digest.hexdigest() == expected
    assert len(requests) == 1 and elapsed >= 30 and first is not None and first < elapsed
    print(json.dumps({"paced_loopback": "pass", "bytes": total, "elapsed_s": elapsed,
                      "first_byte_s": first, "sha256_equal": True, "requests": len(requests)}),
          flush=True)

if __name__ == "__main__":
    binary = str(Path(sys.argv[1]).resolve())
    for case, retry_count in [("resume", 0), ("resume", 1),
                              ("denied", 1), ("ignored_range", 1)]:
        probe(binary, case, retry_count)
    paced_probe(binary)
