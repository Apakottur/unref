from sqlalchemy import Column, String

from models import User


# A model of a model of another module, whose base class is known only there.
class Admin(User):
    role = Column(String)
    plain = 1  # expect: 5 [unused-attribute]


Admin
