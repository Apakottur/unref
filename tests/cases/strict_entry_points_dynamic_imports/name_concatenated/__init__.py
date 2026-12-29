from importlib import import_module

for name in ["loaded"]:
    import_module(__name__ + "." + name)
