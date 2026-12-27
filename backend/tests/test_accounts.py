import asyncio
import base64
import gzip
import hashlib
import json
import threading
from collections.abc import Iterator
from datetime import timedelta
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest
from fastapi.testclient import TestClient
from starlette.websockets import WebSocketDisconnect

from rustycut_server.config import Settings
from rustycut_server.main import create_app
from rustycut_server.models import Project
from rustycut_server.projects import empty_trash
from rustycut_server.reset import create_link

from .conftest import PASSWORD, Person


def test_only_the_first_account_needs_no_invitation(client: TestClient):
    assert client.get("/api/server").json()["needs_first_account"] is True
    anna = Person(client, "Anna")
    assert client.get("/api/server").json()["needs_first_account"] is False
    body = {"email": "eve@example.com", "name": "Eve", "password": PASSWORD}
    assert client.post("/api/auth/register", json=body).status_code == 403

    token = anna.request("POST", "/invites", 201, json={})["token"]
    ben = Person(client, "Ben", token)
    assert ben.request("GET", "/auth/me")["is_admin"] is False
    ben.request("POST", "/invites", 403, json={})
    # An invitation works once.
    assert client.post("/api/auth/register", json={**body, "invite": token}).status_code == 403


def test_sign_in_and_out(client: TestClient, anna: Person):
    wrong = {"email": anna.email, "password": "wrong password"}
    assert client.post("/api/auth/login", json=wrong).status_code == 401
    right = {"email": anna.email.upper(), "password": PASSWORD}
    token = client.post("/api/auth/login", json=right).json()["token"]
    headers = {"Authorization": f"Bearer {token}"}
    assert client.get("/api/auth/me", headers=headers).json()["email"] == anna.email
    assert client.post("/api/auth/logout", headers=headers).status_code == 204
    assert client.get("/api/auth/me", headers=headers).status_code == 401
    anna.request("GET", "/auth/me")


def _sign_in(client: TestClient, email: str, password: str) -> dict[str, str]:
    answer = client.post("/api/auth/login", json={"email": email, "password": password})
    assert answer.status_code == 200, answer.text
    return {"Authorization": f"Bearer {answer.json()['token']}"}


def test_changing_the_password_signs_out_other_devices(client: TestClient, anna: Person):
    phone = _sign_in(client, anna.email, PASSWORD)
    new = "a completely new one"
    anna.request("POST", "/auth/password", 403, json={"current": "wrong", "password": new})
    anna.request("POST", "/auth/password", 422, json={"current": PASSWORD, "password": "short"})
    assert client.get("/api/auth/me", headers=phone).status_code == 200

    project = anna.create_project()
    with anna.live(project) as live:
        anna.request("POST", "/auth/password", 204, json={"current": PASSWORD, "password": new})
        with pytest.raises(WebSocketDisconnect):
            live.receive("never")
    assert client.get("/api/auth/me", headers=phone).status_code == 401
    anna.request("GET", "/auth/me")
    old = {"email": anna.email, "password": PASSWORD}
    assert client.post("/api/auth/login", json=old).status_code == 401
    _sign_in(client, anna.email, new)


def test_the_administrator_can_let_others_choose_a_new_password(client: TestClient, anna: Person):
    ben = anna.invite("Ben")
    assert [u["name"] for u in anna.request("GET", "/users")] == ["Anna", "Ben"]
    ben.request("GET", "/users", 403)
    ben.request("POST", f"/users/{anna.id}/reset", 403)
    anna.request("POST", "/users/nobody/reset", 404)

    first, second = (anna.request("POST", f"/users/{ben.id}/reset", 201)["token"] for _ in "12")
    body = {"token": second, "password": "a completely new one"}
    assert client.post("/api/auth/reset", json={**body, "token": first}).status_code == 403
    assert client.post("/api/auth/reset", json={**body, "password": "short"}).status_code == 422
    assert client.post("/api/auth/reset", json=body).json()["user"]["id"] == ben.id
    # It works once, and whoever knew the old password is out.
    assert client.post("/api/auth/reset", json=body).status_code == 403
    ben.request("GET", "/auth/me", 401)
    _sign_in(client, ben.email, body["password"])


def test_a_locked_out_administrator_gets_a_link_on_the_server(
    client: TestClient, anna: Person, settings: Settings
):
    here = {"data_dir": settings.data_dir, "database_url": settings.database_url}
    assert asyncio.run(create_link(Settings(**here), "nobody@example.com")) is None
    link = asyncio.run(create_link(Settings(**here), anna.email.upper()))
    body = {"token": link.removeprefix("/#/reset/"), "password": "a completely new one"}
    assert client.post("/api/auth/reset", json=body).json()["user"]["is_admin"] is True


def test_guessing_passwords_is_slowed_down(client: TestClient, anna: Person):
    wrong = {"email": anna.email, "password": "wrong password"}
    codes = [client.post("/api/auth/login", json=wrong).status_code for _ in range(11)]
    assert codes == [401] * 10 + [429]


def test_projects_are_private_and_roles_are_enforced(anna: Person):
    project = anna.create_project()
    ben = anna.invite("Ben")
    ben.request("GET", f"/projects/{project}", 404)
    ben.request("DELETE", f"/projects/{project}", 404)
    assert ben.request("GET", "/projects") == []

    share = {"email": ben.email, "role": "viewer"}
    anna.request("POST", f"/projects/{project}/members", 201, json=share)
    assert ben.request("GET", "/projects")[0]["role"] == "viewer"
    ben.request("POST", f"/projects/{project}/jobs", 403, json={"kind": "export"})
    ben.request("POST", f"/projects/{project}/uploads", 403, json={"file_name": "a.mp4", "size": 1})
    ben.request("POST", f"/projects/{project}/members", 403, json=share)
    ben.request("DELETE", f"/projects/{project}", 403)
    ben.request("DELETE", f"/projects/{project}/members/{anna.id}", 403)
    anna.request("DELETE", f"/projects/{project}/members/{anna.id}", 409)

    anna.request("DELETE", f"/projects/{project}/members/{ben.id}", 204)
    ben.request("GET", f"/projects/{project}", 404)


def test_deleted_projects_go_to_the_trash(anna: Person, settings: Settings):
    project = anna.create_project()
    ben = anna.invite("Ben", project_id=project)
    folder = settings.projects_dir / project
    with ben.live(project) as live:
        anna.request("DELETE", f"/projects/{project}", 204)
        with pytest.raises(WebSocketDisconnect):
            live.receive("never")
    for person in (anna, ben):
        assert person.request("GET", "/projects") == []
        person.request("GET", f"/projects/{project}", 404)
    assert ben.request("GET", "/trash") == []
    ben.request("POST", f"/trash/{project}/restore", 404)
    ben.request("DELETE", f"/trash/{project}", 404)
    assert anna.request("GET", "/trash")[0]["name"] == "Holiday"

    anna.request("POST", f"/trash/{project}/restore", 204)
    anna.request("DELETE", f"/trash/{project}", 404)
    assert [p["id"] for p in ben.request("GET", "/projects")] == [project]
    with ben.live(project) as live:
        assert live.project["name"] == "Holiday"

    anna.request("DELETE", f"/projects/{project}", 204)
    assert folder.is_dir()
    anna.request("DELETE", f"/trash/{project}", 204)
    assert not folder.exists()
    assert anna.request("GET", "/trash") == []


def test_the_trash_is_emptied_after_a_while(anna: Person, settings: Settings):
    old, recent, kept = (anna.create_project() for _ in range(3))
    app = anna.client.app.state.rustycut
    for project, days in ((old, 31), (recent, 29)):
        anna.request("DELETE", f"/projects/{project}", 204)

        async def age(project: str = project, days: int = days) -> None:
            async with app.sessions.begin() as db:
                row = await db.get(Project, project)
                row.deleted_at -= timedelta(days=days)

        anna.client.portal.call(age)
    anna.client.portal.call(empty_trash, app)
    assert [p["id"] for p in anna.request("GET", "/trash")] == [recent]
    assert [p["id"] for p in anna.request("GET", "/projects")] == [kept]
    assert not (settings.projects_dir / old).exists()


def test_an_invitation_can_include_a_project(anna: Person):
    project = anna.create_project()
    ben = anna.invite("Ben", project_id=project, role="editor")
    assert [p["id"] for p in ben.request("GET", "/projects")] == [project]


def test_the_administrator_sets_up_the_assistant(
    client: TestClient, anna: Person, settings: Settings
):
    ben = anna.invite("Ben")
    path = "/settings/assistant"
    for method, address in (("GET", path), ("PUT", path), ("POST", f"{path}/check")):
        ben.request(method, address, 403, json={"base_url": "", "model": ""})
    settings.llm_base_url, settings.llm_model = "http://file/v1", "from-file"
    assert client.get("/api/server").json()["assistant"] is True
    assert anna.request("GET", path)["model"] == "from-file"

    model = {"base_url": "http://127.0.0.1:9/v1", "model": "small", "pictures": True}
    anna.request("PUT", path, 422, json={**model, "base_url": "file:///etc/passwd"})
    anna.request("PUT", path, 204, json={**model, "api_key": "secret"})
    assert anna.request("GET", path) == {**model, "has_key": True}
    # Without a new key the old one stays, but only for the same provider.
    anna.request("PUT", path, 204, json={**model, "model": "large"})
    assert anna.request("GET", path)["has_key"] is True
    assert "nothing answers at" in anna.request("POST", f"{path}/check", 502)["detail"]
    anna.request("PUT", path, 204, json={**model, "base_url": "http://127.0.0.1:8/v1"})
    assert anna.request("GET", path)["has_key"] is False
    # Empty fields switch it off, even if the settings file has a model.
    anna.request("PUT", path, 204, json={"base_url": "", "model": ""})
    assert client.get("/api/server").json()["assistant"] is False


@pytest.fixture
def ollama(monkeypatch: pytest.MonkeyPatch) -> Iterator[str]:
    """Pretends to be Ollama with one model that can edit."""
    answers = {
        "/api/tags": {"models": [{"name": "editor:7b"}, {"name": "poet:1b"}]},
        "/api/create": {"status": "success"},
        "/v1/models": {"data": [{"id": "editor:7b"}]},
        "/v1/chat/completions": {"choices": [{"message": {"role": "assistant", "content": "ok"}}]},
    }

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or "{}")
            answer = answers.get(self.path)
            if self.path == "/api/show":
                answer = {"capabilities": ["tools"] if body["model"] == "editor:7b" else []}
            self.send_response(200 if answer else 404)
            self.end_headers()
            self.wfile.write(json.dumps(answer).encode())

        do_POST = do_GET

        def log_message(self, *_: object) -> None:
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    address = f"http://127.0.0.1:{server.server_port}"
    monkeypatch.setenv("OLLAMA_HOST", address)
    yield address
    server.shutdown()
    server.server_close()


def test_a_model_on_the_computer_of_the_server_can_be_used(anna: Person, ollama: str):
    path = "/settings/assistant"
    ben = anna.invite("Ben")
    model = {"program": "ollama", "name": "editor:7b"}
    for method, address in (("GET", "local"), ("POST", "local"), ("POST", "models")):
        ben.request(method, f"{path}/{address}", 403, json={**model, "base_url": "", "model": ""})
    offered = [m for m in anna.request("GET", f"{path}/local") if m["program"] == "ollama"]
    assert offered[0] == {**model, "recommended": False, "gigabytes": None}
    assert offered[1]["gigabytes"] > 1
    # Nobody could wait for a download here, and this name must not become an option.
    anna.request("POST", f"{path}/local", 404, json={**model, "name": offered[1]["name"]})
    anna.request("POST", f"{path}/local", 422, json={**model, "name": "--help"})
    anna.request("POST", f"{path}/local", 204, json=model)
    right = {"base_url": f"{ollama}/v1", "model": "rustycut/editor:7b", "pictures": False}
    assert anna.request("GET", path) == {**right, "has_key": False}

    # The end of an address is easy to forget.
    entered = {**right, "base_url": ollama, "api_key": "secret"}
    assert anna.request("POST", f"{path}/models", json=entered) == ["editor:7b"]
    anna.request("PUT", path, 204, json=entered)
    anna.request("POST", f"{path}/check", 204)
    assert anna.request("GET", path) == {**right, "has_key": True}


def test_speech_models_can_be_chosen_by_the_administrator(anna: Person, settings: Settings):
    ben = anna.invite("Ben")
    ben.request("GET", "/speech-models", 403)
    ben.request("POST", "/speech-model", 403, json={"model": "small"})
    assert not any(m["installed"] for m in anna.request("GET", "/speech-models"))
    settings.models_dir.mkdir()
    (settings.models_dir / "ggml-base.bin").touch()
    used = [m["id"] for m in anna.request("GET", "/speech-models") if m["used"]]
    assert used == ["base"]
    assert anna.client.get("/api/server").json()["speech_model"] is True
    anna.request("POST", "/speech-model", 422, json={"model": "../secret"})


def test_the_website_is_served_with_a_strict_policy(settings: Settings, tmp_path: Path):
    web = tmp_path / "web"
    web.mkdir()
    (web / "index.html").write_text("<script>start()</script>")
    (web / "app-0123456789abcdef.js").write_text("plain")
    (web / "app-0123456789abcdef.js.gz").write_bytes(gzip.compress(b"plain"))
    (web / ".hidden").write_text("secret")
    settings.web_dir = web
    with TestClient(create_app(settings)) as client:
        page = client.get("/")
        digest = base64.b64encode(hashlib.sha256(b"start()").digest()).decode()
        assert f"'sha256-{digest}'" in page.headers["content-security-policy"]
        script = client.get("/app-0123456789abcdef.js")
        assert (script.text, script.headers["content-encoding"]) == ("plain", "gzip")
        assert "immutable" in script.headers["cache-control"]
        plain = client.get("/app-0123456789abcdef.js", headers={"Accept-Encoding": "identity"})
        assert "content-encoding" not in plain.headers
        assert client.get("/.hidden").text == page.text
        assert client.get("/api/nothing").status_code == 404
        assert client.get("/%2e%2e/rustycut.db").text == page.text
