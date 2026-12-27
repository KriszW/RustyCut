"""Settings that the administrator can change while the server is running."""

from typing import Any

from fastapi import APIRouter, HTTPException

from .assistant import assistant_environment, assistant_settings, store_assistant
from .deps import Admin, AppState, Db
from .engine import EngineError, run_cli
from .schemas import AssistantIn, AssistantOut, AssistantSettings, LocalModel, LocalModelIn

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


def _with_key(body: AssistantIn, current: AssistantSettings) -> AssistantSettings:
    key = body.api_key
    if key is None:
        # A key must not end up at another provider by accident.
        key = current.api_key if body.base_url == current.base_url else ""
    return AssistantSettings(**body.model_dump(exclude={"api_key"}), api_key=key)


async def _ask(app: AppState, *arguments: str, assistant: AssistantSettings | None = None) -> Any:
    """Runs a command that talks to a language model."""
    environment = assistant_environment(assistant or AssistantSettings())
    try:
        return await run_cli(app.settings, *arguments, environment=environment)
    except EngineError as e:
        raise HTTPException(502, str(e)) from e


@router.put("/settings/assistant", status_code=204)
async def set_assistant(body: AssistantIn, app: AppState, db: Db, admin: Admin) -> None:
    current = await assistant_settings(app.settings, db)
    await store_assistant(db, _with_key(body, current))


@router.post("/settings/assistant/check", status_code=204)
async def check_assistant(app: AppState, db: Db, admin: Admin) -> None:
    """Asks the model for a short answer, and repairs the address if only its end is missing."""
    current = await assistant_settings(app.settings, db)
    # Do not keep a database connection while the model thinks.
    await db.commit()
    found = await _ask(app, "check-assistant", assistant=current)
    if found["base_url"] != current.base_url:
        await store_assistant(db, current.model_copy(update={"base_url": found["base_url"]}))


@router.post("/settings/assistant/models")
async def list_models(body: AssistantIn, app: AppState, db: Db, admin: Admin) -> list[str]:
    """What the server with this address offers. Nothing is stored."""
    entered = _with_key(body, await assistant_settings(app.settings, db))
    await db.commit()
    return await _ask(app, "assistant-models", assistant=entered)


@router.get("/settings/assistant/local")
async def list_local_models(app: AppState, admin: Admin) -> list[LocalModel]:
    """The language models on the computer that runs this server."""
    return [LocalModel(**m) for m in await _ask(app, "local-models")]


@router.post("/settings/assistant/local", status_code=204)
async def use_local_model(body: LocalModelIn, app: AppState, db: Db, admin: Admin) -> None:
    """Gets one of them ready and uses it from now on. It has to be there already, because nobody
    could wait for the download."""
    await db.commit()
    models = await _ask(app, "local-models")
    there = [(m["program"], m["name"]) for m in models if m["gigabytes"] is None]
    if (body.program, body.name) not in there:
        raise HTTPException(404, "this model is not on the computer that runs the server")
    settings = await _ask(app, "use-local-model", body.program, body.name)
    await store_assistant(db, AssistantSettings(**settings))
