from typing import TypedDict


def send(value: object) -> None:
    value


# Read as a whole under the name that it is imported as.
class Aliased(TypedDict):
    aliased: int


# Read as a whole where a call of a function that returns it is.
class Made(TypedDict):
    made: int


def make() -> Made:
    return {"made": 1}
