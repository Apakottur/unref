# A string literal looked up in the `__dict__` of a value reads it as an attribute of the value.
# `cls.__dict__["name"]` reads `name` from the class, as `cls.name` does.
class Base:
    by_get = None
    by_subscript = None
    by_class_get = None
    unread = None  # expect: 5 [unused-attribute]
    by_name = None  # expect: 5 [unused-attribute]

    def check(self, name):
        return (
            self.__class__.__dict__.get("by_get"),
            self.__dict__.get(name),
            self.__dict__.keys(),
        )

    @classmethod
    def check_class(cls):
        return cls.__dict__["by_subscript"]


class Other:
    by_subscript = None  # expect: 5 [unused-attribute]


(
    Base().check("by_name"),
    Base.check_class(),
    Base.__dict__.get("by_class_get"),
    Other(),
)
