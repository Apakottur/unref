from importlib import import_module

for name in ["loaded"]:
    import_module(f".{name}", package="relative_string")
