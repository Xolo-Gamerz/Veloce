"""Sample native and descendant memory without installing a profiling agent.

Windows working sets and Linux RSS may count shared pages more than once.
Private commit is Windows-only. Short-lived children may escape sampling.
"""
import os
from pathlib import Path
import subprocess
import sys
import time


if sys.platform == "win32":
    import windows_memory


def rss_bytes(pid: int) -> int:
    if sys.platform == "win32":
        return windows_memory.memory(pid)[0]
    try:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                return int(line.split()[1]) * 1024
    except (FileNotFoundError, ProcessLookupError, PermissionError, ValueError, IndexError):
        pass
    return 0


def children(pid: int) -> list[int]:
    if sys.platform == "win32":
        return windows_memory.process_tree().get(pid, [])
    try:
        raw = Path(f"/proc/{pid}/task/{pid}/children").read_text()
        return [int(value) for value in raw.split()]
    except (FileNotFoundError, ProcessLookupError, PermissionError, ValueError):
        return []


def tree_rss(pid: int, visited: set[int] | None = None) -> int:
    if visited is None:
        visited = set()
    if pid in visited:
        return 0
    visited.add(pid)
    total = rss_bytes(pid)
    for child in children(pid):
        total += tree_rss(child, visited)
    return total


def main(argv: list[str]) -> int:
    if not argv:
        print("usage: python ci/profile_catalog.py EXECUTABLE [ARG...]", file=sys.stderr)
        return 2
    start = time.monotonic()
    # Inherit stdout/stderr directly; never capture, persist or print signed
    # media URLs, credentials, provider response bodies or PO tokens.
    process = subprocess.Popen(argv)
    peak = 0
    samples = 0
    totals = [0] * 4
    peaks = [0] * 4
    partial = 0
    try:
        while process.poll() is None:
            if sys.platform == "win32":
                values, incomplete = windows_memory.sample(process.pid)
                if values[0]:
                    samples += 1
                    partial += int(incomplete)
                    for index, value in enumerate(values):
                        totals[index] += value
                        peaks[index] = max(peaks[index], value)
                    peak = peaks[2]
            else:
                peak = max(peak, tree_rss(process.pid))
            time.sleep(0.03)
        code = process.returncode
    except BaseException:
        process.kill()
        process.wait()
        raise
    elapsed_ms = int((time.monotonic() - start) * 1000)
    if samples:
        fields = ["native_ws", "native_private", "tree_ws", "tree_private"]
        print(f"samples={samples} partial_samples={partial}", flush=True)
        for field, total, high in zip(fields, totals, peaks, strict=True):
            print(f"{field}_mean_bytes={total // samples} {field}_peak_bytes={high}")
    case = os.environ.get("VELOCE_CATALOG_CASE", "probe")
    print(
        f"catalog_case={case} sampled_peak_rss_bytes={peak} wall_ms={elapsed_ms}",
        flush=True,
    )
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as out:
            out.write(
                f"- {case}: sampled resolver + child RSS peak "
                f"{peak:,} bytes; wall {elapsed_ms:,} ms; "
                f"probe exit {code}.\n"
            )
    return code


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
