import factory
from factory import Factory, lazy_attribute
from factory.alchemy import SQLAlchemyModelFactory

from models import Author, Book


# The metaclass of a factory reads its declarations, and its `Meta` and `Params` classes.
class BookFactory(factory.django.DjangoModelFactory):
    class Meta:
        model = Book
        skip_postgeneration_save = True

    class Params:
        published = factory.Trait(year=2000)

    title = "Dune"
    year = 1965
    _private = 1  # expect: 5 [unused-attribute]

    @factory.post_generation
    def tags(self, create, extracted, **kwargs):
        if extracted:
            self.tags.set(extracted)

    @factory.lazy_attribute
    def slug(self):
        return self.title.lower()

    @factory.sequence
    def isbn(n):
        return f"isbn-{n}"

    # A factory calls its hooks.
    @classmethod
    def _create(cls, model_class, *args, **kwargs):
        return model_class(*args, **kwargs)

    @classmethod
    def _unused_hook(cls):  # expect: 9 [unused-method]
        return None

    def unused_method(self):  # expect: 9 [unused-method]
        return None


# A subclass of a factory of the project is a factory.
class PaperbackFactory(BookFactory):
    cover = "paperback"


class AuthorFactory(SQLAlchemyModelFactory):
    class Meta:
        model = Author
        sqlalchemy_session = None

    name = "Frank"

    @lazy_attribute
    def email(self):
        return f"{self.name}@example.com"


# Nothing makes it.
class UnusedFactory(Factory):  # expect: 7 [unused-class]
    class Meta:
        model = Book

    title = "Unused"


# Not a factory: nothing reads its members.
class Report:  # expect: 7 [unused-class]
    class Meta:  # expect: 11 [unused-class] transitive
        model = Book  # expect: 9 [unused-attribute] transitive

    title = "Report"  # expect: 5 [unused-attribute] transitive
