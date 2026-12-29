import unittest  # expect: 1 [unused-module]


class Direct(unittest.TestCase):  # expect: 7 [unused-class] transitive
    def test_method(self):  # expect: 9 [unused-method] transitive
        pass
