from importlib import import_module

for name in ["loaded"]:
    import_module("{package}.{name}".format(package=__name__, name=name))
