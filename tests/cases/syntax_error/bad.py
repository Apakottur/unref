# The file does not parse, so its ignore comment is not reported as unused.
def function():  # unref: ignore[unused-function]
    pass


# The finding is where the parser stops.
print "Python 2"  # expect: 7 [invalid-syntax]
