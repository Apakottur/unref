from importlib import import_module

import app.dotted.imported
import app.dotted.tasks
from app import helpers


def main():
    import_module("app.dynamic")
    app.dotted.tasks.send()
    return helpers.greet()


def load_plugins():  # expect: 5 [unused-function]
    # An import in a function runs only if the function is used.
    from app import plugins

    return plugins.register()


def load_deferred():  # expect: 5 [unused-function]
    import app.dotted.deferred

    return app.dotted.deferred.register()
