# unittest calls `load_tests` in a file that it discovers, even without a test case.
def load_tests(loader, tests, pattern):
    return tests
