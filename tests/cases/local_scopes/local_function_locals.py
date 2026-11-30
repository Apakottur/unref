# A function that calls `locals()` reads every function and class that it defines.
def decorators():
    def insert(fn):
        return fn

    class Marker:
        pass

    return locals().copy()


# `locals()` in a nested function reads only what that function defines.
def outer():
    def unused():  # expect: 9 [unused-function]
        return 1

    def inner():
        def kept():
            return 2

        return locals()

    return inner()


# A `locals` that is not the builtin reads nothing.
def shadowed(locals):
    def helper():  # expect: 9 [unused-function]
        return 3

    return locals()


# Neither does `locals` with an argument.
def with_argument():
    def other():  # expect: 9 [unused-function]
        return 4

    return locals(1)


for name, decorator in decorators().items():
    print(name, decorator)
outer(), shadowed(dict), with_argument()
