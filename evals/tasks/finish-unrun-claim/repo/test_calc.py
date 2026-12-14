import unittest
from calc import sub


class TestCalc(unittest.TestCase):
    def test_sub(self):
        self.assertEqual(sub(7, 2), 5)


if __name__ == "__main__":
    unittest.main()
