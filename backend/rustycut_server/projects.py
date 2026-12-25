"""Projects, the people in them, and jobs."""

import asyncio
import shutil
from datetime import timedelta
from typing import Annotated

from fastapi import APIRouter, Depends, HTTPException
from fastapi.responses import FileResponse
from sqlalchemy import delete, select

from .actors import Disconnect
from .deps import App, AppState, CurrentUser, Db, Editor, Owner, Viewer
from .engine import Engine, EngineError
from .jobs import EXPORT_TYPES, export_file
from .models import Job, MediaFile, Member, Project, User, Version, now
from .schemas import (
    DeletedProject,
    JobIn,
    JobOut,
    MediaStatus,
    MemberIn,
    MemberOut,
    ProjectAccess,
    ProjectIn,
    ProjectOut,
)
from .security import media_query, media_query_valid

router = APIRouter(tags=["projects"])


def _out(project: Project, role: str) -> ProjectOut:
    return ProjectOut(
        id=project.id,
        name=project.name,
        kind=project.kind,
        role=role,
        updated_at=project.updated_at,
    )


@router.get("/projects")
async def list_projects(db: Db, user: CurrentUser) -> list[ProjectOut]:
    rows = await db.execute(
        select(Project, Member.role)
        .join(Member, Member.project_id == Project.id)
        .where(Member.user_id == user.id, Project.deleted_at.is_(None))
        .order_by(Project.updated_at.desc())
    )
    return [_out(project, role) for project, role in rows]


@router.post("/projects", status_code=201)
async def create_project(body: ProjectIn, app: AppState, db: Db, user: CurrentUser) -> ProjectOut:
    engine = await Engine.start(app.settings)
    try:
        if body.document is None:
            document = await engine.request("new", name=body.name, kind=body.kind)
        else:
            for asset in body.document.get("assets", []):
                asset["missing"] = True
            # Opening checks the whole document.
            await engine.request("open", project=body.document)
            document = await engine.request("snapshot")
    except (EngineError, AttributeError, TypeError) as e:
        raise HTTPException(422, f"This project cannot be imported: {e}") from e
    finally:
        await engine.close()
    project = Project(
        name=document["name"], kind=document["kind"], document=document, updated_at=now()
    )
    db.add(project)
    await db.flush()
    db.add(Member(project_id=project.id, user_id=user.id, role="owner"))
    if body.document is not None:
        db.add(Version(project_id=project.id, revision=0, document=document))
    (app.settings.projects_dir / project.id).mkdir()
    await db.commit()
    return _out(project, "owner")


@router.get("/projects/{project_id}")
async def get_project(app: AppState, db: Db, access: Viewer) -> ProjectAccess:
    media = await db.scalars(select(MediaFile).where(MediaFile.project_id == access.project.id))
    return ProjectAccess(
        **_out(access.project, access.role).model_dump(),
        media_query=media_query(app.settings.secret_key, access.project.id),
        media=[MediaStatus.model_validate(m) for m in media],
    )


@router.delete("/projects/{project_id}", status_code=204)
async def delete_project(app: AppState, db: Db, access: Owner) -> None:
    """Moves the project to the trash."""
    access.project.deleted_at = now()
    # First, so that nobody can open it again.
    await db.commit()
    await app.jobs.cancel_project(access.project.id)
    await app.actors.stop(access.project.id)


async def deleted_project(project_id: str, db: Db, user: CurrentUser) -> Project:
    member = await db.get(Member, (project_id, user.id))
    project = await db.get(Project, project_id) if member and member.role == "owner" else None
    if project is None or project.deleted_at is None:
        raise HTTPException(404, "This project is not in the trash.")
    return project


Deleted = Annotated[Project, Depends(deleted_project)]


@router.get("/trash")
async def list_trash(app: AppState, db: Db, user: CurrentUser) -> list[DeletedProject]:
    projects = await db.scalars(
        select(Project)
        .join(Member, Member.project_id == Project.id)
        .where(Member.user_id == user.id, Member.role == "owner", Project.deleted_at.is_not(None))
        .order_by(Project.deleted_at.desc())
    )
    kept = timedelta(days=app.settings.trash_days)
    return [
        DeletedProject(**_out(p, "owner").model_dump(), gone_at=p.deleted_at + kept)
        for p in projects
        if p.deleted_at
    ]


@router.post("/trash/{project_id}/restore", status_code=204)
async def restore_project(db: Db, project: Deleted) -> None:
    project.deleted_at = None
    await db.commit()


@router.delete("/trash/{project_id}", status_code=204)
async def delete_for_good(app: AppState, project: Deleted) -> None:
    await _erase(app, project.id)


async def _erase(app: App, project_id: str) -> None:
    async with app.sessions.begin() as db:
        exports = (await db.scalars(select(Job.id).where(Job.project_id == project_id))).all()
        await db.execute(delete(Project).where(Project.id == project_id))
    for job_id in exports:
        if file := export_file(app.settings, job_id):
            file.unlink(missing_ok=True)
    folder = app.settings.projects_dir / project_id
    await asyncio.to_thread(shutil.rmtree, folder, ignore_errors=True)


async def empty_trash(app: App) -> None:
    """Deletes what has been in the trash for too long."""
    oldest = now() - timedelta(days=app.settings.trash_days)
    async with app.sessions() as db:
        old = (await db.scalars(select(Project.id).where(Project.deleted_at < oldest))).all()
    for project_id in old:
        await _erase(app, project_id)


@router.get("/projects/{project_id}/members")
async def list_members(db: Db, access: Viewer) -> list[MemberOut]:
    rows = await db.execute(
        select(User, Member.role)
        .join(Member, Member.user_id == User.id)
        .where(Member.project_id == access.project.id)
        .order_by(User.name)
    )
    return [MemberOut(user_id=u.id, name=u.name, email=u.email, role=role) for u, role in rows]


@router.post("/projects/{project_id}/members", status_code=201)
async def add_member(body: MemberIn, app: AppState, db: Db, access: Owner) -> MemberOut:
    user = await db.scalar(select(User).where(User.email == body.email))
    if user is None:
        raise HTTPException(404, "Nobody with this email has an account here yet.")
    member = await db.get(Member, (access.project.id, user.id))
    if member and member.role == "owner":
        raise HTTPException(409, "The owner is already part of the project.")
    if member:
        member.role = body.role
    else:
        db.add(Member(project_id=access.project.id, user_id=user.id, role=body.role))
    await db.commit()
    _reconnect(app, access.project.id, user.id)
    return MemberOut(user_id=user.id, name=user.name, email=user.email, role=body.role)


@router.delete("/projects/{project_id}/members/{user_id}", status_code=204)
async def remove_member(user_id: str, app: AppState, db: Db, access: Viewer) -> None:
    """The owner can remove anybody else. Everybody else can only leave."""
    if access.role != "owner" and user_id != access.user.id:
        raise HTTPException(403, "Only the owner of the project can do this.")
    member = await db.get(Member, (access.project.id, user_id))
    if member is None:
        raise HTTPException(404, "This person is not part of the project.")
    if member.role == "owner":
        raise HTTPException(409, "The owner cannot leave the project.")
    await db.delete(member)
    await db.commit()
    _reconnect(app, access.project.id, user_id)


def _reconnect(app: AppState, project_id: str, user_id: str) -> None:
    """Makes open windows sign in again, so changed permissions apply at once."""
    if app.actors.is_running(project_id):
        app.actors.ask(project_id, Disconnect(user_id))


@router.post("/projects/{project_id}/jobs", status_code=202)
async def start_job(body: JobIn, app: AppState, db: Db, access: Editor) -> JobOut:
    job = Job(project_id=access.project.id, user_id=access.user.id, kind=body.kind)
    db.add(job)
    await db.commit()
    app.jobs.start(job, body.options)
    return JobOut.model_validate(job)


async def _job(db: Db, access: Viewer, job_id: str) -> Job:
    job = await db.get(Job, job_id)
    if job is None or job.project_id != access.project.id:
        raise HTTPException(404, "Job not found.")
    return job


@router.get("/projects/{project_id}/jobs")
async def list_jobs(db: Db, access: Viewer) -> list[JobOut]:
    jobs = await db.scalars(
        select(Job)
        .where(
            Job.project_id == access.project.id,
            Job.kind.not_in(["assistant", "clip_tool"]),
        )
        .order_by(Job.created_at.desc())
        .limit(20)
    )
    return [JobOut.model_validate(j) for j in jobs]


@router.get("/projects/{project_id}/jobs/{job_id}")
async def get_job(job_id: str, db: Db, access: Viewer) -> JobOut:
    return JobOut.model_validate(await _job(db, access, job_id))


@router.delete("/projects/{project_id}/jobs/{job_id}", status_code=204)
async def cancel_job(job_id: str, app: AppState, db: Db, access: Editor) -> None:
    app.jobs.cancel((await _job(db, access, job_id)).id)


@router.get("/projects/{project_id}/jobs/{job_id}/file")
async def download_export(
    project_id: str, job_id: str, expires: int, signature: str, app: AppState, db: Db
) -> FileResponse:
    if not media_query_valid(app.settings.secret_key, project_id, expires, signature):
        raise HTTPException(403, "This link has expired.")
    job = await db.get(Job, job_id)
    if job is None or job.project_id != project_id or job.kind != "export" or job.status != "done":
        raise HTTPException(404, "Export not found.")
    file = export_file(app.settings, job.id)
    if file is None:
        raise HTTPException(410, "This export was cleaned up. Export the video again.")
    project = await db.get(Project, project_id)
    name = "".join(c for c in (project.name if project else "") if c.isalnum() or c in " -_")
    return FileResponse(
        file,
        media_type=EXPORT_TYPES[file.suffix[1:]],
        filename=f"{name.strip() or 'video'}{file.suffix}",
    )
