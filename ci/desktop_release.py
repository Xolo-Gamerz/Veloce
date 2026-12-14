"""Build and verify a local Windows desktop candidate. Never publish a release."""

import hashlib
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import wave

ROOT = Path(__file__).resolve().parents[1]
STUDIO = ROOT / "prototypes" / "studio-slint"
FEATURES = "live,catalog"


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def write_tone(path):
    with wave.open(str(path), "wb") as stream:
        stream.setparams((1, 2, 44100, 0, "NONE", "not compressed"))
        stream.writeframes(b"".join(
            struct.pack("<h", int(8000 * math.sin(2 * math.pi * 440 * i / 44100)))
            for i in range(44100 * 3)
        ))


def stage(binary, license_path, output, verify):
    # Build in a fresh sibling directory. Never merge in stale DLLs or tools.
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as scratch:
        candidate = Path(scratch) / "Sondle"
        candidate.mkdir()
        app = candidate / "sondle.exe"
        shutil.copyfile(binary, app)
        shutil.copyfile(license_path, candidate / "LICENSE")
        expected = digest(binary)
        if digest(app) != expected:
            raise RuntimeError("Copy verification failed")
        verify(app, Path(scratch))
        if digest(app) != expected:
            raise RuntimeError("Executable changed during verification")
        (candidate / "SHA256SUMS").write_text(
            f"{expected}  sondle.exe\n", encoding="ascii", newline="\n"
        )
        if {p.name for p in candidate.iterdir()} != {"sondle.exe", "LICENSE", "SHA256SUMS"}:
            raise RuntimeError("Unexpected file in candidate")
        destination = output / expected
        output.mkdir(exist_ok=True)
        if destination.exists():
            raise FileExistsError(f"Candidate already exists at {destination}")
        candidate.rename(destination)
        return destination


def run(*command, cwd=ROOT, timeout=1800):
    subprocess.run(command, cwd=cwd, check=True, timeout=timeout)


def verify_desktop(app, scratch):
    tone = scratch / "tone.wav"
    write_tone(tone)
    run(app, "--version", cwd=scratch, timeout=10)
    run(app, "studio-smoke", tone, cwd=scratch, timeout=120)


def main():
    if sys.platform != "win32":
        raise SystemExit("Run on Windows x64 with the MSVC Rust toolchain.")
    missing = [name for name in ("rustc", "cargo", "rustfmt", "cargo-clippy")
               if not shutil.which(name)]
    if missing:
        raise SystemExit("Missing development tools: " + ", ".join(missing))
    host = subprocess.check_output(["rustc", "-vV"], text=True)
    if "host: x86_64-pc-windows-msvc" not in host.splitlines():
        raise SystemExit("Select the x86_64-pc-windows-msvc toolchain.")
    # Explicit Cargo target and directory keep custom CARGO_TARGET_DIR settings
    # from accidentally selecting an old root or preview binary.
    target = STUDIO / "target"
    triple = "x86_64-pc-windows-msvc"
    os.environ.update(SLINT_BACKEND="winit-software", SLINT_STYLE="fluent-dark",
                      SLINT_SCALE_FACTOR="1")
    if not (STUDIO / "Cargo.lock").exists():
        run("cargo", "generate-lockfile", cwd=STUDIO)
    for folder, features in ((ROOT, "catalog"), (STUDIO, FEATURES)):
        run("cargo", "fmt", "--all", "--", "--check", cwd=folder)
        flags = ["--locked", "--features", features, "--target", triple]
        run("cargo", "check", *flags, cwd=folder)
        run("cargo", "clippy", *flags, "--all-targets", "--", "-D", "warnings", cwd=folder)
        run("cargo", "test", "--release", *flags, cwd=folder)
    run("cargo", "build", "--release", "--locked", "--features", FEATURES,
        "--bins", "--target", triple, "--target-dir", target, cwd=STUDIO)
    release = target / triple / "release"
    run(release / "veloce-studio-preview.exe", "--self-test", cwd=STUDIO, timeout=60)
    result = stage(release / "veloce.exe", ROOT / "LICENSE", target / "portable",
                   verify_desktop)
    print(f"Local desktop candidate: {result}")


if __name__ == "__main__":
    main()
