_module = None


def set_module(module):
    global _module
    _module = module


def run():
    return _module.on_start(), _module.on_import()
