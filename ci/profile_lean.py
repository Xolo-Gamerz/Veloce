"""Exercise the lean probe using an actual AAC fixture and strict range server.

The test process has no YouTube access. It only proves the native transport,
decoder, and memory guard. The separately reported live probes test the provider.
"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import re
import subprocess
import sys
import threading

AUDIO = Path("tests/fixtures/tone.m4a").read_bytes()


class Fixture(BaseHTTPRequestHandler):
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
        end = min(end, len(AUDIO) - 1)
        if not 0 <= start <= end or end - start >= 65536:
            self.send_error(416)
            return
        data = AUDIO[start:end + 1]
        self.send_response(206)
        self.send_header("Content-Range", f"bytes {start}-{end}/{len(AUDIO)}")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def main():
    binary = Path(sys.argv[1]).resolve()
    platform = "windows" if sys.platform == "win32" else "linux"
    with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        base = f"http://127.0.0.1:{server.server_port}"
        try:
            subprocess.run(
                [sys.executable, "spikes/innertube/measure.py",
                 "--case", f"lean-{platform}-fixture", "--max-mb", "40",
                 "--timeout", "25", "--", str(binary), "fixture", base + "/tone.m4a"],
                check=True, timeout=30,
            )
            denied = subprocess.run(
                [binary, "fixture", base + "/denied"], capture_output=True,
                text=True, timeout=20,
            )
            if denied.returncode == 0 or "PermissionDenied" not in denied.stderr:
                raise RuntimeError("403 must be surfaced without a retry or false success")
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    main()
