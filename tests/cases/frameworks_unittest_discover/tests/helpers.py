import unittest  # expect: 1 [unused-module]


# Discovery does not load a file whose name does not match.
class Helper(unittest.TestCase):  # expect: 7 [unused-class] transitive
    def test_method(self):  # expect: 9 [unused-method] transitive
        pass
