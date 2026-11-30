# `operator.attrgetter("name")` and `operator.methodcaller("name")` read the attribute `name` of any
# object, matched by name. `attrgetter("a.b")` reads `a`, then `b`.
import operator
from operator import attrgetter, methodcaller


class Path:
    is_entity = True
    by_import = True
    first = None
    second = None
    by_other = True
    by_name = True  # expect: 5 [unused-attribute]

    def describe(self):
        return "path"

    def by_import_call(self):
        return 1

    def unused(self):  # expect: 9 [unused-method]
        return 2


def read(name):
    return attrgetter(name), methodcaller(name)


(
    operator.attrgetter("is_entity"),
    attrgetter("by_import", "by_other"),
    attrgetter("first.second"),
    operator.methodcaller("describe"),
    methodcaller("by_import_call", 1),
    read("by_name"),
    Path(),
)
