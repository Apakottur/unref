# An assignment to a property of an object calls its setter, and a `del` of it calls its deleter. The
# assignment is not an attribute of its own. An assignment to a plain attribute is not a use of it, and
# one to an attribute of the class replaces the property.
def record(value):
    return value


class Writer:
    def __init__(self, dim):
        self.outdim = dim
        self.plain = dim  # expect: 14 [unused-attribute]

    @property
    def outdim(self):
        return 2

    @outdim.setter
    def outdim(self, new_dim):
        record(new_dim)

    @property
    def size(self):
        return 1

    @size.setter
    def size(self, value):
        record(value)

    @size.deleter
    def size(self):
        record(None)

    @property
    def limit(self):
        return 1

    @limit.setter
    def limit(self, value):  # expect: 9 [unused-method]
        record(value)

    @property
    def width(self):
        return 1

    @width.setter
    def width(self, value):
        record(value)


class Holder:
    def __init__(self):
        self.limit = 1  # expect: 14 [unused-attribute]


def configure(target):
    target.width = 4


writer = Writer(3)
del writer.size
Holder()
Writer.limit = None
configure(writer)
