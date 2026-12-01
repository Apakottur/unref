# A star import reads every public name of a module without `__all__`.
def area(side):  # unref: reveal  # expect: 5 [revealed-usage]
    return often(side) + often(side) + often(side)


# At most 5 usages are shown.
def often(value):  # unref: reveal  # expect: 5 [revealed-usage]
    return value


often(1)
often(2)
often(3)
