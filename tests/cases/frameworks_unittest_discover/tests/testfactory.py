import unittest  # expect: 1 [unused-module]


# unittest does not find a test case that is in a function.
def make_case():  # expect: 5 [unused-function] transitive
    class Local(unittest.TestCase):  # expect: 11 [unused-class] transitive
        def test_method(self):  # expect: 13 [unused-method] transitive
            pass

    return Local
