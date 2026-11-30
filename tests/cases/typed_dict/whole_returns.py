import json
from typing import Any, TypedDict

import helpers
from helpers import make, send


# A call of a function or method of the project whose return is annotated with a TypedDict, also as
# one side of a union, is read whole as a value of it is, also through a local variable it is assigned.
class Card(TypedDict):
    title: str
    url: str


class Spread(TypedDict):
    spread: str


class Dumped(TypedDict):
    dumped: str


class Optional(TypedDict):
    optional: str


class Own(TypedDict):
    own: str


class Classed(TypedDict):
    classed: str


class Named(TypedDict):
    named: str


# A call whose result is read only by key, or passed to a function of the project, reads no other key,
# nor does a method called on an object other than the class.
class Keyed(TypedDict):
    keyed: str
    other: str  # expect: 5 [unused-attribute]


class Helped(TypedDict):
    helped: str  # expect: 5 [unused-attribute]


class Unknown(TypedDict):
    unknown: str  # expect: 5 [unused-attribute]


# Nor does a container of the TypedDict that a function returns.
class Listed(TypedDict):
    listed: str  # expect: 5 [unused-attribute]


def render(**kwargs: Any) -> dict[str, Any]:
    return kwargs


def card() -> Card:
    return {"title": "t", "url": "u"}


def spread() -> Spread:
    return {"spread": "s"}


def dumped() -> "Dumped":
    return {"dumped": "d"}


def optional() -> Optional | None:
    return {"optional": "o"}


def keyed() -> Keyed:
    return {"keyed": "k", "other": "o"}


def helped() -> Helped:
    return {"helped": "h"}


def listed() -> list[Listed]:
    return [{"listed": "l"}]


class Builder:
    def own(self) -> Own:
        return {"own": "o"}

    @classmethod
    def classed(cls) -> Classed:
        return {"classed": "c"}

    @staticmethod
    def named() -> Named:
        return {"named": "n"}

    @staticmethod
    def unknown() -> Unknown:
        return {"unknown": "u"}

    def build(self) -> None:
        render(**self.own())
        data = self.classed()
        render(**data)
        render(**Builder.named())


def build(builder: Any) -> None:
    render(**card())
    data = spread()
    render(**data)
    json.dumps(dumped())
    render(**optional())
    render(value=keyed()["keyed"])
    send(helped())
    for item in listed():
        render(**item)
    Builder().build()
    render(**builder.unknown())
    render(**make())
    render(**helpers.make())


build(Builder())
