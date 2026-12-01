# An import that is never read does not use what it imports.
def function():  # expect: 5 [unused-function]
    return 1
