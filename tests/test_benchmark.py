import os
from pathlib import Path
import unittest

from tools.benchmark import (
    GNU_TIME,
    measure_peak_rss_kib,
    percentile,
    summarize_times,
)


class PercentileTests(unittest.TestCase):
    def test_p50_and_p95_interpolate_sorted_samples(self):
        self.assertEqual(percentile([40, 10, 30, 20], 0.5), 25.0)
        self.assertAlmostEqual(percentile([10, 20, 30, 40, 50], 0.95), 48.0)
        self.assertEqual(percentile([7], 0.95), 7.0)
        summary = summarize_times([10, 20, 30, 40, 50])
        self.assertEqual(summary["p50_ms"], 30.0)
        self.assertAlmostEqual(summary["p95_ms"], 48.0)

    def test_rejects_empty_samples_and_invalid_fraction(self):
        with self.assertRaises(ValueError):
            percentile([], 0.5)
        with self.assertRaises(ValueError):
            percentile([1], 1.5)


class RssMeasurementTests(unittest.TestCase):
    def test_measurement_ignores_parent_peak_rss(self):
        if not (GNU_TIME.is_file() and os.access(GNU_TIME, os.X_OK)):
            message = "GNU time ausente em /usr/bin/time; instale o pacote time"
            if os.environ.get("MYHTTP_REQUIRE_TIME"):
                self.fail(message)
            self.skipTest(message)
        hog = bytearray(100 * 1024 * 1024)
        for offset in range(0, len(hog), 4096):
            hog[offset] = 1
        try:
            rss_kib = measure_peak_rss_kib(Path("/bin/true"), [])
        finally:
            del hog
        self.assertGreater(rss_kib, 0)
        self.assertLess(rss_kib, 50 * 1024)


if __name__ == "__main__":
    unittest.main()
