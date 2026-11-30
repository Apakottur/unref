from typing import TypedDict, Unpack

import typing_extensions


# Keyword arguments annotated with `Unpack` of a TypedDict are a value of it, read whole where they are
# passed on with `**`.
class Options(TypedDict, total=False):
    title: str
    retries: int


class Extended(TypedDict):
    extended: int


# Keyword arguments that are only read by a key read no other key.
class Keyed(TypedDict, total=False):
    keyed: int
    other: int  # expect: 5 [unused-attribute]


def make(**kwargs: object) -> dict[str, object]:
    return dict(kwargs)


def build(**kwargs: Unpack[Options]) -> dict[str, object]:
    return make(**kwargs)


def extend(**kwargs: typing_extensions.Unpack[Extended]) -> dict[str, object]:
    return make(**kwargs)


def keyed(**kwargs: Unpack[Keyed]) -> object:
    return kwargs.get("keyed")


build(title="x"), extend(extended=1), keyed(keyed=1)
