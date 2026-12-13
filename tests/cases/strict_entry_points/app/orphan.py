from app.helpers import only_orphan  # expect: 1 [unused-module]


def helper():  # expect: 5 [unused-function] transitive
    return only_orphan()


# Checking `__name__` does not make a module an entry point.
if __name__ == "__main__":
    helper()
