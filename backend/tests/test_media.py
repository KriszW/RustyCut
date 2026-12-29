import json
import subprocess
from pathlib import Path

import pytest

from rustycut_server import jobs
from rustycut_server.engine import EngineError

from .conftest import Person, wait_for
from .test_live import first_track


def media_link(person: Person, project: str, asset: str, variant: str) -> str:
    query = person.request("GET", f"/projects/{project}")["media_query"]
    return f"/api/projects/{project}/media/{asset}/{variant}?{query}"


def test_upload_edit_and_export(anna: Person, video: Path, tmp_path: Path):
    project = anna.create_project("horizontal")
    with anna.live(project) as a:
        asset = anna.upload(project, video, piece=50_000)
        assert (asset["kind"], asset["width"], asset["path"]) == ("video", 320, "clip.mp4")
        assert a.receive("applied")["command"]["asset"]["id"] == asset["id"]
        media = {"type": "media", "asset_id": asset["id"], "source_in_ms": 1000}
        clip = {"start_ms": 0, "duration_ms": 1500, "content": media}
        a.apply({"op": "add_clip", "track_id": first_track(a.project), "clip": clip})
        a.receive("applied")
    wait_for(
        lambda: anna.request("GET", f"/projects/{project}")["media"][0]["status"],
        lambda status: status != "preparing",
    )

    original = anna.client.get(media_link(anna, project, asset["id"], "original"))
    assert original.content == video.read_bytes()
    part = anna.client.get(
        media_link(anna, project, asset["id"], "proxy"), headers={"Range": "bytes=0-99"}
    )
    assert (part.status_code, len(part.content)) == (206, 100)
    thumbnail = anna.client.get(media_link(anna, project, asset["id"], "thumbnail"))
    assert thumbnail.headers["content-type"] == "image/jpeg"

    job = anna.finish_job(project, "export", quality="draft")
    assert (job["status"], job["progress"]) == ("done", 100), job
    query = anna.request("GET", f"/projects/{project}")["media_query"]
    answer = anna.client.get(f"/api/projects/{project}/jobs/{job['id']}/file?{query}")
    assert 'filename="Holiday.mp4"' in answer.headers["content-disposition"]
    file = tmp_path / "export.mp4"
    file.write_bytes(answer.content)
    probe = ["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"]
    seconds = float(subprocess.run([*probe, file], capture_output=True, check=True).stdout)
    assert abs(seconds - 1.5) < 0.05

    folder = anna.client.app.state.rustycut.settings.projects_dir / project
    assert folder.exists()
    anna.request("DELETE", f"/projects/{project}", 204)
    anna.request("DELETE", f"/trash/{project}", 204)
    assert not folder.exists()


def test_clip_tools_add_files_that_can_be_played_at_once(anna: Person, video: Path):
    project = anna.create_project("horizontal")
    with anna.live(project) as a:
        asset = anna.upload(project, video)
        a.receive("applied")
        media = {"type": "media", "asset_id": asset["id"], "source_in_ms": 1000}
        clip = {"id": "c", "start_ms": 0, "duration_ms": 1000, "content": media}
        a.apply({"op": "add_clip", "track_id": first_track(a.project), "clip": clip})
        a.receive("applied")

        job = anna.finish_job(project, "clip_tool", tool="reverse", clip_id="c")
        assert job["status"] == "done", job
        (added,) = job["result"]["assets"]
        # The file is there for everybody before the edit is made.
        assert a.receive("applied")["command"] == {"op": "add_asset", "asset": added}
        a.apply(job["result"]["command"])
        assert a.receive("applied")["command"]["patch"]["asset_id"] == added["id"]
    state = wait_for(
        lambda: anna.request("GET", f"/projects/{project}")["media"],
        lambda media: all(m["status"] != "preparing" for m in media),
    )
    assert {m["asset_id"]: m["status"] for m in state} == {
        asset["id"]: "ready",
        added["id"]: "ready",
    }
    waveform = anna.client.get(media_link(anna, project, added["id"], "waveform")).content
    assert abs(len(waveform) - 50) <= 3
    assert min(waveform[5:45]) > 10

    job = anna.finish_job(project, "clip_tool", tool="split_scenes", clip_id="nope")
    assert (job["status"], job["error"]) == ("failed", "clip not found: nope")


def test_failed_clip_tools_leave_no_files_behind(
    anna: Person, video: Path, monkeypatch: pytest.MonkeyPatch
):
    project = anna.create_project("horizontal")
    with anna.live(project) as a:
        asset = anna.upload(project, video)
        clip = {"id": "c", "start_ms": 0, "duration_ms": 1000}
        clip["content"] = {"type": "media", "asset_id": asset["id"]}
        a.apply({"op": "add_clip", "track_id": first_track(a.project), "clip": clip})
        a.receive("applied")
    state = anna.client.app.state.rustycut
    ask = state.actors.ask

    def refuse(project_id: str, message: object):
        if getattr(message, "author", "") == "Clip tool":
            raise EngineError("no")
        return ask(project_id, message)

    monkeypatch.setattr(state.actors, "ask", refuse)
    job = anna.finish_job(project, "clip_tool", tool="reverse", clip_id="c")
    assert (job["status"], job["error"]) == ("failed", "no")
    folder = state.settings.projects_dir / project
    assert [f.name for f in folder.iterdir() if f.is_file()] == ["clip.mp4"]
    assert len(anna.request("GET", f"/projects/{project}")["media"]) == 1


def test_sound_can_be_exported_alone(anna: Person, video: Path):
    project = anna.create_project("horizontal")
    with anna.live(project) as a:
        asset = anna.upload(project, video)
        clip = {"start_ms": 0, "duration_ms": 1000}
        clip["content"] = {"type": "media", "asset_id": asset["id"]}
        a.apply({"op": "add_clip", "track_id": first_track(a.project), "clip": clip})
        a.receive("applied")
    job = anna.finish_job(project, "export", format="mp3")
    query = anna.request("GET", f"/projects/{project}")["media_query"]
    answer = anna.client.get(f"/api/projects/{project}/jobs/{job['id']}/file?{query}")
    assert answer.headers["content-type"] == "audio/mpeg"
    assert 'filename="Holiday.mp3"' in answer.headers["content-disposition"]
    job = anna.finish_job(project, "export", format="../x")
    assert job["error"] == "this export format is not known"


def test_media_links_cannot_be_forged_or_reused(anna: Person, video: Path):
    mine, other = anna.create_project(), anna.create_project()
    asset = anna.upload(mine, video)
    link = media_link(anna, mine, asset["id"], "original")
    assert anna.client.get(link).status_code == 200
    assert anna.client.get(link[:-1] + ("0" if link[-1] != "0" else "1")).status_code == 403
    assert anna.client.get(link.replace("expires=", "expires=9")).status_code == 403
    assert anna.client.get(link.replace(mine, other)).status_code == 403
    foreign = media_link(anna, other, asset["id"], "original")
    assert anna.client.get(foreign).status_code == 404


def test_interrupted_uploads_continue(anna: Person, video: Path):
    project = anna.create_project()
    data = video.read_bytes()
    body = {"file_name": "clip.mp4", "size": len(data)}
    path = f"/projects/{project}/uploads"
    first = anna.request("POST", path, 201, json=body)
    anna.request("PUT", f"{path}/{first['id']}?offset=0", content=data[:1000])
    again = anna.request("POST", path, 201, json=body)
    assert (again["id"], again["received"]) == (first["id"], 1000)
    anna.request("PUT", f"{path}/{first['id']}?offset=500", 409, content=data[500:])
    anna.request("PUT", f"{path}/{first['id']}?offset=1000", 413, content=data)
    done = anna.request("PUT", f"{path}/{first['id']}?offset=1000", content=data[1000:])
    assert done["asset"]["size_bytes"] == len(data)


def test_dangerous_or_broken_files_are_refused(anna: Person, video: Path, tmp_path: Path):
    project = anna.create_project()
    path = f"/projects/{project}/uploads"
    anna.request("POST", path, 415, json={"file_name": "page.html", "size": 5})

    # A playlist dressed up as a video would let people read files from the server.
    fake = tmp_path / "fake.mp4"
    fake.write_text(f"ffconcat version 1.0\nfile '{video.as_posix()}'\n")
    playlist = tmp_path / "playlist.mp4"
    playlist.write_text(f"#EXTM3U\n#EXTINF:4,\n{video.as_uri()}\n#EXT-X-ENDLIST\n")
    for file in (fake, playlist):
        body = {"file_name": file.name, "size": file.stat().st_size}
        upload = anna.request("POST", path, 201, json=body)
        anna.request("PUT", f"{path}/{upload['id']}?offset=0", 422, content=file.read_bytes())

    escaping = tmp_path / "x.mp4"
    escaping.write_bytes(video.read_bytes())
    body = {"file_name": "../../evil:name.mp4", "size": escaping.stat().st_size}
    upload = anna.request("POST", path, 201, json=body)
    url = f"{path}/{upload['id']}?offset=0"
    asset = anna.request("PUT", url, content=escaping.read_bytes())["asset"]
    assert asset["path"] == "evil_name.mp4"
    assert anna.upload(project, escaping.rename(tmp_path / "evil_name.mp4"))["path"] == (
        "evil_name (2).mp4"
    )


def test_looks_from_other_programs_can_be_uploaded(anna: Person, tmp_path: Path):
    project = anna.create_project()
    look = tmp_path / "Warm.cube"
    look.write_text("LUT_1D_SIZE 2\n0.1 0 0\n1 0.9 0.8\n")
    asset = anna.upload(project, look)
    assert (asset["kind"], asset["path"]) == ("lut", "Warm.cube")
    link = media_link(anna, project, asset["id"], "original")
    answer = anna.client.get(link)
    assert answer.content == look.read_bytes()
    assert answer.headers["content-type"].startswith("text/plain")

    path = f"/projects/{project}/uploads"
    broken = b"<script>alert(1)</script>"
    body = {"file_name": "broken.cube", "size": len(broken)}
    upload = anna.request("POST", path, 201, json=body)
    anna.request("PUT", f"{path}/{upload['id']}?offset=0", 422, content=broken)


def test_a_local_project_can_be_imported_with_its_media(anna: Person, video: Path):
    source = anna.create_project()
    with anna.live(source) as a:
        asset = anna.upload(source, video)
        a.receive("applied")
        clip = {"start_ms": 0, "duration_ms": 900}
        clip["content"] = {"type": "media", "asset_id": asset["id"]}
        a.apply({"op": "add_clip", "track_id": first_track(a.project), "clip": clip})
        a.receive("applied")
    with anna.live(source) as a:
        document = a.project
    document["assets"][0]["path"] = "day 1/clip.mp4"
    document["name"] = "Imported"

    body = {"name": "x", "kind": "vertical", "document": document}
    copy = anna.request("POST", "/projects", 201, json=body)
    assert copy["name"] == "Imported"
    path = f"/projects/{copy['id']}/uploads"
    size = video.stat().st_size
    wanted = {"file_name": "clip.mp4", "size": size, "asset_id": asset["id"]}
    upload = anna.request("POST", path, 201, json=wanted)
    done = anna.request("PUT", f"{path}/{upload['id']}?offset=0", content=video.read_bytes())
    assert (done["asset"]["id"], done["asset"]["path"]) == (asset["id"], "day 1/clip.mp4")
    with anna.live(copy["id"]) as a:
        assert a.project["assets"][0]["missing"] is False
        assert a.project["sequences"] == document["sequences"]
    assert anna.client.get(media_link(anna, copy["id"], asset["id"], "original")).is_success
    # Only once, so nobody can swap a file that is in use.
    anna.request("POST", path, 409, json=wanted)

    document["assets"][0]["path"] = "../../secret.mp4"
    anna.request("POST", "/projects", 422, json=body)


def test_uploading_a_missing_file_by_name_restores_it(anna: Person, video: Path):
    source = anna.create_project()
    asset = anna.upload(source, video)
    with anna.live(source) as a:
        document = a.project
    body = {"name": "x", "kind": "vertical", "document": document}
    copy = anna.request("POST", "/projects", 201, json=body)["id"]
    assert anna.upload(copy, video)["id"] == asset["id"]
    # The next file with that name is a different one.
    assert anna.upload(copy, video)["path"] == "clip (2).mp4"


def test_cancelled_exports_leave_nothing_behind(anna: Person, video: Path):
    project = anna.create_project()
    asset = anna.upload(project, video)
    with anna.live(project) as a:
        for start in range(0, 200_000, 4000):
            clip = {"start_ms": start, "duration_ms": 4000}
            clip["content"] = {"type": "media", "asset_id": asset["id"]}
            a.apply({"op": "add_clip", "track_id": first_track(a.project), "clip": clip})
            a.receive("applied")
    settings = anna.client.app.state.rustycut.settings
    body = {"kind": "export", "options": {"quality": "high"}}
    job = anna.request("POST", f"/projects/{project}/jobs", 202, json=body)
    path = f"/projects/{project}/jobs/{job['id']}"
    wait_for(lambda: list(settings.temp_dir.glob("*/temp-*/*.mp4")), bool)
    anna.request("DELETE", path, 204)
    wait_for(lambda: anna.request("GET", path)["status"], lambda s: s == "cancelled")
    wait_for(lambda: list(settings.temp_dir.iterdir()), lambda files: not files, 20)
    assert not list((settings.projects_dir / project / ".rustycut").glob("temp-*"))


def test_smart_edit_and_reels_become_editable_sequences(anna: Person, video: Path):
    project = anna.create_project()
    asset = anna.upload(project, video)
    job = anna.finish_job(project, "smart_edit")
    assert job["status"] == "done", job
    options = {"asset_id": asset["id"], "count": 1, "min_ms": 1000, "max_ms": 3000}
    job = anna.finish_job(project, "reels", **options)
    assert job["status"] == "done", job
    with anna.live(project) as a:
        main, smart, reel = a.project["sequences"]
        assert (main["name"], smart["name"]) == ("Main", "Smart edit")
        assert [reel["id"]] == job["result"]["sequence_ids"]
        assert 0 <= reel["reel"]["score"]["total"] <= 100
        clip = reel["tracks"][0]["clips"][0]["id"]
        a.apply({"op": "set_transform", "clip_id": clip, "patch": {"scale": 1.2}})
        assert a.receive("applied")


def test_reels_can_say_where_the_facecam_is(
    anna: Person, video: Path, monkeypatch: pytest.MonkeyPatch
):
    project = anna.create_project()
    asset = anna.upload(project, video)["id"]
    facecam = {"left": 7000, "top": 6000, "width": 3000, "height": 4000, "found_by": "face"}
    given: list[dict] = []

    async def found(_, *arguments, **__):
        given.append(json.loads(arguments[-1]))
        reel = {"id": "reel", "name": "Reel", "width": 1080, "height": 1920, "fps": 30}
        commands = [
            {"op": "set_facecam", "asset_id": asset, "facecam": facecam},
            {"op": "add_sequence", "sequence": {**reel, "tracks": []}},
        ]
        return {"command": {"op": "batch", "label": "Reels", "commands": commands}}

    monkeypatch.setattr(jobs, "run_cli", found)
    job = anna.finish_job(project, "reels", facecam="top")
    assert (job["status"], job["result"]) == ("done", {"sequence_ids": ["reel"]}), job
    assert given[0]["facecam"] == "top"
    with anna.live(project) as a:
        assert a.project["assets"][0]["facecam"] == facecam


def test_a_job_tells_what_it_is_doing(anna: Person, monkeypatch: pytest.MonkeyPatch):
    async def quick(*_, report, **__):
        report({"step": "Looking through “clip.mp4”"})
        report({"progress": 50})
        # It can finish right after that.
        report({"progress": 95})

    monkeypatch.setattr(jobs, "run_cli", quick)
    job = anna.finish_job(anna.create_project(), "export")
    assert (job["status"], job["progress"]) == ("done", 100)
    assert job["step"] == "Looking through “clip.mp4”"


def test_failed_jobs_explain_why(anna: Person):
    project = anna.create_project()
    assert "empty" in anna.finish_job(project, "export")["error"]
    assert "not set up" in anna.finish_job(project, "assistant", message="hi")["error"]


def test_skills_from_the_server_folder_are_listed(anna: Person):
    folder = anna.client.app.state.rustycut.settings.skills_dir
    for name, text in {
        "brand": "---\nname: brand\ndescription: Our look\n---\nUse red.",
        "broken": "no header",
    }.items():
        (folder / name).mkdir()
        (folder / name / "SKILL.md").write_text(text)
    assert anna.request("GET", "/skills") == [
        {"name": "brand", "description": "Our look", "instructions": "Use red."}
    ]
