from typing import ClassVar

import marshmallow as ma
from marshmallow import EXCLUDE, Schema, fields, post_dump, pre_load, validates, validates_schema
from marshmallow.decorators import post_load

from custom_fields import Upper, padded, plain


# The fields, hooks and `Meta` of a mixin are those of the schemas that inherit from it.
class TimestampMixin:
    created = fields.DateTime()
    note = "not a field"  # expect: 5 [unused-attribute]

    class Meta:
        ordered = True

    @pre_load
    def strip(self, data, **kwargs):
        return data

    def get_age(self, obj):
        return 0


# The metaclass of a schema reads its fields, and the schema its `Meta` and the members that configure
# it.
class UserSchema(TimestampMixin, Schema):
    id = fields.Int(dump_only=True)
    name = ma.fields.Str(required=True)
    nickname = Upper()
    code = padded(8)
    friends = fields.List(fields.Nested(lambda: UserSchema()))
    # A `Method` field calls the methods that it names, of the schema or of a class it inherits from.
    full_name = fields.Method("get_full_name", deserialize="load_full_name")
    initials = fields.Method(serialize="get_initials")
    age = fields.Method("get_age")
    # Also in an attribute with the name of an option of Django's admin.
    actions = fields.Method("get_actions")
    error_messages = {"unknown": "Unknown field."}

    # Not fields.
    width = plain(8)  # expect: 5 [unused-attribute]
    limit: ClassVar[int] = 10  # expect: 5 [unused-attribute]
    label = "user"  # expect: 5 [unused-attribute]

    class Meta:
        unknown = EXCLUDE
        load_only = ("name",)

    def get_full_name(self, obj):
        return obj

    def load_full_name(self, value):
        return value

    def get_actions(self, obj):
        return obj

    @staticmethod
    def get_initials(obj):
        return obj

    # Marshmallow calls the methods that its decorators register.
    @validates("name")
    def check_name(self, value, **kwargs):
        pass

    @validates_schema
    def check(self, data, **kwargs):
        pass

    @post_load
    def make(self, data, **kwargs):
        return data

    @post_dump(pass_many=True)
    def wrap(self, data, many, **kwargs):
        return data

    def handle_error(self, error, data, **kwargs):
        raise error

    # Other methods are still reported.
    def helper(self):  # expect: 9 [unused-method]
        return self


# A `Method` field of a schema calls the method of a schema that inherits from it.
class BaseReportSchema(Schema):
    total = fields.Method("get_total")


class ReportSchema(BaseReportSchema):
    def get_total(self, obj):
        return 0


UserSchema, ReportSchema
