"""Settings that the administrator can change while the server is running."""

from fastapi import APIRouter, HTTPException

from .assistant import assistant_environment, assistant_settings, store_assistant
from .deps import Admin, AppState, Db
from .engine import EngineError, run_cli
from .schemas import AssistantIn, AssistantOut, AssistantSettings

router = APIRouter(tags=["administration"])


@router.get("/settings/assistant")
async def get_assistant(app: AppState, db: Db, admin: Admin) -> AssistantOut:
    """The key is never sent back, only whether there is one."""
    current = await assistant_settings(app.settings, db)
    return AssistantOut(
        base_url=current.base_url,
        model=current.model,
        pictures=current.pictures,
        has_key=bool(current.api_key),
    )


@router.put("/settings/assistant", status_code=204)
async def set_assistant(body: AssistantIn, app: AppState, db: Db, admin: Admin) -> None:
    current = await assistant_settings(app.settings, db)
    key = body.api_key
    if key is None:
        # A key must not end up at another provider by accident.
        key = current.api_key if body.base_url == current.base_url else ""
    values = AssistantSettings(**body.model_dump(exclude={"api_key"}), api_key=key)
    await store_assistant(db, values)


@router.post("/settings/assistant/check", status_code=204)
async def check_assistant(app: AppState, db: Db, admin: Admin) -> None:
    """Asks the model for a short answer."""
    current = await assistant_settings(app.settings, db)
    # Do not keep a database connection while the model thinks.
    await db.commit()
    try:
        extra = assistant_environment(current)
        await run_cli(app.settings, "check-assistant", environment=extra)
    except EngineError as e:
        raise HTTPException(502, str(e)) from e
