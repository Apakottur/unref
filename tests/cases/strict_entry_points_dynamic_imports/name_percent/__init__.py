from importlib import import_module

for name in ["loaded"]:
    import_module("%s.%s" % (__name__, name))
