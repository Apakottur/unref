"""Add users."""

import sqlalchemy as sa
from alembic import op

revision = "1a2b3c4d5e6f"
down_revision = None
branch_labels = None
depends_on = None
unused_constant = 1  # expect: 1 [unused-variable]


def upgrade():
    op.create_table("users", sa.Column("id", sa.Integer, primary_key=True))


def downgrade():
    op.drop_table("users")


def unused_helper():  # expect: 5 [unused-function]
    pass


class Unused:  # expect: 7 [unused-class]
    revision = "x"  # expect: 5 [unused-attribute] transitive

    def upgrade(self):  # expect: 9 [unused-method] transitive
        pass
