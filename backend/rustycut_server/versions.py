"""Keeps earlier versions of projects."""

from datetime import datetime, timedelta

from sqlalchemy import delete, insert, literal, select, tuple_
from sqlalchemy.ext.asyncio import AsyncSession

from .models import Project, Version, now

KEEP_EVERY = timedelta(minutes=5)
"""While somebody is editing, a version is kept this often."""
KEEP_ALL = timedelta(days=1)
"""Afterwards only the last version of each day stays, ..."""
KEEP_DAILY = timedelta(days=100)
"""... for this long. Versions with a name stay for good."""


async def keep_saved(db: AsyncSession, project_id: str, name: str | None = None) -> None:
    """Keeps the project as it is in the database. The document never leaves the database."""
    row = select(
        Project.id, Project.revision, literal(name), Project.document, Project.updated_at
    ).where(Project.id == project_id)
    columns = ["project_id", "revision", "name", "document", "created_at"]
    await db.execute(insert(Version).from_select(columns, row))


async def keep_sometimes(db: AsyncSession, project_id: str) -> None:
    """Call this before a new document is saved."""
    saved = (
        await db.execute(
            select(Project.revision, Project.updated_at).where(Project.id == project_id)
        )
    ).one_or_none()
    # Every project starts empty.
    if saved is None or saved.revision == 0:
        return
    latest = await db.scalar(
        select(Version.created_at)
        .where(Version.project_id == project_id)
        .order_by(Version.revision.desc())
        .limit(1)
    )
    if latest is None or saved.updated_at - latest >= KEEP_EVERY:
        await keep_saved(db, project_id)


def outdated(versions: list[tuple[str, int, datetime]], time: datetime) -> list[tuple[str, int]]:
    """Which versions without a name are no longer needed. The latest have to be first."""
    days = set()
    old = []
    for project_id, revision, at in versions:
        day = (project_id, at.date())
        if time - at > KEEP_ALL and (day in days or time - at > KEEP_DAILY):
            old.append((project_id, revision))
        days.add(day)
    return old


async def clean_up(db: AsyncSession) -> None:
    rows = await db.execute(
        select(Version.project_id, Version.revision, Version.created_at)
        .where(Version.name.is_(None))
        .order_by(Version.created_at.desc())
    )
    old = outdated([tuple(row) for row in rows], now())
    for i in range(0, len(old), 500):
        key = tuple_(Version.project_id, Version.revision)
        await db.execute(delete(Version).where(key.in_(old[i : i + 500])))
