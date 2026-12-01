from enum import Enum

# An enum in `__all__` is read as a whole, so each of its members is used.
__all__ = ["Color"]


class Color(Enum):
    RED = 1
    GREEN = 2
