# The target of a `for` loop is not collected: an unused loop variable is not reported as an unused
# variable.
for item in range(3):
    pass

for index, value in enumerate([4]):
    pass


class Holder:
    for member in range(3):
        pass


Holder
