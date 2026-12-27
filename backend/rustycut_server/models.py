"""Database tables."""

import uuid
from datetime import UTC, datetime
from typing import Any

from sqlalchemy import JSON, BigInteger, DateTime, ForeignKey, String, Text, UniqueConstraint
from sqlalchemy.orm import DeclarativeBase, Mapped, mapped_column
from sqlalchemy.types import TypeDecorator


class UtcDateTime(TypeDecorator):
    """SQLite drops the time zone, so put it back when reading."""

    impl = DateTime(timezone=True)
    cache_ok = True

    def process_result_value(self, value: datetime | None, dialect: Any) -> datetime | None:
        return value.replace(tzinfo=UTC) if value and value.tzinfo is None else value


def new_id() -> str:
    return uuid.uuid4().hex


def now() -> datetime:
    return datetime.now(UTC)


class Base(DeclarativeBase):
    type_annotation_map = {datetime: UtcDateTime, dict[str, Any]: JSON}


def _cascade(target: str) -> ForeignKey:
    return ForeignKey(target, ondelete="CASCADE")


class User(Base):
    __tablename__ = "users"

    id: Mapped[str] = mapped_column(String(32), primary_key=True, default=new_id)
    email: Mapped[str] = mapped_column(String(320), unique=True)
    name: Mapped[str] = mapped_column(String(100))
    password_hash: Mapped[str] = mapped_column(String(255))
    is_admin: Mapped[bool] = mapped_column(default=False)
    created_at: Mapped[datetime] = mapped_column(default=now)


class Session(Base):
    """A signed-in device. Only a hash of the token is stored."""

    __tablename__ = "sessions"

    token_hash: Mapped[str] = mapped_column(String(64), primary_key=True)
    user_id: Mapped[str] = mapped_column(_cascade("users.id"), index=True)
    expires_at: Mapped[datetime]


class Project(Base):
    __tablename__ = "projects"

    id: Mapped[str] = mapped_column(String(32), primary_key=True, default=new_id)
    name: Mapped[str] = mapped_column(String(200))
    kind: Mapped[str] = mapped_column(String(20))
    document: Mapped[dict[str, Any]]
    revision: Mapped[int] = mapped_column(default=0)
    """Revision of `document`. Newer edits are in the `edits` table."""
    created_at: Mapped[datetime] = mapped_column(default=now)
    updated_at: Mapped[datetime] = mapped_column(default=now)
    deleted_at: Mapped[datetime | None]
    """Set while the project is in the trash."""


class Version(Base):
    """What a project looked like at a revision."""

    __tablename__ = "versions"

    project_id: Mapped[str] = mapped_column(_cascade("projects.id"), primary_key=True)
    revision: Mapped[int] = mapped_column(primary_key=True)
    name: Mapped[str | None] = mapped_column(String(100))
    document: Mapped[dict[str, Any]]
    created_at: Mapped[datetime] = mapped_column(default=now)


class Member(Base):
    __tablename__ = "members"

    project_id: Mapped[str] = mapped_column(_cascade("projects.id"), primary_key=True)
    user_id: Mapped[str] = mapped_column(_cascade("users.id"), primary_key=True, index=True)
    role: Mapped[str] = mapped_column(String(10))
    """owner, editor or viewer"""


class Invite(Base):
    __tablename__ = "invites"

    token_hash: Mapped[str] = mapped_column(String(64), primary_key=True)
    created_by: Mapped[str] = mapped_column(_cascade("users.id"))
    project_id: Mapped[str | None] = mapped_column(_cascade("projects.id"))
    role: Mapped[str] = mapped_column(String(10), default="editor")
    expires_at: Mapped[datetime]


class PasswordReset(Base):
    """Lets somebody choose a new password. Everybody has at most one, the latest."""

    __tablename__ = "password_resets"

    user_id: Mapped[str] = mapped_column(_cascade("users.id"), primary_key=True)
    token_hash: Mapped[str] = mapped_column(String(64), unique=True)
    expires_at: Mapped[datetime]


class Edit(Base):
    """Every accepted edit, written before anybody is told about it."""

    __tablename__ = "edits"
    __table_args__ = (UniqueConstraint("project_id", "request_id"),)

    project_id: Mapped[str] = mapped_column(_cascade("projects.id"), primary_key=True)
    revision: Mapped[int] = mapped_column(primary_key=True)
    request_id: Mapped[str] = mapped_column(String(64))
    author: Mapped[str] = mapped_column(String(100))
    command: Mapped[dict[str, Any]]


class Setting(Base):
    """Something that the administrator entered in the interface."""

    __tablename__ = "settings"

    name: Mapped[str] = mapped_column(String(50), primary_key=True)
    value: Mapped[dict[str, Any]]


class MediaFile(Base):
    __tablename__ = "media_files"

    project_id: Mapped[str] = mapped_column(_cascade("projects.id"), primary_key=True)
    asset_id: Mapped[str] = mapped_column(String(64), primary_key=True)
    path: Mapped[str] = mapped_column(String(1024))
    kind: Mapped[str] = mapped_column(String(10))
    status: Mapped[str] = mapped_column(String(10), default="preparing")
    """preparing, ready or failed"""


class Upload(Base):
    """A file that has not fully arrived yet."""

    __tablename__ = "uploads"

    id: Mapped[str] = mapped_column(String(32), primary_key=True, default=new_id)
    project_id: Mapped[str] = mapped_column(_cascade("projects.id"), index=True)
    user_id: Mapped[str] = mapped_column(_cascade("users.id"))
    file_name: Mapped[str] = mapped_column(String(255))
    size: Mapped[int] = mapped_column(BigInteger)
    asset_id: Mapped[str | None] = mapped_column(String(64))
    """Set when the file belongs to an asset that an imported project already has."""
    created_at: Mapped[datetime] = mapped_column(default=now)


class Job(Base):
    __tablename__ = "jobs"

    id: Mapped[str] = mapped_column(String(32), primary_key=True, default=new_id)
    project_id: Mapped[str] = mapped_column(_cascade("projects.id"), index=True)
    user_id: Mapped[str] = mapped_column(_cascade("users.id"))
    kind: Mapped[str] = mapped_column(String(20))
    status: Mapped[str] = mapped_column(String(10), default="queued")
    """queued, running, done, failed or cancelled"""
    progress: Mapped[int] = mapped_column(default=0)
    step: Mapped[str | None] = mapped_column(Text)
    """What is being done right now, in words for the user"""
    result: Mapped[dict[str, Any] | None] = mapped_column(JSON)
    error: Mapped[str | None] = mapped_column(String(2000))
    created_at: Mapped[datetime] = mapped_column(default=now)
