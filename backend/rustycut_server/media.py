"""Uploading media in resumable pieces, and serving it."""

import asyncio
import contextlib
import re
import unicodedata
from collections import defaultdict
from pathlib import Path
from typing import Literal

from fastapi import APIRouter, HTTPException, Request
from fastapi.responses import FileResponse
from sqlalchemy import select

from .actors import Apply, Snapshot
from .deps import Access, App, AppState, Db, Editor
from .engine import EngineError, run_cli
from .models import MediaFile, Upload, new_id
from .schemas import UploadIn, UploadOut
from .security import media_query_valid

router = APIRouter(tags=["media"])

MEDIA_TYPES = {
    ".mp4": "video/mp4",
    ".m4v": "video/mp4",
    ".mov": "video/quicktime",
    ".mkv": "video/x-matroska",
    ".webm": "video/webm",
    ".avi": "video/x-msvideo",
    ".mts": "video/mp2t",
    ".m2ts": "video/mp2t",
    ".mpg": "video/mpeg",
    ".mpeg": "video/mpeg",
    ".mp3": "audio/mpeg",
    ".wav": "audio/wav",
    ".m4a": "audio/mp4",
    ".aac": "audio/aac",
    ".flac": "audio/flac",
    ".ogg": "audio/ogg",
    ".opus": "audio/ogg",
    ".png": "image/png",
    ".jpg": "image/jpeg",
    ".jpeg": "image/jpeg",
    ".webp": "image/webp",
    ".bmp": "image/bmp",
}

_upload_locks: defaultdict[str, asyncio.Lock] = defaultdict(asyncio.Lock)


def safe_name(name: str) -> str:
    """A plain file name that is valid on every system."""
    name = unicodedata.normalize("NFC", re.split(r"[/\\]", name)[-1])
    name = re.sub(r'[\x00-\x1f\x7f<>:"|?*]', "_", name).strip(". ")
    stem, extension = Path(name).stem, Path(name).suffix.lower()
    if extension not in MEDIA_TYPES:
        raise HTTPException(415, "This type of file is not supported.")
    return f"{stem[:100].strip('. ') or 'media'}{extension}"


def _partial(app: App, upload: Upload) -> Path:
    return app.settings.uploads_dir / upload.id


def _received(app: App, upload: Upload) -> int:
    file = _partial(app, upload)
    return file.stat().st_size if file.exists() else 0


async def _missing_asset(app: App, project_id: str, asset_id: str) -> dict:
    document = await app.actors.ask(project_id, Snapshot())
    for asset in document["assets"]:
        if asset["id"] == asset_id and asset["missing"]:
            return asset
    raise HTTPException(409, "This project is not waiting for that file.")


@router.post("/projects/{project_id}/uploads", status_code=201)
async def start_upload(body: UploadIn, app: AppState, db: Db, access: Editor) -> UploadOut:
    """Repeating the request for the same file continues an interrupted upload."""
    name = safe_name(body.file_name)
    asset_id = body.asset_id
    if asset_id:
        await _missing_asset(app, access.project.id, asset_id)
    else:
        # A file with the name of a missing one is what the project is waiting for.
        document = await app.actors.ask(access.project.id, Snapshot())
        missing = {a["path"].split("/")[-1]: a["id"] for a in document["assets"] if a["missing"]}
        asset_id = missing.get(name)
    if body.size > app.settings.max_upload_gb * 1e9:
        raise HTTPException(413, f"Files can have at most {app.settings.max_upload_gb:g} GB.")
    upload = await db.scalar(
        select(Upload).where(
            Upload.project_id == access.project.id,
            Upload.user_id == access.user.id,
            Upload.file_name == name,
            Upload.size == body.size,
            Upload.asset_id == asset_id,
        )
    )
    if upload is None:
        upload = Upload(
            project_id=access.project.id,
            user_id=access.user.id,
            file_name=name,
            size=body.size,
            asset_id=asset_id,
        )
        db.add(upload)
        await db.commit()
    return UploadOut(id=upload.id, received=_received(app, upload), size=upload.size)


@router.put("/projects/{project_id}/uploads/{upload_id}")
async def upload_piece(
    upload_id: str, offset: int, request: Request, app: AppState, db: Db, access: Editor
) -> UploadOut:
    upload = await db.get(Upload, upload_id)
    if upload is None or upload.project_id != access.project.id or upload.user_id != access.user.id:
        raise HTTPException(404, "Upload not found.")
    lock = _upload_locks[upload_id]
    if lock.locked():
        raise HTTPException(409, "Another piece of this file is still arriving.")
    # Do not keep a database connection while a slow client sends its data.
    await db.commit()
    async with lock:
        received = _received(app, upload)
        if offset != received:
            raise HTTPException(409, f"Continue at position {received}.")
        with _partial(app, upload).open("ab") as file:
            async for piece in request.stream():
                received += len(piece)
                if received > upload.size:
                    file.truncate(offset)
                    raise HTTPException(413, "The file is larger than announced.")
                await asyncio.to_thread(file.write, piece)
        if received < upload.size:
            return UploadOut(id=upload.id, received=received, size=upload.size)
        asset = await _finish(app, db, access, upload)
    _upload_locks.pop(upload_id, None)
    return UploadOut(id=upload_id, received=received, size=received, asset=asset)


def _reserve(folder: Path, file_name: str, taken: set[str]) -> str:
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


async def _finish(app: App, db: Db, access: Access, upload: Upload) -> dict:
    """Checks the file and makes it part of the project."""
    project_id = access.project.id
    folder = app.settings.projects_dir / project_id
    known = None
    if upload.asset_id:
        known = await _missing_asset(app, project_id, upload.asset_id)
        # The engine only accepts paths that stay inside the folder.
        path = known["path"]
        (folder / path).parent.mkdir(parents=True, exist_ok=True)
    else:
        document = await app.actors.ask(project_id, Snapshot())
        path = _reserve(folder, upload.file_name, {a["path"] for a in document["assets"]})
    target = folder / path
    partial = _partial(app, upload)
    await db.delete(upload)
    await db.commit()
    # Checked before it gets its final name, so a bad file never becomes part of a project.
    checked = partial.with_suffix(target.suffix)
    partial.replace(checked)
    try:
        asset = await run_cli(app.settings, "probe", str(checked), f"--relative={path}")
    except EngineError as e:
        checked.unlink(missing_ok=True)
        if not known:
            target.unlink(missing_ok=True)
        raise HTTPException(422, "This file is damaged or not a supported format.") from e
    checked.replace(target)
    asset |= {
        "id": known["id"] if known else f"ast_{new_id()[:12]}",
        "name": known["name"] if known else path,
    }
    media = MediaFile(asset_id=asset["id"], project_id=project_id, path=path, kind=asset["kind"])
    db.add(media)
    await db.commit()
    command = {"op": "update_asset" if known else "add_asset", "asset": asset}
    try:
        await app.actors.ask(project_id, Apply(command=command, author=access.user.name))
    except EngineError as e:
        target.unlink(missing_ok=True)
        await db.delete(media)
        await db.commit()
        raise HTTPException(409, f"This file cannot be added: {e}") from e
    app.jobs.prepare_media(project_id, asset["id"], target, folder / ".rustycut")
    return asset


@router.get("/projects/{project_id}/media/{asset_id}/{variant}")
async def serve_media(
    project_id: str,
    asset_id: str,
    variant: Literal["original", "proxy", "thumbnail", "waveform"],
    expires: int,
    signature: str,
    app: AppState,
    db: Db,
) -> FileResponse:
    if not media_query_valid(app.settings.secret_key, project_id, expires, signature):
        raise HTTPException(403, "This link has expired.")
    media = await db.get(MediaFile, (project_id, asset_id))
    if media is None:
        raise HTTPException(404, "File not found.")
    folder = app.settings.projects_dir / project_id
    cache = folder / ".rustycut"
    original = folder / media.path, MEDIA_TYPES[Path(media.path).suffix.lower()]
    match variant:
        case "thumbnail":
            file, media_type = cache / f"{asset_id}-thumbnail.jpg", "image/jpeg"
        case "waveform":
            file, media_type = cache / f"{asset_id}-waveform", "application/octet-stream"
        case "proxy" if media.kind != "image":
            file, media_type = cache / f"{asset_id}-proxy.mp4", "video/mp4"
        case _:
            file, media_type = original
    if not file.is_file():
        raise HTTPException(404, "This file is not ready yet.")
    # The content behind an asset id never changes.
    headers = {"Cache-Control": "private, max-age=43200"}
    return FileResponse(file, media_type=media_type, headers=headers)
