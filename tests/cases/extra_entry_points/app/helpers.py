def greet():
    print("hello")


def run_pipeline():
    print("pipeline")


def only_orphans():  # expect: 5 [unused-function] transitive
    print("only modules that do not run call this")
