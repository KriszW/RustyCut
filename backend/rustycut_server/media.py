"""Uploading media in resumable pieces, and serving it."""

import asyncio
import re
import unicodedata
from collections import defaultdict
from pathlib import Path
from typing import Literal

from fastapi import APIRouter, HTTPException, Request
from fastapi.responses import FileResponse
from sqlalchemy import select

from .actors import Apply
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


@router.post("/projects/{project_id}/uploads", status_code=201)
async def start_upload(body: UploadIn, app: AppState, db: Db, access: Editor) -> UploadOut:
    """Repeating the request for the same file continues an interrupted upload."""
    name = safe_name(body.file_name)
    if body.size > app.settings.max_upload_gb * 1e9:
        raise HTTPException(413, f"Files can have at most {app.settings.max_upload_gb:g} GB.")
    upload = await db.scalar(
        select(Upload).where(
            Upload.project_id == access.project.id,
            Upload.user_id == access.user.id,
            Upload.file_name == name,
            Upload.size == body.size,
        )
    )
    if upload is None:
        upload = Upload(
            project_id=access.project.id,
            user_id=access.user.id,
            file_name=name,
            size=body.size,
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


async def _finish(app: App, db: Db, access: Access, upload: Upload) -> dict:
    """Checks the file and makes it part of the project."""
    folder = app.settings.projects_dir / access.project.id
    partial = _partial(app, upload)
    stem, extension = Path(upload.file_name).stem, Path(upload.file_name).suffix
    # The name is reserved by creating the file, so two uploads never get the same one.
    number = 1
    while True:
        name = upload.file_name if number == 1 else f"{stem} ({number}){extension}"
        target = folder / name
        try:
            target.touch(exist_ok=False)
            break
        except FileExistsError:
            number += 1
    partial.replace(target)
    project_id = access.project.id
    try:
        asset = await run_cli(app.settings, "probe", str(target), f"--relative={name}")
        asset["id"] = f"ast_{new_id()[:12]}"
        media = MediaFile(
            asset_id=asset["id"], project_id=project_id, path=name, kind=asset["kind"]
        )
        db.add(media)
        await db.delete(upload)
        await db.commit()
        await app.actors.ask(
            project_id, Apply(command={"op": "add_asset", "asset": asset}, author=access.user.name)
        )
    except EngineError as e:
        target.unlink(missing_ok=True)
        if not await db.get(Upload, upload.id):
            await db.delete(media)
        else:
            await db.delete(upload)
        await db.commit()
        raise HTTPException(422, "This file is damaged or not a supported format.") from e
    app.jobs.prepare_media(project_id, asset["id"], target, folder / ".rustycut")
    return asset


@router.get("/projects/{project_id}/media/{asset_id}/{variant}")
async def serve_media(
    project_id: str,
    asset_id: str,
    variant: Literal["original", "proxy", "thumbnail"],
    expires: int,
    signature: str,
    app: AppState,
    db: Db,
) -> FileResponse:
    if not media_query_valid(app.settings.secret_key, project_id, expires, signature):
        raise HTTPException(403, "This link has expired.")
    media = await db.get(MediaFile, asset_id)
    if media is None or media.project_id != project_id:
        raise HTTPException(404, "File not found.")
    folder = app.settings.projects_dir / project_id
    cache = folder / ".rustycut"
    original = folder / media.path, MEDIA_TYPES[Path(media.path).suffix.lower()]
    match variant:
        case "thumbnail":
            file, media_type = cache / f"{asset_id}-thumbnail.jpg", "image/jpeg"
        case "proxy" if media.kind != "image":
            file, media_type = cache / f"{asset_id}-proxy.mp4", "video/mp4"
        case _:
            file, media_type = original
    if not file.is_file():
        raise HTTPException(404, "This file is not ready yet.")
    # The content behind an asset id never changes.
    headers = {"Cache-Control": "private, max-age=43200"}
    return FileResponse(file, media_type=media_type, headers=headers)
