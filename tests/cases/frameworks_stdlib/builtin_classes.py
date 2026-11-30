import io
import pickle


# A builtin class has no Python source to read its methods from.
class Reader(io.RawIOBase):
    def readable(self):
        return True

    def readinto(self, buffer):
        return 0

    def own_method(self):  # expect: 9 [unused-method]
        return self


class Mapping(dict):
    def keys(self):
        return []

    def setdefault(self, key, default=None):
        return default

    def own_method(self):  # expect: 9 [unused-method]
        return self


class Items(list):
    def append(self, item):
        return item


class Text(io.TextIOBase):
    def readable(self):
        return True

    def own_method(self):  # expect: 9 [unused-method]
        return self


class Number(int):
    def conjugate(self):
        return self

    def own_method(self):  # expect: 9 [unused-method]
        return self


class Name(str):
    def upper(self):
        return self

    def not_a_str_method(self):  # expect: 9 [unused-method]
        return self


class Pair(tuple):
    def count(self, value):
        return 0


class Restricted(pickle.Unpickler):
    def find_class(self, module, name):
        return super().find_class(module, name)

    def own_method(self):  # expect: 9 [unused-method]
        return self


class Saver(pickle.Pickler):
    def persistent_id(self, obj):
        return None


Reader, Mapping, Items, Text, Number, Name, Pair, Restricted, Saver
