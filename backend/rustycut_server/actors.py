"""Live collaboration with actors.

Every open project has exactly one actor. It handles one message at a time, which puts the edits
of all people into a single order without locks. The actor owns an engine process that applies
the edits, writes each accepted edit to the database, and only then tells everyone about it.

If anything unexpected happens the actor stops. Clients reconnect and a new actor continues from
the database, so a broken in-memory state never survives.
"""

import asyncio
import contextlib
import json
import logging
import time
from collections.abc import Awaitable, Callable
from dataclasses import dataclass, field
from functools import partial
from typing import Any

from sqlalchemy import Text, cast, delete, select, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from . import versions
from .config import Settings
from .engine import Engine, EngineError, RawJson
from .models import Edit, Project, Version, new_id, now
from .schemas import Presence

log = logging.getLogger(__name__)

COLORS = ["#f472b6", "#60a5fa", "#34d399", "#fbbf24", "#a78bfa", "#fb7185", "#22d3ee", "#f97316"]
SAVE_AFTER_SECONDS = 2.0
"""The document is written when nobody has edited for this long, ..."""
SAVE_EVERY_SECONDS = 30.0
"""... at least this often while people are editing, ..."""
SAVE_AFTER_EDITS = 1000
"""... and before starting again from the database would take long."""
IDLE_SECONDS = 30.0
KEEP_EDITS = 2000
"""Old edits are only needed to recognise edits that are sent twice after a reconnect."""
EDITS_AT_ONCE = 100
"""Edits that arrive while others are being stored share one transaction."""
SECONDS_PER_PERSON = 0.005
MOST_SECONDS = 0.25
"""Positions are collected and sent together. The more people there are, the longer the pause,
because everybody hears about everybody."""


def compact(message: dict[str, Any]) -> str:
    return json.dumps(message, ensure_ascii=False, separators=(",", ":"))


class Connection:
    """The sending side of one client. Slow clients never hold up the actor."""

    def __init__(self, user_id: str, name: str, can_edit: bool) -> None:
        self.member_id = new_id()
        self.user_id = user_id
        self.name = name
        self.can_edit = can_edit
        self.color = COLORS[0]
        self.presence = Presence()
        self.outbox: asyncio.Queue[str | None] = asyncio.Queue(maxsize=1000)

    def send(self, message: dict[str, Any]) -> None:
        self.send_text(compact(message))

    def send_text(self, text: str) -> None:
        try:
            self.outbox.put_nowait(text)
        except asyncio.QueueFull:
            self.close()

    @property
    def is_behind(self) -> bool:
        return self.outbox.qsize() > 20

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
class Keep:
    """Keeps the project as it is now as a version."""

    name: str | None = None


@dataclass
class Disconnect:
    """Closes the connections of one person, or of everybody."""

    user_id: str | None = None


@dataclass
class Stop:
    pass


Entry = tuple["Message", asyncio.Future[Any] | None]
Message = Join | Leave | Resync | Apply | Snapshot | Keep | Disconnect | Stop


class ProjectGone(Exception):
    pass


def answer(future: asyncio.Future[Any] | None, result: Any) -> None:
    if future is None or future.done():
        return
    if isinstance(result, BaseException):
        future.set_exception(result)
    else:
        future.set_result(result)


class ProjectActor:
    def __init__(
        self,
        project_id: str,
        settings: Settings,
        sessions: async_sessionmaker[AsyncSession],
        retire: Callable[["ProjectActor"], None],
    ) -> None:
        self.project_id = project_id
        self.inbox: asyncio.Queue[Entry] = asyncio.Queue()
        self._taken: list[Entry] = []
        """Messages from the inbox that are not finished yet."""
        self._settings = settings
        self._sessions = sessions
        self._retire = retire
        self._connections: dict[str, Connection] = {}
        self._revision = 0
        self._saved_revision = 0
        self._first_unsaved = self._last_edit = 0.0
        self._known: dict[str, int] = {}
        """Revisions of the stored edits by request, the oldest first."""
        self._document: tuple[int, RawJson] | None = None
        self._moved: set[str] = set()
        self._positions_due: asyncio.TimerHandle | None = None
        self._positions_sent = 0.0
        self._engine: Engine | None = None
        self._handlers: dict[type, Callable[[Any], Awaitable[Any]]] = {
            Join: self._join,
            Leave: self._leave,
            Resync: self._resync,
            Snapshot: self._snapshot,
            Keep: self._keep,
            Disconnect: self._disconnect,
        }

    async def run(self) -> None:
        reason: BaseException = ProjectGone()
        try:
            await self._load()
            while True:
                if not self._taken:
                    try:
                        self._taken.append(await self._next())
                    except TimeoutError:
                        await self._save()
                        # Nothing may be awaited between this check and leaving the registry.
                        if not self._connections and self.inbox.empty() and not self._unsaved:
                            return
                        continue
                message, future = self._taken[0]
                if isinstance(message, Stop):
                    await self._save()
                    self._taken.pop(0)
                    answer(future, None)
                    return
                if isinstance(message, Apply):
                    await self._apply_all()
                else:
                    result = await self._handlers[type(message)](message)
                    self._taken.pop(0)
                    answer(future, result)
                if self._unsaved >= SAVE_AFTER_EDITS or self._patience() <= 0:
                    await self._save()
        except Exception as e:
            reason = e
            if not isinstance(e, ProjectGone):
                log.exception("actor of project %s stopped", self.project_id)
        finally:
            self._retire(self)
            if self._positions_due:
                self._positions_due.cancel()
            for connection in self._connections.values():
                connection.close()
            while not self.inbox.empty():
                self._taken.append(self.inbox.get_nowait())
            for unanswered, future in self._taken:
                answer(future, reason)
                # Somebody who was about to join has to know that nothing will come.
                if isinstance(unanswered, Join):
                    unanswered.connection.close()
            if self._engine:
                await self._engine.close()

    async def _next(self) -> Entry:
        if self.inbox.empty():
            return await asyncio.wait_for(self.inbox.get(), self._patience())
        return self.inbox.get_nowait()

    def _patience(self) -> float:
        """Seconds until there is something to do even if no message arrives."""
        if not self._unsaved:
            return IDLE_SECONDS
        due = min(self._last_edit + SAVE_AFTER_SECONDS, self._first_unsaved + SAVE_EVERY_SECONDS)
        return max(0.0, due - time.monotonic())

    @property
    def _unsaved(self) -> int:
        return self._revision - self._saved_revision

    async def _load(self) -> None:
        async with self._sessions() as db:
            document = cast(Project.document, Text)
            row = (
                await db.execute(
                    select(Project.revision, document).where(
                        Project.id == self.project_id, Project.deleted_at.is_(None)
                    )
                )
            ).one_or_none()
            if row is None:
                raise ProjectGone
            self._saved_revision, text = row
            edits = select(Edit).where(Edit.project_id == self.project_id).order_by(Edit.revision)
            newer = (await db.scalars(edits.where(Edit.revision > self._saved_revision))).all()
            known = await db.execute(edits.with_only_columns(Edit.request_id, Edit.revision))
            self._known = {request_id: revision for request_id, revision in known}
        self._engine = await Engine.start(self._settings)
        await self._engine.request("open", project=RawJson(text))
        for edit in newer:
            await self._engine.request("apply", command=edit.command)
        self._revision = newer[-1].revision if newer else self._saved_revision
        self._first_unsaved = self._last_edit = time.monotonic()

    async def _save(self) -> None:
        if not self._unsaved:
            return
        document = await self._current_document()
        oldest = self._revision - KEEP_EDITS
        async with self._sessions.begin() as db:
            await versions.keep_sometimes(db, self.project_id)
            saved = await db.execute(
                update(Project)
                .where(Project.id == self.project_id)
                .values(
                    document=document,
                    name=await self._request("name"),
                    revision=self._revision,
                    updated_at=now(),
                )
            )
            if not saved.rowcount:
                raise ProjectGone
            await db.execute(
                delete(Edit).where(Edit.project_id == self.project_id, Edit.revision <= oldest)
            )
        self._saved_revision = self._revision
        while self._known and next(iter(self._known.values())) <= oldest:
            del self._known[next(iter(self._known))]

    async def _request(self, method: str, **arguments: Any) -> Any:
        assert self._engine  # noqa: S101
        return await self._engine.request(method, **arguments)

    async def _current_document(self) -> RawJson:
        """People often join at the same time, for example after the server was restarted."""
        assert self._engine  # noqa: S101
        if self._document is None or self._document[0] != self._revision:
            self._document = self._revision, await self._engine.request_text("snapshot")
        return self._document[1]

    def _broadcast(self, message: dict[str, Any], *, skip: str = "") -> None:
        self._broadcast_text(compact(message), skip=skip)

    def _broadcast_text(self, text: str, *, skip: str = "") -> None:
        for member_id, connection in self._connections.items():
            if member_id != skip:
                connection.send_text(text)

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
        document = await self._current_document()
        head = compact(
            {
                "type": "welcome",
                "revision": self._revision,
                "member_id": connection.member_id,
                "can_edit": connection.can_edit,
                "members": [
                    c.describe()
                    for c in self._connections.values()
                    if c.member_id != connection.member_id
                ],
            }
        )
        connection.send_text(f'{head[:-1]},"project":{document}}}')

    async def _leave(self, m: Leave) -> None:
        if self._connections.pop(m.member_id, None):
            self._broadcast({"type": "left", "member_id": m.member_id})

    def move(self, member_id: str, presence: Presence) -> None:
        """Not a message, because positions should not wait until edits are stored."""
        if connection := self._connections.get(member_id):
            connection.presence = presence
            self._moved.add(member_id)
            if self._positions_due is None:
                pause = min(MOST_SECONDS, SECONDS_PER_PERSON * len(self._connections))
                self._positions_due = asyncio.get_running_loop().call_at(
                    self._positions_sent + pause, self._send_positions
                )

    def _send_positions(self) -> None:
        self._positions_due = None
        self._positions_sent = asyncio.get_running_loop().time()
        moved = {i: c.presence.model_dump() for i in self._moved if (c := self._connections.get(i))}
        self._moved.clear()
        if not moved:
            return
        text = compact({"type": "positions", "members": moved})
        for member_id, connection in self._connections.items():
            # Nobody needs to hear about just themselves, or about old positions later on.
            if moved.keys() != {member_id} and not connection.is_behind:
                connection.send_text(text)

    async def _resync(self, m: Resync) -> None:
        if connection := self._connections.get(m.member_id):
            await self._welcome(connection)

    async def _disconnect(self, m: Disconnect) -> None:
        for connection in self._connections.values():
            if m.user_id in (None, connection.user_id):
                connection.close()

    async def _snapshot(self, _: Snapshot) -> dict[str, Any]:
        return json.loads(await self._current_document())

    async def _keep(self, m: Keep) -> None:
        await self._save()
        async with self._sessions.begin() as db:
            version = await db.get(Version, (self.project_id, self._saved_revision))
            if version is None:
                await versions.keep_saved(db, self.project_id, m.name)
            elif m.name:
                version.name = m.name

    async def _apply_all(self) -> None:
        """Applies the edits at the front of the queue. They are stored together, and only then is
        anybody told about any of them."""
        while len(self._taken) < EDITS_AT_ONCE and not self.inbox.empty():
            self._taken.append(self.inbox.get_nowait())
            if not isinstance(self._taken[-1][0], Apply):
                break
        rows: list[Edit] = []
        after: list[Callable[[], None]] = []
        count = 0
        for m, future in self._taken:
            if not isinstance(m, Apply):
                break
            count += 1
            sender = self._connections.get(m.member_id or "")
            if m.member_id is not None and (sender is None or not sender.can_edit):
                after.append(partial(answer, future, None))
                if sender:
                    after.append(partial(self._reject, sender, m, "you can only view this project"))
                continue
            if m.request_id in self._known:
                after.append(partial(answer, future, None))
                if sender:
                    duplicate = {"type": "duplicate", "request_id": m.request_id}
                    after.append(partial(sender.send, duplicate))
                continue
            assert self._engine  # noqa: S101
            try:
                command = await self._engine.request_text("apply", command=m.command)
            except EngineError as e:
                after.append(partial(answer, future, None if sender else e))
                if sender:
                    after.append(partial(self._reject, sender, m, str(e)))
                continue
            revision = self._revision + len(rows) + 1
            self._known[m.request_id] = revision
            edit = {"revision": revision, "request_id": m.request_id, "author": m.author}
            rows.append(Edit(project_id=self.project_id, command=command, **edit))
            head = compact({"type": "applied", **edit})
            after.append(partial(self._broadcast_text, f'{head[:-1]},"command":{command}}}'))
            after.append(partial(answer, future, None))
        if rows:
            async with self._sessions.begin() as db:
                db.add_all(rows)
            self._last_edit = time.monotonic()
            if not self._unsaved:
                self._first_unsaved = self._last_edit
            self._revision += len(rows)
        del self._taken[:count]
        for tell in after:
            tell()

    @staticmethod
    def _reject(sender: Connection, m: Apply, error: str) -> None:
        sender.send({"type": "rejected", "request_id": m.request_id, "error": error})


class ActorSystem:
    """Finds or starts the actor of a project."""

    def __init__(self, settings: Settings, sessions: async_sessionmaker[AsyncSession]) -> None:
        self._settings = settings
        self._sessions = sessions
        self._actors: dict[str, tuple[ProjectActor, asyncio.Task[None]]] = {}
        self._ending: set[asyncio.Task[None]] = set()

    def ask(self, project_id: str, message: Message) -> asyncio.Future[Any]:
        """Like `tell`, for messages that have an answer."""
        future: asyncio.Future[Any] = asyncio.get_running_loop().create_future()
        # Nobody has to wait for the answer.
        future.add_done_callback(lambda f: f.cancelled() or f.exception())
        self._queue(project_id, (message, future))
        return future

    def tell(self, project_id: str, message: Message) -> None:
        """Queues a message right away, so messages from one caller keep their order."""
        self._queue(project_id, (message, None))

    def move(self, project_id: str, member_id: str, presence: Presence) -> None:
        if entry := self._actors.get(project_id):
            entry[0].move(member_id, presence)

    def _queue(self, project_id: str, entry: Entry) -> None:
        if project_id not in self._actors:
            actor = ProjectActor(project_id, self._settings, self._sessions, self._retire)
            self._actors[project_id] = (actor, asyncio.create_task(actor.run()))
        self._actors[project_id][0].inbox.put_nowait(entry)

    def disconnect(self, user_id: str) -> None:
        """Closes everything that a person has open. Who is still signed in connects again."""
        for project_id in self._actors:
            self.ask(project_id, Disconnect(user_id))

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
