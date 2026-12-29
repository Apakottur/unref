"""Groups discovered through imports, aliases, and repeated definitions."""

import click
from nested_parent import parent as imported_parent


# The parent is in a later module; the chain needs repeated passes in either scan order.
@level_11.group()
def level_12():
    return None


@level_10.group()
def level_11():
    return None


@level_9.group()
def level_10():
    return None


@level_8.group()
def level_9():
    return None


@level_7.group()
def level_8():
    return None


@level_6.group()
def level_7():
    return None


@level_5.group()
def level_6():
    return None


@level_4.group()
def level_5():
    return None


@level_3.group()
def level_4():
    return None


@level_2.group()
def level_3():
    return None


@level_1.group()
def level_2():
    return None


@imported_parent.group()
def level_1():
    return None


@level_12.command()
def deepest_command():
    return None


alias = level_12


@alias.group()
def alias_child():
    return None


@alias_child.command()
def alias_command():
    return None


# A non-group definition must not hide another definition with the same name.
if __name__ == "__main__":
    @imported_parent.group()
    def repeated():
        return None
else:
    def repeated():
        return None


@repeated.group()
def repeated_child():
    return None


@repeated_child.command()
def repeated_command():
    return None


def register():
    @local_child.group()
    def local_grandchild():
        return None

    @local_root.group()
    def local_child():
        return None

    @click.group()
    def local_root():
        return None

    @local_grandchild.command()
    def local_command():
        return None

    return local_root


def unrelated():
    # The groups of register must not leak into another function's local scope.
    @local_child.command()
    def not_registered():  # expect: 9 [unused-function]
        return None


# Unseeded cycles cannot make groups.
@cycle_b.group()
def cycle_a():
    return None


@cycle_a.group()
def cycle_b():
    return None


@cycle_b.command()
def cycle_command():  # expect: 5 [unused-function]
    return None


register, unrelated
