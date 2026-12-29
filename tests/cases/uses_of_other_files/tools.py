def first():
    return 1


def second():  # expect: 5 [unused-function]
    return 2


def third():
    return 3


def fourth():  # expect: 5 [unused-function]
    return 4
