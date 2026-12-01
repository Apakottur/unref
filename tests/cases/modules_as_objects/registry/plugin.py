# A module that passes itself on, as `sys.modules[__name__]`, gives out its names and the ones it
# imports.
import sys

from registry.hooks import run, set_module
from registry.imported import on_import, unused_import


def on_start():
    return 1


def unused_start():  # expect: 5 [unused-function]
    return 2


set_module(sys.modules[__name__])
run()
