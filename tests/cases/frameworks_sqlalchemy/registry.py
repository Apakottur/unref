from sqlalchemy.ext.compiler import compiles
from sqlalchemy.orm import Mapped, mapped_column, registry
from sqlalchemy.sql.expression import FunctionElement

mapper_registry = registry()


# A class that a registry maps is a model.
@mapper_registry.mapped
class Account:
    id: Mapped[int] = mapped_column(primary_key=True)
    plain = 1  # expect: 5 [unused-attribute]


@mapper_registry.mapped_as_dataclass
class Invoice:
    id: Mapped[int] = mapped_column(primary_key=True)


class Other:
    def mapped(self, cls):
        return cls


other = Other()


# Not a model: the decorator of an object that is not a registry.
@other.mapped
class NotModel:
    id: Mapped[int] = mapped_column(primary_key=True)  # expect: 5 [unused-attribute]


class utcnow(FunctionElement):
    pass


# SQLAlchemy calls the compilers that `compiles` registers.
@compiles(utcnow)
def compile_utcnow(element, compiler, **kw):
    return "CURRENT_TIMESTAMP"


@compiles(utcnow, "postgresql")
def compile_utcnow_postgresql(element, compiler, **kw):
    return "now()"


def compiles_local(*args):
    return lambda function: function


# Not SQLAlchemy's.
@compiles_local(utcnow)
def compile_other(element, compiler, **kw):  # expect: 5 [unused-function]
    return ""


Account, Invoice, NotModel, utcnow
