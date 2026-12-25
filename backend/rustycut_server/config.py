"""Settings, read from environment variables that start with RUSTYCUT_."""

import os
import secrets
import shutil
from pathlib import Path

from pydantic_settings import BaseSettings, SettingsConfigDict


class Settings(BaseSettings):
    model_config = SettingsConfigDict(env_prefix="RUSTYCUT_", extra="ignore")

    data_dir: Path = Path("data")
    database_url: str = ""
    """Defaults to an SQLite file in the data folder."""
    secret_key: str = ""
    """Signs media links. Generated and stored in the data folder if empty."""
    cli: str = "rustycut"
    """The headless editing program."""
    web_dir: Path | None = None
    """Folder with the built web interface."""
    cors_origins: list[str] = [
        # The desktop and mobile apps.
        "tauri://localhost",
        "http://tauri.localhost",
        "https://tauri.localhost",
    ]
    max_upload_gb: float = 20
    parallel_jobs: int = 1
    export_days: int = 7
    session_days: int = 30
    trash_days: int = 30
    """Deleted projects can be restored for this long."""
    llm_base_url: str = ""
    llm_model: str = ""
    llm_api_key: str = ""
    llm_pictures: bool = False
    """Whether the assistant may look at pictures from the videos."""

    @property
    def projects_dir(self) -> Path:
        return self.data_dir / "projects"

    @property
    def uploads_dir(self) -> Path:
        return self.data_dir / "uploads"

    @property
    def exports_dir(self) -> Path:
        return self.data_dir / "exports"

    @property
    def temp_dir(self) -> Path:
        """Next to the exports, so finished files can be moved instead of copied."""
        return self.data_dir / "temp"

    @property
    def models_dir(self) -> Path:
        return self.data_dir / "models"

    @property
    def has_speech_model(self) -> bool:
        """The editing engine decides which one is used."""
        if path := os.environ.get("RUSTYCUT_WHISPER_MODEL"):
            return Path(path).is_file()
        return any(self.models_dir.glob("ggml-*.bin"))

    @property
    def skills_dir(self) -> Path:
        path = os.environ.get("RUSTYCUT_SKILLS_DIR")
        return Path(path) if path else self.data_dir / "skills"

    def locate(self) -> None:
        """Fills in where everything is stored."""
        self.data_dir = self.data_dir.resolve()
        if not self.database_url:
            self.database_url = f"sqlite+aiosqlite:///{(self.data_dir / 'rustycut.db').as_posix()}"

    def prepare(self) -> None:
        """Gets the data folder ready for a server that starts."""
        self.locate()
        # Left behind by jobs that were running when the server stopped.
        shutil.rmtree(self.temp_dir, ignore_errors=True)
        for folder in (
            self.projects_dir,
            self.uploads_dir,
            self.exports_dir,
            self.skills_dir,
            self.temp_dir,
        ):
            folder.mkdir(parents=True, exist_ok=True)
        if not self.secret_key:
            file = self.data_dir / "secret.key"
            if not file.exists():
                file.touch(mode=0o600)
                file.write_text(secrets.token_urlsafe(48))
            self.secret_key = file.read_text().strip()
