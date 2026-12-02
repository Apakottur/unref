# A builtin is not looked for in a star import of a compiled module, which may give out any name.
from pkg.pkg import *


class Base(object):
    pass


class Child(Base):
    codec = None  # expect: 5 [unused-attribute]


class Other:
    codec = None

    def read(self):
        return self.codec


Child, Other().read
