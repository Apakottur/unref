from library import IClock
from zope.interface import Interface, invariant


# The members of an interface of the project are used as those of a base class of the project are: by
# what reads them.
class IGreeter(Interface):
    def greet(who):  # expect: 9 [unused-method]
        """Greet someone."""

    # zope.interface calls the invariants of an interface when it validates an object.
    @invariant
    def has_name(greeter):
        return greeter.name

    def unchecked(greeter):  # expect: 9 [unused-method]
        return greeter


# An interface of the project that extends one outside it.
class IWallClock(IClock):
    def hands():  # expect: 9 [unused-method]
        """Return the angles of the hands."""


IGreeter, IWallClock
