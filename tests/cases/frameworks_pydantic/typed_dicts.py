from typing import Annotated, TypedDict, Union

import pydantic
from pydantic import BaseModel, TypeAdapter
from pydantic.dataclasses import dataclass


# Pydantic validates and serializes whole the TypedDicts that the fields of a model are annotated
# with, also in a container, a union or `Annotated`, and those nested in them.
class Info(TypedDict):
    summary: str
    contact: "Contact"


class Contact(TypedDict):
    email: str


class Example(TypedDict, total=False):
    value: str


class Tag(TypedDict):
    label: str


class Extra(TypedDict):
    note: str


class Model(BaseModel):
    info: Info
    examples: dict[str, Example] | None = None
    tags: list[Tag]
    extra: Annotated[Extra, "meta"]


# And those that the fields of a Pydantic dataclass are annotated with.
class Size(TypedDict):
    width: int


@dataclass
class Box:
    size: Size


# And those given to `TypeAdapter`, also in a union, through an alias of a union, and with their
# base classes.
class Point(TypedDict):
    x: int


class _Base(TypedDict, total=False):
    color: str


class Area(_Base):
    start: int


class Line(_Base):
    width: int


class Circle(TypedDict):
    radius: int


Shape = Area | Line

point_adapter = TypeAdapter(Point)
shape_adapter = pydantic.TypeAdapter(Shape)
union_adapter = TypeAdapter(Union[Circle, Point])


# Not read whole: a TypedDict that a class other than a model annotates a field with, or that is
# given to another function.
class Unread(TypedDict):
    hidden: str  # expect: 5 [unused-attribute]


class Other(TypedDict):
    secret: str  # expect: 5 [unused-attribute]


class NotModel:
    unread: Unread  # expect: 5 [unused-attribute]


def adapt(value):
    return value


adapted = adapt(Other)  # expect: 1 [unused-variable]

Model, Box, point_adapter, shape_adapter, union_adapter, NotModel
