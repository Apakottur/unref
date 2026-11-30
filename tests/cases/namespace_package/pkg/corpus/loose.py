# Only a package below a directory without an `__init__.py` is also imported by its own name.
def loose():  # expect: 5 [unused-function]
    return 1
