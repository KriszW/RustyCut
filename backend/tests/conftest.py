"""Tests run against the real editing engine. Build it first: cargo build -p rustycut-cli.

They use SQLite. To use Postgres, set RUSTYCUT_TEST_DATABASE_URL to a database that only exists for
tests: everything in it is deleted.
"""

import asyncio
import os
import shutil
import subprocess
import time
from collections.abc import Iterator
from pathlib import Path

import pytest
from fastapi.testclient import TestClient
from sqlalchemy.ext.asyncio import create_async_engine
from starlette.websockets import WebSocketDisconnect

from rustycut_server.config import Settings
from rustycut_server.main import create_app

ROOT = Path(__file__).parents[2]
PASSWORD = "correct horse battery"


def _find_cli() -> str:
    if path := os.environ.get("RUSTYCUT_TEST_CLI") or shutil.which("rustycut"):
        return path
    name = "rustycut.exe" if os.name == "nt" else "rustycut"
    builds = [ROOT / "target" / kind / name for kind in ("debug", "release")]
    found = [b for b in builds if b.exists()]
    if not found:
        pytest.exit("build the engine first: cargo build -p rustycut-cli", returncode=1)
    return str(max(found, key=lambda b: b.stat().st_mtime))


async def _delete_everything(url: str) -> None:
    engine = create_async_engine(url)
    async with engine.begin() as connection:
        await connection.exec_driver_sql("DROP SCHEMA public CASCADE")
        await connection.exec_driver_sql("CREATE SCHEMA public")
    await engine.dispose()


@pytest.fixture
def settings(tmp_path: Path) -> Settings:
    url = os.environ.get("RUSTYCUT_TEST_DATABASE_URL", "")
    if url:
        asyncio.run(_delete_everything(url))
    return Settings(data_dir=tmp_path, database_url=url, cli=_find_cli(), secret_key="test")


@pytest.fixture
def client(settings: Settings) -> Iterator[TestClient]:
    with TestClient(create_app(settings)) as client:
        yield client


class Person:
    """Somebody who is signed in."""

    def __init__(self, client: TestClient, name: str, invite: str = "") -> None:
        self.client = client
        self.email = f"{name.lower()}@example.com"
        body = {"email": self.email, "name": name, "password": PASSWORD, "invite": invite}
        answer = client.post("/api/auth/register", json=body)
        assert answer.status_code == 201, answer.text
        self.token = answer.json()["token"]
        self.id = answer.json()["user"]["id"]
        self.headers = {"Authorization": f"Bearer {self.token}"}

    def request(self, method: str, path: str, expect: int = 200, **arguments):
        answer = self.client.request(method, f"/api{path}", headers=self.headers, **arguments)
        assert answer.status_code == expect, f"{method} {path}: {answer.text}"
        return answer.json() if answer.content else None

    def invite(self, name: str, **body) -> "Person":
        invite = self.request("POST", "/invites", 201, json=body)
        return Person(self.client, name, invite["token"])

    def create_project(self, kind: str = "vertical") -> str:
        body = {"name": "Holiday", "kind": kind}
        return self.request("POST", "/projects", 201, json=body)["id"]

    def live(self, project_id: str):
        return Live(self, project_id)

    def upload(self, project_id: str, file: Path, piece: int = 1 << 20) -> dict:
        data = file.read_bytes()
        body = {"file_name": file.name, "size": len(data)}
        state = self.request("POST", f"/projects/{project_id}/uploads", 201, json=body)
        while state.get("asset") is None:
            at = state["received"]
            state = self.request(
                "PUT",
                f"/projects/{project_id}/uploads/{state['id']}?offset={at}",
                content=data[at : at + piece],
            )
        return state["asset"]

    def finish_job(self, project_id: str, kind: str, **options) -> dict:
        body = {"kind": kind, "options": options}
        job = self.request("POST", f"/projects/{project_id}/jobs", 202, json=body)
        return wait_for(
            lambda: self.request("GET", f"/projects/{project_id}/jobs/{job['id']}"),
            lambda j: j["status"] not in ("queued", "running"),
        )


class Live:
    """A live connection to a project."""

    def __init__(self, person: Person, project_id: str) -> None:
        self._socket = person.client.websocket_connect(f"/api/projects/{project_id}/live")
        self._token = person.token
        self._count = 0

    def __enter__(self) -> "Live":
        self.socket = self._socket.__enter__()
        self.socket.send_json({"type": "auth", "token": self._token})
        try:
            self.welcome = self.receive("welcome")
        except WebSocketDisconnect:
            self._socket.__exit__(None, None, None)
            raise
        self.project = self.welcome["project"]
        return self

    def __exit__(self, *error) -> None:
        self._socket.__exit__(*error)

    def receive(self, kind: str) -> dict:
        """The next message of a kind. Others are skipped."""
        while True:
            message = self.socket.receive_json()
            if message["type"] == kind:
                return message

    def apply(self, command: dict, request_id: str = "") -> str:
        self._count += 1
        request_id = request_id or f"{id(self)}-{self._count}"
        self.socket.send_json({"type": "apply", "request_id": request_id, "command": command})
        return request_id


def wait_for(read, done, seconds: float = 90):
    end = time.monotonic() + seconds
    while not done(value := read()):
        assert time.monotonic() < end, f"timed out: {value}"
        time.sleep(0.1)
    return value


@pytest.fixture
def anna(client: TestClient) -> Person:
    """The administrator."""
    return Person(client, "Anna")


@pytest.fixture(scope="session")
def video(tmp_path_factory: pytest.TempPathFactory) -> Path:
    file = tmp_path_factory.mktemp("media") / "clip.mp4"
    subprocess.run(
        ["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=4"]
        + ["-f", "lavfi", "-i", "sine=440:d=4", "-c:v", "libx264", "-pix_fmt", "yuv420p"]
        + ["-c:a", "aac", str(file)],
        check=True,
    )
    return file
