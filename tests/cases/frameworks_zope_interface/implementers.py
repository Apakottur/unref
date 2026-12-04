import zope.interface
from library import IAlarm, IClock
from zope.interface import classImplements, implementer, implementer_only, provider

from interfaces import IGreeter, IWallClock
from registry import implementer as register


# Code outside the project reads the members that an interface outside it names, on the objects of
# the classes that implement it.
@implementer(IClock)
class Clock:
    timezone = "UTC"

    def seconds(self):
        return 0.0

    def own_method(self):  # expect: 9 [unused-method]
        return self


# With the interfaces that the interface extends, several interfaces, and a dotted decorator.
@zope.interface.implementer(IGreeter, IAlarm)
class Alarm:
    def seconds(self):
        return 0.0

    def ring(self):
        return None

    # A member of an interface of the project is used only as the interface's own one is.
    def greet(self, who):  # expect: 9 [unused-method]
        return who

    def snooze(self):  # expect: 9 [unused-method]
        return None


# A subclass implements the interfaces of its base classes.
class LoudAlarm(Alarm):
    def ring(self):
        return None

    def blare(self):  # expect: 9 [unused-method]
        return None


# Through an interface of the project that extends one outside it.
@implementer_only(IWallClock)
class WallClock:
    def seconds(self):
        return 0.0

    def hands(self):  # expect: 9 [unused-method]
        return 0.0


# A class that provides an interface itself, rather than its instances.
@provider(IClock)
class ClockFactory:
    @staticmethod
    def seconds():
        return 0.0

    @staticmethod
    def make():  # expect: 9 [unused-method]
        return Clock()


class Declared:
    def seconds(self):
        return 0.0

    def other(self):  # expect: 9 [unused-method]
        return None


classImplements(Declared, IClock)


# A decorator of the same name that is not of zope.interface declares nothing.
@register(IClock)
class Registered:
    def seconds(self):  # expect: 9 [unused-method]
        return 0.0


Clock, LoudAlarm, WallClock, ClockFactory, Declared, Registered
