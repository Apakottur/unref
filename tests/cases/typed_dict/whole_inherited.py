import json
from typing import TypedDict


# A TypedDict passed to a method of an instance of a class of the project that the class inherits from
# a base class outside the project is read whole.
class Encoded(TypedDict):
    encoded: str


# A method that the class or a base class of the project defines reads no key, nor does one of a class
# with no base class outside the project.
class Overridden(TypedDict):
    overridden: str  # expect: 5 [unused-attribute]


class Inherited(TypedDict):
    inherited: str  # expect: 5 [unused-attribute]


class Local(TypedDict):
    local: str  # expect: 5 [unused-attribute]


class Encoder(json.JSONEncoder):
    pass


class Overriding(json.JSONEncoder):
    def encode(self, o: object) -> str:
        return str(o)


class Child(Overriding):
    pass


class Plain:
    def send(self, value: object) -> None:
        value


def send(encoded: Encoded, overridden: Overridden, inherited: Inherited, local: Local) -> None:
    Encoder().encode(encoded)
    Overriding().encode(overridden)
    Child().encode(inherited)
    Plain().send(local)


send(Encoded(encoded="x"), Overridden(overridden="x"), Inherited(inherited="x"), Local(local="x"))
