from importlib import import_module

for name in ["loaded"]:
    import_module("{}.{}".format(__name__, name))
