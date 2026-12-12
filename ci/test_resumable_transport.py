"""Fault injection for strict native range transport (no upstream requests)."""
import hashlib
import http.server
import re
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

BLOCK = 65536
DATA = hashlib.shake_256(b"veloce range fault fixture").digest(8 * 1024 * 1024 + 19)


def run(binary, scenario, data=DATA, mode="transport-probe"):
    requests = []
    counts = {}

    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def do_GET(self):
            header = self.headers.get("Range")
            match = re.fullmatch(r"bytes=(\d+)-(\d+)", header or "")
            assert match
            start, end = map(int, match.groups())
            assert start < len(data)
            end = min(end, len(data) - 1)
            counts[start] = counts.get(start, 0) + 1
            requests.append((start, self.headers.get("If-Range")))
            if start > 0:
                assert self.headers.get("If-Range") == '"fixture-v1"'
            fault = start == BLOCK
            if scenario == "denied" and fault or scenario == "limited" and fault:
                self.send_response(403 if scenario == "denied" else 429)
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            if scenario == "unavailable" and fault and counts[start] == 1:
                self.send_response(503)
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            if scenario == "ignored" and fault:
                self.send_response(200)
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            body = data[start:end + 1]
            self.send_response(206)
            actual_start = start + 1 if scenario == "wrong_range" and fault else start
            self.send_header("Content-Range", f"bytes {actual_start}-{end}/{len(data)}")
            self.send_header("Content-Length", str(len(body)))
            if scenario != "missing_etag":
                self.send_header("ETag", '"fixture-v2"' if scenario == "changed" and fault else '"fixture-v1"')
            self.end_headers()
            drop = (
                scenario == "reset" and start in (0, BLOCK, 3 * BLOCK) and counts[start] == 1
                or scenario == "exhausted" and fault
                or scenario == "timeout" and fault and counts[start] == 1
            )
            try:
                if drop:
                    self.wfile.write(body[:len(body)//2])
                    self.wfile.flush()
                    if scenario == "timeout":
                        time.sleep(6)
                    self.close_connection = True
                    self.connection.shutdown(socket.SHUT_WR)
                else:
                    if scenario == "slow":
                        time.sleep(0.002)
                    self.wfile.write(body)
                    self.wfile.flush()
            except OSError:
                pass

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            result = subprocess.run([binary, mode, f"http://127.0.0.1:{server.server_port}/fixture"],
                                    capture_output=True, timeout=35)
        finally:
            server.shutdown()
            thread.join()
    if scenario in ("reset", "unavailable", "timeout", "slow", "clean"):
        assert result.returncode == 0, result.stderr
        if mode == "transport-probe":
            assert hashlib.sha256(result.stdout).digest() == hashlib.sha256(data).digest()
            assert b"transport_complete" in result.stderr
            assert b"peak_block_bytes: 65536" in result.stderr
        if scenario == "reset":
            assert counts[0] == counts[BLOCK] == counts[3 * BLOCK] == 2
        if scenario in ("unavailable", "timeout"):
            assert counts[BLOCK] == 2
    else:
        assert result.returncode != 0 and b"transport_complete" not in result.stderr
        assert result.stdout == (b"" if scenario == "missing_etag" else data[:BLOCK])
        assert len(requests) == (1 if scenario == "missing_etag" else 4 if scenario == "exhausted" else 2)
    print(f"transport_case={scenario} pass requests={len(requests)} bytes={len(result.stdout)}", flush=True)
    return result


if __name__ == "__main__":
    binary = str(Path(sys.argv[1]).resolve())
    for scenario in ("reset", "unavailable", "timeout", "slow", "denied", "limited", "ignored",
                     "wrong_range", "changed", "missing_etag", "exhausted"):
        run(binary, scenario)
    aac = Path("tests/fixtures/tone.m4a")
    baseline = subprocess.run([binary, "profile", str(aac)], capture_output=True, check=True)
    actual = run(binary, "clean", aac.read_bytes(), "resilient-profile")
    pattern = rb"rate=\d+ channels=\d+ samples=\d+ peak=[\d.]+"
    assert re.search(pattern, actual.stdout).group() == re.search(pattern, baseline.stdout).group()
    print("resumable_transport_fixture=PASS byte_integrity=pass terminal_denials=pass retry_bounds=pass aac_decode=pass")
