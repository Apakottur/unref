import enum

import not_installed
from helpers import Base

try:
    import tomllib
except ImportError:
    import also_not_installed as tomllib


# A module of the standard library.
class Color(enum.Enum):
    RED = 1


# A module of the project.
class Child(Base):
    pass


# One of the two modules that the name is imported from is found.
class Error(tomllib.TOMLDecodeError):
    pass


# No base class is imported from the package.
not_installed.run(Color.RED, Child, Error)
