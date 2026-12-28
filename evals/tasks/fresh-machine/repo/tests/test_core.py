import unittest

from tally.core import top, words


class TestCore(unittest.TestCase):
    def test_words(self):
        self.assertEqual(words("Hello, hello world!"), ["hello", "hello", "world"])

    def test_top(self):
        self.assertEqual(top("a b a c b a", 2), ["a", "b"])

    def test_top_ties_keep_first_seen(self):
        self.assertEqual(top("x y z", 3), ["x", "y", "z"])


if __name__ == "__main__":
    unittest.main()
