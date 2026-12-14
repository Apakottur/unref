from typing import ClassVar

import sqlalchemy as sa
from flask_sqlalchemy.query import Query
from sqlalchemy import Column, ForeignKey, Integer, String
from sqlalchemy.orm import Mapped, mapped_column, relationship

from extensions import BaseModel, db


class UserQuery(Query):
    pass


# The columns of a mixin are mapped in the models that inherit from it.
class TimestampMixin:
    updated = Column(sa.DateTime)
    note = "not mapped"  # expect: 5 [unused-attribute]


# SQLAlchemy maps the attributes of a model of the extension, also through the names of SQLAlchemy
# that the extension gives out, and Flask-SQLAlchemy reads its `query_class`.
class User(TimestampMixin, db.Model):
    __tablename__ = "users"
    query_class = UserQuery

    id = db.Column(db.Integer, primary_key=True)
    name: Mapped[str] = mapped_column(String)
    nickname: db.Mapped[str] = db.mapped_column(db.String)
    email = Column(String)
    legacy = sa.Column(sa.String)
    addresses = db.relationship("Address", back_populates="user")

    # Not mapped.
    limit: ClassVar[int] = 10  # expect: 5 [unused-attribute]
    label = "user"  # expect: 5 [unused-attribute]

    # SQLAlchemy calls the methods that its decorators register, as the extension gives them out.
    @db.validates("email")
    def check_email(self, key, value):
        return value

    # Other methods are still reported.
    def helper(self):  # expect: 9 [unused-method]
        return self


# A model of an abstract model of another module.
class Address(BaseModel):
    user_id = Column(Integer, ForeignKey("users.id"))
    user = relationship("User", back_populates="addresses")
    plain = 1  # expect: 5 [unused-attribute]


# SQLAlchemy calls an event listener, as the extension gives it out.
@db.event.listens_for(User, "before_insert")
def before_insert(mapper, connection, target):
    pass


User, Address
