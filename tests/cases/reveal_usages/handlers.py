import abc


class Base(abc.ABC):
    @abc.abstractmethod
    def handle(self): ...


class Handler(Base):
    # Used through `obj.handle()`, an attribute matched by its name only, and as the implementation of
    # a used abstract method.
    def handle(self):  # unref: reveal  # expect: 9 [revealed-usage]
        return self.visit_call()

    # Used by a name built when the code runs, and through `self`.
    def visit_call(self):  # unref: reveal  # expect: 9 [revealed-usage]
        return 1

    def dispatch(self, kind):
        return getattr(self, f"visit_{kind}")()

    # A dunder is a root.
    def __repr__(self):  # unref: reveal  # expect: 9 [revealed-usage]
        return "Handler()"


def dispatch_all(handler):
    handler.dispatch("call")
    return helper(handler)


# The chain of each read leads back to the code of a module.
def helper(obj):  # unref: reveal  # expect: 5 [revealed-usage]
    return obj.handle()
