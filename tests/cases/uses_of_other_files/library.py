from typing import TypedDict

from tools import first as chosen


def one():
    return 1


def two():  # expect: 5 [unused-function]
    return 2


target = one


class Base:
    def run(self):
        return self.step()

    def step(self):
        return 1


class Mixin:  # expect: 7 [unused-class]
    def step(self):  # expect: 9 [unused-method] transitive
        return 2


class Child(Base):
    size = 1


class Options(TypedDict):
    name: str


class Session:
    def fetch(self):  # expect: 9 [unused-method]
        return 1
