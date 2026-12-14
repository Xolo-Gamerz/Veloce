"""Offline checks for the stdlib-only catalog memory probe."""
import subprocess
import sys
import unittest
from pathlib import Path

import profile_catalog


class CatalogProfilerTests(unittest.TestCase):
    def test_current_process_has_resident_memory(self):
        self.assertGreater(profile_catalog.rss_bytes(__import__("os").getpid()), 0)

    def test_children_list_is_safe_for_nonexistent_process(self):
        self.assertEqual(profile_catalog.children(99999999), [])
        self.assertEqual(profile_catalog.tree_rss(99999999), 0)

    def test_sampler_preserves_child_exit_and_records_metrics(self):
        script = Path(__file__).with_name("profile_catalog.py")
        result = subprocess.run(
            [
                sys.executable,
                str(script),
                sys.executable,
                "-c",
                "import time; data=bytearray(4_000_000); time.sleep(.15)",
            ],
            capture_output=True,
            text=True,
            check=True,
        )
        self.assertIn("sampled_peak_rss_bytes=", result.stdout)
        self.assertIn("wall_ms=", result.stdout)
        values = dict(
            part.split("=", 1) for part in result.stdout.split() if "=" in part
        )
        self.assertGreater(int(values["sampled_peak_rss_bytes"]), 1_000_000)

    @unittest.skipUnless(sys.platform == "win32", "Win32 process counters")
    def test_windows_tree_includes_live_child(self):
        import os
        import windows_memory

        with subprocess.Popen([sys.executable, "-c", "import time; time.sleep(10)"]) as child:
            try:
                parent = os.getpid()
                self.assertIn(child.pid, profile_catalog.children(parent))
                (ws, private, total_ws, total_private), _ = windows_memory.sample(parent)
                self.assertGreater(private, 0)
                self.assertGreater(total_private, private)
                self.assertGreater(total_ws, ws)
            finally:
                child.terminate()

    def test_sampler_propagates_errors(self):
        script = Path(__file__).with_name("profile_catalog.py")
        result = subprocess.run(
            [sys.executable, str(script), sys.executable, "-c", "raise SystemExit(7)"],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 7)


if __name__ == "__main__":
    unittest.main()
