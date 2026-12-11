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
