"""Long-running work: exports, smart edits, reels and the assistant."""

import asyncio
import contextlib
import json
import logging
import shutil
import tempfile
from pathlib import Path
from typing import Any

from sqlalchemy import delete, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from .actors import ActorSystem, Apply, Snapshot
from .assistant import assistant_environment, assistant_settings
from .config import Settings
from .engine import EngineError, run_cli
from .models import Job, MediaFile

log = logging.getLogger(__name__)

LABELS = {"smart_edit": "Smart edit", "reels": "Reels"}

EXPORT_TYPES = {
    "mp4": "video/mp4",
    "webm": "video/webm",
    "gif": "image/gif",
    "mp3": "audio/mpeg",
    "wav": "audio/wav",
}


def export_file(settings: Settings, job_id: str) -> Path | None:
    """The finished export of a job, unless it was cleaned up."""
    return next(settings.exports_dir.glob(f"{job_id}.*"), None)


def reserve_name(folder: Path, file_name: str, taken: set[str]) -> str:
    """Finds a free name. Creating the file makes sure that nobody else gets the same one."""
    stem, extension = Path(file_name).stem, Path(file_name).suffix
    number = 1
    while True:
        name = file_name if number == 1 else f"{stem} ({number}){extension}"
        number += 1
        if name in taken:
            continue
        with contextlib.suppress(FileExistsError):
            (folder / name).touch(exist_ok=False)
            return name


class JobRunner:
    def __init__(
        self,
        settings: Settings,
        sessions: async_sessionmaker[AsyncSession],
        actors: ActorSystem,
    ) -> None:
        self._settings = settings
        self._sessions = sessions
        self._actors = actors
        self._tasks: dict[str, tuple[str, asyncio.Task[None]]] = {}
        # The assistant mostly waits for the language model, so it does not queue behind exports.
        self._heavy = asyncio.Semaphore(settings.parallel_jobs)
        self._light = asyncio.Semaphore(8)

    async def recover(self) -> None:
        """Jobs do not survive a restart."""
        async with self._sessions.begin() as db:
            await db.execute(
                update(Job)
                .where(Job.status.in_(["queued", "running"]))
                .values(status="failed", error="The server was restarted.")
            )
            await db.execute(
                update(MediaFile).where(MediaFile.status == "preparing").values(status="failed")
            )

    def _start(self, key: str, project_id: str, work: Any) -> None:
        task = asyncio.create_task(work)
        self._tasks[key] = (project_id, task)
        task.add_done_callback(lambda _: self._tasks.pop(key, None))

    def start(self, job: Job, options: dict[str, Any]) -> None:
        self._start(job.id, job.project_id, self._run(job.id, job.project_id, job.kind, options))

    def prepare_media(self, project_id: str, asset_id: str, source: Path, cache: Path) -> None:
        self._start(
            f"media-{project_id}-{asset_id}",
            project_id,
            self._prepare(project_id, asset_id, source, cache),
        )

    def cancel(self, job_id: str) -> None:
        if entry := self._tasks.get(job_id):
            entry[1].cancel()

    async def cancel_project(self, project_id: str) -> None:
        tasks = [task for owner, task in self._tasks.values() if owner == project_id]
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)

    async def close(self) -> None:
        tasks = [task for _, task in self._tasks.values()]
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)

    async def _update(self, job_id: str, **values: Any) -> None:
        async with self._sessions.begin() as db:
            await db.execute(update(Job).where(Job.id == job_id).values(**values))

    async def _prepare(self, project_id: str, asset_id: str, source: Path, cache: Path) -> None:
        await asyncio.to_thread(cache.mkdir, exist_ok=True)
        try:
            async with self._heavy:
                await run_cli(
                    self._settings,
                    "prepare",
                    str(source),
                    "--thumbnail",
                    str(cache / f"{asset_id}-thumbnail.jpg"),
                    "--proxy",
                    str(cache / f"{asset_id}-proxy.mp4"),
                    "--waveform",
                    str(cache / f"{asset_id}-waveform"),
                )
            status = "ready"
        except EngineError:
            log.exception("cannot prepare %s", source)
            status = "failed"
        async with self._sessions.begin() as db:
            await db.execute(
                update(MediaFile)
                .where(MediaFile.project_id == project_id, MediaFile.asset_id == asset_id)
                .values(status=status)
            )

    async def _add_media(
        self, project_id: str, assets: list[dict[str, Any]], new_files: Path
    ) -> None:
        """Moves files that a tool made into the project folder and makes them part of it."""
        folder = self._settings.projects_dir / project_id
        for asset in assets:
            document = await self._actors.ask(project_id, Snapshot())
            source = new_files / asset["path"]
            # Somebody else can have used the name in the meantime.
            path = reserve_name(folder, asset["path"], {a["path"] for a in document["assets"]})
            asset["path"] = asset["name"] = path
            target = folder / path
            key = {"asset_id": asset["id"], "project_id": project_id}
            try:
                await asyncio.to_thread(shutil.move, source, target)
                async with self._sessions.begin() as db:
                    db.add(MediaFile(**key, path=path, kind=asset["kind"]))
                command = {"op": "add_asset", "asset": asset}
                await self._actors.ask(project_id, Apply(command=command, author="Clip tool"))
            except BaseException:
                target.unlink(missing_ok=True)
                async with self._sessions.begin() as db:
                    await db.execute(delete(MediaFile).filter_by(**key))
                raise
            self.prepare_media(project_id, asset["id"], target, folder / ".rustycut")

    async def _run(self, job_id: str, project_id: str, kind: str, options: dict[str, Any]) -> None:
        try:
            async with self._light if kind == "assistant" else self._heavy:
                await self._update(job_id, status="running")
                result = await self._work(job_id, project_id, kind, options)
            await self._update(job_id, status="done", progress=100, result=result)
        except asyncio.CancelledError:
            await self._update(job_id, status="cancelled")
            raise
        except EngineError as e:
            await self._update(job_id, status="failed", error=str(e)[:2000])
        except Exception:
            log.exception("job %s failed", job_id)
            await self._update(job_id, status="failed", error="Something went wrong on the server.")

    async def _work(
        self, job_id: str, project_id: str, kind: str, options: dict[str, Any]
    ) -> dict[str, Any] | None:
        document = await self._actors.ask(project_id, Snapshot())
        async with self._sessions() as db:
            assistant = await assistant_settings(self._settings, db)
        reports: asyncio.Queue[dict[str, Any] | None] = asyncio.Queue()

        async def store_progress() -> None:
            finished = False
            while not finished:
                batch = [await reports.get()]
                while not reports.empty():
                    batch.append(reports.get_nowait())
                finished = batch[-1] is None
                latest: dict[str, Any] = {}
                for news in batch:
                    latest.update(news or {})
                if latest:
                    await self._update(job_id, **latest)

        # Also holds the files of the renderer. It is removed even if that had to be killed.
        with tempfile.TemporaryDirectory(
            dir=self._settings.temp_dir, ignore_cleanup_errors=True
        ) as temp:
            state = Path(temp) / "project.json"
            state.write_text(json.dumps(document), encoding="utf-8")
            target = [str(self._settings.projects_dir / project_id), "--state", str(state)]
            new_files = Path(temp) / "new"
            new_files.mkdir()
            stdin = None
            match kind:
                case "export":
                    extension = options.get("format") or "mp4"
                    if extension not in EXPORT_TYPES:
                        raise EngineError("this export format is not known")
                    output = self._settings.exports_dir / f"{job_id}.{extension}"
                    arguments = ["export", *target, "--output", str(output)]
                    for name in ("sequence", "quality", "format", "size", "fps"):
                        if value := options.get(name):
                            arguments.append(f"--{name}={value}")
                case "assistant":
                    arguments = ["assistant", *target, f"--new-files={new_files}", "-"]
                    stdin = json.dumps(options)
                case "clip_tool":
                    arguments = ["clip-tool", *target, f"--new-files={new_files}"]
                    arguments.append(json.dumps(options))
                case "smart_edit":
                    arguments = ["smart-edit", *target, "--options", json.dumps(options)]
                case _:
                    arguments = ["reels", *target, "--options", json.dumps(options)]
            writer = asyncio.create_task(store_progress())
            try:
                result = await run_cli(
                    self._settings,
                    *arguments,
                    stdin=stdin,
                    report=reports.put_nowait,
                    temp=Path(temp),
                    environment=assistant_environment(assistant),
                )
            finally:
                reports.put_nowait(None)
                await writer
            if kind in ("assistant", "clip_tool"):
                await self._add_media(project_id, result["assets"], new_files)
        if kind == "export":
            return None
        if kind in ("assistant", "clip_tool"):
            # The client applies the edits itself, which makes them part of its undo history.
            return result
        await self._actors.ask(project_id, Apply(command=result["command"], author=LABELS[kind]))
        command = result["command"]
        added = command["commands"] if command["op"] == "batch" else [command]
        ids = [c["sequence"]["id"] for c in added if c["op"] == "add_sequence"]
        return {"sequence_ids": ids}
