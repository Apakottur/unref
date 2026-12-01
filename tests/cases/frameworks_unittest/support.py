# A test file that imports a module function of unittest gives it out to unittest.
def setUpModule():
    pass


def tearDownModule():  # expect: 5 [unused-function]
    pass
