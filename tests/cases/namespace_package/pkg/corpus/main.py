# A package below a directory without an `__init__.py` is imported by its own name when that
# directory is on the import path.
from inner.base import helper
from loose import loose

helper(), loose
