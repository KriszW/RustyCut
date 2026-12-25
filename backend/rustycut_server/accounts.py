"""Accounts, sign-in and invitations."""

import asyncio
from datetime import timedelta
from typing import Annotated

from fastapi import APIRouter, Depends, HTTPException, Request
from fastapi.security import HTTPAuthorizationCredentials, HTTPBearer
from sqlalchemy import delete, func, select
from sqlalchemy.ext.asyncio import AsyncSession

from . import __version__
from .assistant import assistant_settings
from .deps import Admin, App, AppState, CurrentUser, Db, client_address
from .engine import EngineError, run_cli
from .models import Invite, Member, PasswordReset, Session, User, now
from .schemas import (
    InviteIn,
    LoginIn,
    PasswordIn,
    RegisterIn,
    ResetIn,
    ServerInfo,
    SignedIn,
    Skill,
    SpeechModel,
    SpeechModelIn,
    TokenOut,
    UserOut,
)
from .security import hash_password, hash_token, new_reset, new_token, verify_password

router = APIRouter(tags=["accounts"])

INVITE_DAYS = 7
# Registering checks and changes several rows, and only one server process exists.
_register_lock = asyncio.Lock()
_model_lock = asyncio.Lock()
Token = Annotated[HTTPAuthorizationCredentials, Depends(HTTPBearer())]


async def _has_users(db: AsyncSession) -> bool:
    return bool(await db.scalar(select(func.count()).select_from(User)))


@router.get("/server")
async def server_info(app: AppState, db: Db) -> ServerInfo:
    return ServerInfo(
        version=__version__,
        needs_first_account=not await _has_users(db),
        assistant=(await assistant_settings(app.settings, db)).is_complete,
        speech_model=app.settings.has_speech_model,
    )


async def _sign_in(app: App, db: AsyncSession, user: User) -> SignedIn:
    token = new_token()
    expires = now() + timedelta(days=app.settings.session_days)
    db.add(Session(token_hash=hash_token(token), user_id=user.id, expires_at=expires))
    await db.commit()
    return SignedIn(token=token, user=UserOut.model_validate(user))


@router.post("/auth/register", status_code=201)
async def register(body: RegisterIn, app: AppState, db: Db) -> SignedIn:
    """The first account becomes the administrator. Everybody else needs an invitation."""
    password_hash = await hash_password(body.password)
    async with _register_lock:
        first = not await _has_users(db)
        invite = await db.get(Invite, hash_token(body.invite)) if body.invite else None
        if not first and (invite is None or invite.expires_at < now()):
            raise HTTPException(403, "This invitation is not valid or has expired.")
        if await db.scalar(select(User.id).where(User.email == body.email)):
            raise HTTPException(409, "An account with this email already exists.")
        user = User(email=body.email, name=body.name, password_hash=password_hash, is_admin=first)
        db.add(user)
        await db.flush()
        if invite:
            if invite.project_id:
                db.add(Member(project_id=invite.project_id, user_id=user.id, role=invite.role))
            await db.delete(invite)
        return await _sign_in(app, db, user)


@router.post("/auth/login")
async def login(body: LoginIn, request: Request, app: AppState, db: Db) -> SignedIn:
    if not app.login_limit.allow(f"{client_address(request)}|{body.email}"):
        raise HTTPException(429, "Too many attempts. Wait a few minutes and try again.")
    user = await db.scalar(select(User).where(User.email == body.email))
    valid = await verify_password(user.password_hash if user else None, body.password)
    if user is None or not valid:
        raise HTTPException(401, "The email or password is wrong.")
    return await _sign_in(app, db, user)


@router.post("/auth/logout", status_code=204)
async def logout(db: Db, user: CurrentUser, credentials: Token) -> None:
    await db.execute(
        delete(Session).where(Session.token_hash == hash_token(credentials.credentials))
    )
    await db.commit()


@router.get("/auth/me")
async def me(user: CurrentUser) -> UserOut:
    return UserOut.model_validate(user)


@router.post("/auth/password", status_code=204)
async def change_password(
    body: PasswordIn, app: AppState, db: Db, user: CurrentUser, credentials: Token
) -> None:
    """Signs out all other devices, because somebody else may know the old password."""
    if not app.login_limit.allow(f"password|{user.id}"):
        raise HTTPException(429, "Too many attempts. Wait a few minutes and try again.")
    if not await verify_password(user.password_hash, body.current):
        raise HTTPException(403, "The current password is wrong.")
    user.password_hash = await hash_password(body.password)
    this_device = hash_token(credentials.credentials)
    await db.execute(
        delete(Session).where(Session.user_id == user.id, Session.token_hash != this_device)
    )
    await db.commit()
    app.actors.disconnect(user.id)


@router.post("/auth/reset")
async def reset_password(body: ResetIn, app: AppState, db: Db) -> SignedIn:
    """Sets a new password with a link from the administrator."""
    password_hash = await hash_password(body.password)
    # Deleting it at once makes sure that it works only one time.
    reset = await db.scalar(
        delete(PasswordReset)
        .where(PasswordReset.token_hash == hash_token(body.token))
        .returning(PasswordReset)
    )
    user = await db.get(User, reset.user_id) if reset and reset.expires_at > now() else None
    if user is None:
        raise HTTPException(403, "This link is not valid or has expired. Ask for a new one.")
    user.password_hash = password_hash
    await db.execute(delete(Session).where(Session.user_id == user.id))
    signed_in = await _sign_in(app, db, user)
    app.actors.disconnect(user.id)
    return signed_in


@router.get("/users")
async def list_users(db: Db, admin: Admin) -> list[UserOut]:
    return [UserOut.model_validate(u) for u in await db.scalars(select(User).order_by(User.name))]


@router.post("/users/{user_id}/reset", status_code=201)
async def create_reset(user_id: str, db: Db, admin: Admin) -> TokenOut:
    """There may be no mail server, so the administrator passes the link on."""
    if await db.get(User, user_id) is None:
        raise HTTPException(404, "This account does not exist.")
    token, expires = await new_reset(db, user_id)
    await db.commit()
    return TokenOut(token=token, expires_at=expires)


@router.post("/invites", status_code=201)
async def invite(body: InviteIn, db: Db, user: Admin) -> TokenOut:
    """Invitations create accounts, so only the administrator can hand them out."""
    if body.project_id:
        member = await db.get(Member, (body.project_id, user.id))
        if member is None or member.role != "owner":
            raise HTTPException(404, "Project not found.")
    token = new_token()
    expires = now() + timedelta(days=INVITE_DAYS)
    db.add(
        Invite(
            token_hash=hash_token(token),
            created_by=user.id,
            project_id=body.project_id,
            role=body.role,
            expires_at=expires,
        )
    )
    await db.commit()
    return TokenOut(token=token, expires_at=expires)


@router.get("/skills")
async def installed_skills(app: AppState, user: CurrentUser) -> list[Skill]:
    """Skills for everybody on this server, from the skills folder."""
    return [Skill(**s) for s in await run_cli(app.settings, "skills")]


@router.get("/speech-models")
async def list_speech_models(app: AppState, admin: Admin) -> list[SpeechModel]:
    return [SpeechModel(**m) for m in await run_cli(app.settings, "speech-models")]


@router.post("/speech-model", status_code=204)
async def choose_speech_model(body: SpeechModelIn, app: AppState, db: Db, admin: Admin) -> None:
    """Uses a model for captions from now on. Up to 574 MB are downloaded for that."""
    # Do not keep a database connection during the download.
    await db.commit()
    async with _model_lock:
        try:
            await run_cli(app.settings, "download-model", body.model)
        except EngineError as e:
            raise HTTPException(502, str(e)) from e
