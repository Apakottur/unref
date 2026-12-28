def café():  # expect: 5 [unused-function]
    pass


def function():  # unref: ignore[unused-class, unknown]  # expect: 5 [unused-function], 34 [unused-ignore-comment], 48 [ignore-comment-unknown-rule]
    pass


variable = 1  # unref: ignore[unused-function]  # expect: 1 [unused-variable], 15 [unused-ignore-comment]
