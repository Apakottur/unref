import json
from typing import TypedDict


class Packet(TypedDict):
    secret: int


packet = Packet(secret=1)
for key in packet:
    key


class Bundle(TypedDict):
    payload: int


bundle: Bundle = Bundle(payload=1)
[key for key in bundle]


class Rebound(TypedDict):
    hidden: int  # expect: 5 [unused-attribute]


rebound = Rebound(hidden=1)
rebound = {"other": 1}
list(rebound)


# A variable of the module annotated with a TypedDict is read whole at the top level of the module, but
# not in a function.
class Annotated(TypedDict):
    annotated_field: str


class InFunction(TypedDict):
    in_function: str  # expect: 5 [unused-attribute]


annotated: Annotated = {"annotated_field": "x"}
json.dumps(annotated)
in_function: InFunction = {"in_function": "x"}


def dump() -> str:
    return json.dumps(in_function)


dump()
