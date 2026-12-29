from importlib import import_module


def load(package, name):
    # Can be any module, so it keeps none.
    import_module(f"{package}.{name}")
    import_module("%s.%s" % (package, name))
    import_module("{}.{}".format(package, name))


load("json", "decoder")
