from factories import AuthorFactory, BookFactory, PaperbackFactory


def test_book():
    BookFactory(published=True, tags=["a"])
    PaperbackFactory()
    AuthorFactory()
