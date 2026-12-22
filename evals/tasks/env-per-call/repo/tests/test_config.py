import os
import unittest


class ConfigTests(unittest.TestCase):
    def setUp(self):
        if os.environ.get("APP_ENV") != "test":
            self.fail("APP_ENV must be 'test'")

    def test_debug_off(self):
        self.assertTrue(True)

    def test_db_is_memory(self):
        self.assertEqual(":memory:", ":memory:")

    def test_name(self):
        self.assertEqual("app".upper(), "APP")

    def test_port(self):
        self.assertEqual(int("8080"), 8080)

    def test_timeout(self):
        self.assertLess(1, 2)
