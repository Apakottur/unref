import json
from typing import Annotated, NotRequired, Required, TypedDict


# A TypedDict passed whole to a function from outside the project, such as one that serializes it,
# reads whole the TypedDicts that its fields are annotated with, also in a container, wrapped in
# `NotRequired` or `Annotated`, or nested deeper.
class Deepest(TypedDict):
    deepest: int


class Inner(TypedDict):
    kind: str
    deeper: list[Deepest]


class Optional(TypedDict):
    optional: int


class Described(TypedDict):
    described: int


class Outer(TypedDict):
    inner: Inner
    optional: NotRequired[Optional | None]
    described: Annotated[Described, "description"]


# A key of a TypedDict that is read whole reads whole the TypedDict that its field is annotated with.
class Identity(TypedDict):
    start: int
    minvalue: int


class Column(TypedDict):
    identity: NotRequired[Identity]
    name: Required[str]


# A TypedDict of a field is not read whole where the outer one is spread or looped over, or where a key
# that holds another field is read whole.
class Copied(TypedDict):
    copied: int  # expect: 5 [unused-attribute]


class Looped(TypedDict):
    looped: int  # expect: 5 [unused-attribute]


class Other(TypedDict):
    other: int  # expect: 5 [unused-attribute]


class Holder(TypedDict):
    copied: Copied
    looped: Looped
    other: Other
    name: str


def make(**kwargs: object) -> dict[str, object]:
    return kwargs


def send(payload: Outer) -> str:
    return json.dumps(payload)


def reflect(col: Column) -> None:
    if "identity" in col:
        print(make(**col["identity"]))


def keep(holder: Holder) -> None:
    {**holder}
    for key in holder:
        key
    make(**holder["name"])


send(Outer(inner=Inner(kind="x", deeper=[]), described=Described(described=1)))
reflect({"identity": {"start": 1, "minvalue": 0}, "name": "x"})
keep(Holder(copied=Copied(copied=1), looped=Looped(looped=1), other=Other(other=1), name="x"))
