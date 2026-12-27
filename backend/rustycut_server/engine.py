"""Runs the headless Rust editing library."""

import asyncio
import json
import os
import signal
from collections.abc import Callable
from pathlib import Path
from typing import Any

from .config import Settings

_LINE_LIMIT = 256 * 1024 * 1024
"""Projects are sent as a single line of JSON."""


class RawJson(str):
    """Text that is JSON already. Large projects are passed on without converting them, because
    that would hold up everybody on the server."""


def to_json(value: Any) -> str:
    return value if isinstance(value, RawJson) else json.dumps(value)


class EngineError(Exception):
    """The engine refused a request. The message is meant for users."""


class EngineCrashed(Exception):
    pass


class Engine:
    """One project held in memory by its own process."""

    def __init__(self, process: asyncio.subprocess.Process) -> None:
        self._process = process

    @classmethod
    async def start(cls, settings: Settings) -> "Engine":
        return cls(
            await asyncio.create_subprocess_exec(
                settings.cli,
                "engine",
                stdin=asyncio.subprocess.PIPE,
                stdout=asyncio.subprocess.PIPE,
                limit=_LINE_LIMIT,
            )
        )

    async def request(self, method: str, **arguments: Any) -> Any:
        return json.loads(await self.request_text(method, **arguments))

    async def request_text(self, method: str, **arguments: Any) -> RawJson:
        """Only one request may be in progress at a time. Actors guarantee that."""
        assert self._process.stdin and self._process.stdout  # noqa: S101
        fields = {"method": method, **arguments}.items()
        line = "{" + ",".join(f'"{name}":{to_json(value)}' for name, value in fields) + "}\n"
        try:
            self._process.stdin.write(line.encode())
            await self._process.stdin.drain()
            answer = await self._process.stdout.readline()
        except (BrokenPipeError, ConnectionResetError) as e:
            raise EngineCrashed from e
        if not answer:
            raise EngineCrashed
        prefix = b'{"ok":'
        if not answer.startswith(prefix):
            raise EngineError(json.loads(answer)["error"])
        return RawJson(answer.rstrip()[len(prefix) : -1].decode())

    async def close(self) -> None:
        if self._process.stdin:
            self._process.stdin.close()
        try:
            await asyncio.wait_for(self._process.wait(), 5)
        except TimeoutError:
            self._process.kill()
            await self._process.wait()


async def run_cli(
    settings: Settings,
    *arguments: str,
    stdin: str | None = None,
    report: Callable[[dict[str, Any]], None] | None = None,
    temp: Path | None = None,
    environment: dict[str, str] | None = None,
) -> Any:
    """Runs one command and returns the JSON it prints. Cancelling the task stops the program.

    `report` hears about new steps and the progress in percent.
    """
    process = await asyncio.create_subprocess_exec(
        settings.cli,
        *arguments,
        stdin=asyncio.subprocess.PIPE if stdin is not None else asyncio.subprocess.DEVNULL,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
        limit=_LINE_LIMIT,
        env={
            **os.environ,
            "RUSTYCUT_MODELS_DIR": str(settings.models_dir),
            "RUSTYCUT_SKILLS_DIR": str(settings.skills_dir),
            "RUSTYCUT_TEMP_DIR": str(temp or settings.temp_dir),
            **(environment or {}),
        },
        # A separate group, so that FFmpeg can be stopped together with the program.
        start_new_session=os.name == "posix",
    )
    assert process.stdout and process.stderr  # noqa: S101
    error = ""

    async def read_messages() -> None:
        nonlocal error
        async for line in process.stderr:
            try:
                message = json.loads(line)
            except ValueError:
                message = {"error": line.decode(errors="replace").strip()}
            news = {name: message[name] for name in ("progress", "step") if name in message}
            if report and news:
                report(news)
            error = message.get("error", error)

    async def write_input() -> None:
        if stdin is not None and process.stdin:
            process.stdin.write(stdin.encode())
            await process.stdin.drain()
            process.stdin.close()

    try:
        output, *_ = await asyncio.gather(process.stdout.read(), read_messages(), write_input())
        code = await process.wait()
    except asyncio.CancelledError:
        await _kill(process)
        await process.wait()
        raise
    if code != 0:
        raise EngineError(error or f"the editing engine stopped with code {code}")
    return json.loads(output) if output.strip() else None


async def _kill(process: asyncio.subprocess.Process) -> None:
    """Stops a program together with the FFmpeg it started."""
    if process.returncode is not None:
        return
    if os.name == "posix":
        os.killpg(process.pid, signal.SIGKILL)
        return
    killer = await asyncio.create_subprocess_exec(
        "taskkill",
        *("/F", "/T", "/PID", str(process.pid)),
        stdout=asyncio.subprocess.DEVNULL,
        stderr=asyncio.subprocess.DEVNULL,
    )
    await killer.wait()
