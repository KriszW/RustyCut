from fastapi.testclient import TestClient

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


def test_an_invitation_can_include_a_project(anna: Person):
    project = anna.create_project()
    ben = anna.invite("Ben", project_id=project, role="editor")
    assert [p["id"] for p in ben.request("GET", "/projects")] == [project]
