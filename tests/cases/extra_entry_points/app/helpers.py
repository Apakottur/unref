def greet():
    return "hello"


def run_pipeline():
    return "pipeline"


def check():
    return True


def keep():
    return "kept"


def only_orphan():  # expect: 5 [unused-function] transitive
    return "only a module that does not run calls this"
