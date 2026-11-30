def button():
    return 1


def describe():  # expect: 5 [unused-function]
    return 2


def flush():  # expect: 5 [unused-function]
    return 3
