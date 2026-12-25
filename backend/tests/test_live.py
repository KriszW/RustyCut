import asyncio
from datetime import UTC, datetime, timedelta

import pytest
from starlette.websockets import WebSocketDisconnect

from rustycut_server import actors, versions

from .conftest import Person, wait_for


def text_clip(track_id: str, start: int = 0, clip_id: str = "", text: str = "Hi") -> dict:
    return {
        "op": "add_clip",
        "track_id": track_id,
        "clip": {
            "id": clip_id,
            "start_ms": start,
            "duration_ms": 1000,
            "content": {"type": "text", "text": text},
        },
    }


def first_track(project: dict) -> str:
    return project["sequences"][0]["tracks"][0]["id"]


def clips(project: dict) -> list[dict]:
    return project["sequences"][0]["tracks"][0]["clips"]


def test_people_see_each_others_edits_and_position(anna: Person):
    project = anna.create_project()
    ben = anna.invite("Ben", project_id=project)
    with anna.live(project) as a, ben.live(project) as b:
        joined = a.receive("joined")["member"]
        assert joined["name"] == "Ben"
        assert b.welcome["members"][0]["name"] == "Anna"
        assert joined["color"] != b.welcome["members"][0]["color"]

        request = a.apply(text_clip(first_track(a.project)))
        seen_by_a, seen_by_b = a.receive("applied"), b.receive("applied")
        assert seen_by_a == seen_by_b
        assert (seen_by_b["request_id"], seen_by_b["author"]) == (request, "Anna")
        # The engine fills in ids, so everybody gets the same ones.
        assert seen_by_b["command"]["clip"]["id"].startswith("clip_")

        presence = {"sequence_id": "s", "playhead_ms": 1200, "clip_id": "", "pointer": [0.1, 0.2]}
        b.socket.send_json({"type": "presence", "presence": presence})
        assert a.receive("positions")["members"] == {joined["id"]: presence}
    # Both left. Edits are still there for the next person.
    with ben.live(project) as b:
        assert len(clips(b.project)) == 1


def test_edits_from_several_people_get_one_order(anna: Person):
    project = anna.create_project()
    ben = anna.invite("Ben", project_id=project)
    with anna.live(project) as a, ben.live(project) as b:
        track = first_track(a.project)
        for i in range(20):
            a.apply(text_clip(track, i * 2000))
            b.apply(text_clip(track, i * 2000 + 1000))
        orders = [[live.receive("applied") for _ in range(40)] for live in (a, b)]
        assert orders[0] == orders[1]
        assert [m["revision"] for m in orders[0]] == list(range(1, 41))


def test_impossible_edits_are_rejected_for_the_sender_only(anna: Person):
    project = anna.create_project()
    with anna.live(project) as a:
        track = first_track(a.project)
        a.apply(text_clip(track))
        a.receive("applied")
        request = a.apply(text_clip(track, 500))
        rejected = a.receive("rejected")
        assert rejected["request_id"] == request
        assert "overlap" in rejected["error"]
        a.apply({"op": "add_clip", "nonsense": True})
        assert a.receive("rejected")
        a.apply(text_clip(track, 5000))
        assert a.receive("applied")["revision"] == 2


def test_an_edit_sent_again_after_a_reconnect_is_applied_once(anna: Person):
    project = anna.create_project()
    with anna.live(project) as a:
        edit = text_clip(first_track(a.project))
        a.apply(edit, "same-request")
        a.receive("applied")
    with anna.live(project) as a:
        a.apply(edit, "same-request")
        assert a.receive("duplicate")["request_id"] == "same-request"
        assert len(clips(a.project)) == 1


def test_viewers_cannot_edit_and_removed_people_are_disconnected(anna: Person):
    project = anna.create_project()
    ben = anna.invite("Ben", project_id=project, role="viewer")
    with ben.live(project) as b:
        assert b.welcome["can_edit"] is False
        b.apply(text_clip(first_track(b.project)))
        assert "only view" in b.receive("rejected")["error"]
        anna.request("DELETE", f"/projects/{project}/members/{ben.id}", 204)
        with pytest.raises(WebSocketDisconnect):
            b.receive("never")
    with pytest.raises(WebSocketDisconnect) as closed, ben.live(project):
        pass
    assert closed.value.code == 4403


def test_a_crashed_engine_loses_nothing(anna: Person):
    """Edits are in the database before anybody hears about them."""
    project = anna.create_project()
    system = anna.client.app.state.rustycut.actors
    with anna.live(project) as a:
        track = first_track(a.project)
        a.apply(text_clip(track))
        a.receive("applied")
        system._actors[project][0]._engine._process.kill()
        a.apply(text_clip(track, 3000), "after-crash")
        with pytest.raises(WebSocketDisconnect):
            a.receive("applied")
    with anna.live(project) as a:
        assert (a.welcome["revision"], len(clips(a.project))) == (1, 1)
        a.apply(text_clip(track, 3000), "after-crash")
        assert a.receive("applied")["revision"] == 2


@pytest.fixture
def slow_engine(monkeypatch: pytest.MonkeyPatch):
    """Edits that are sent right after each other are then waiting together."""
    request = actors.Engine.request_text

    async def slow(*arguments, **more):
        await asyncio.sleep(0.2)
        return await request(*arguments, **more)

    monkeypatch.setattr(actors.Engine, "request_text", slow)


def test_edits_that_wait_together_are_answered_in_order(anna: Person, slow_engine: None):
    project = anna.create_project()
    with anna.live(project) as a:
        track = first_track(a.project)
        starts = {"one": 0, "two": 2000, "overlaps": 2500, "three": 5000}
        for request in ("one", "two", "two", "overlaps", "three"):
            a.apply(text_clip(track, starts[request]), request)
        answers = [a.socket.receive_json() for _ in range(5)]
        assert [(m["type"], m["request_id"], m.get("revision")) for m in answers] == [
            ("applied", "one", 1),
            ("applied", "two", 2),
            ("duplicate", "two", None),
            ("rejected", "overlaps", None),
            ("applied", "three", 3),
        ]


def test_nobody_hears_about_edits_that_were_not_stored(anna: Person, slow_engine: None):
    project = anna.create_project()
    system = anna.client.app.state.rustycut.actors
    with anna.live(project) as a:
        track = first_track(a.project)
        for i in range(4):
            a.apply(text_clip(track, i * 2000), f"edit-{i}")
        assert a.receive("applied")["request_id"] == "edit-0"
        # The other three are waiting together, and at most one of them is already applied.
        system._actors[project][0]._engine._process.kill()
        with pytest.raises(WebSocketDisconnect):
            a.receive("applied")
    with anna.live(project) as a:
        assert (a.welcome["revision"], len(clips(a.project))) == (1, 1)
        for i in range(4):
            a.apply(text_clip(track, i * 2000), f"edit-{i}")
        assert a.receive("duplicate")["request_id"] == "edit-0"
        assert [a.receive("applied")["revision"] for _ in range(3)] == [2, 3, 4]


def test_the_project_is_saved_while_people_keep_moving(
    anna: Person, monkeypatch: pytest.MonkeyPatch
):
    monkeypatch.setattr(actors, "SAVE_AFTER_SECONDS", 0.3)
    project = anna.create_project()
    with anna.live(project) as a:
        a.apply({"op": "rename_project", "name": "Renamed"})
        a.receive("applied")

        def move_and_look() -> str:
            a.socket.send_json({"type": "presence", "presence": {"playhead_ms": 1}})
            return anna.request("GET", "/projects")[0]["name"]

        wait_for(move_and_look, lambda name: name == "Renamed", 10)


def test_earlier_versions_can_be_restored(anna: Person, monkeypatch: pytest.MonkeyPatch):
    monkeypatch.setattr(actors, "SAVE_AFTER_SECONDS", 0.05)
    monkeypatch.setattr(versions, "KEEP_EVERY", timedelta(0))
    project = anna.create_project()
    path = f"/projects/{project}/versions"

    def name_of(version: dict) -> str:
        return anna.request("GET", f"{path}/{version['id']}")["name"]

    with anna.live(project) as a:
        for i, name in enumerate(["One", "Two", "Three"]):
            a.apply({"op": "rename_project", "name": name})
            a.receive("applied")
            wait_for(
                lambda: anna.request("GET", "/projects")[0]["name"], lambda n, w=name: n == w, 10
            )
            # What was there before is kept, but not the empty project at the start.
            assert len(anna.request("GET", path)) == i
        assert [name_of(v) for v in anna.request("GET", path)] == ["Two", "One"]

        # Saving the same state twice only gives it a name.
        a.apply({"op": "rename_project", "name": "Four"})
        anna.request("POST", path, 204, json={})
        anna.request("POST", path, 204, json={"name": "Good"})
        listed = anna.request("GET", path)
        assert [(v["name"], name_of(v)) for v in listed[:2]] == [("Good", "Four"), (None, "Three")]

    anna.request("GET", f"{path}/999", 404)
    ben = anna.invite("Ben", project_id=project, role="viewer")
    ben.request("GET", path)
    ben.request("POST", path, 403, json={})


def test_old_versions_become_fewer():
    now = datetime(2026, 5, 20, 12, tzinfo=UTC)
    ages = [timedelta(hours=1), timedelta(hours=2), timedelta(days=2), timedelta(days=2, hours=1)]
    ages += [timedelta(days=101)]
    rows = [("p", 10 - i, now - age) for i, age in enumerate(ages)]
    # Another project on the same day has its own.
    rows.insert(3, ("q", 1, now - timedelta(days=2, minutes=5)))
    assert versions.outdated(rows, now) == [("p", 7), ("p", 6)]


def test_idle_actors_save_and_stop(anna: Person, monkeypatch: pytest.MonkeyPatch):
    monkeypatch.setattr(actors, "SAVE_AFTER_SECONDS", 0.05)
    monkeypatch.setattr(actors, "IDLE_SECONDS", 0.05)
    project = anna.create_project()
    with anna.live(project) as a:
        a.apply({"op": "rename_project", "name": "Renamed"})
        a.receive("applied")
    system = anna.client.app.state.rustycut.actors
    wait_for(lambda: system.is_running(project), lambda running: not running, 10)
    assert anna.request("GET", "/projects")[0]["name"] == "Renamed"
    with anna.live(project) as a:
        assert (a.project["name"], a.welcome["revision"]) == ("Renamed", 1)


def test_people_can_try_again_if_a_project_does_not_start(
    anna: Person, monkeypatch: pytest.MonkeyPatch
):
    project = anna.create_project()

    async def fail(*_):
        raise OSError("out of memory")

    with monkeypatch.context() as broken:
        broken.setattr(actors.Engine, "start", fail)
        # Being disconnected is what makes the client connect again.
        with pytest.raises(WebSocketDisconnect), anna.live(project):
            pass
    with anna.live(project) as a:
        assert a.welcome["revision"] == 0
