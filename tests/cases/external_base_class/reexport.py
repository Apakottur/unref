# A star import binds the public names of `logging`.
from logging import *


# A base class that the module star imports.
class StarHandler(Handler):
    pass


# Also for a class in a function.
def make_handler():
    class LocalHandler(StreamHandler):
        def emit(self, record):
            return record

        def own_method(self):  # expect: 13 [unused-method]
            return self

    return LocalHandler
