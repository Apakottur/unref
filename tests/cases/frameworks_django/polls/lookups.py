from django.db import models
from django.db.models import Expression
from django.db.models.lookups import IContains


# `register_lookup` registers a lookup or transform by its `lookup_name`, and Django calls its `as_sql`
# and its `as_<vendor>` methods to compile it.
@models.Field.register_lookup
class NotEqual(models.Lookup):
    lookup_name = "ne"
    unused_attribute = 1  # expect: 5 [unused-attribute]

    def as_sql(self, compiler, connection):
        return "", []

    def as_postgresql(self, compiler, connection):
        return "", []

    def unused_method(self):  # expect: 9 [unused-method]
        return None


@models.CharField.register_lookup
class Upper(models.Transform):
    lookup_name = "upper"


class Contains(IContains):
    lookup_name = "has"

    def as_mysql(self, compiler, connection):
        return "", []


models.TextField.register_lookup(Contains)


class Concat(Expression):  # expect: 7 [unused-class]
    def as_sql(self, compiler, connection):
        return "", []


# Not a lookup or an expression.
class Plain:
    lookup_name = "plain"  # expect: 5 [unused-attribute]

    def as_sql(self):  # expect: 9 [unused-method]
        return None

    def as_sqlite(self):  # expect: 9 [unused-method]
        return None


__all__ = ["Plain"]
