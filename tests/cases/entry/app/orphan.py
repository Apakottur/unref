from app.helpers import only_orphans  # expect: 1 [unused-module]


def helper():  # expect: 5 [unused-function] transitive
    only_orphans()


helper()


def again():  # expect: 5 [unused-function] transitive
    # A module that imports itself is not reached by that.
    from app import orphan

    orphan.helper()
