# The versions directory of a directory that is not a script directory of Alembic.
revision = "3c4d5e6f7a8b"  # expect: 1 [unused-variable]
down_revision = None  # expect: 1 [unused-variable]
branch_labels = None  # expect: 1 [unused-variable]
depends_on = None  # expect: 1 [unused-variable]


def upgrade():  # expect: 5 [unused-function]
    pass


def downgrade():  # expect: 5 [unused-function]
    pass
