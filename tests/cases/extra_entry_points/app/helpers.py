def greet():
    return "hello"


def run_pipeline():
    return "pipeline"


def only_orphans():  # expect: 5 [unused-function] transitive
    return "only modules that do not run call this"
