# `object.__getattribute__(value, "name")` reads `value.name`, as `getattr` does.
class Wrapper:
    def __init__(self, value):
        self._value = value
        self._other = value  # expect: 14 [unused-attribute]

    def _literal(self):
        return 1

    def _set(self):  # expect: 9 [unused-method]
        return 2

    def __getattribute__(self, key):
        if key == "value":
            return object.__getattribute__(self, "_value")
        object.__setattr__(self, "_set", None)
        return object.__getattribute__(self, "_literal")()


print(Wrapper(1).value)
