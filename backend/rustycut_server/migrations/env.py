"""Runs migrations on the connection that the server passes in."""

from alembic import context

from rustycut_server.models import Base, UtcDateTime


def render_item(kind, item, autogen_context):
    """Migrations must keep working when the models change, so they only use plain types."""
    if kind == "type" and isinstance(item, UtcDateTime):
        return "sa.DateTime(timezone=True)"
    return False


connection = context.config.attributes["connection"]
context.configure(
    connection=connection,
    target_metadata=Base.metadata,
    render_as_batch=True,
    render_item=render_item,
)
with context.begin_transaction():
    context.run_migrations()
