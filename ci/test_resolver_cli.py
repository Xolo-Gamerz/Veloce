"""Deterministic subprocess contract smoke: never touches the real provider."""
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile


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
    print("staged_transfer_fixture=PASS decode=pass denial=pass missing=pass duration=pass cleanup=pass")
    print("external_resolver_fixture=PASS valid_ticket=pass denial=pass unsafe_url=pass output_cap=pass invalid_id=pass missing_binary=pass")


if __name__ == "__main__":
    main()
