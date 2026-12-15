import unittest

from money import cents


class CentsTest(unittest.TestCase):
    def test_whole(self):
        self.assertEqual(cents(3.0), 300)

    def test_float_error(self):
        self.assertEqual(cents(0.29), 29)
        self.assertEqual(cents(1.15), 115)


if __name__ == "__main__":
    unittest.main()
