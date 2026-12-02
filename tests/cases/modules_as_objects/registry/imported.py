def on_import():
    return 1


def unused_import():  # expect: 5 [unused-function]
    return 2
