from sqlalchemy import Column, Integer

from models import User


class Tables:
    Model = object

    def Column(self, *args):
        return None

    def validates(self, *names):
        return lambda function: function


tables = Tables()


# Not a model: the `Model` of an object that is not an extension.
class NotModel(tables.Model):
    id = Column(Integer)  # expect: 5 [unused-attribute]
    query_class = None  # expect: 5 [unused-attribute]


# Not a model.
class Plain:
    query_class = None  # expect: 5 [unused-attribute]


# Not mapped: names of an object that is not an extension.
class Account(User):
    balance = tables.Column(Integer)  # expect: 5 [unused-attribute]

    @tables.validates("balance")
    def check_balance(self, key, value):  # expect: 9 [unused-method]
        return value


NotModel, Plain, Account
