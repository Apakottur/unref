from importlib import import_module

for name in ["loaded"]:
    import_module("{1}.{0}".format(name, __name__))
