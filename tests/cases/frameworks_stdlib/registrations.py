import atexit
import contextlib
import functools
from contextlib import AsyncExitStack, ExitStack
from functools import singledispatch


# Calls of a `singledispatch` function reach the functions that its `register` registers.
@singledispatch
def convert(value):
    raise TypeError(value)


@convert.register(int)
def convert_int(value):
    return str(value)


@convert.register
def convert_float(value: float):
    return str(value)


@functools.singledispatch
def describe(value):
    return repr(value)


@describe.register(list)
@describe.register(tuple)
def describe_sequence(value):
    return ", ".join(value)


def local_dispatch():
    @singledispatch
    def render(value):
        return value

    @render.register(int)
    def render_int(value):
        return value

    return render


# Not a `singledispatch` function: what its `register` decorates is reported.
def plain(value):
    return value


plain.register = plain


@plain.register(int)
def plain_int(value):  # expect: 5 [unused-function]
    return value


class Formatter:
    @functools.singledispatchmethod
    def format(self, value):
        return value

    @format.register
    def format_int(self, value: int):
        return value


# `atexit` calls the functions that it registers when the interpreter exits.
@atexit.register
def on_exit():
    return None


# An exit stack calls its callbacks when it closes.
with contextlib.ExitStack() as stack:

    @stack.callback
    def cleanup():
        return None

    @stack.push
    def on_error(kind, error, traceback):
        return None


def close():
    stack = ExitStack()

    @stack.callback
    def release():
        return None

    with ExitStack() as other:

        @other.callback
        def release_other():
            return None

    return stack, other


async def close_async():
    async with AsyncExitStack() as stack:

        @stack.push_async_callback
        async def release():
            return None


# Not an exit stack: what its methods decorate is reported.
with open(__file__) as handle:

    @handle.callback
    def not_a_stack():  # expect: 9 [unused-function]
        return None


# A list keeps the functions that its `append` decorates.
handlers = []
hooks = list()


@handlers.append
def handler():
    return None


@hooks.append
def hook():
    return None


def local_handlers():
    found = []

    @found.append
    def found_handler():
        return None

    return found


# Not known to be a list: what its `append` decorates is reported.
other_handlers = local_handlers()


@other_handlers.append
def other_handler():  # expect: 5 [unused-function]
    return None


convert, describe, local_dispatch, Formatter, handlers, hooks, close, close_async, other_handlers
