"""The WebSocket that connects a client to the actor of a project."""

import asyncio
import contextlib

from fastapi import APIRouter, WebSocket, WebSocketDisconnect
from pydantic import ValidationError

from .actors import Apply, Connection, Join, Leave, Move, ProjectGone, Resync
from .deps import AppState, find_access, user_for_token
from .schemas import (
    ApplyMessage,
    AuthMessage,
    PresenceMessage,
    ResyncMessage,
    client_message,
)

router = APIRouter()

NOT_ALLOWED = 4403
"""Tells the client not to try again."""
AUTH_SECONDS = 10


@router.websocket("/projects/{project_id}/live")
async def live(socket: WebSocket, project_id: str, app: AppState) -> None:
    await socket.accept()
    connection = await _authenticate(socket, project_id, app)
    if connection is None:
        await socket.close(NOT_ALLOWED)
        return
    app.actors.ask(project_id, Join(connection))
    receiver = asyncio.create_task(_receive(socket, project_id, connection, app))
    sender = asyncio.create_task(_send(socket, connection))
    try:
        await asyncio.wait([receiver, sender], return_when=asyncio.FIRST_COMPLETED)
    finally:
        # First, because everything that is awaited here may itself be cancelled.
        if app.actors.is_running(project_id):
            app.actors.ask(project_id, Leave(connection.member_id))
        for task in (receiver, sender):
            task.cancel()
        await asyncio.wait([receiver, sender])
        with contextlib.suppress(RuntimeError, WebSocketDisconnect):
            await socket.close()


async def _authenticate(socket: WebSocket, project_id: str, app: AppState) -> Connection | None:
    """The token comes in the first message, because addresses end up in log files."""
    try:
        text = await asyncio.wait_for(socket.receive_text(), AUTH_SECONDS)
        message = client_message.validate_json(text)
    except (TimeoutError, ValidationError, WebSocketDisconnect, KeyError):
        return None
    if not isinstance(message, AuthMessage):
        return None
    async with app.sessions() as db:
        user = await user_for_token(db, message.token)
        access = await find_access(db, project_id, user) if user else None
    if user is None or access is None:
        return None
    return Connection(user.id, user.name, can_edit=access.role != "viewer")


async def _receive(
    socket: WebSocket, project_id: str, connection: Connection, app: AppState
) -> None:
    member_id = connection.member_id
    with contextlib.suppress(WebSocketDisconnect, ValidationError, KeyError, ProjectGone):
        while True:
            message = client_message.validate_json(await socket.receive_text())
            match message:
                case ApplyMessage():
                    app.actors.ask(
                        project_id,
                        Apply(
                            command=message.command,
                            request_id=message.request_id,
                            author=connection.name,
                            member_id=member_id,
                        ),
                    )
                case PresenceMessage():
                    app.actors.ask(project_id, Move(member_id, message.presence))
                case ResyncMessage():
                    app.actors.ask(project_id, Resync(member_id))


async def _send(socket: WebSocket, connection: Connection) -> None:
    with contextlib.suppress(WebSocketDisconnect, RuntimeError):
        while (message := await connection.outbox.get()) is not None:
            await socket.send_json(message)
