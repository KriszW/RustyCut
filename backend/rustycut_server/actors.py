"""Live collaboration with actors.

Every open project has exactly one actor. It handles one message at a time, which puts the edits
of all people into a single order without locks. The actor owns an engine process that applies
the edits, writes each accepted edit to the database, and only then tells everyone about it.

If anything unexpected happens the actor stops. Clients reconnect and a new actor continues from
the database, so a broken in-memory state never survives.
"""

import asyncio
import contextlib
import logging
from collections.abc import Awaitable, Callable
from dataclasses import dataclass, field
from typing import Any

from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from .config import Settings
from .engine import Engine, EngineError
from .models import Edit, Project, new_id, now
from .schemas import Presence

log = logging.getLogger(__name__)

COLORS = ["#f472b6", "#60a5fa", "#34d399", "#fbbf24", "#a78bfa", "#fb7185", "#22d3ee", "#f97316"]
SAVE_AFTER_SECONDS = 2.0
SAVE_AFTER_EDITS = 100
IDLE_SECONDS = 30.0
KEEP_EDITS = 2000
"""Old edits are only needed to recognise edits that are sent twice after a reconnect."""


class Connection:
    """The sending side of one client. Slow clients never hold up the actor."""

    def __init__(self, user_id: str, name: str, can_edit: bool) -> None:
        self.member_id = new_id()
        self.user_id = user_id
        self.name = name
        self.can_edit = can_edit
        self.color = COLORS[0]
        self.presence = Presence()
        self.outbox: asyncio.Queue[dict[str, Any] | None] = asyncio.Queue(maxsize=1000)

    def send(self, message: dict[str, Any]) -> None:
        try:
            self.outbox.put_nowait(message)
        except asyncio.QueueFull:
            self.close()

    def close(self) -> None:
        """The sender stops at None. Unsent messages are dropped; the client will reconnect."""
        while not self.outbox.empty():
            self.outbox.get_nowait()
        self.outbox.put_nowait(None)

    def describe(self) -> dict[str, Any]:
        return {
            "id": self.member_id,
            "name": self.name,
            "color": self.color,
            "presence": self.presence.model_dump(),
        }


@dataclass
class Join:
    connection: Connection


@dataclass
class Leave:
    member_id: str


@dataclass
class Move:
    member_id: str
    presence: Presence


@dataclass
class Resync:
    member_id: str


@dataclass
class Apply:
    command: dict[str, Any]
    author: str
    request_id: str = field(default_factory=new_id)
    member_id: str | None = None
    """Missing for edits made by the server itself, such as finished jobs."""


@dataclass
class Snapshot:
    pass


@dataclass
class Disconnect:
    """Closes the connections of one person, or of everybody."""

    user_id: str | None = None


@dataclass
class Stop:
    pass


Message = Join | Leave | Move | Resync | Apply | Snapshot | Disconnect | Stop


class ProjectGone(Exception):
    pass


class ProjectActor:
    def __init__(
        self,
        project_id: str,
        settings: Settings,
        sessions: async_sessionmaker[AsyncSession],
        retire: Callable[["ProjectActor"], None],
    ) -> None:
        self.project_id = project_id
        self.inbox: asyncio.Queue[tuple[Message, asyncio.Future[Any]]] = asyncio.Queue()
        self._settings = settings
        self._sessions = sessions
        self._retire = retire
        self._connections: dict[str, Connection] = {}
        self._revision = 0
        self._saved_revision = 0
        self._engine: Engine | None = None
        self._handlers: dict[type, Callable[[Any], Awaitable[Any]]] = {
            Join: self._join,
            Leave: self._leave,
            Move: self._move,
            Resync: self._resync,
            Apply: self._apply,
            Snapshot: self._snapshot,
            Disconnect: self._disconnect,
        }

    async def run(self) -> None:
        reason: BaseException = ProjectGone()
        message: Message | None = None
        current: asyncio.Future[Any] | None = None
        try:
            await self._load()
            while True:
                try:
                    timeout = SAVE_AFTER_SECONDS if self._unsaved else IDLE_SECONDS
                    message, current = await asyncio.wait_for(self.inbox.get(), timeout)
                except TimeoutError:
                    await self._save()
                    # Nothing may be awaited between this check and leaving the registry.
                    if not self._connections and self.inbox.empty() and not self._unsaved:
                        return
                    continue
                if isinstance(message, Stop):
                    await self._save()
                    current.set_result(None)
                    return
                try:
                    result = await self._handlers[type(message)](message)
                except EngineError as e:
                    if not current.done():
                        current.set_exception(e)
                else:
                    if not current.done():
                        current.set_result(result)
                if self._unsaved >= SAVE_AFTER_EDITS:
                    await self._save()
        except Exception as e:
            reason = e
            if not isinstance(e, ProjectGone):
                log.exception("actor of project %s stopped", self.project_id)
        finally:
            self._retire(self)
            for connection in self._connections.values():
                connection.close()
            waiting = [(message, current)] if message and current else []
            while not self.inbox.empty():
                waiting.append(self.inbox.get_nowait())
            for unanswered, future in waiting:
                if future.done():
                    continue
                future.set_exception(reason)
                # Somebody who was about to join has to know that nothing will come.
                if isinstance(unanswered, Join):
                    unanswered.connection.close()
            if self._engine:
                await self._engine.close()

    @property
    def _unsaved(self) -> int:
        return self._revision - self._saved_revision

    async def _load(self) -> None:
        async with self._sessions() as db:
            project = await db.get(Project, self.project_id)
            if project is None:
                raise ProjectGone
            newer = (
                await db.scalars(
                    select(Edit)
                    .where(Edit.project_id == self.project_id, Edit.revision > project.revision)
                    .order_by(Edit.revision)
                )
            ).all()
        self._engine = await Engine.start(self._settings)
        await self._engine.request("open", project=project.document)
        self._saved_revision = project.revision
        for edit in newer:
            await self._engine.request("apply", command=edit.command)
        self._revision = newer[-1].revision if newer else project.revision

    async def _save(self) -> None:
        if not self._unsaved:
            return
        document = await self._request("snapshot")
        async with self._sessions.begin() as db:
            project = await db.get(Project, self.project_id)
            if project is None:
                raise ProjectGone
            project.document = document
            project.name = document["name"]
            project.revision = self._revision
            project.updated_at = now()
            await db.execute(
                delete(Edit).where(
                    Edit.project_id == self.project_id,
                    Edit.revision <= self._revision - KEEP_EDITS,
                )
            )
        self._saved_revision = self._revision

    async def _request(self, method: str, **arguments: Any) -> Any:
        assert self._engine  # noqa: S101
        return await self._engine.request(method, **arguments)

    def _broadcast(self, message: dict[str, Any], *, skip: str = "") -> None:
        for member_id, connection in self._connections.items():
            if member_id != skip:
                connection.send(message)

    async def _join(self, m: Join) -> None:
        used = {c.color for c in self._connections.values()}
        m.connection.color = next(
            (c for c in COLORS if c not in used), COLORS[len(self._connections) % len(COLORS)]
        )
        self._connections[m.connection.member_id] = m.connection
        await self._welcome(m.connection)
        self._broadcast(
            {"type": "joined", "member": m.connection.describe()}, skip=m.connection.member_id
        )

    async def _welcome(self, connection: Connection) -> None:
        connection.send(
            {
                "type": "welcome",
                "revision": self._revision,
                "project": await self._request("snapshot"),
                "member_id": connection.member_id,
                "can_edit": connection.can_edit,
                "members": [
                    c.describe()
                    for c in self._connections.values()
                    if c.member_id != connection.member_id
                ],
            }
        )

    async def _leave(self, m: Leave) -> None:
        if self._connections.pop(m.member_id, None):
            self._broadcast({"type": "left", "member_id": m.member_id})

    async def _move(self, m: Move) -> None:
        if connection := self._connections.get(m.member_id):
            connection.presence = m.presence
            self._broadcast(
                {
                    "type": "presence",
                    "member_id": m.member_id,
                    "presence": m.presence.model_dump(),
                },
                skip=m.member_id,
            )

    async def _resync(self, m: Resync) -> None:
        if connection := self._connections.get(m.member_id):
            await self._welcome(connection)

    async def _disconnect(self, m: Disconnect) -> None:
        for connection in self._connections.values():
            if m.user_id in (None, connection.user_id):
                connection.close()

    async def _snapshot(self, _: Snapshot) -> dict[str, Any]:
        return await self._request("snapshot")

    async def _apply(self, m: Apply) -> dict[str, Any] | None:
        sender = self._connections.get(m.member_id or "")
        if m.member_id is not None and (sender is None or not sender.can_edit):
            if sender:
                sender.send(
                    {
                        "type": "rejected",
                        "request_id": m.request_id,
                        "error": "you can only view this project",
                    }
                )
            return None
        async with self._sessions() as db:
            known = await db.scalar(
                select(Edit.revision).where(
                    Edit.project_id == self.project_id, Edit.request_id == m.request_id
                )
            )
        if known is not None:
            if sender:
                sender.send({"type": "duplicate", "request_id": m.request_id})
            return None
        try:
            command = await self._request("apply", command=m.command)
        except EngineError as e:
            if sender is None:
                raise
            sender.send({"type": "rejected", "request_id": m.request_id, "error": str(e)})
            return None
        async with self._sessions.begin() as db:
            db.add(
                Edit(
                    project_id=self.project_id,
                    revision=self._revision + 1,
                    request_id=m.request_id,
                    author=m.author,
                    command=command,
                )
            )
        self._revision += 1
        self._broadcast(
            {
                "type": "applied",
                "revision": self._revision,
                "request_id": m.request_id,
                "command": command,
                "author": m.author,
            }
        )
        return command


class ActorSystem:
    """Finds or starts the actor of a project."""

    def __init__(self, settings: Settings, sessions: async_sessionmaker[AsyncSession]) -> None:
        self._settings = settings
        self._sessions = sessions
        self._actors: dict[str, tuple[ProjectActor, asyncio.Task[None]]] = {}
        self._ending: set[asyncio.Task[None]] = set()

    def ask(self, project_id: str, message: Message) -> asyncio.Future[Any]:
        """Queues a message right away, so messages from one caller keep their order."""
        if project_id not in self._actors:
            actor = ProjectActor(project_id, self._settings, self._sessions, self._retire)
            self._actors[project_id] = (actor, asyncio.create_task(actor.run()))
        future: asyncio.Future[Any] = asyncio.get_running_loop().create_future()
        # Nobody has to wait for the answer.
        future.add_done_callback(lambda f: f.cancelled() or f.exception())
        self._actors[project_id][0].inbox.put_nowait((message, future))
        return future

    def is_running(self, project_id: str) -> bool:
        return project_id in self._actors

    def _retire(self, actor: ProjectActor) -> None:
        entry = self._actors.get(actor.project_id)
        if entry and entry[0] is actor:
            del self._actors[actor.project_id]
            self._ending.add(entry[1])
            entry[1].add_done_callback(self._ending.discard)

    async def stop(self, project_id: str) -> None:
        if entry := self._actors.get(project_id):
            with contextlib.suppress(Exception):
                await self.ask(project_id, Stop())
            await asyncio.wait([entry[1]])

    async def close(self) -> None:
        await asyncio.gather(*(self.stop(p) for p in list(self._actors)))
        if self._ending:
            await asyncio.wait(self._ending)
