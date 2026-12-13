from importlib import import_module

from app import helpers


def main():
    import_module("app.dynamic")
    return helpers.greet()


def load_plugins():  # expect: 5 [unused-function]
    # An import in a function runs only if the function is used.
    from app import plugins

    return plugins.register()
