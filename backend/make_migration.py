"""Writes a migration for changed models: python make_migration.py "add something"."""

import sys
import tempfile
from pathlib import Path

from alembic import command
from alembic.config import Config
from sqlalchemy import create_engine

config = Config()
folder = Path(__file__).parent / "rustycut_server" / "migrations"
config.set_main_option("script_location", str(folder))
with tempfile.TemporaryDirectory() as temp:
    engine = create_engine(f"sqlite:///{temp}/empty.db")
    with engine.connect() as connection:
        config.attributes["connection"] = connection
        command.upgrade(config, "head")
        command.revision(config, sys.argv[1], autogenerate=True)
    engine.dispose()
