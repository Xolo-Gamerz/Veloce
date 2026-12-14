"""Exercise packaging in isolated directories without a Rust build or network."""

from pathlib import Path
import struct
import tempfile
import unittest
from unittest import mock
import wave

import desktop_release as release


class DesktopReleaseTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.input = self.root / "fixture.bin"
        self.input.write_bytes(b"checksum test data")
        self.output = self.root / "portable"

    def stage(self, verify):
        return release.stage(self.input, release.ROOT / "LICENSE", self.output, verify)

    def test_only_selected_files_are_staged(self):
        (self.root / "yt-dlp.exe").write_bytes(b"excluded")
        result = self.stage(lambda app, _: self.assertEqual(app.read_bytes(), self.input.read_bytes()))
        self.assertEqual({p.name for p in result.iterdir()}, {"LICENSE", "SHA256SUMS", "sondle.exe"})
        self.assertEqual(
            (result / "SHA256SUMS").read_bytes(),
            (release.digest(self.input) + "  sondle.exe\n").encode("ascii"),
        )
        self.assertEqual((result / "LICENSE").read_bytes(), (release.ROOT / "LICENSE").read_bytes())
        with self.assertRaises(FileExistsError):
            self.stage(lambda *_: None)

    def test_only_windows_x64_gui_subsystem_is_accepted(self):
        header = bytearray(64 + 24 + 70)
        header[:2] = b"MZ"
        struct.pack_into("<I", header, 60, 64)
        struct.pack_into("<4sH", header, 64, b"PE", 0x8664)
        struct.pack_into("<H", header, 84, 70)
        struct.pack_into("<H", header, 88, 0x20B)
        struct.pack_into("<H", header, 156, 2)
        self.input.write_bytes(header)
        release.check_gui_subsystem(self.input)
        for offset, bad in ((0, 0), (64, 0), (68, 0x14C), (84, 32), (88, 0x10B), (156, 3)):
            with self.subTest(offset=offset):
                data = header.copy()
                struct.pack_into("<H", data, offset, bad)
                self.input.write_bytes(data)
                with self.assertRaises(RuntimeError):
                    release.check_gui_subsystem(self.input)

    def test_failed_probe_leaves_no_candidate(self):
        def fail(*_):
            raise RuntimeError("Failed smoke test")

        with self.assertRaisesRegex(RuntimeError, "Failed smoke"):
            self.stage(fail)
        self.assertFalse(self.output.exists())

    def test_rejects_modified_binary_or_unexpected_output(self):
        with self.assertRaisesRegex(RuntimeError, "changed"):
            self.stage(lambda app, _: app.write_bytes(b"changed"))
        with self.assertRaisesRegex(RuntimeError, "Unexpected file"):
            self.stage(lambda app, _: (app.parent / "cache").touch())
        self.assertFalse(self.output.exists())

    def test_missing_tools_abort_before_staging(self):
        with (
            mock.patch.object(release.sys, "platform", "win32"),
            mock.patch.object(release.shutil, "which", return_value=None),
            mock.patch.object(release, "stage") as stage,
        ):
            with self.assertRaisesRegex(SystemExit, "Missing development tools"):
                release.main()
            stage.assert_not_called()

    def test_command_plan_checks_both_manifests_before_staging(self):
        studio = self.root / "studio"
        studio.mkdir()
        (studio / "Cargo.lock").touch()
        triple = "x86_64-pc-windows-msvc"
        with (
            mock.patch.object(release.sys, "platform", "win32"),
            mock.patch.object(release.shutil, "which", return_value="installed"),
            mock.patch.object(release.subprocess, "check_output", return_value=f"host: {triple}"),
            mock.patch.object(release, "STUDIO", studio),
            mock.patch.dict(release.os.environ),
            mock.patch.object(release, "run") as run,
            mock.patch.object(release, "stage") as stage,
            mock.patch("builtins.print"),
        ):
            release.main()
        stage.assert_called_once()
        self.assertEqual(stage.call_args.args[0], studio / "target" / triple / "release/veloce.exe")
        for folder in (release.ROOT, studio):
            commands = [call.args for call in run.call_args_list if call.kwargs.get("cwd") == folder]
            self.assertEqual([c[1] for c in commands[:4]], ["fmt", "check", "clippy", "test"])
            self.assertIn("--check", commands[0])
            self.assertIn("warnings", commands[2])
            self.assertTrue(all("--locked" in c for c in commands[1:4]))
        self.assertEqual(commands[4][1], "build")
        self.assertIn("live,catalog", commands[4])
        self.assertIn("--release", commands[4])
        self.assertEqual(commands[5][1], "--self-test")

    def test_tone_matches_production_smoke_input(self):
        path = self.root / "test.wav"
        release.write_tone(path)
        with wave.open(str(path)) as stream:
            self.assertEqual(stream.getparams()[:4], (1, 2, 44100, 132300))


if __name__ == "__main__":
    unittest.main()
