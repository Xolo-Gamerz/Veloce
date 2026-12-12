import unittest
from profile_lean import COMMIT_LIMIT, RSS_LIMIT, check_memory, counters, youtube_acceptance


class LeanMemoryTests(unittest.TestCase):
    def test_windows_exact_counters(self):
        self.assertEqual(
            counters("verified_audio=pass\npeak_rss_bytes=123456 peak_commit_bytes=456789\n", True),
            (123456, 456789),
        )

    def test_linux_counters(self):
        self.assertEqual(counters("peak_rss_bytes=123456\n", False), (123456, None))

    def test_requires_unique_positive_measurement(self):
        for text, windows in [
            ("", False),
            ("peak_rss_bytes=0\n", False),
            ("peak_rss_bytes=123\n", True),
            ("peak_rss_bytes=12\npeak_rss_bytes=34\n", False),
        ]:
            with self.subTest(text=text, windows=windows), self.assertRaises(RuntimeError):
                counters(text, windows)

    def test_youtube_requires_search_and_actual_audio(self):
        self.assertTrue(youtube_acceptance(True, True))
        for search, audio in [(True, False), (False, True), (False, False)]:
            with self.subTest(search=search, audio=audio):
                self.assertFalse(youtube_acceptance(search, audio))

    def test_memory_limits_are_strict(self):
        check_memory(RSS_LIMIT - 1, COMMIT_LIMIT - 1)
        with self.assertRaises(RuntimeError):
            check_memory(RSS_LIMIT, None)
        with self.assertRaises(RuntimeError):
            check_memory(1, COMMIT_LIMIT)


if __name__ == "__main__":
    unittest.main()
