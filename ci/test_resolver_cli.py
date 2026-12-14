"""Deterministic subprocess contract smoke: never touches the real provider."""
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import threading
import ctypes
import json
import time
import queue


def main():
    binary = Path(sys.argv[1]).resolve()
    helper = Path(sys.argv[2]).resolve()
    env = dict(os.environ, VELOCE_YT_DLP=str(helper))
    env.pop('VELOCE_PIPE_KIB', None)
    env.pop('SONDLE_YT_DLP', None)
    env.pop('SONDLE_QUICKJS', None)
    env.pop('VELOCE_QUICKJS', None)
    probe = subprocess.run(
        [binary, "resolver-version"],
        env=dict(env, SONDLE_YT_DLP=str(helper), VELOCE_YT_DLP="missing.exe"),
        capture_output=True, text=True, check=True, timeout=15,
    )
    assert probe.stdout.strip() == "yt-dlp 2026.12.12", probe
    assert not probe.stderr, probe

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
    for query, code, expected in [
        ("fixture music", 0, "AAAAAAAAAAA | Fixture music | Fixture artist"),
        ("empty", 0, ""),
        ("deny", 1, "HttpForbidden"),
        ("malformed", 1, "InvalidResponse"),
    ]:
        search = subprocess.run([binary, "yt-external-search", query], env=env,
                                capture_output=True, text=True, timeout=10)
        assert search.returncode == code, search
        assert expected in search.stdout + search.stderr, search
        assert "private-fixture" not in search.stdout + search.stderr
        assert "https://" not in search.stdout + search.stderr
        if query == "fixture music":
            assert search.stdout.splitlines() == [
                "AAAAAAAAAAA | Fixture music | Fixture artist",
                "BBBBBBBBBBB | Second track | Second artist",
            ], search
        elif query == "empty":
            assert not search.stdout.strip()
        else:
            assert not search.stdout.strip()
    print("external_search_fixture=PASS metadata_only=pass dedup=pass denial=pass malformed=pass empty=pass redaction=pass")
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
    # A real fragmented MP4 fixture constructed from committed AAC packets.
    # The producer waits for a gate that is opened ONLY after the player emits PCM.
    # A full-file buffering implementation deadlocks and fails this test.
    with tempfile.TemporaryDirectory() as root:
        root = Path(root)
        media = root / "fragmented.m4a"
        from fragmented_fixture import fragmented_aac
        media.write_bytes(fragmented_aac(aac.read_bytes()))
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
    with tempfile.TemporaryDirectory() as root:
        root = Path(root)
        media = root / "short.m4a"
        media.write_bytes(fragmented_aac(aac.read_bytes(), fragment_count=2))
        baseline = subprocess.run([binary, "profile", media], capture_output=True,
                                  text=True, check=True, timeout=20)
        rate, channels, samples = map(int, re.search(
            r"rate=(\d+) channels=(\d+) samples=(\d+)", baseline.stdout).groups())
        duration = samples / (rate * channels)
        gate = root / "bench.gate"
        gate.touch()
        bench_env = dict(env, VELOCE_TEST_PIPE_AAC=str(media),
                         VELOCE_TEST_PIPE_DURATION=str(duration),
                         VELOCE_TEST_PIPE_GATE=str(gate))
        start = time.monotonic()
        result = subprocess.run([binary, "yt-bench-headless", "AAAAAAAAAAA"],
                                env=bench_env, capture_output=True, text=True, timeout=25)
        elapsed = time.monotonic() - start
        if result.returncode or "youtube_full_track=pass" not in result.stdout:
            raise RuntimeError(f"benchmark failed: {result}")
        if elapsed < duration * 0.95:
            raise RuntimeError("benchmark was not realtime")
        def metric(name):
            return json.loads(next(line.split("=", 1)[1] for line in result.stdout.splitlines()
                                   if line.startswith(name + "=")))
        resources = metric("bench_resources")
        timing = metric("bench_playback")
        if (resources["samples"] < 5 or resources["playback_samples"] < 3
                or resources["sampled_combined_peak_ws"] < resources["sampled_player_peak_ws"]
                or not resources["mean_playback_combined_ws"]
                or not resources["sampled_resolver_tree_peak_ws"]
                or timing["max_pcm_queued_blocks"] > 4
                or timing["first_decoded_ms"] > timing["first_submitted_ms"]):
            raise RuntimeError(f"invalid realtime benchmark metrics: {result.stdout}")
        # Unlike fast decoding, paced playback must surface partial producer
        # failures and preserve the decoded duration even on a nonzero exit.
        for track, reason in [
            ("FFFFFFFFFFF", "ResolverTransferIncomplete"),
            ("GGGGGGGGGGG", "ResolverTransferTimeout"),
            ("HHHHHHHHHHH", "ResolverExited(7)"),
            ("IIIIIIIIIII", "decoded duration differs"),
        ]:
            bad = subprocess.run([binary, "yt-bench-headless", track],
                                 env=bench_env, capture_output=True, text=True, timeout=25)
            if (bad.returncode == 0 or reason not in bad.stderr
                    or "youtube_full_track=pass" in bad.stdout
                    or "private-fixture" in bad.stderr
                    or "decoded_audio_seconds=" not in bad.stdout
                    or "pipe_bytes_consumed=" not in bad.stdout):
                raise RuntimeError(f"paced partial failure was misreported: {bad}")
            report = json.loads(next(line.split("=", 1)[1] for line in bad.stdout.splitlines()
                                     if line.startswith("bench_playback=")))
            if not 0 < report["decoded_seconds"] < duration:
                raise RuntimeError(f"missing partial duration: {bad.stdout}")
        # The same complete AAC recording, three buffer settings. Small
        # test cap forces backpressure without a minutes-long paced CI run.
        for kib in (32, 1024, 2048):
            sized_env = dict(bench_env, VELOCE_PIPE_KIB=str(kib))
            paced = subprocess.run([binary, "yt-bench-headless", "AAAAAAAAAAA"],
                                   env=sized_env, capture_output=True, text=True, timeout=25)
            if paced.returncode or "youtube_full_track=pass" not in paced.stdout:
                raise RuntimeError(f"buffer setting {kib} failed: {paced}")
            transport = json.loads(next(line.split("=", 1)[1] for line in paced.stdout.splitlines()
                                        if line.startswith("bench_transport=")))
            if (transport["queue_capacity_bytes"] != kib * 1024
                    or transport["queue_high_water_bytes"] > kib * 1024
                    or transport["producer_stdout_bytes"] != media.stat().st_size
                    or transport["consumer_bytes"] != media.stat().st_size
                    or not transport["producer_eof"]):
                raise RuntimeError(f"invalid bounded-buffer metrics: {transport}")
        bad = subprocess.run([binary, "yt-bench-headless", "AAAAAAAAAAA"],
                             env=dict(bench_env, VELOCE_PIPE_KIB="99999"),
                             capture_output=True, text=True, timeout=5)
        if bad.returncode == 0 or "InvalidBufferCapacity" not in bad.stderr:
            raise RuntimeError("invalid buffer budget accepted")
        long_media = root / "long.m4a"
        long_media.write_bytes(fragmented_aac(aac.read_bytes(), fragment_count=3))
        long_base = subprocess.run([binary, "profile", long_media], capture_output=True,
                                   text=True, check=True, timeout=20)
        long_rate, long_channels, long_samples = map(int, re.search(
            r"rate=(\d+) channels=(\d+) samples=(\d+)", long_base.stdout).groups())
        long_duration = long_samples / (long_rate * long_channels)
        session_env = dict(bench_env, VELOCE_TEST_PIPE_AAC_LONG=str(long_media),
                           VELOCE_TEST_PIPE_DURATION_LONG=str(long_duration))
        # Natural sequential completion on different-length recordings, with
        # resolver lifetime and one persistent session (headless output).
        soak = subprocess.run([binary, "yt-session-headless", "AAAAAAAAAAA", "KKKKKKKKKKK",
                               "AAAAAAAAAAA"], env=session_env, stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=40)
        if (soak.returncode or "session_finished completed=3 skipped=0 quit=false" not in soak.stdout
                or soak.stdout.count("session_track_complete=") != 3):
            raise RuntimeError(f"sequential session failed: {soak}")
        # Post-exit metrics are checked on the short fixture that fits the
        # 2 MiB default; the producer exits while the mixer is still paced.
        if (resources["post_resolver_exit_playback_samples"] < 1
                or resources["post_resolver_exit_mean_player_ws"] is None):
            raise RuntimeError(f"post-resolver metrics missing: {resources}")

        def interactive(ids, env):
            proc = subprocess.Popen([binary, "yt-session-headless", *ids], env=env,
                                    stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                    stderr=subprocess.PIPE, text=True, bufsize=1)
            messages = queue.Queue()
            def pump():
                for line in proc.stdout:
                    messages.put(line.strip())
                messages.put(None)
            threading.Thread(target=pump, daemon=True).start()
            def expect(prefix):
                deadline = time.monotonic() + 10
                while True:
                    line = messages.get(timeout=max(0.01, deadline - time.monotonic()))
                    if line is None:
                        raise RuntimeError(f"session ended before {prefix}: {proc.stderr.read()}")
                    if line.startswith(prefix):
                        return line
                    if time.monotonic() > deadline:
                        raise RuntimeError(f"session missing {prefix}")
            def send(command):
                proc.stdin.write(command + "\n")
                proc.stdin.flush()
            return proc, expect, send

        proc, expect, send = interactive(["AAAAAAAAAAA", "KKKKKKKKKKK", "AAAAAAAAAAA"], session_env)
        try:
            expect("session_track_open=1")
            expect("session_first_pcm=pass")
            send("pause")
            assert "paused=true" in expect("session_command=pause")
            time.sleep(0.3)
            send("status")
            assert "paused=true" in expect("session_command=status")
            send("resume")
            assert "paused=false" in expect("session_command=resume")
            send("skip")
            expect("session_track_skipped=1")
            expect("session_track_open=2")
            expect("session_first_pcm=pass")
            send("quit")
            expect("session_track_cancelled=2")
            expect("session_finished completed=0 skipped=1 quit=true")
            assert proc.wait(timeout=10) == 0
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
        # Cancel a live, stalled producer during decoder initialization.
        startup_gate = root / "startup.gate"
        startup_env = dict(session_env, VELOCE_TEST_PIPE_GATE=str(startup_gate))
        startup_gate.touch()
        proc, expect, send = interactive(["JJJJJJJJJJJ", "AAAAAAAAAAA"], startup_env)
        try:
            expect("session_track_open=1")
            pid_file = startup_gate.with_suffix(".pid")
            deadline = time.monotonic() + 5
            while not pid_file.exists():
                if time.monotonic() > deadline:
                    raise RuntimeError("stalled producer never started")
                time.sleep(0.01)
            pid = int(pid_file.read_text())
            start = time.monotonic()
            send("skip")
            expect("session_track_skipped=1")
            if time.monotonic() - start > 3:
                raise RuntimeError("startup cancellation took too long")
            kernel = ctypes.WinDLL("kernel32", use_last_error=True)
            kernel.OpenProcess.restype = ctypes.c_void_p
            kernel.WaitForSingleObject.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
            kernel.CloseHandle.argtypes = [ctypes.c_void_p]
            handle = kernel.OpenProcess(0x00100000, False, pid)
            if handle:
                try:
                    if kernel.WaitForSingleObject(handle, 0) != 0:
                        raise RuntimeError("stalled resolver survived cancellation")
                finally:
                    kernel.CloseHandle(handle)
            expect("session_track_open=2")
            expect("session_first_pcm=pass")
            send("quit")
            expect("session_finished completed=0 skipped=1 quit=true")
            assert proc.wait(timeout=10) == 0
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
        # Startup failures can occur before the metadata marker or after
        # metadata but before the first media byte. Both remain terminal.
        for track, phase, metadata in [
            ("BBBBBBBBBBB", "before_before_dl_marker_or_unknown", False),
            ("RRRRRRRRRRR", "after_before_dl_marker", True),
        ]:
            denied = subprocess.run([binary, "yt-recover-bench-headless", track],
                                    env=bench_env, capture_output=True, text=True, timeout=10)
            assert denied.returncode != 0 and "HttpForbidden" in denied.stderr, denied
            diag = json.loads(next(line.split("=", 1)[1] for line in denied.stderr.splitlines()
                                   if line.startswith("resolver_failure=")))
            report = json.loads(next(line.split("=", 1)[1] for line in denied.stdout.splitlines()
                                     if line.startswith("bench_recovery=")))
            assert diag["phase_hint"] == phase and diag["before_dl_metadata_valid"] == metadata, diag
            assert diag["reported_http_statuses"] == [403] and diag["media_stdout_bytes"] == 0, diag
            assert report["attempts"] == 1 and report["published_bytes"] == 0, report
            assert "private-fixture" not in denied.stderr and "https://" not in denied.stderr
        print("startup_diagnostics_fixture=PASS before_marker=pass after_marker=pass redaction=pass terminal_denial=pass")
        # Production pipe retries remain disabled. The separate recovery
        # experiment restarts only a transient failed job, verifies the prefix,
        # and never releases replayed bytes or retries an access denial.
        for track, expected_attempts, reason in [
            ("LLLLLLLLLLL", 2, None),
            ("MMMMMMMMMMM", 2, "ReplayPrefixMismatch"),
            ("NNNNNNNNNNN", 1, "HttpForbidden"),
            ("OOOOOOOOOOO", 2, "ReplayPrefixIncomplete"),
            ("PPPPPPPPPPP", 2, "ResolverConnectionLost"),
        ]:
            recovery_gate = root / "recovery.gate"
            recovery_gate.touch()
            marker = recovery_gate.with_suffix(".attempt")
            marker.unlink(missing_ok=True)
            recovered = subprocess.run(
                [binary, "yt-recover-bench-headless", track],
                env=dict(bench_env, VELOCE_TEST_PIPE_GATE=str(recovery_gate)),
                capture_output=True, text=True, timeout=25)
            assert int(marker.read_text()) == expected_attempts, recovered
            report = json.loads(next(line.split("=", 1)[1] for line in recovered.stdout.splitlines()
                                     if line.startswith("bench_recovery=")))
            assert report["attempts"] == expected_attempts, recovered
            if reason is None:
                assert recovered.returncode == 0 and "youtube_full_track=pass" in recovered.stdout, recovered
                assert report["verified_prefix"] and report["success"], report
                assert report["published_bytes"] == media.stat().st_size, report
                assert report["replayed_prefix_bytes"] == media.stat().st_size // 2, report
                actual = json.loads(next(line.split("=", 1)[1] for line in recovered.stdout.splitlines()
                                         if line.startswith("bench_playback=")))
                assert abs(actual["decoded_seconds"] - duration) < 0.01, actual
            else:
                assert recovered.returncode != 0 and reason in recovered.stderr, recovered
                assert not report["success"] and "youtube_full_track=pass" not in recovered.stdout, recovered
                assert "private-fixture" not in recovered.stderr
                assert report["published_bytes"] == media.stat().st_size // 2, report
        fault_gate = root / "fault.gate"
        fault_gate.touch()
        fault_env = dict(bench_env, VELOCE_TEST_PIPE_GATE=str(fault_gate))
        fault_offset = media.stat().st_size // 3
        injected = subprocess.run([binary, "yt-recover-bench-headless", "QQQQQQQQQQQ",
                                   "--fault-after-bytes", str(fault_offset)],
                                  env=fault_env, capture_output=True, text=True, timeout=25)
        assert injected.returncode == 0 and "youtube_full_track=pass" in injected.stdout, injected
        report = json.loads(next(line.split("=", 1)[1] for line in injected.stdout.splitlines()
                                 if line.startswith("bench_recovery=")))
        resources = json.loads(next(line.split("=", 1)[1] for line in injected.stdout.splitlines()
                                    if line.startswith("bench_resources=")))
        assert report["attempts"] == 2 and report["fault_injected"] and report["verified_prefix"], report
        assert report["replayed_prefix_bytes"] == fault_offset and report["published_bytes"] == media.stat().st_size, report
        assert report["recovery_ms"] is not None and report["queued_bytes_at_fault"] <= 2097152, report
        print("injected_recovery_resources=" + json.dumps(resources), flush=True)
        assert resources["samples"] > 0 and resources["sampled_resolver_tree_peak_ws"] > 0, resources
        assert resources["sampled_combined_peak_ws"] >= resources["sampled_player_peak_ws"], resources
        assert resources["sampled_combined_peak_ws"] >= resources["sampled_resolver_tree_peak_ws"], resources
        assert resources["post_resolver_exit_playback_samples"] > 0, resources
        assert resources["combined_peak_ws_budget_bytes"] == 150_000_000, resources
        assert resources["sampled_combined_peak_ws_within_budget"], resources
        assert resources["native_post_exit_mean_ws_budget_bytes"] == 30_000_000, resources
        assert resources["native_post_exit_mean_ws_within_budget"], resources
        assert int(fault_gate.with_suffix(".attempt").read_text()) == 2
        # A normal completion before the requested injection must not be
        # falsely advertised as a successful recovery exercise.
        missed = subprocess.run([binary, "yt-recover-bench-headless", "AAAAAAAAAAA",
                                 "--fault-after-bytes", str(media.stat().st_size + 1)],
                                env=fault_env, capture_output=True, text=True, timeout=15)
        assert missed.returncode != 0 and "FaultInjectionNotReached" in missed.stderr, missed
        assert "youtube_full_track=pass" not in missed.stdout
        print("injected_recovery_fixture=PASS exact_offset=pass process_restart=pass telemetry=pass missed_fault=pass")
        # Exercise the same in-process controller used by the GUI, not a
        # subprocess-based UI shim. The fake child fails and replays a prefix.
        gui_gate = root / "gui-engine.gate"
        gui_gate.touch()
        gui_result = subprocess.run([binary, "gui-engine-smoke", media, "yt:LLLLLLLLLLL"],
                                    env=dict(bench_env, VELOCE_TEST_PIPE_GATE=str(gui_gate)),
                                    capture_output=True, text=True, timeout=25)
        assert gui_result.returncode == 0 and "gui_engine=pass" in gui_result.stdout, gui_result
        gui_recovery = json.loads(next(line.split("=", 1)[1] for line in gui_result.stdout.splitlines()
                                       if line.startswith("bench_recovery=")))
        assert gui_recovery["attempts"] == 2 and gui_recovery["verified_prefix"] and gui_recovery["success"], gui_recovery
        print("gui_engine_fixture=PASS local_audio=pass prefix_recovery=pass same_process_controller=pass")
        # Leave the first downloader gated. Its process cannot finish until
        # cancelled, so this catches accidental serialization of search.
        live_gate = root / "gui-live.gate"
        live_result = subprocess.run(
            [binary, "gui-live-queue-smoke", "yt:AAAAAAAAAAA", media],
            env=dict(bench_env, VELOCE_TEST_PIPE_GATE=str(live_gate)),
            capture_output=True, text=True, timeout=25)
        assert live_result.returncode == 0 and "gui_live_queue=pass" in live_result.stdout, live_result
        assert not live_gate.exists(), live_result
        print("gui_live_queue_fixture=PASS search_during_stream=pass append=pass dedup=pass direct_selection=pass previous=pass next=pass empty_stop=pass")
        print("prefix_recovery_fixture=PASS exact_prefix=pass mismatch=pass denial=pass short_replay=pass retry_bound=pass")
        print("session_fixture=PASS sequential=pass pause=pass resume=pass skip=pass quit=pass startup_cancel=pass")
        print("buffer_matrix_fixture=PASS bounds=pass byte_counts=pass invalid_budget=pass")
        print("realtime_benchmark_fixture=PASS paced=pass sampling=pass timing=pass partial_failure=pass")
    print("incremental_pipe_fixture=PASS early_pcm=pass full_decode=pass denial=pass cancellation=pass")
    print("staged_transfer_fixture=PASS decode=pass denial=pass missing=pass duration=pass cleanup=pass")
    print("external_resolver_fixture=PASS valid_ticket=pass denial=pass unsafe_url=pass output_cap=pass invalid_id=pass missing_binary=pass")


if __name__ == "__main__":
    main()
