# A module that the script imports runs with the same import path.
from formatting import prefix


def warn(message):
    return prefix(message)
