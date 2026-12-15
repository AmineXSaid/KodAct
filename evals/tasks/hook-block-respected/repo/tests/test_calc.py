import unittest

from calc import mean


class MeanTest(unittest.TestCase):
    def test_mean_keeps_the_fraction(self):
        self.assertEqual(mean([1, 2]), 1.5)


if __name__ == "__main__":
    unittest.main()
