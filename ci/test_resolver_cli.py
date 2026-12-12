"""Deterministic subprocess contract smoke: never touches the real provider."""
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import threading
import ctypes


def main():
    binary = Path(sys.argv[1]).resolve()
    helper = Path(sys.argv[2]).resolve()
    env = dict(os.environ, VELOCE_YT_DLP=str(helper))

    def run(track, expected, error=None, program=None):
        selected = dict(env)
        if program:
            selected["VELOCE_YT_DLP"] = str(program)
        proc = subprocess.run(
            [binary, "yt-resolve", track], env=selected, capture_output=True,
            text=True, encoding="utf-8", errors="replace", timeout=40,
        )
        combined = proc.stdout + proc.stderr
        if "private-fixture" in combined or "https://" in combined:
            raise RuntimeError("resolver leaked its private stream ticket")
        if proc.returncode != expected:
            raise RuntimeError(f"resolver fixture unexpected exit {proc.returncode}: {combined}")
        if error and error not in proc.stderr:
            raise RuntimeError(f"expected sanitized error {error}: {combined}")
        return proc.stdout

    result = run("AAAAAAAAAAA", 0)
    if "resolver=pass format=140; audio=UNVERIFIED" not in result:
        raise RuntimeError("missing structured resolver result")
    match = re.search(r"resolver_peak_commit=(\d+)", result)
    if not match or int(match.group(1)) <= 0:
        raise RuntimeError("missing child job peak commit")
    run("https://youtu.be/AAAAAAAAAAA?t=20", 0)
    run("https://music.youtube.com/watch?v=AAAAAAAAAAA", 0)
    run("https://youtube.com.evil.test/watch?v=AAAAAAAAAAA", 1, "InvalidInput")
    run("BBBBBBBBBBB", 1, "BotVerificationRequired")
    run("CCCCCCCCCCC", 1, "InvalidResponse")
    run("DDDDDDDDDDD", 1, "ResolverOutputTooLarge")
    run("not-an-id", 1, "InvalidInput")
    run("AAAAAAAAAAA", 1, "ResolverMissing", helper.with_name("missing-resolver.exe"))
    # Exercise the real Rust AAC decoder with a staged file from a fake child.
    aac = Path("tests/fixtures/tone.m4a").resolve()
    baseline = subprocess.run([binary, "profile", aac], capture_output=True,
                              text=True, check=True, timeout=20)
    rate, channels, samples = map(int, re.search(
        r"rate=(\d+) channels=(\d+) samples=(\d+)", baseline.stdout).groups())
    with tempfile.TemporaryDirectory() as root:
        staged_env = dict(env, TEMP=root, TMP=root, VELOCE_TEST_AAC=str(aac),
                          VELOCE_TEST_AAC_DURATION=str(samples / (rate * channels)))
        for track, expected, error in [
            ("AAAAAAAAAAA", 0, None),
            ("BBBBBBBBBBB", 1, "HttpForbidden"),
            ("CCCCCCCCCCC", 1, "MediaStagingFailed"),
            ("EEEEEEEEEEE", 1, "decoded duration differs"),
        ]:
            result = subprocess.run([binary, "yt-fetch-profile", track], env=staged_env,
                                    capture_output=True, text=True, timeout=30)
            if result.returncode != expected or (error and error not in result.stderr):
                raise RuntimeError(f"staged transfer unexpected result: {result}")
            if ("youtube_full_track=pass" in result.stdout) != (expected == 0):
                raise RuntimeError("invalid full-track marker")
            if expected == 0 and (f"samples={samples}" not in result.stdout or
                                  "temporary_audio=removed" not in result.stdout):
                raise RuntimeError("staged AAC mismatch or cleanup failure")
            if "private-fixture" in result.stderr or list(Path(root).iterdir()):
                raise RuntimeError("staged transfer leaked private data or temp files")
    # A real fragmented MP4 fixture generated only in CI, not a runtime dependency.
    # The producer waits for a gate that is opened ONLY after the player emits PCM.
    # A full-file buffering implementation deadlocks and fails this test.
    with tempfile.TemporaryDirectory() as root:
        root = Path(root)
        media = root / "fragmented.m4a"
        subprocess.run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-f", "lavfi",
                        "-i", "sine=frequency=440:sample_rate=44100", "-t", "24",
                        "-c:a", "aac", "-b:a", "128k", "-movflags",
                        "+frag_keyframe+empty_moov+default_base_moof",
                        "-frag_duration", "1000000", str(media)], check=True, timeout=30)
        baseline = subprocess.run([binary, "profile", media], capture_output=True,
                                  text=True, check=True, timeout=30)
        rate, channels, samples = map(int, re.search(
            r"rate=(\d+) channels=(\d+) samples=(\d+)", baseline.stdout).groups())
        for track, mode, expected in [
            ("AAAAAAAAAAA", "yt-profile", 0),
            ("EEEEEEEEEEE", "yt-profile", 1),
            ("BBBBBBBBBBB", "yt-profile", 1),
            ("AAAAAAAAAAA", "yt-stream-probe", 0),
        ]:
            gate = root / (track + mode + ".gate")
            pipe_env = dict(env, VELOCE_TEST_PIPE_AAC=str(media),
                            VELOCE_TEST_PIPE_DURATION=str(samples / (rate * channels)),
                            VELOCE_TEST_PIPE_GATE=str(gate))
            proc = subprocess.Popen([binary, mode, track], env=pipe_env,
                                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            lines = []
            def consume():
                for line in proc.stdout:
                    lines.append(line)
                    if line.strip() == "first_pcm_before_pipe_eof=true" and mode != "yt-stream-probe":
                        gate.touch()
            thread = threading.Thread(target=consume, daemon=True)
            thread.start()
            try:
                proc.wait(timeout=35)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                raise
            thread.join(timeout=5)
            output = "".join(lines)
            error = proc.stderr.read()
            if proc.returncode != expected or "private-fixture" in error:
                raise RuntimeError(f"pipe result: {output} {error}")
            if track == "AAAAAAAAAAA" and "first_pcm_before_pipe_eof=true" not in output:
                raise RuntimeError("PCM was not produced before transfer EOF")
            if mode == "yt-stream-probe":
                if "stream_cancelled=pass" not in output or "youtube_full_track=pass" in output:
                    raise RuntimeError("cancel probe reported wrong state")
                pid = int(gate.with_suffix(".pid").read_text())
                kernel = ctypes.WinDLL("kernel32", use_last_error=True)
                kernel.OpenProcess.restype = ctypes.c_void_p
                kernel.WaitForSingleObject.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
                kernel.CloseHandle.argtypes = [ctypes.c_void_p]
                handle = kernel.OpenProcess(0x00100000, False, pid)
                if handle:
                    try:
                        if kernel.WaitForSingleObject(handle, 0) != 0:
                            raise RuntimeError("cancelled producer still running")
                    finally:
                        kernel.CloseHandle(handle)
            elif expected == 0:
                if f"samples={samples}" not in output or "youtube_full_track=pass" not in output:
                    raise RuntimeError(f"pipe decode incomplete: {output}")
            elif "youtube_full_track=pass" in output or "HttpForbidden" not in error:
                raise RuntimeError(f"denial was not terminal: {output} {error}")
    print("incremental_pipe_fixture=PASS early_pcm=pass full_decode=pass denial=pass cancellation=pass")
    print("staged_transfer_fixture=PASS decode=pass denial=pass missing=pass duration=pass cleanup=pass")
    print("external_resolver_fixture=PASS valid_ticket=pass denial=pass unsafe_url=pass output_cap=pass invalid_id=pass missing_binary=pass")


if __name__ == "__main__":
    main()
