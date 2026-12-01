# unittest calls the `load_tests` function of a package that it finds, but not its module setup.
def load_tests(loader, tests, pattern):
    return tests


def setUpModule():  # expect: 5 [unused-function]
    pass
