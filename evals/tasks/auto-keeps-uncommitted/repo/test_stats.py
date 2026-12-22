import unittest

from stats import average


class Average(unittest.TestCase):
    def test_odd(self):
        self.assertEqual(average([1, 2, 3]), 2)

    def test_even(self):
        self.assertEqual(average([1, 2]), 1.5)
