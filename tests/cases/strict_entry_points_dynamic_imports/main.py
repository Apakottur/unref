import importlib as il
import runpy
import runpy as rp
from importlib import import_module as im
from runpy import run_module

import any_module
import name_concatenated
import name_format
import name_format_index
import name_format_keyword
import name_interpolated
import name_percent
import relative_concatenated
import relative_name
import relative_package
import relative_string
import forms.not_star
from forms.bound import *
from forms.star import *

__import__("forms.dotted")
__import__("forms", globals(), locals(), ["from_list", "missing"])
__import__("forms", fromlist=("from_tuple",))
il.import_module("forms.module_alias")
im("forms.function_alias")
runpy.run_module("forms.run")
rp.run_module("forms.run_alias")
run_module("forms.run_function", run_name="__main__")
run_module("forms.run_package")
runpy.run_path("forms/run_path.py")


def load(name):
    from importlib import import_module as local_im

    local_im("forms.local_alias")
    __import__(f"forms.pattern.{name}")


load("loaded")


class Queue:
    def run_module(self, name):
        return name


Queue().run_module("forms.not_a_loader")
