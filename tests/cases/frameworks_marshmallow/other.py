from marshmallow import Schema, fields


def Method(name):
    return name


def validates(name):
    return lambda function: function


# Not a schema.
class Plain:
    name = fields.Str()  # expect: 5 [unused-attribute]

    class Meta:  # expect: 11 [unused-class]
        ordered = True  # expect: 9 [unused-attribute] transitive

    def get_full_name(self, obj):  # expect: 9 [unused-method]
        return obj


# Not Marshmallow's.
class AccountSchema(Schema):
    full_name = Method("get_balance")  # expect: 5 [unused-attribute]

    def get_balance(self, obj):  # expect: 9 [unused-method]
        return obj

    @validates("full_name")
    def check(self, value):  # expect: 9 [unused-method]
        pass


# Not named by the `Method` field of a schema that it is not related to.
class OtherSchema(Schema):
    def get_full_name(self, obj):  # expect: 9 [unused-method]
        return obj


Plain, AccountSchema, OtherSchema
