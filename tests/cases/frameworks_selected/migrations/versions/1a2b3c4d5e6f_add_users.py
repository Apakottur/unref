# The rules of Alembic are turned off.
revision = "1a2b3c4d5e6f"  # expect: 1 [unused-variable]
down_revision = None  # expect: 1 [unused-variable]


def upgrade():  # expect: 5 [unused-function]
    pass


def downgrade():  # expect: 5 [unused-function]
    pass
