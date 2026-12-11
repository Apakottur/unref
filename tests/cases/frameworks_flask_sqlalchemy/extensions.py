from flask_sqlalchemy import SQLAlchemy
from sqlalchemy import Column, DateTime, Integer

# An extension, whose `Model` is the base class of its models.
db = SQLAlchemy()


# An abstract model, which the models of other modules inherit from.
class BaseModel(db.Model):
    __abstract__ = True

    id = Column(Integer, primary_key=True)
    created = Column(DateTime)
    plain = 1  # expect: 5 [unused-attribute]
