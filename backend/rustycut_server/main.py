"""Builds the FastAPI application."""

import asyncio
import base64
import contextlib
import hashlib
import logging
import mimetypes
import re
import time
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from datetime import timedelta
from pathlib import Path

from alembic import command
from alembic.config import Config
from fastapi import FastAPI, Request, Response
from fastapi.middleware.cors import CORSMiddleware
from fastapi.responses import FileResponse
from sqlalchemy import Connection, delete, event, select
from sqlalchemy.ext.asyncio import AsyncEngine, async_sessionmaker, create_async_engine

from . import __version__, accounts, administration, history, live, media, projects, versions
from .actors import ActorSystem
from .config import Settings
from .deps import App
from .engine import to_json
from .jobs import JobRunner
from .models import Invite, PasswordReset, Session, Upload, now
from .security import RateLimiter

log = logging.getLogger(__name__)

SECURITY_HEADERS = {
    "X-Content-Type-Options": "nosniff",
    "Referrer-Policy": "no-referrer",
    "X-Frame-Options": "DENY",
}


def _content_policy(web_dir: Path | None) -> str:
    """Only the small start script inside index.html may run inline."""
    scripts = ""
    if web_dir:
        html = (web_dir / "index.html").read_text(encoding="utf-8")
        for script in re.findall(r"<script[^>]*>(.+?)</script>", html, re.DOTALL):
            digest = base64.b64encode(hashlib.sha256(script.encode()).digest()).decode()
            scripts += f" 'sha256-{digest}'"
    return (
        f"default-src 'self'; script-src 'self' 'wasm-unsafe-eval'{scripts}; "
        "style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; "
        "font-src 'self' data:; connect-src 'self' ws: wss:; frame-ancestors 'none'; "
        "base-uri 'none'"
    )


def _create_engine(settings: Settings) -> AsyncEngine:
    # Every open project stores its edits on its own. With fewer connections than that, most of
    # them would be opened and closed again for a single edit.
    engine = create_async_engine(settings.database_url, json_serializer=to_json, pool_size=20)
    if engine.dialect.name == "sqlite":

        @event.listens_for(engine.sync_engine, "connect")
        def configure(connection, _) -> None:
            cursor = connection.cursor()
            for pragma in ("foreign_keys=ON", "journal_mode=WAL", "busy_timeout=10000"):
                cursor.execute(f"PRAGMA {pragma}")
            cursor.close()

    return engine


def _migrate(connection: Connection) -> None:
    config = Config()
    config.set_main_option("script_location", str(Path(__file__).parent / "migrations"))
    config.attributes["connection"] = connection
    command.upgrade(config, "head")


async def _clean_up(app: App) -> None:
    """Removes what is no longer needed, once an hour."""
    while True:
        try:
            async with app.sessions.begin() as db:
                await db.execute(delete(Session).where(Session.expires_at < now()))
                await db.execute(delete(Invite).where(Invite.expires_at < now()))
                await db.execute(delete(PasswordReset).where(PasswordReset.expires_at < now()))
                await db.execute(
                    delete(Upload).where(Upload.created_at < now() - timedelta(days=2))
                )
                await versions.clean_up(db)
                active = set((await db.scalars(select(Upload.id))).all())
            await projects.empty_trash(app)
            for file in app.settings.uploads_dir.iterdir():
                if file.name not in active and file.stat().st_mtime < time.time() - 3600:
                    file.unlink(missing_ok=True)
            oldest = time.time() - app.settings.export_days * 86400
            for file in app.settings.exports_dir.iterdir():
                if file.stat().st_mtime < oldest:
                    file.unlink(missing_ok=True)
        except Exception:
            log.exception("cleaning up failed")
        await asyncio.sleep(3600)


def create_app(settings: Settings | None = None) -> FastAPI:
    settings = settings or Settings()

    @asynccontextmanager
    async def lifespan(api: FastAPI) -> AsyncIterator[None]:
        settings.prepare()
        engine = _create_engine(settings)
        async with engine.begin() as connection:
            await connection.run_sync(_migrate)
        sessions = async_sessionmaker(engine, expire_on_commit=False)
        actors = ActorSystem(settings, sessions)
        jobs = JobRunner(settings, sessions, actors)
        await jobs.recover()
        state = App(settings, sessions, actors, jobs, RateLimiter(attempts=10, seconds=300))
        api.state.rustycut = state
        cleaner = asyncio.create_task(_clean_up(state))
        try:
            yield
        finally:
            cleaner.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await cleaner
            await jobs.close()
            await actors.close()
            await engine.dispose()

    api = FastAPI(
        title="RustyCut server",
        version=__version__,
        lifespan=lifespan,
        docs_url="/api/docs",
        redoc_url=None,
        openapi_url="/api/openapi.json",
    )
    api.add_middleware(
        CORSMiddleware,
        allow_origins=settings.cors_origins,
        allow_methods=["*"],
        allow_headers=["Authorization", "Content-Type"],
    )

    headers = {**SECURITY_HEADERS, "Content-Security-Policy": _content_policy(settings.web_dir)}

    @api.middleware("http")
    async def security_headers(request: Request, call_next) -> Response:
        response = await call_next(request)
        # The API documentation loads its interface from a CDN.
        if request.url.path != "/api/docs":
            for name, value in headers.items():
                response.headers.setdefault(name, value)
        return response

    routers = (accounts, administration, projects, history, media, live)
    for router in (module.router for module in routers):
        api.include_router(router, prefix="/api")

    if settings.web_dir:
        _serve_web(api, settings.web_dir.resolve())
    return api


def _serve_web(api: FastAPI, folder: Path) -> None:
    files = {
        f"/{f.relative_to(folder).as_posix()}": f
        for f in folder.rglob("*")
        if f.is_file() and not f.name.startswith(".")
    }

    @api.get("/{path:path}", include_in_schema=False)
    async def web(path: str, request: Request) -> Response:
        file = files.get(f"/{path}")
        if file is None and path.startswith("api/"):
            return Response(status_code=404)
        if file is None or file.name == "index.html":
            # The interface decides what to show for its own addresses.
            headers = {"Cache-Control": "no-cache"}
            return FileResponse(folder / "index.html", headers=headers)
        # The build puts a hash of the content into most file names.
        hashed = re.search(r"-[0-9a-f]{12,}", file.name)
        cache = "public, max-age=31536000, immutable" if hashed else "no-cache"
        headers = {"Cache-Control": cache, "Vary": "Accept-Encoding"}
        media_type = mimetypes.guess_type(file.name)[0]
        packed = files.get(f"/{path}.gz")
        if packed and "gzip" in request.headers.get("accept-encoding", ""):
            headers["Content-Encoding"] = "gzip"
            file = packed
        return FileResponse(file, headers=headers, media_type=media_type)
