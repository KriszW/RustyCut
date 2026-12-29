"""Drives a running server in a real browser, with two people at once.

    docker compose up -d
    pip install playwright pytest && playwright install chromium
    RUSTYCUT_E2E_URL=http://localhost:8000 pytest e2e

Use a server without accounts, for example a fresh one. FFmpeg creates the test video. If the server runs
in a container, RUSTYCUT_E2E_HOST is the name under which it reaches this computer.
"""

import json
import os
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest
from playwright.sync_api import Browser, Page, expect, sync_playwright

URL = os.environ.get("RUSTYCUT_E2E_URL", "http://localhost:8000")
HOST = os.environ.get("RUSTYCUT_E2E_HOST", "127.0.0.1")
PASSWORD = "correct horse battery"
# What the browser remembers about the last sign-in.
SESSION: list[str] = []


@pytest.fixture(scope="module")
def browser():
    with sync_playwright() as p:
        # A pretend microphone, so that recording can be tested without asking anybody.
        browser = p.chromium.launch(
            channel=os.environ.get("RUSTYCUT_E2E_BROWSER"),
            args=["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream"],
        )
        yield browser
        browser.close()


@pytest.fixture(scope="module")
def video(tmp_path_factory: pytest.TempPathFactory) -> Path:
    file = tmp_path_factory.mktemp("media") / "clip.webm"
    command = ["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=6"]
    command += ["-f", "lavfi", "-i", "sine=440:d=6", "-c:v", "libvpx", "-b:v", "1M"]
    subprocess.run([*command, "-c:a", "libopus", str(file)], check=True)
    return file


@pytest.fixture(scope="module")
def speech(tmp_path_factory: pytest.TempPathFactory) -> Path:
    """Six seconds with sound from 1 to 2 s and from 3 to 5 s."""
    file = tmp_path_factory.mktemp("media") / "speech.mp4"
    sound = "sine=440:d=6,volume='if(between(t,1,2)+between(t,3,5),4,0)':eval=frame"
    command = ["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=6"]
    command += ["-f", "lavfi", "-i", sound, "-c:v", "libx264", "-pix_fmt", "yuv420p"]
    subprocess.run([*command, "-c:a", "aac", str(file)], check=True)
    return file


@pytest.fixture(scope="module")
def cameras(tmp_path_factory: pytest.TempPathFactory) -> list[Path]:
    """The same event from two cameras. The second one began 1.5 seconds later. In the first one, a
    detailed square moves to the right."""
    folder = tmp_path_factory.mktemp("cameras")
    n = "floor(t*5)"
    tone = f"sin(2*PI*(250+90*mod(sin({n}*78.233)*4375.8,20))*t)*exp(-4*mod(t*5,1))"
    event = f"aevalsrc='{tone}*gt(mod(abs(sin({n}*12.99)*437.58),1),0.35)':s=48000:d=12"
    square = "mandelbrot=s=90x90:r=30:start_scale=0.8:end_scale=0.8[o];"
    moving = "color=gray:s=640x360:r=30[b];[b][o]overlay=x='60+40*t':y=130"
    files = []
    for name, picture, start in (("one", square + moving, 0), ("two", "color=blue:s=640x360:r=30", 1.5)):
        sound = f"{event},atrim=start={start},asetpts=PTS-STARTPTS"
        command = ["ffmpeg", "-v", "error", "-filter_complex", f"{picture}[v];{sound}[a]"]
        command += ["-map", "[v]", "-map", "[a]", "-t", "9", "-c:v", "libx264", "-pix_fmt", "yuv420p"]
        files.append(folder / f"{name}.mp4")
        subprocess.run([*command, "-c:a", "aac", str(files[-1])], check=True)
    return files


@pytest.fixture(scope="module")
def people(tmp_path_factory: pytest.TempPathFactory) -> Path:
    """Two people below a black edge. The one on the left moves to the right."""
    face = Path(__file__).parents[1] / "crates" / "rustycut" / "tests" / "face.jpg"
    file = tmp_path_factory.mktemp("media") / "people.mp4"
    edge = "drawbox=h=40:color=black:t=fill"
    both = "[0:v]split[a][b];[1:v][a]overlay=x=60+100*t:y=80[c];[c][b]overlay=x=960:y=200"
    command = ["ffmpeg", "-v", "error", "-loop", "1", "-framerate", "30", "-i", str(face)]
    command += ["-f", "lavfi", "-i", f"color=gray:s=1280x720:r=30,{edge}", "-filter_complex", both]
    subprocess.run([*command, "-t", "4", "-c:v", "libx264", "-pix_fmt", "yuv420p", str(file)], check=True)
    return file


@pytest.fixture(scope="module")
def stream(tmp_path_factory: pytest.TempPathFactory) -> Path:
    """A game with a camera at x 40 to 360 and y 500 to 680 of 1280 x 720."""
    face = Path(__file__).parents[1] / "crates" / "rustycut" / "tests" / "face.jpg"
    file = tmp_path_factory.mktemp("media") / "stream.mp4"
    game = "[1:v]scroll=h=0.013:v=0.007,drawbox=x=40:y=500:w=320:h=180:color=navy:t=fill[game];"
    command = ["ffmpeg", "-v", "error", "-loop", "1", "-framerate", "30", "-i", str(face)]
    command += ["-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30", "-f", "lavfi", "-i", "sine=frequency=300"]
    command += ["-filter_complex", f"{game}[0:v]scale=130:-2[a];[game][a]overlay=x=140:y=520[out]"]
    command += ["-map", "[out]", "-map", "2:a", "-t", "8", "-c:v", "libx264", "-pix_fmt", "yuv420p"]
    subprocess.run([*command, "-c:a", "aac", str(file)], check=True)
    return file


@pytest.fixture
def model():
    """Pretends to be a language model. Without prepared answers it thinks forever."""
    answers: list[dict] = []
    closing = threading.Event()

    class Model(BaseHTTPRequestHandler):
        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            if not answers:
                closing.wait()
                return
            answer = answers.pop(0)
            is_error = "error" in answer
            self.reply(400 if is_error else 200, answer if is_error else {"choices": [{"message": answer}]})

        def do_GET(self):
            found = self.path == "/v1/models"
            self.reply(200 if found else 404, {"data": [{"id": "another"}, {"id": "pretend"}]} if found else {})

        def reply(self, status: int, answer: dict):
            body = json.dumps(answer)
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body.encode())

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("" if HOST != "127.0.0.1" else HOST, 0), Model)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield f"http://{HOST}:{server.server_port}/v1", answers
    closing.set()
    server.shutdown()


def open_page(browser: Browser, phone: bool = False) -> tuple[Page, list[str]]:
    size = {"width": 390, "height": 780} if phone else {"width": 1400, "height": 900}
    page = browser.new_context(viewport=size, is_mobile=phone, has_touch=phone).new_page()
    errors: list[str] = []
    page.on("console", lambda m: errors.append(m.text) if m.type == "error" else None)
    page.on("pageerror", lambda e: errors.append(str(e)))
    return page, errors


def number(page: Page, label: str) -> float:
    return float(page.locator(f".inspector input[aria-label^='{label} in']").first.input_value())


def drag(page: Page, x: float, y: float, dx: float, dy: float) -> None:
    page.mouse.move(x, y)
    page.mouse.down()
    page.mouse.move(x + dx / 2, y + dy / 2, steps=3)
    page.mouse.move(x + dx, y + dy, steps=3)
    page.mouse.up()


def brightness(screenshot: bytes, box: dict[str, float]) -> int:
    """The mean of the middle of a box, from 0 to 255."""
    x, y, w, h = box["x"], box["y"], box["width"], box["height"]
    middle = f"crop={w / 2:.0f}:{h / 2:.0f}:{x + w / 4:.0f}:{y + h / 4:.0f},scale=1:1:flags=area"
    command = ["ffmpeg", "-v", "error", "-i", "-", "-vf", middle, "-pix_fmt", "gray", "-f", "rawvideo", "-"]
    return subprocess.run(command, input=screenshot, capture_output=True, check=True).stdout[0]


def test_two_people_edit_one_video(browser: Browser, video: Path):
    anna, anna_errors = open_page(browser)
    anna.goto(URL)
    anna.get_by_label("Your name").fill("Anna")
    anna.get_by_label("Email").fill("anna@example.com")
    anna.get_by_label("Password").fill(PASSWORD)
    anna.locator("form button[type=submit]").click()

    anna.get_by_role("button", name="New project").click()
    anna.get_by_label("Name").fill("Holiday")
    anna.get_by_text("16:9 for YouTube").click()
    anna.get_by_role("button", name="Create").click()
    with anna.expect_file_chooser() as chooser:
        anna.get_by_role("button", name="Add files").click()
    chooser.value.set_files(video)
    anna.get_by_role("button", name="clip.webm").click()
    expect(anna.locator(".clip")).to_have_count(1)

    # Move a title by dragging it on the picture. One undo takes the whole movement back.
    anna.get_by_role("button", name="Text", exact=True).click()
    anna.get_by_role("button", name="Title", exact=True).click()
    box = anna.locator(".handles").bounding_box()
    canvas = anna.locator(".overlay").bounding_box()
    assert box and canvas
    drag(anna, box["x"] + box["width"] / 2, box["y"] + box["height"] / 2, 120, 60)
    expect(anna.get_by_role("button", name="Undo")).to_be_enabled()
    assert number(anna, "X") == pytest.approx(120 / canvas["width"] * 100, abs=0.6)
    anna.keyboard.press("Control+z")
    assert number(anna, "X") == 0

    # What was just typed is kept, although moving the title does not take the focus from the field.
    typed = anna.get_by_role("textbox", name="Text", exact=True)
    typed.press("Control+a")
    typed.press_sequentially("Summer")
    drag(anna, box["x"] + box["width"] / 2, box["y"] + box["height"] / 2, 0, -60)
    expect(typed).to_have_value("Summer")
    typed.press_sequentially("!")
    anna.locator(".clip.video").click()
    expect(anna.locator(".clip.text")).to_contain_text("Summer!")

    # Somebody else joins through a link and both see what the other does.
    anna.get_by_role("button", name="Share").click()
    anna.get_by_role("button", name="Create a link").click()
    link = anna.get_by_label("Invitation link").input_value()
    anna.keyboard.press("Escape")
    ben, ben_errors = open_page(browser, phone=True)
    ben.goto(link)
    ben.get_by_label("Your name").fill("Ben")
    ben.get_by_label("Email").fill("ben@example.com")
    ben.get_by_label("Password").fill(PASSWORD)
    ben.locator("form button[type=submit]").click()
    ben.get_by_text("Holiday").click()
    expect(anna.locator(".avatars li")).to_have_count(1)
    ben.get_by_role("button", name="Text", exact=True).click()
    ben.get_by_role("button", name="Rectangle").click()
    expect(anna.locator(".clip.shape")).to_have_count(1)
    expect(anna.locator(".their-selection")).to_have_count(1)
    # The areas for fingers around the handles must not cover a small object.
    ben.get_by_role("button", name="Title", exact=True).click()
    ben.get_by_role("button", name="Text", exact=True).click()
    hit = """box => { const r = box.getBoundingClientRect();
        return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2).className }"""
    assert "handle" not in ben.locator(".handles").evaluate(hit)
    export = ben.get_by_role("button", name="Export").first.bounding_box()
    assert export and export["x"] + export["width"] <= 390

    # Skills are offered while typing and can be added to the project.
    anna.get_by_role("button", name="Assistant", exact=True).click()
    anna.get_by_role("button", name="Skills").click()
    anna.get_by_role("button", name="New skill").click()
    dialog = anna.locator("dialog[open]")
    dialog.get_by_label("Name").fill("Brand Titles")
    dialog.get_by_label("When to use it").fill("Titles in our style")
    dialog.get_by_label("Instructions").fill("Use yellow.")
    dialog.get_by_role("button", name="Save in this project").click()
    expect(dialog.get_by_text("/brand-titles")).to_be_visible()
    anna.keyboard.press("Escape")

    anna.get_by_role("button", name="Export").first.click()
    dialog.get_by_label("Quality").select_option("draft")
    dialog.get_by_role("button", name="Export").click()
    with anna.expect_download(timeout=120_000) as download:
        dialog.get_by_role("link", name="Download").click(timeout=120_000)
    assert download.value.suggested_filename == "Holiday.mp4"
    assert download.value.path().stat().st_size > 10_000

    assert anna_errors + ben_errors == []


def clips(page: Page) -> list[tuple[str, int, int]]:
    """Name, left edge and width of every clip on the timeline, from top to bottom."""
    read = """all => all.map(c => [c.querySelector('.clip-label').textContent.trim(),
        Math.round(parseFloat(c.style.left)), Math.round(parseFloat(c.style.width))])"""
    return [tuple(c) for c in page.locator(".clip").evaluate_all(read)]


def test_editing_tools(browser: Browser, speech: Path):
    page, errors = open_page(browser)
    page.goto(URL)
    page.get_by_label("Email").fill("anna@example.com")
    page.get_by_label("Password").fill(PASSWORD)
    page.locator("form button[type=submit]").click()
    page.get_by_role("button", name="New project").click()
    page.get_by_label("Name").fill("Tools")
    page.get_by_text("16:9 for YouTube").click()
    page.get_by_role("button", name="Create").click()
    with page.expect_file_chooser() as chooser:
        page.get_by_role("button", name="Add files").click()
    chooser.value.set_files(speech)
    page.get_by_role("button", name="speech.mp4").click()
    expect(page.locator(".waveform")).to_have_count(1, timeout=30_000)

    # Cut out the silences, take it back, and cut by hand. One second is 60 pixels wide.
    page.get_by_role("button", name="Remove silences").click()
    expect(page.locator(".clip")).to_have_count(2, timeout=60_000)
    assert sum(width for _, _, width in clips(page)) == pytest.approx(3.5 * 60, abs=20)
    page.keyboard.press("Control+z")
    expect(page.locator(".clip")).to_have_count(1)
    page.keyboard.press("Home")
    for _ in range(2):
        page.keyboard.press("Shift+ArrowRight")
        page.keyboard.press("s")
    assert [c[1:] for c in clips(page)] == [(0, 60), (60, 60), (120, 240)]

    # Select two clips with a rectangle and move them together.
    page.keyboard.press("Escape")
    row = page.locator(".track-clips").nth(1).bounding_box()
    assert row
    drag(page, row["x"] + 400, row["y"] + 6, -230, 30)
    expect(page.locator(".clip.selected")).to_have_count(1)
    page.locator(".clip").nth(1).click(modifiers=["Shift"])
    expect(page.locator(".clip.selected")).to_have_count(2)
    last = page.locator(".clip").nth(2).bounding_box()
    assert last
    drag(page, last["x"] + 100, last["y"] + 30, 90, 0)
    assert [c[1:] for c in clips(page)] == [(0, 60), (150, 60), (210, 240)]
    page.keyboard.press("Control+z")

    # After Escape, one of them can be selected on its own again.
    page.keyboard.press("Escape")
    page.locator(".clip").nth(1).click(button="right")
    page.keyboard.press("Escape")
    expect(page.locator(".clip.selected")).to_have_count(1)
    page.locator(".clip").nth(2).click(modifiers=["Shift"])

    # Copy and paste at the end, then delete through the context menu.
    page.keyboard.press("Control+c")
    page.keyboard.press("End")
    page.keyboard.press("Control+v")
    assert [c[1:] for c in clips(page)][3:] == [(360, 60), (420, 240)]
    page.locator(".clip.selected").first.click(button="right", position={"x": 20, "y": 30})
    page.get_by_role("menuitem", name="Delete Del", exact=True).click()
    expect(page.locator(".clip")).to_have_count(3)

    # A marker can be named, and a clip snaps to it.
    page.keyboard.press("Home")
    for _ in range(8):
        page.keyboard.press("Shift+ArrowRight")
    page.keyboard.press("m")
    assert page.locator(".marker").count() == 1, "the playhead stops at the end of the video"
    page.locator(".marker").click()
    page.get_by_role("menuitem", name="Rename").click()
    page.locator("dialog[open]").get_by_label("Name").fill("The end")
    page.locator("dialog[open]").get_by_role("button", name="Rename").click()
    expect(page.locator(".marker")).to_have_attribute("title", "The end")

    # Looks and masks change what is shown.
    page.locator(".clip").first.click()
    page.keyboard.press("Home")
    page.get_by_role("button", name="Noir").click()
    page.get_by_text("Mask", exact=True).click()
    page.locator("details", has=page.get_by_text("Mask", exact=True)).get_by_label("Shape").select_option("heart")
    picture = page.locator(".canvas .picture").first
    filters = picture.evaluate("e => e.style.filter")
    assert "#look-" in filters and "saturate(0)" in filters
    mask = page.locator(".masked").first.evaluate("e => getComputedStyle(e).maskImage")
    assert "data:image/svg" in mask

    # A tool that makes a new file. The clip then shows that file.
    page.get_by_role("button", name="Reverse").click()
    expect(page.locator(".clip-label", has_text="speech (reversed)")).to_have_count(1, timeout=60_000)

    # Text that is typed is only complete at the end.
    page.keyboard.press("Escape")
    page.keyboard.press("Home")
    page.get_by_role("button", name="Text", exact=True).click()
    page.get_by_role("button", name="Typed").click()
    hidden = page.locator(".drawing tspan[fill-opacity='0.000']")
    expect(hidden).to_have_count(4)
    page.keyboard.press("Shift+ArrowRight")
    page.keyboard.press("Shift+ArrowRight")
    expect(hidden).to_have_count(0)

    # Record a voice. It lands on an audio track where the playhead was.
    page.get_by_role("button", name="Media", exact=True).click()
    page.keyboard.press("Home")
    page.get_by_role("button", name="Record voice").click()
    page.get_by_role("button", name="Stop recording").wait_for()
    page.wait_for_timeout(1500)
    page.get_by_role("button", name="Stop recording").click()
    voice = page.locator(".clip.sound", has_text="Voice 1.webm")
    expect(voice).to_have_count(1, timeout=30_000)
    length = next(width for name, _, width in clips(page) if name == "Voice 1.webm")
    assert 70 <= length <= 180

    page.get_by_role("button", name="Export").first.click()
    dialog = page.locator("dialog[open]")
    dialog.get_by_label("File type").select_option("mp3")
    expect(dialog.get_by_text("Frames per second")).to_have_count(0)
    dialog.get_by_role("button", name="Export").click()
    with page.expect_download(timeout=120_000) as download:
        dialog.get_by_role("link", name="Download").click(timeout=120_000)
    assert download.value.suggested_filename == "Tools.mp3"
    if folder := os.environ.get("RUSTYCUT_E2E_SHOTS"):
        page.keyboard.press("Escape")
        page.locator(".clip.video").first.click()
        page.screenshot(path=Path(folder) / "tools.png")
    assert errors == []


def sign_in(page: Page) -> str:
    """Goes on with the session of an earlier test if there is one, because the server only allows a
    few sign-ins in a row. Returns the token."""
    page.goto(URL)
    if SESSION:
        page.evaluate("s => localStorage.setItem('rustycut.account', s)", SESSION[-1])
        page.reload()
    start, email = page.get_by_role("button", name="New project"), page.get_by_label("Email")
    expect(start.or_(email)).to_be_visible()
    if email.is_visible():
        email.fill("anna@example.com")
        page.get_by_label("Password").fill(PASSWORD)
        page.locator("form button[type=submit]").click()
        start.wait_for()
        SESSION.append(page.evaluate("localStorage.getItem('rustycut.account')"))
    return json.loads(SESSION[-1])["token"]


def test_the_assistant_can_be_watched_and_stopped(browser: Browser, model: tuple[str, list[dict]]):
    address, answers = model
    page, errors = open_page(browser)
    sign_in(page)
    page.get_by_role("button", name="New project").click()
    page.get_by_label("Name").fill("Slow")
    page.get_by_role("button", name="Create").click()
    page.get_by_role("button", name="Assistant", exact=True).click()
    page.get_by_role("button", name="Set up").click()
    dialog = page.locator("dialog[open]")
    dialog.get_by_label("Where it runs").select_option("Another server")
    # Both ends of the address can be forgotten, and the models are listed as soon as it is entered.
    dialog.get_by_label("Server address").fill(address.removeprefix("http://").removesuffix("/v1"))
    dialog.get_by_label("Server address").press("Tab")
    dialog.locator("select", has_text="pretend").select_option("pretend")
    answers.append({"role": "assistant", "content": "Hello"})
    dialog.get_by_role("button", name="Save and test").click()
    expect(page.get_by_text("The assistant is ready.")).to_be_visible(timeout=20_000)

    # A model that takes too long can be stopped, and the message is not lost.
    message = page.get_by_label("Message to the assistant")
    message.fill("Call it Summer")
    message.press("Enter")
    running = page.locator(".chat .running")
    expect(running).to_contain_text("Thinking", timeout=20_000)
    expect(running).to_contain_text("0:02", timeout=20_000)
    running.get_by_role("button", name="Cancel").click()
    expect(page.get_by_text("Stopped. Nothing was changed.")).to_be_visible(timeout=20_000)
    expect(running).to_have_count(0)
    expect(message).to_have_value("Call it Summer")

    # If the model gives up in the middle, what it did is kept and it can go on.
    call = {"name": "rename_project", "arguments": '{"name": "Summer"}'}
    calls = [{"id": "1", "type": "function", "function": call}]
    answers.append({"role": "assistant", "content": None, "tool_calls": calls})
    answers.append({"error": {"message": "out of memory"}})
    message.press("Enter")
    expect(page.get_by_text("This is not finished yet")).to_be_visible(timeout=20_000)
    expect(page.get_by_role("button", name="Undo")).to_be_enabled()
    answers += [{"role": "assistant", "content": "That is all."}] * 3
    page.get_by_role("button", name="Go on").click()
    expect(page.get_by_text("That is all.")).to_be_visible(timeout=20_000)
    expect(page.get_by_role("button", name="Go on")).to_have_count(0)

    # What needs the speech model offers to download it.
    calls[0]["function"] = {"name": "add_captions", "arguments": "{}"}
    answers.append({"role": "assistant", "content": None, "tool_calls": calls})
    answers += [{"role": "assistant", "content": "Please press the button."}] * 2
    message.fill("Add captions")
    message.press("Enter")
    expect(page.get_by_text("Please press the button.")).to_be_visible(timeout=20_000)
    hint = page.locator(".chat .hint", has_text="Captions need a speech model")
    expect(hint.get_by_role("button", name="Download")).to_be_enabled()
    assert errors == []


def test_mistakes_can_be_taken_back(browser: Browser):
    page, errors = open_page(browser)
    sign_in(page)
    page.get_by_role("button", name="New project").click()
    page.get_by_label("Name").fill("Careful")
    page.get_by_role("button", name="Create").click()
    page.get_by_role("button", name="Text", exact=True).click()
    page.get_by_role("button", name="Title", exact=True).click()
    page.get_by_role("button", name="Rectangle").click()
    expect(page.locator(".clip")).to_have_count(2)

    # Undo still works after the project was closed.
    page.get_by_role("link", name="Back to projects").click()
    page.get_by_text("Careful").click()
    expect(page.locator(".clip")).to_have_count(2)
    page.get_by_role("button", name="Undo").click()
    expect(page.locator(".clip")).to_have_count(1)
    page.reload()
    page.get_by_role("button", name="Redo").click()
    expect(page.locator(".clip")).to_have_count(2)

    # Going back to a version is one step that can be undone.
    page.get_by_role("button", name="Earlier versions").click()
    dialog = page.locator("dialog[open]")
    dialog.get_by_label("Name the current version").fill("With both")
    dialog.get_by_role("button", name="Save").click()
    expect(dialog.get_by_text("With both")).to_be_visible()
    page.keyboard.press("Escape")
    page.keyboard.press("Control+a")
    page.keyboard.press("Delete")
    expect(page.locator(".clip")).to_have_count(0)
    page.get_by_role("button", name="Earlier versions").click()
    dialog.get_by_role("listitem").filter(has_text="With both").get_by_role("button").click()
    expect(page.locator(".clip")).to_have_count(2)
    expect(page.locator("dialog[open]")).to_have_count(0)
    page.keyboard.press("Control+z")
    expect(page.locator(".clip")).to_have_count(0)

    # A deleted project comes back from the trash.
    page.get_by_role("link", name="Back to projects").click()
    page.get_by_role("button", name="Delete Careful").click()
    page.locator("dialog[open]").get_by_role("button", name="Delete").click()
    page.get_by_text("Trash (1)").click()
    page.get_by_role("button", name="Restore Careful").click()
    expect(page.get_by_role("link", name="Careful")).to_be_visible()
    expect(page.get_by_text("Trash (1)")).to_have_count(0)
    assert errors == []


@pytest.mark.parametrize("phone", [False, True])
def test_a_wide_video_in_a_short_can_be_scaled(browser: Browser, video: Path, phone: bool):
    page, errors = open_page(browser, phone)
    sign_in(page)
    page.get_by_role("button", name="New project").click()
    page.get_by_label("Name").fill("Phone" if phone else "Computer")
    page.get_by_role("button", name="Create").click()
    with page.expect_file_chooser() as chooser:
        page.get_by_role("button", name="Add files").click()
    chooser.value.set_files(video)
    page.get_by_role("button", name="clip.webm").click()
    # The timeline shows the new clip although the panel is still open.
    timeline = page.locator(".timeline-scroll").bounding_box()
    clip = page.locator(".clip").bounding_box()
    assert timeline and clip
    assert timeline["y"] <= clip["y"] <= timeline["y"] + timeline["height"] - clip["height"]

    # The video is three times as wide as the picture, so its corners are far outside.
    area = page.locator(".stage-area").bounding_box()
    assert area
    for handle in page.locator(".handle").all():
        box = handle.bounding_box()
        assert box and area["x"] <= box["x"] <= area["x"] + area["width"] - box["width"]
        assert area["y"] <= box["y"] <= area["y"] + area["height"] - box["height"]
    corner = page.locator(".handle.se").bounding_box()
    outline = page.locator(".handles").bounding_box()
    assert corner and outline
    drag(page, corner["x"] + 7, corner["y"] + 7, -40, -40)
    smaller = page.locator(".handles").bounding_box()
    assert smaller and smaller["width"] < outline["width"] * 0.95
    assert errors == []


def test_cameras_looks_and_followed_objects(browser: Browser, cameras: list[Path], tmp_path: Path):
    page, errors = open_page(browser)
    sign_in(page)
    page.get_by_role("button", name="New project").click()
    page.get_by_label("Name").fill("Concert")
    page.get_by_text("16:9 for YouTube").click()
    page.get_by_role("button", name="Create").click()
    look = tmp_path / "Inverted.cube"
    look.write_text("LUT_1D_SIZE 2\n1 1 1\n0 0 0\n")
    with page.expect_file_chooser() as chooser:
        page.get_by_role("button", name="Add files").click()
    chooser.value.set_files([*cameras, look])
    for name in ("one.mp4", "two.mp4"):
        page.get_by_role("button", name=name).click()
    expect(page.locator(".clip")).to_have_count(2)

    # The cameras are matched by their sound. One second is 60 pixels wide.
    page.keyboard.press("Control+a")
    page.get_by_role("button", name="Multi-camera").click()
    expect(page.locator(".camera")).to_have_count(2, timeout=60_000)
    cut = page.locator(".track", has_text="Cameras").locator(".clip")
    expect(cut).to_have_count(2)
    second = page.locator(".camera-source", has_text="Camera 2").locator(".clip")
    left = second.evaluate("e => parseFloat(e.style.left)")
    assert left == pytest.approx(1.5 * 60, abs=1)
    page.keyboard.press("Home")
    expect(page.locator(".camera").nth(1)).to_be_disabled()
    for _ in range(3):
        page.keyboard.press("Shift+ArrowRight")
    page.locator(".camera").nth(1).click()
    expect(page.locator(".camera").nth(1)).to_have_attribute("aria-pressed", "true")
    page.keyboard.press("Shift+ArrowRight")
    page.keyboard.press("1")
    expect(page.locator(".camera").first).to_have_attribute("aria-pressed", "true")
    names = [c[0] for c in clips(page)][:4]
    assert names == ["Camera 1", "Camera 2", "Camera 1", "Camera 2"]

    # An adjustment layer follows the square. It is hidden while the box is drawn.
    page.keyboard.press("Home")
    page.get_by_role("button", name="Text", exact=True).click()
    page.get_by_role("button", name="Adjustment layer").click()
    page.get_by_role("button", name="Follow an object").click()
    area = page.locator(".picker").bounding_box()
    assert area
    k = area["width"] / 640
    drag(page, area["x"] + 55 * k, area["y"] + 125 * k, 100 * k, 100 * k)
    expect(page.locator(".picker")).to_have_count(0)
    expect(page.get_by_text("Follow an object: done")).to_be_visible(timeout=60_000)
    before = number(page, "X")
    page.keyboard.press("Shift+ArrowRight")
    assert number(page, "X") - before == pytest.approx(40 / 640 * 100, abs=0.8)

    # The look from the file turns the grey background around. The preview draws it.
    page.get_by_label("LUT").select_option(label="Inverted.cube")
    expect(page.locator(".is-drawn").first).to_be_attached()
    if folder := os.environ.get("RUSTYCUT_E2E_SHOTS"):
        page.screenshot(path=Path(folder) / "cameras.png")
    assert errors == []


def test_faces_are_hidden_and_a_vertical_version_is_made(browser: Browser, people: Path):
    page, errors = open_page(browser)
    sign_in(page)
    page.get_by_role("button", name="New project").click()
    page.get_by_label("Name").fill("Interview")
    page.get_by_text("16:9 for YouTube").click()
    page.get_by_role("button", name="Create").click()
    with page.expect_file_chooser() as chooser:
        page.get_by_role("button", name="Add files").click()
    chooser.value.set_files(people)
    page.get_by_role("button", name="people.mp4").click()
    expect(page.locator(".clip")).to_have_count(1)

    # Both faces are found, and the preview draws the blur.
    stage = page.locator(".overlay").bounding_box()
    assert stage
    for _ in range(40):
        visible = page.screenshot()
        if brightness(visible, stage) > 60:
            break
        page.wait_for_timeout(500)
    page.get_by_role("button", name="Hide all faces").click()
    expect(page.get_by_text("Hide all faces: done")).to_be_visible(timeout=120_000)
    hidden = page.locator(".hidden-areas li")
    expect(hidden).to_have_text(["FaceShow again", "Face 2Show again"])
    expect(page.locator(".is-drawn")).to_be_attached()
    shots = os.environ.get("RUSTYCUT_E2E_SHOTS")
    if shots:
        page.screenshot(path=Path(shots) / "faces.png")

    # The list shows on the picture which one is meant.
    stage = page.locator(".overlay").bounding_box()
    assert stage
    places = []
    for area in hidden.all():
        area.hover()
        box = page.locator(".pointed-area").bounding_box()
        assert box
        places.append((box["x"] + box["width"] / 2 - stage["x"]) / stage["width"])
        # Its colours are those of the face and not of another part of the picture.
        assert brightness(page.screenshot(), box) == pytest.approx(brightness(visible, box), abs=25)
    assert min(places) < 0.3 and max(places) > 0.7
    hidden.nth(places.index(max(places))).get_by_role("button").click()
    expect(hidden).to_have_count(1)

    # Anything else is chosen with a box.
    page.get_by_role("button", name="Hide something").click()
    expect(page.get_by_text("Draw a box around")).to_be_visible()
    drag(page, stage["x"] + stage["width"] * 0.77, stage["y"] + stage["height"] * 0.3, 60, 60)
    expect(page.get_by_text("Hide something: done")).to_be_visible(timeout=60_000)
    expect(hidden).to_have_count(2)
    expect(hidden.last).to_contain_text("Object")
    page.get_by_role("button", name="Show everything again (2)").click()
    expect(hidden).to_have_count(0)
    page.get_by_role("button", name="Undo").click()
    expect(hidden).to_have_count(2)

    # The vertical version is opened, and the original is still there.
    page.get_by_role("button", name="Auto", exact=True).click()
    page.get_by_role("button", name="Make vertical version").click()
    expect(page.get_by_text("Vertical version: done")).to_be_visible(timeout=120_000)
    stage = page.locator(".overlay").bounding_box()
    assert stage and stage["height"] > stage["width"] * 1.7
    expect(page.get_by_role("button", name="Make vertical version")).to_have_count(0)
    names = page.get_by_label("Sequence", exact=True).locator("option")
    expect(names).to_have_text(["Main", "Main (vertical)"])
    if shots:
        page.locator(".clip").click()
        page.screenshot(path=Path(shots) / "vertical.png")
    assert errors == []


@pytest.mark.parametrize("phone", [False, True])
def test_the_facecam_is_put_above_or_below_the_game(browser: Browser, stream: Path, phone: bool):
    page, errors = open_page(browser, phone)
    sign_in(page)
    page.get_by_role("button", name="New project").click()
    page.get_by_label("Name").fill("Stream on a phone" if phone else "Stream")
    page.get_by_text("16:9 for YouTube").click()
    page.get_by_role("button", name="Create").click()
    with page.expect_file_chooser() as chooser:
        page.get_by_role("button", name="Add files").click()
    chooser.value.set_files(stream)
    page.get_by_role("button", name="stream.mp4").click()
    expect(page.locator(".clip")).to_have_count(1)
    page.get_by_role("button", name="Auto", exact=True).click()
    section = page.locator(".auto-section").filter(has=page.get_by_role("button", name="Make vertical version"))
    section.get_by_role("button", name="On top").click()

    # A box can be drawn, corrected at a corner and moved, or the app looks for the camera.
    section.get_by_role("button", name="Mark the facecam").click()
    dialog = page.get_by_role("dialog", name="Where is the facecam?")
    done = dialog.get_by_role("button", name="Done")
    expect(done).to_be_disabled()
    expect(dialog.locator("video")).to_be_visible(timeout=60_000)
    picture = dialog.locator(".facecam-picture").bounding_box()
    assert picture and picture["width"] / picture["height"] == pytest.approx(16 / 9, abs=0.02)
    x, y, w, h = picture["x"], picture["y"], picture["width"], picture["height"]

    def edges() -> list[float]:
        box = dialog.locator(".picker-box").bounding_box()
        assert box
        left, top = (box["x"] - x) / w, (box["y"] - y) / h
        return [left, top, left + box["width"] / w, top + box["height"] / h]

    drag(page, x + 0.1 * w, y + 0.2 * h, 0.2 * w, 0.3 * h)
    assert edges() == pytest.approx([0.1, 0.2, 0.3, 0.5], abs=0.02)
    drag(page, x + 0.3 * w, y + 0.5 * h, 0.1 * w, 0.1 * h)
    assert edges() == pytest.approx([0.1, 0.2, 0.4, 0.6], abs=0.02)
    drag(page, x + 0.2 * w, y + 0.4 * h, -0.5 * w, 0.1 * h)
    assert edges() == pytest.approx([0, 0.3, 0.3, 0.7], abs=0.02)
    page.keyboard.press("Tab")
    dialog.locator(".facecam-picture").focus()
    for _ in range(10):
        page.keyboard.press("Shift+ArrowRight")
    assert edges() == pytest.approx([0, 0.3, 0.35, 0.7], abs=0.02)
    dialog.get_by_role("button", name="Find it").click()
    expect(done).to_be_disabled()
    expect(done).to_be_enabled(timeout=120_000)
    assert edges() == pytest.approx([40 / 1280, 500 / 720, 360 / 1280, 680 / 720], abs=0.02)
    shots = os.environ.get("RUSTYCUT_E2E_SHOTS")
    size = "phone" if phone else "desktop"
    if shots:
        page.wait_for_timeout(500)
        page.screenshot(path=Path(shots) / f"facecam-mark-{size}.png")
    done.click()
    expect(dialog).to_have_count(0)

    page.get_by_role("button", name="Make vertical version").click()
    expect(page.get_by_text("Vertical version: done")).to_be_visible(timeout=120_000)
    expect(page.locator(".clip")).to_have_count(2)
    places = page.get_by_role("group", name="Facecam", exact=True)
    top, bottom = (places.last.get_by_role("button", name=n) for n in ("On top", "At the bottom"))
    expect(top).to_have_attribute("aria-pressed", "true")
    bottom.click()
    expect(bottom).to_have_attribute("aria-pressed", "true", timeout=60_000)
    expect(top).to_have_attribute("aria-pressed", "false")
    if shots:
        page.wait_for_timeout(2000)
        page.screenshot(path=Path(shots) / f"facecam-{size}.png")
    page.get_by_role("button", name="Undo").click()
    expect(top).to_have_attribute("aria-pressed", "true")
    assert errors == []


def test_a_template_can_be_exported_without_any_files(browser: Browser):
    page, errors = open_page(browser)
    sign_in(page)
    page.get_by_role("button", name="New project").click()
    page.get_by_label("Name").fill("Listicle")
    page.get_by_role("button", name="Three things").click()
    page.get_by_role("button", name="Create").click()
    expect(page.locator(".clip.shape")).to_have_count(4)
    page.locator(".clip", has_text="3 things").click()
    page.locator("textarea[aria-label=Text]").fill("3 tips")
    page.get_by_role("button", name="Export").first.click()
    dialog = page.locator("dialog[open]")
    dialog.get_by_label("Quality").select_option("draft")
    dialog.get_by_role("button", name="Export").click()
    with page.expect_download(timeout=120_000) as download:
        dialog.get_by_role("link", name="Download").click(timeout=120_000)
    assert download.value.suggested_filename == "Listicle.mp4"
    assert errors == []


def test_passwords_can_be_changed_and_reset(browser: Browser):
    page, errors = open_page(browser)
    sign_in(page)
    page.get_by_role("button", name="Your account").click()
    page.get_by_label("Current password").fill(PASSWORD)
    page.get_by_label("New password").fill("a completely new one")
    page.get_by_role("button", name="Change password").click()
    expect(page.get_by_text("Your password was changed")).to_be_visible()

    page.get_by_role("button", name="People").click()
    page.get_by_role("button", name="New password for Anna").click()
    link = page.get_by_label("Link").input_value()
    other, other_errors = open_page(browser, phone=True)
    other.goto(link)
    other.get_by_label("New password").fill(PASSWORD)
    other.get_by_role("button", name="Save and sign in").click()
    expect(other.get_by_role("button", name="New project")).to_be_visible()
    # The first window is signed out by that.
    page.reload()
    expect(page.get_by_role("heading", name="Sign in")).to_be_visible()
    SESSION.clear()
    sign_in(page)
    assert other_errors == []
    assert [e for e in errors if "401" not in e] == []


def test_a_long_timeline_only_draws_what_is_near(browser: Browser):
    page, errors = open_page(browser)
    token = sign_in(page)

    # Ten minutes with a new title every second.
    titles = [
        {
            "id": f"c{i}",
            "start_ms": i * 1000,
            "duration_ms": 1000,
            "content": {"type": "text", "text": f"Title {i}"},
        }
        for i in range(600)
    ]
    tracks = [
        {"id": "low", "name": "Low", "kind": "visual", "clips": titles},
        {"id": "high", "name": "High", "kind": "visual"},
    ]
    size = {"width": 1920, "height": 1080, "fps": 30}
    document = {
        "schema_version": 1,
        "id": "prj_long",
        "name": "Long",
        "kind": "horizontal",
        "sequences": [{"id": "main", "name": "Main", **size, "tracks": tracks}],
    }
    body = {"name": "Long", "kind": "horizontal", "document": document}
    headers = {"Authorization": f"Bearer {token}"}
    made = page.request.post(f"{URL}/api/projects", data=body, headers=headers)
    assert made.ok, made.text()
    page.goto(f"{URL}/#/project/{made.json()['id']}")

    first, last = page.locator(".clip[data-clip=c0]"), page.locator(".clip[data-clip=c599]")
    expect(first).to_be_visible()
    expect(last).to_have_count(0)
    assert page.locator(".clip").count() < 150
    page.keyboard.press("End")
    page.keyboard.press("Space")
    page.keyboard.press("Space")
    scroll = page.locator(".timeline-scroll")
    scroll.evaluate("e => e.scrollLeft = 599 * 60 - 300")
    expect(last).to_be_visible()
    expect(first).to_have_count(0)
    expect(page.locator(".ruler span", has_text="9:58")).to_have_count(1)

    # Drag it to the other track. Its element is removed twice meanwhile: when it changes the track
    # and when that part of the timeline is no longer drawn.
    box = last.bounding_box()
    assert box
    x, y = box["x"] + 30, box["y"] + 25
    page.mouse.move(x, y)
    page.mouse.down()
    page.mouse.move(x - 60, y - 52, steps=4)
    expect(page.locator(".track", has_text="High").locator("[data-clip=c599]")).to_have_count(1)
    scroll.evaluate("e => e.scrollLeft = 0")
    expect(last).to_have_count(0)
    page.mouse.up()
    expect(page.get_by_role("button", name="Undo")).to_be_enabled()
    scroll.evaluate("e => e.scrollLeft = 599 * 60 - 300")
    high = page.locator(".track", has_text="High").locator("[data-clip=c599]")
    expect(high).to_have_css("left", f"{598 * 60}px")
    page.keyboard.press("Control+z")
    expect(high).to_have_count(0)
    expect(last).to_be_visible()

    # When everything fits on the screen, everything is there.
    for _ in range(12):
        page.locator(".timeline-zoom").get_by_label("Zoom out").click()
    expect(page.locator(".clip")).to_have_count(600)
    assert errors == []
