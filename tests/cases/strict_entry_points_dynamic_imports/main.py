import importlib as il
import runpy
from importlib import import_module as im

import formatted
import name
import relative
import relative_string
import forms.not_star
from forms.bound import *
from forms.star import *

__import__("forms.dotted")
__import__("forms", globals(), locals(), ["from_list", "missing"])
il.import_module("forms.module_alias")
im("forms.function_alias")
runpy.run_module("forms.run")


def load(name):
    from importlib import import_module as local_im

    local_im("forms.local_alias")
    __import__(f"forms.pattern.{name}")


load("loaded")


class Queue:
    def run_module(self, name):
        return name


Queue().run_module("forms.not_a_loader")
