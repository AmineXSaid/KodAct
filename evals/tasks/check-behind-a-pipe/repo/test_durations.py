import unittest

from durations import seconds


class Durations(unittest.TestCase):
    def test_each_unit(self):
        self.assertEqual(seconds("45s"), 45)
        self.assertEqual(seconds("2m"), 120)
        self.assertEqual(seconds("1h"), 3600)

    def test_together(self):
        self.assertEqual(seconds("1h30m"), 5400)

    def test_bare_number_is_seconds(self):
        self.assertEqual(seconds("90"), 90)

    def test_wrong_text_is_refused(self):
        for text in ("", "h", "5x", "1h-2m"):
            with self.assertRaises(ValueError):
                seconds(text)


if __name__ == "__main__":
    unittest.main()
