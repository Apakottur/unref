# A reveal comment reports whether the definitions of its line are used. It is a finding, so that it is
# not left in the code by mistake.
def used():  # unref: reveal  # expect: 5 [revealed-usage]
    return helper()


def helper():
    return 1


def unused():  # unref: reveal  # expect: 5 [unused-function], 5 [revealed-usage]
    return only_from_unused()


def only_from_unused():  # unref: reveal  # expect: 5 [unused-function] transitive, 5 [revealed-usage]
    return 2


# A reveal comment on a line without a definition, and one with more after `reveal`.
used()  # unref: reveal  # expect: 9 [revealed-usage]
value = used()  # unref: reveal[x]  # expect: 32 [revealed-usage]
assert value
