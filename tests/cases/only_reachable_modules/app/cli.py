from app import helpers


def main():
    helpers.greet()


def load_plugins():  # expect: 5 [unused-function]
    from app import plugins

    plugins.register()
