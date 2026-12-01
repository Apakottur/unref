def used_helper():
    return 1


def from_helper():
    return 2


def dead_helper():  # expect: 5 [unused-function]
    return 3
