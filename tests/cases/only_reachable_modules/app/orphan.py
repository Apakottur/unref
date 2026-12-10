# Nothing imports this module, so its code does not run, and neither does what only it uses.
from app.helpers import run_pipeline


def helper():  # expect: 5 [unused-function]
    run_pipeline()


helper()
