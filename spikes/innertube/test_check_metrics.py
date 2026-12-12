"""Deterministic tests for the resource-adoption gate."""
import tempfile
from pathlib import Path
import unittest

from check_metrics import check, PROVIDER_LIMIT


class MetricsGateTests(unittest.TestCase):
    def case(self, values):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for label, value in values.items():
                (root / f"linux-{label}.txt").write_text(
                    f"provider_case=linux-{label} peak_rss_bytes={value} verdict=pass\n",
                    encoding="utf-8",
                )
            return check("linux", root)

    def test_accepts_all_tracks_with_headroom(self):
        result, _ = self.case({
            "init": 40_000_000, "fixed": 51_000_000, "music-search": 60_000_000, "lite-search": 42_000_000
        })
        self.assertTrue(result)

    def test_rejects_peak_crossing_limit_even_if_probe_exited_success(self):
        result, reason = self.case({
            "init": 40_000_000, "fixed": 51_000_000, "music-search": PROVIDER_LIMIT + 1, "lite-search": 42_000_000
        })
        self.assertFalse(result)
        self.assertIn("resolver cap", reason)

    def test_rejects_missing_probe_metrics(self):
        result, reason = self.case({"init": 40_000_000})
        self.assertFalse(result)
        self.assertIn("no memory measurement", reason)

    def test_rejects_no_samples(self):
        result, reason = self.case({
            "init": 40_000_000, "fixed": 0, "music-search": 60_000_000, "lite-search": 42_000_000
        })
        self.assertFalse(result)
        self.assertIn("no RSS samples", reason)


if __name__ == "__main__":
    unittest.main()
