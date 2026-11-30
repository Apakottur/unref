from sqlalchemy import Named, TypedColumns


# SQLAlchemy reads the columns of a class of typed columns.
class AddressColumns(TypedColumns):
    user: Named[str]
    address: Named[str]
    plain = 1  # expect: 5 [unused-attribute]


# Not a class of typed columns.
class NotColumns:
    user: Named[str]  # expect: 5 [unused-attribute]


AddressColumns, NotColumns
