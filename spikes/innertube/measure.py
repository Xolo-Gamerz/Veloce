"""Cross-platform stdlib-only process RSS sampler for the optional provider spike.

Never import this from the shipped player. Linux uses VmRSS; Windows uses
GetProcessMemoryInfo(WorkingSetSize). Samples are not exact allocation maxima.
No network credentials, signed URLs, or subprocess stdout are intercepted.
"""
import argparse
import ctypes
import os
from pathlib import Path
import subprocess
import sys
import time


def rss_bytes(pid: int) -> int:
    if sys.platform == "win32":
        from ctypes import wintypes

        class Counters(ctypes.Structure):
            _fields_ = [
                ("cb", wintypes.DWORD),
                ("page_fault_count", wintypes.DWORD),
                ("peak_working_set", ctypes.c_size_t),
                ("working_set", ctypes.c_size_t),
                ("quota_peak_paged", ctypes.c_size_t),
                ("quota_paged", ctypes.c_size_t),
                ("quota_peak_nonpaged", ctypes.c_size_t),
                ("quota_nonpaged", ctypes.c_size_t),
                ("pagefile", ctypes.c_size_t),
                ("peak_pagefile", ctypes.c_size_t),
            ]

        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        psapi = ctypes.WinDLL("psapi", use_last_error=True)
        kernel32.OpenProcess.argtypes = (wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
        kernel32.OpenProcess.restype = wintypes.HANDLE
        kernel32.CloseHandle.argtypes = (wintypes.HANDLE,)
        psapi.GetProcessMemoryInfo.argtypes = (
            wintypes.HANDLE,
            ctypes.POINTER(Counters),
            wintypes.DWORD,
        )
        psapi.GetProcessMemoryInfo.restype = wintypes.BOOL
        handle = kernel32.OpenProcess(0x1000 | 0x0400, False, pid)
        if not handle:
            return 0
        try:
            counters = Counters()
            counters.cb = ctypes.sizeof(counters)
            if not psapi.GetProcessMemoryInfo(handle, ctypes.byref(counters), counters.cb):
                return 0
            return counters.working_set
        finally:
            kernel32.CloseHandle(handle)
    try:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                return int(line.split()[1]) * 1024
    except (FileNotFoundError, ProcessLookupError, PermissionError, IndexError, ValueError):
        pass
    return 0


def main(args: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Measure optional resolver's peak RSS")
    parser.add_argument("--case", required=True, help="safe label, not a URL")
    parser.add_argument("--max-mb", type=float, default=65.0)
    parser.add_argument("--timeout", type=float, default=100.0)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    cfg = parser.parse_args(args)
    command = cfg.command[1:] if cfg.command and cfg.command[0] == "--" else cfg.command
    if not command or not 1 <= cfg.max_mb <= 1024 or cfg.timeout <= 0:
        parser.error("provide -- COMMAND; 1 <= --max-mb <= 1024, timeout > 0")

    started = time.monotonic()
    child = subprocess.Popen(command)
    peak = 0
    samples = 0
    limited = False
    timed_out = False
    budget = int(cfg.max_mb * 1_000_000)
    try:
        while child.poll() is None:
            rss = rss_bytes(child.pid)
            peak = max(peak, rss)
            samples += rss > 0
            if peak >= budget:
                limited = True
                child.kill()
                break
            if time.monotonic() - started > cfg.timeout:
                timed_out = True
                child.kill()
                break
            time.sleep(0.025)
        child.wait()
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()

    elapsed = round((time.monotonic() - started) * 1000)
    verdict = (
        "memory-limit" if limited
        else "timeout" if timed_out
        else "no-samples" if samples == 0
        else "pass" if child.returncode == 0
        else "provider-unverified"
    )
    result = (
        f"provider_case={cfg.case} verdict={verdict} "
        f"peak_rss_bytes={peak} budget_bytes={budget} "
        f"elapsed_ms={elapsed} exit={child.returncode}"
    )
    print(result, flush=True)
    # GitHub creates a different GITHUB_STEP_SUMMARY path *per step*.
    # Save metrics in a fixed workspace directory so a later acceptance gate
    # can check the observed RSS even for continue-on-error provider probes.
    if not cfg.case.replace("-", "").replace("_", "").isalnum():
        parser.error("case must contain only letters, numbers, dashes or underscores")
    metrics = Path("spikes/innertube/metrics")
    metrics.mkdir(parents=True, exist_ok=True)
    (metrics / f"{cfg.case}.txt").write_text(result + "\n", encoding="utf-8")
    if path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(path, "a", encoding="utf-8") as stream:
            stream.write(f"- {result}\n")
    return 86 if limited else 124 if timed_out else 87 if samples == 0 else child.returncode


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
