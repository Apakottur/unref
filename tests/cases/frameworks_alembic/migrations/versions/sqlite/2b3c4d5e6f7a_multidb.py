"""Alembic's multidb template, in a subdirectory of the versions."""

revision = "2b3c4d5e6f7a"
down_revision = "1a2b3c4d5e6f"
branch_labels = None
depends_on = None


def upgrade(engine_name):
    globals()["upgrade_%s" % engine_name]()


def downgrade(engine_name):
    globals()["downgrade_%s" % engine_name]()


def upgrade_engine1():
    pass


def downgrade_engine1():
    pass


def _upgrade():  # expect: 5 [unused-function]
    pass
