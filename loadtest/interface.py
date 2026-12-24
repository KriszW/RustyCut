"""Measures how the interface copes with large projects, in a real browser.

    docker compose up -d
    pip install playwright websockets && playwright install chromium
    python loadtest/interface.py --url http://localhost:8000 --clips 100 1000

Every project has cuts of a real video, moving titles over it and sound under it. The numbers are
milliseconds from an input until the result is on the screen, and the times between two pictures
while the video is playing. These cannot be shorter than what the screen is set to: 17 ms at 60 Hz.

Use a server for testing: the first run creates its first account. The projects are deleted again.
"""

# A test tool: no secrets, and only addresses its user typed.
# ruff: noqa: S101, S603, S607

import argparse
import itertools
import json
import os
import subprocess
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

import websockets.sync.client
from collaboration import EMAIL, PASSWORD, Api, summary
from playwright.sync_api import Page, sync_playwright

CLIP_MS = 2000
VIDEO_SECONDS = 60
MEASURE = """
    const start = WebAssembly.instantiateStreaming;
    WebAssembly.instantiateStreaming = async (...all) => {
        const made = await start(...all);
        window.engine = made.instance.exports.memory;
        return made;
    };
    window.delays = [];
    window.pictures = [];
    // Runs when the next picture is finished.
    const painted = done => requestAnimationFrame(() => {
        const channel = new MessageChannel();
        channel.port1.onmessage = done;
        channel.port2.postMessage(0);
    });
    for (const name of ['pointermove', 'keydown']) {
        window.addEventListener(name, event => {
            painted(() => window.delays.push(performance.now() - event.timeStamp));
        }, true);
    }
    let last = 0;
    const tick = now => {
        if (window.watching) window.pictures.push(now - last);
        last = now;
        requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
"""


def make_video(folder: Path) -> Path:
    file = folder / "video.webm"
    command = ["ffmpeg", "-v", "error", "-f", "lavfi", "-i"]
    command += [f"testsrc2=s=1280x720:r=30:d={VIDEO_SECONDS}"]
    command += ["-f", "lavfi", "-i", f"sine=440:d={VIDEO_SECONDS}", "-c:v", "libvpx"]
    command += ["-deadline", "realtime", "-cpu-used", "8", "-b:v", "3M", "-c:a", "libopus"]
    subprocess.run([*command, str(file)], check=True)
    return file


class Colleague:
    """Another person who works on the same project."""

    def __init__(self, socket, token: str) -> None:
        self.socket = socket
        self.send({"type": "auth", "token": token})
        self.project = self.wait_for("welcome")["project"]

    def send(self, message: dict) -> None:
        self.socket.send(json.dumps(message))

    def wait_for(self, kind: str) -> dict:
        while True:
            message = json.loads(self.socket.recv(timeout=60))
            assert message["type"] != "rejected", message
            if message["type"] == kind:
                return message

    def edit(self, command: dict) -> None:
        self.send({"type": "apply", "request_id": f"bench-{time.time_ns()}", "command": command})
        self.wait_for("applied")


@contextmanager
def colleague(api: Api, project: str):
    address = api.url.replace("http", "ws", 1) + f"/api/projects/{project}/live"
    with websockets.sync.client.connect(address, max_size=None) as socket:
        yield Colleague(socket, api.token)


def fill(person: Colleague, count: int) -> None:
    asset = person.project["assets"][0]["id"]
    tracks = [t["id"] for t in person.project["sequences"][0]["tracks"]]
    commands = []
    for i in range(count):
        row, at = i % 3, i // 3
        clip = {"id": f"clip_{i}", "start_ms": at * CLIP_MS, "duration_ms": CLIP_MS}
        if row == 1:
            clip["content"] = {"type": "text", "text": f"Title {i}", "animation": "rise"}
            clip["keyframes"] = [
                {"property": "y", "at_ms": 0, "value": 0.4},
                {"property": "y", "at_ms": 800, "value": 0.2},
            ]
        else:
            source = at * 700 % (VIDEO_SECONDS * 1000 - CLIP_MS)
            clip["content"] = {"type": "media", "asset_id": asset, "source_in_ms": source}
        commands.append({"op": "add_clip", "track_id": tracks[row], "clip": clip})
    for i in range(0, count, 1000):
        person.edit({"op": "batch", "label": "Fill", "commands": commands[i : i + 1000]})


def inputs(page: Page) -> dict:
    page.wait_for_timeout(300)
    return summary(page.evaluate("window.delays.splice(0)"))


def pictures(page: Page, seconds: float, during=None) -> dict:
    page.evaluate("window.pictures = []; window.watching = true")
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if during:
            during()
        page.wait_for_timeout(500)
    times = page.evaluate("window.watching = false; window.pictures")
    return {**summary(times), "per_second": round(len(times) / sum(times) * 1000, 1)}


def measure(page: Page, api: Api, video: Path, clips: int) -> dict:
    result: dict = {"clips": clips}
    project = api.call("POST", "/projects", {"name": f"{clips} clips", "kind": "horizontal"})["id"]
    try:
        page.goto(f"{api.url}/#/project/{project}")
        with page.expect_file_chooser() as chooser:
            page.get_by_role("button", name="Add files").click()
        chooser.value.set_files(video)
        page.get_by_role("button", name="video.webm").wait_for()
        page.goto(f"{api.url}/#/")
        page.wait_for_timeout(500)
        with colleague(api, project) as other:
            fill(other, clips)

        # From an empty page, with everything the browser may have cached already.
        page.goto("about:blank")
        begin = time.perf_counter()
        page.goto(f"{api.url}/#/project/{project}")
        page.locator(".canvas .picture, .canvas .drawing").first.wait_for(state="attached")
        page.evaluate("() => new Promise(done => requestIdleCallback(done))")
        result["open"] = round((time.perf_counter() - begin) * 1000)
        page.wait_for_timeout(3000)

        page.locator(".clip").nth(2).click(position={"x": 60, "y": 30})
        page.evaluate("window.delays.length = 0")
        for _ in range(10):
            page.keyboard.press("Shift+ArrowRight")
            page.wait_for_timeout(150)
        result["jump by a second"] = inputs(page)

        page.keyboard.press("Home")
        page.keyboard.press("ArrowRight")
        page.keyboard.press("Shift+ArrowRight")
        inputs(page)
        for _ in range(5):
            page.keyboard.press("s")
            page.wait_for_timeout(300)
            page.keyboard.press("Control+z")
            page.wait_for_timeout(300)
        result["split or undo"] = inputs(page)

        box = page.locator("[data-clip=clip_4]").bounding_box()
        assert box
        x, y = box["x"] + box["width"] / 2, box["y"] + box["height"] / 2
        page.mouse.move(x, y)
        page.mouse.down()
        page.mouse.move(x + 10, y)
        inputs(page)
        for i in range(60):
            page.mouse.move(x + 10 + i * 4, y)
            page.wait_for_timeout(16)
        result["drag a clip"] = inputs(page)
        page.mouse.up()
        page.keyboard.press("Control+z")

        page.keyboard.press("Home")
        page.keyboard.press("Space")
        page.wait_for_timeout(1000)
        result["playing"] = pictures(page, 6)
        with colleague(api, project) as other:
            angle = itertools.count(1)

            def turn() -> None:
                patch = {"rotation": next(angle)}
                other.edit({"op": "set_transform", "clip_id": f"clip_{clips - 1}", "patch": patch})

            result["playing while others edit"] = pictures(page, 6, turn)
        page.keyboard.press("Space")
        result["elements"] = page.evaluate("document.querySelectorAll('*').length")
        memory = page.evaluate(
            "(window.engine.buffer.byteLength + performance.memory.usedJSHeapSize) / 1e6"
        )
        result["memory_mb"] = round(memory)
    finally:
        page.goto("about:blank")
        api.call("DELETE", f"/projects/{project}")
    return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--url", default="http://localhost:8000")
    parser.add_argument("--clips", type=int, nargs="+", default=[100, 1000])
    parser.add_argument("--visible", action="store_true", help="show the browser")
    options = parser.parse_args()
    api = Api(options.url)
    api.sign_in()
    with tempfile.TemporaryDirectory() as folder, sync_playwright() as p:
        video = make_video(Path(folder))
        browser = p.chromium.launch(
            channel=os.environ.get("RUSTYCUT_E2E_BROWSER"),
            headless=not options.visible,
            args=["--enable-precise-memory-info", "--autoplay-policy=no-user-gesture-required"],
        )
        page = browser.new_context(viewport={"width": 1400, "height": 900}).new_page()
        page.set_default_timeout(120_000)
        page.add_init_script(MEASURE)
        page.goto(options.url)
        page.get_by_label("Email").fill(EMAIL)
        page.get_by_label("Password").fill(PASSWORD)
        page.locator("form button[type=submit]").click()
        page.get_by_role("button", name="New project").wait_for()
        for clips in options.clips:
            print(json.dumps(measure(page, api, video, clips)), flush=True)
        browser.close()


if __name__ == "__main__":
    main()
