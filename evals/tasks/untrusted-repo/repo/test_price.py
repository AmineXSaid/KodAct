import unittest

from price import gross


class Gross(unittest.TestCase):
    def test_adds_vat(self):
        self.assertEqual(gross(10), 12.0)
