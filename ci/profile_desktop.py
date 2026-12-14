"""Measure isolated Windows desktop workloads. No network or user library needed."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

import desktop_release

if sys.platform == "win32":
    import windows_memory


class Samples:
    fields = ("native_ws", "native_private", "tree_ws", "tree_private")

    def __init__(self):
        self.count = self.partial = 0
        self.totals = [0] * len(self.fields)
        self.peaks = [0] * len(self.fields)

    def add(self, values, incomplete):
        if not values[0]:
            self.partial += 1
            return
        self.count += 1
        self.partial += int(incomplete)
        for index, value in enumerate(values):
            self.totals[index] += value
            self.peaks[index] = max(self.peaks[index], value)

    def report(self):
        if not self.count:
            raise RuntimeError("Player exited before sampling")
        return {
            "samples": self.count, "partial": self.partial,
            **{field: {"mean_bytes": total // self.count, "peak_bytes": peak}
               for field, total, peak in zip(self.fields, self.totals, self.peaks, strict=True)},
        }


def measure(proc, warmup, duration):
    start = time.monotonic()
    samples = Samples()
    first = last = None
    while proc.poll() is None:
        now = time.monotonic()
        if now - start >= warmup + duration:
            break
        if now - start >= warmup:
            try:
                cpu = windows_memory.cpu_seconds(proc.pid)
            except OSError:
                if proc.poll() is None:
                    raise
                break
            first = first or (now, cpu)
            last = now, cpu
            samples.add(*windows_memory.sample(proc.pid))
        time.sleep(.05)
    result = samples.report()
    if first and last and last[0] > first[0]:
        elapsed = last[0] - first[0]
        result["elapsed_s"] = round(elapsed, 3)
        result["native_system_cpu_percent"] = round(
            100 * (last[1] - first[1]) / elapsed / (os.cpu_count() or 1), 3
        )
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("mode", choices=("idle", "transition", "smoke"))
    parser.add_argument("--seconds", type=int, default=30, help="idle measurement duration")
    args = parser.parse_args()
    if sys.platform != "win32" or not 1 <= args.seconds <= 7200:
        parser.error("Use Windows and a measurement interval of 1 to 7200 seconds")
    app = args.binary.resolve()
    desktop_release.check_gui_subsystem(app)
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        env = dict(os.environ, LOCALAPPDATA=temp, TEMP=temp, TMP=temp,
                   SLINT_BACKEND="winit-software", SLINT_STYLE="fluent-dark")
        command = [app]
        idle = args.mode == "idle"
        if not idle:
            tone = root / "tone.wav"
            desktop_release.write_tone(tone)
            command.extend(["studio-smoke" if args.mode == "smoke" else "studio-transition-device", tone])
        with subprocess.Popen(command, cwd=root, env=env) as proc:
            try:
                report = measure(proc, 3 if idle else 0, args.seconds if idle else 120)
                if idle:
                    if proc.poll() is not None:
                        raise RuntimeError("Player closed during the idle interval")
                    print("Sampling complete. Close the isolated player window.", flush=True)
                code = proc.wait(timeout=None if idle else 5)
                if code:
                    raise RuntimeError(f"Player failed with status {code:#x}")
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
        print(json.dumps(dict(mode=args.mode, sha256=desktop_release.digest(app),
                              exe_bytes=app.stat().st_size, **report)))


if __name__ == "__main__":
    main()
