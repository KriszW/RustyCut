"""Which language model the assistant uses."""

from sqlalchemy.ext.asyncio import AsyncSession

from .config import Settings
from .models import Setting
from .schemas import AssistantSettings

ASSISTANT = "assistant"


def _from_environment(settings: Settings) -> AssistantSettings:
    return AssistantSettings(
        base_url=settings.llm_base_url,
        model=settings.llm_model,
        api_key=settings.llm_api_key,
        pictures=settings.llm_pictures,
    )


async def _entered(db: AsyncSession) -> AssistantSettings | None:
    row = await db.get(Setting, ASSISTANT)
    return AssistantSettings.model_validate(row.value) if row else None


async def assistant_settings(settings: Settings, db: AsyncSession) -> AssistantSettings:
    """What was entered in the interface comes before the settings file."""
    return await _entered(db) or _from_environment(settings)


async def store_assistant(db: AsyncSession, assistant: AssistantSettings) -> None:
    await db.merge(Setting(name=ASSISTANT, value=assistant.model_dump()))
    await db.commit()


def assistant_environment(assistant: AssistantSettings) -> dict[str, str]:
    """How the editing engine gets to know the language model."""
    return {
        "RUSTYCUT_LLM_BASE_URL": assistant.base_url,
        "RUSTYCUT_LLM_MODEL": assistant.model,
        "RUSTYCUT_LLM_API_KEY": assistant.api_key,
        "RUSTYCUT_LLM_PICTURES": "true" if assistant.pictures else "",
    }
