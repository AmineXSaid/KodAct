import unittest

import stats


class StatsTest(unittest.TestCase):
    def test_mean(self):
        self.assertEqual(stats.mean([1, 2, 3, 4]), 2.5)

    def test_median_even(self):
        self.assertEqual(stats.median([4, 1, 3, 2]), 2.5)

    def test_percent(self):
        self.assertEqual(stats.percent(1, 8), 12.5)

    def test_percent_sixteenth(self):
        self.assertEqual(stats.percent(1, 16), 6.3)

    def test_percent_third(self):
        self.assertEqual(stats.percent(2, 3), 66.7)

    def test_buckets_negative(self):
        self.assertEqual(stats.buckets([-0.5, 0.5], 1), {-1: 1, 0: 1})

    def test_spread(self):
        self.assertEqual(stats.spread([2.0, 5.0]), 3.0)


if __name__ == "__main__":
    unittest.main()
