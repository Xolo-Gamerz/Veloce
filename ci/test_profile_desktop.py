"""Check desktop accounting and native process measurements."""
import os
import subprocess
import sys
import unittest

from profile_desktop import Samples, measure


class DesktopMeasurements(unittest.TestCase):
    def test_missing_process_is_not_a_zero_sample(self):
        samples = Samples()
        samples.add((0, 0, 0, 0), True)
        with self.assertRaises(RuntimeError):
            samples.report()

    def test_tree_peaks_and_means_use_the_same_samples(self):
        samples = Samples()
        samples.add((10, 7, 12, 8), False)
        samples.add((8, 4, 20, 15), True)
        samples.add((0, 0, 0, 0), True)
        report = samples.report()
        self.assertEqual((report["samples"], report["partial"]), (2, 2))
        self.assertEqual(report["native_ws"], {"mean_bytes": 9, "peak_bytes": 10})
        self.assertEqual(report["tree_ws"], {"mean_bytes": 16, "peak_bytes": 20})
        self.assertEqual(report["tree_private"]["peak_bytes"], 15)

    @unittest.skipUnless(sys.platform == "win32", "Requires Windows process counters")
    def test_live_process_accounting(self):
        import windows_memory
        self.assertGreater(windows_memory.cpu_seconds(os.getpid()), 0)
        with subprocess.Popen([sys.executable, "-c", "import time; time.sleep(.6)"]) as proc:
            report = measure(proc, 0, 0.4)
            self.assertGreater(report["native_ws"]["mean_bytes"], 0)
            self.assertGreaterEqual(report["native_system_cpu_percent"], 0)
            self.assertEqual(proc.wait(timeout=5), 0)
