from importlib import import_module

for name in ["loaded"]:
    import_module("." + name, __name__)
