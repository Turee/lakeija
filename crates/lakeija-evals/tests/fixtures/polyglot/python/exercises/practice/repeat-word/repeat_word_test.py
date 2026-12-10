import unittest

from repeat_word import repeat_word


class RepeatWordTest(unittest.TestCase):
    def test_three_times(self):
        self.assertEqual(repeat_word("ho", 3), "ho ho ho")

    def test_zero_times(self):
        self.assertEqual(repeat_word("ho", 0), "")
