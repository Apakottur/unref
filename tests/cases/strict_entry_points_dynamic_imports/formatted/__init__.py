from importlib import import_module

# The modules of `forms` with these names are not in this package.
for name in ["loaded"]:
    import_module("%s.percent_%s" % (__name__, name))
    import_module("{}.format_{}".format(__name__, name))
    import_module("{1}.index_{0}".format(name, __name__))
    import_module("{package}.keyword_{name}".format(package=__name__, name=name))


def load(package, name):
    # Can be any module, so it keeps none.
    import_module(f"{package}.{name}")
    import_module("%s.%s" % (package, name))
    import_module("{}.{}".format(package, name))


load("json", "decoder")
