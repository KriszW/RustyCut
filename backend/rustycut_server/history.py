"""Looking at earlier versions of a project."""

from fastapi import APIRouter, HTTPException, Response
from sqlalchemy import Text, cast, select

from .actors import Keep
from .deps import AppState, Db, Editor, Viewer
from .models import Version
from .schemas import VersionIn, VersionOut

router = APIRouter(tags=["versions"])


@router.get("/projects/{project_id}/versions")
async def list_versions(db: Db, access: Viewer) -> list[VersionOut]:
    rows = await db.execute(
        select(Version.revision, Version.name, Version.created_at)
        .where(Version.project_id == access.project.id)
        .order_by(Version.revision.desc())
    )
    return [
        VersionOut(id=str(revision), name=name, at=int(at.timestamp() * 1000))
        for revision, name, at in rows
    ]


@router.post("/projects/{project_id}/versions", status_code=204)
async def keep_version(body: VersionIn, app: AppState, access: Editor) -> None:
    """Keeps the project as it is now."""
    await app.actors.ask(access.project.id, Keep(body.name))


@router.get("/projects/{project_id}/versions/{revision}")
async def read_version(revision: int, db: Db, access: Viewer) -> Response:
    """The whole document. Going back to it is an ordinary edit, which the client makes."""
    document = await db.scalar(
        select(cast(Version.document, Text)).where(
            Version.project_id == access.project.id, Version.revision == revision
        )
    )
    if document is None:
        raise HTTPException(404, "This version does not exist any more.")
    return Response(document, media_type="application/json")
