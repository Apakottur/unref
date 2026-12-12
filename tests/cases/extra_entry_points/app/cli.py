from importlib import import_module

from app import helpers


def main():
    helpers.greet()
    import_module("app.dynamic")
    for name in ["first"]:
        import_module(f"app.handlers.{name}")


def load_plugins():  # expect: 5 [unused-function]
    # An import in a function runs only if the function is used.
    from app import plugins

    plugins.register()
