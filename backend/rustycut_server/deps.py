"""Shared state of the running server and the dependencies built on it."""

from collections.abc import AsyncIterator
from dataclasses import dataclass
from typing import Annotated

from fastapi import Depends, HTTPException, Request
from fastapi.requests import HTTPConnection
from fastapi.security import HTTPAuthorizationCredentials, HTTPBearer
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from .actors import ActorSystem
from .config import Settings
from .jobs import JobRunner
from .models import Member, Project, Session, User, now
from .security import RateLimiter, hash_token


@dataclass
class App:
    settings: Settings
    sessions: async_sessionmaker[AsyncSession]
    actors: ActorSystem
    jobs: JobRunner
    login_limit: RateLimiter


def get_app(connection: HTTPConnection) -> App:
    return connection.app.state.rustycut


AppState = Annotated[App, Depends(get_app)]


async def get_db(app: AppState) -> AsyncIterator[AsyncSession]:
    async with app.sessions() as db:
        yield db


# The connection goes back to the pool before the answer is sent. Otherwise a few people watching
# long videos would use up all of them.
Db = Annotated[AsyncSession, Depends(get_db, scope="function")]


async def user_for_token(db: AsyncSession, token: str) -> User | None:
    session = await db.get(Session, hash_token(token))
    if session is None or session.expires_at < now():
        return None
    return await db.get(User, session.user_id)


async def get_user(
    db: Db,
    credentials: Annotated[
        HTTPAuthorizationCredentials | None, Depends(HTTPBearer(auto_error=False))
    ],
) -> User:
    user = await user_for_token(db, credentials.credentials) if credentials else None
    if user is None:
        raise HTTPException(401, "Please sign in again.")
    return user


CurrentUser = Annotated[User, Depends(get_user)]


async def get_admin(user: CurrentUser) -> User:
    if not user.is_admin:
        raise HTTPException(403, "Only the administrator can do this.")
    return user


Admin = Annotated[User, Depends(get_admin)]


@dataclass
class Access:
    project: Project
    role: str
    user: User


async def find_access(db: AsyncSession, project_id: str, user: User) -> Access | None:
    member = await db.get(Member, (project_id, user.id))
    project = await db.get(Project, project_id) if member else None
    if member is None or project is None or project.deleted_at:
        return None
    return Access(project, member.role, user)


async def can_view(project_id: str, db: Db, user: CurrentUser) -> Access:
    access = await find_access(db, project_id, user)
    if access is None:
        # The same answer for missing and private projects.
        raise HTTPException(404, "Project not found.")
    return access


async def can_edit(access: Annotated[Access, Depends(can_view)]) -> Access:
    if access.role == "viewer":
        raise HTTPException(403, "You can only view this project.")
    return access


async def is_owner(access: Annotated[Access, Depends(can_view)]) -> Access:
    if access.role != "owner":
        raise HTTPException(403, "Only the owner of the project can do this.")
    return access


Viewer = Annotated[Access, Depends(can_view)]
Editor = Annotated[Access, Depends(can_edit)]
Owner = Annotated[Access, Depends(is_owner)]


def client_address(request: Request) -> str:
    return request.client.host if request.client else ""
