from flask import Flask
from flask_sqlalchemy import SQLAlchemy
from flask_sqlalchemy.model import Model
from sqlalchemy import Column, Integer, String


# The class that the base class of the models of an extension inherits from, which it is given.
class IdModel(Model):
    query_class = None
    id = Column(Integer, primary_key=True)
    plain = 1  # expect: 5 [unused-attribute]


app = Flask(__name__)
# An extension in the module of its models.
db = SQLAlchemy(app, model_class=IdModel)


class Note(db.Model):
    text = Column(String)
    plain = 1  # expect: 5 [unused-attribute]


Note
