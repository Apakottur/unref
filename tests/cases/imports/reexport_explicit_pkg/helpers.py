def aliased():
    return 1


def listed():
    return 2


def plain():  # expect: 5 [unused-function]
    return 3


def renamed():  # expect: 5 [unused-function]
    return 4
