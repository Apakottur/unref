# A name built from literal parts and a value, such as `getattr(self, f"visit_{kind}")`, reads each
# member whose name matches the literal parts, through the receiver as for a literal name.
import operator


KINDS = {"int": "int"}


class Visitor:
    def visit(self, node):
        return getattr(self, f"visit_{type(node).__name__}")(node)

    def depart(self, node):
        return getattr(self, "depart_%s" % type(node).__name__)(node)

    def enter(self, node):
        return getattr(self, "enter_" + type(node).__name__)(node)

    def leave(self, node):
        return hasattr(self, "leave_{}".format(type(node).__name__))

    def schema(self, key):
        return getattr(self, f"{key}_schema")()

    def visit_int(self, node):
        return node

    def depart_int(self, node):
        return node

    def enter_int(self, node):
        return node

    def leave_int(self, node):
        return node

    def int_schema(self):
        return 1

    def other(self):  # expect: 9 [unused-method]
        return 2

    def by_runtime_name(self):  # expect: 9 [unused-method]
        return 3

    def run(self, name):
        return getattr(self, name)

    def by_variable(self, key):
        method = f"{key}_by_variable"
        return getattr(self, method)()

    def by_reassigned(self, key):
        method = f"{key}_by_reassigned"
        method = key
        return getattr(self, method)()

    def by_constant(self, key):
        return getattr(self, f"constant_{KINDS[key]}")()

    def int_by_variable(self):
        return 14

    def int_by_reassigned(self):  # expect: 9 [unused-method]
        return 15

    def constant_int(self):
        return 16


class Unrelated:
    # Read through `self` of `Visitor`, which this class is not related to.
    def visit_str(self, node):  # expect: 9 [unused-method]
        return node


class Make:
    def build_html(self):
        return 4

    def build_text(self):
        return 5

    def clean(self):  # expect: 9 [unused-method]
        return 6


class Handlers:
    def on_start(self):
        return 7

    def on_stop(self):
        return 8

    def stop(self):  # expect: 9 [unused-method]
        return 9


class Hooks:
    def before_run(self):
        return 12

    def after_run(self):  # expect: 9 [unused-method]
        return 13


class Calls:
    def call_one(self):
        return 10

    def one(self):  # expect: 9 [unused-method]
        return 11


def build(name):
    make = Make()
    return getattr(make, f"build_{name}")()


def handle(value, event):
    return getattr(value, f"on_{event}")()


def _int(value):
    return int(value)


def unread(value):  # expect: 5 [unused-function]
    return value


def convert(kind, value):
    return globals()[f"_{kind}"](value)


class Options:
    html_theme = None
    # An attribute name built with fewer than three literal characters is not known.
    latex_theme = None  # expect: 5 [unused-attribute]


    asave = None  # expect: 5 [unused-attribute]


def option(options, builder, name):
    return getattr(options, f"{builder}_{name}"), getattr(options, f"a{name}"), options.html_theme


(
    Visitor().visit(1),
    Visitor().depart(1),
    Visitor().enter(1),
    Visitor().leave(1),
    Visitor().schema("int"),
    Visitor().run("by_runtime_name"),
    Visitor().by_variable("int"),
    Visitor().by_reassigned("int"),
    Visitor().by_constant("int"),
    Unrelated(),
    build("html"),
    handle(Handlers(), "start"),
    getattr(Hooks, f"before_{'run'}"),
    operator.methodcaller(f"call_{'one'}")(Calls()),
    convert("int", "1"),
    option(Options(), "latex", "theme"),
)
