import unittest


# A subclass of `unittest.TestCase` is used, wherever it is, and so are its tests.
class Base(unittest.TestCase):
    def test_in_base(self):
        pass

    def helper(self):  # expect: 9 [unused-method]
        pass


# Module setup and teardown run only in a test file.
def setUpModule():  # expect: 5 [unused-function]
    pass


# `TestCase()` with no method name runs `runTest`, on a test case only.
class Default(unittest.TestCase):
    def runTest(self):
        pass


class NotATestCase:  # expect: 7 [unused-class]
    def runTest(self):  # expect: 9 [unused-method] transitive
        pass


# unittest hides the frames of a module that sets `__unittest` from its tracebacks.
__unittest = True
