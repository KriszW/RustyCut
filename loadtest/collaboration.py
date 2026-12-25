"""Load test for live collaboration: many people edit projects on a running server at once.

    docker compose up -d
    pip install websockets
    python loadtest/collaboration.py --url http://localhost:8000 --people 10 --seconds 20

Everybody moves the pointer all the time and makes an edit every two seconds, which is more than
real people do. The test measures how long edits and pointers take to reach the others. It also
checks that everybody received the same edits in the same order, and, if the `rustycut` program is
available, that they lead to the project that the server has stored.

Use a server for testing: the first run creates its first account. The projects are deleted again.
Docker Desktop slows down connections from outside, so on Windows and macOS measure from inside:

    docker run --rm --network rustycut_default -v ./loadtest:/loadtest:ro --entrypoint python \\
        rustycut /loadtest/collaboration.py --url http://app:8000
"""

# A test tool: no secrets, and only addresses its user typed.
# ruff: noqa: ASYNC110, S101, S310, S311

import argparse
import asyncio
import json
import math
import multiprocessing
import random
import re
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.request
import zlib
from collections import defaultdict

import websockets

EMAIL, PASSWORD = "load@example.com", "only for load tests"
APPLIED = re.compile(r'\{"type":\s*"applied",\s*"revision":\s*(\d+),\s*"request_id":\s*"([^"]+)"')
POINTER_TIME = re.compile(r'"playhead_ms":\s*(\d+)')
LATER = 20_000_000
"""New clips go behind everything else on the timeline, where nothing is in the way."""


def now() -> float:
    """Milliseconds. All processes on one computer share this clock."""
    return time.monotonic_ns() / 1e6


class Api:
    def __init__(self, url: str) -> None:
        self.url = url.rstrip("/")
        self.token = ""

    def call(self, method: str, path: str, body: dict | None = None):
        request = urllib.request.Request(
            f"{self.url}/api{path}",
            method=method,
            data=json.dumps(body).encode() if body is not None else None,
            headers={"Content-Type": "application/json", "Authorization": f"Bearer {self.token}"},
        )
        with urllib.request.urlopen(request, timeout=120) as answer:
            text = answer.read()
        return json.loads(text) if text else None

    def sign_in(self) -> None:
        account = {"email": EMAIL, "password": PASSWORD, "name": "Load test", "invite": ""}
        first = self.call("GET", "/server")["needs_first_account"]
        path = "/auth/register" if first else "/auth/login"
        try:
            self.token = self.call("POST", path, account)["token"]
        except urllib.error.HTTPError as e:
            sys.exit(f"Cannot sign in ({e.code}). Use a server that has no accounts yet.")


def document(clips: int) -> dict:
    """A project with the given number of texts and shapes, one per second on each track."""
    per_track = 500
    tracks = []
    for t in range(max(1, math.ceil(clips / per_track))):
        content = []
        for i in range(per_track * t, min(clips, per_track * (t + 1))):
            text = {"type": "text", "text": f"Caption number {i}", "size": 80, "shadow": True}
            shape = {"type": "shape", "shape": "star", "width": 300, "height": 300}
            content.append(
                {
                    "id": f"c{i}",
                    "start_ms": (i - per_track * t) * 1000,
                    "duration_ms": 1000,
                    "content": text if i % 3 else shape,
                }
            )
        tracks.append({"id": f"t{t}", "name": f"Track {t}", "kind": "visual", "clips": content})
    main = {"id": "main", "name": "Main", "width": 1080, "height": 1920, "fps": 30}
    return {
        "schema_version": 1,
        "id": "prj_load",
        "name": "Load test",
        "kind": "vertical",
        "assets": [],
        "sequences": [{**main, "tracks": tracks}],
    }


class Person:
    """One client. It behaves like the editor, but only looks at what it needs for measuring."""

    def __init__(self, options: argparse.Namespace, token: str, project: str, number: int) -> None:
        self.options, self.token, self.project, self.number = options, token, project, number
        self.random = random.Random(f"{project}{number}")
        self.waiting: dict[str, float] = {}
        self.answered = asyncio.Event()
        self.times: dict[str, list[float]] = defaultdict(list)
        self.count: dict[str, int] = defaultdict(int)
        self.checksum = 0
        self.revision = 0
        self.first_revision = 0
        self.edits: list[str] = []
        self.own_clips: list[str] = []
        self.before: dict = {}
        self.measuring = False
        self.gone = False

    async def connect(self) -> None:
        started = now()
        address = self.options.url.replace("http", "ws", 1).rstrip("/")
        self.socket = await websockets.connect(
            f"{address}/api/projects/{self.project}/live",
            max_size=None,
            open_timeout=120,
            ping_timeout=120,
            compression="deflate" if self.options.compression else None,
        )
        await self.socket.send(json.dumps({"type": "auth", "token": self.token}))
        # Whoever is already here can be heard before the welcome.
        while not (text := await self.socket.recv()).startswith('{"type":"welcome"'):
            pass
        self.times["join"].append(now() - started)
        welcome = json.loads(text)
        if not self.before:
            self.revision = self.first_revision = welcome["revision"]
            self.before = welcome["project"] if self.number == 0 else {"loaded": True}
        elif welcome["revision"] != self.revision:
            self.count["gaps"] += 1

    async def listen(self) -> None:
        try:
            async for text in self.socket:
                self.receive(text)
        except websockets.ConnectionClosedError:
            pass
        self.gone = True
        self.answered.set()

    def receive(self, text: str) -> None:
        at = now()
        self.count["messages"] += 1
        if text.startswith('{"type":"positions"'):
            # Looking at every pointer would keep the load generator too busy.
            times = POINTER_TIME.findall(text) if self.random.random() < 0.05 else ()
            if self.measuring:
                self.times["pointer"].extend(at - int(t) for t in times)
        elif match := APPLIED.match(text):
            revision, request_id = int(match[1]), match[2]
            if revision != self.revision + 1:
                self.count["gaps"] += 1
            self.revision = revision
            self.checksum = zlib.crc32(text.encode(), self.checksum)
            if self.number == 0:
                self.edits.append(text)
            sent = float(request_id.split("-")[0])
            mine = self.waiting.pop(request_id, None) is not None
            if mine:
                self.answered.set()
            if self.measuring:
                self.times["own edit" if mine else "edit of others"].append(at - sent)
                self.count["applied"] += mine
        elif text.startswith('{"type":"rejected"'):
            self.count["rejected"] += 1
            self.waiting.pop(json.loads(text)["request_id"], None)
            self.answered.set()

    def next_edit(self) -> dict:
        clip = f"c{self.random.randrange(max(1, self.options.clips))}"
        kind = self.random.random()
        if kind < 0.6:
            patch = {"x": self.random.random() - 0.5, "y": self.random.random() - 0.5}
            return {"op": "set_transform", "clip_id": clip, "patch": patch}
        if kind < 0.8:
            patch = {"brightness": 1 + self.random.random() / 2, "blur": self.random.random() * 9}
            return {"op": "set_effects", "clip_id": clip, "patch": patch}
        if len(self.own_clips) > 3:
            return {"op": "remove_clip", "clip_id": self.own_clips.pop(0)}
        self.count["added"] += 1
        added = f"n{self.number}x{self.count['added']}"
        self.own_clips.append(added)
        # Everybody has a place of their own, because clips must not overlap.
        start = LATER + (self.number * 100 + self.count["added"] % 100) * 1000 % 60_000_000
        content = {"type": "text", "text": f"Added by person {self.number}", "size": 90}
        clip = {"id": added, "start_ms": start, "duration_ms": 1000, "content": content}
        return {"op": "add_clip", "track_id": "t0", "clip": clip}

    async def send_edit(self) -> None:
        sent = now()
        request_id = f"{sent:.3f}-{self.number}-{self.count['sent']}"
        self.count["sent"] += 1
        self.waiting[request_id] = sent
        message = {"type": "apply", "request_id": request_id, "command": self.next_edit()}
        await self.socket.send(json.dumps(message))

    async def edit(self, until: float) -> None:
        rate = self.options.edits
        while now() < until and not self.gone:
            if rate > 0:
                await asyncio.sleep(self.random.expovariate(rate))
                if now() < until and not self.gone:
                    await self.send_edit()
            else:
                # As fast as the server answers.
                self.answered.clear()
                await self.send_edit()
                await self.answered.wait()

    async def move_pointer(self, until: float) -> None:
        pause = 1 / self.options.pointer
        await asyncio.sleep(self.random.random() * pause)
        while now() < until and not self.gone:
            position = [self.random.random() - 0.5, self.random.random() - 0.5]
            presence = {"sequence_id": "main", "playhead_ms": int(now()), "pointer": position}
            await self.socket.send(json.dumps({"type": "presence", "presence": presence}))
            self.count["pointers"] += 1
            await asyncio.sleep(pause)

    async def work(self, until: float) -> None:
        jobs = []
        if self.options.edits:
            jobs.append(self.edit(until))
        if self.options.pointer:
            jobs.append(self.move_pointer(until))
        try:
            await asyncio.gather(*jobs)
        except websockets.ConnectionClosed:
            self.gone = True


async def watch_own_delay(delays: list[float]) -> None:
    """Shows whether the load generator itself is too slow, which would spoil the results."""
    while True:
        before = now()
        await asyncio.sleep(0.02)
        delays.append(now() - before - 20)


async def crowd(options: argparse.Namespace, token: str, seats: list[tuple[str, int]], barrier):
    loop = asyncio.get_running_loop()
    people = [Person(options, token, project, number) for project, number in seats]
    delays: list[float] = []
    # Joining together is a test of its own, see --rejoin.
    limit = asyncio.Semaphore(4)

    async def join(person: Person) -> None:
        async with limit:
            await person.connect()

    await asyncio.gather(*(join(p) for p in people))
    listeners = [asyncio.create_task(p.listen()) for p in people]
    await loop.run_in_executor(None, barrier.wait)
    watcher = asyncio.create_task(watch_own_delay(delays))
    start = now()
    until = start + (options.warmup + options.seconds) * 1000
    working = [asyncio.create_task(p.work(until)) for p in people]
    await asyncio.sleep(options.warmup)
    for person in people:
        person.measuring = True
        person.count.clear() if options.edits < 0 else person.count.pop("messages", None)
    await asyncio.gather(*working)
    for person in people:
        person.measuring = False
    watcher.cancel()
    end = now() + 30_000
    while any(p.waiting and not p.gone for p in people) and now() < end:
        await asyncio.sleep(0.05)
    # The last edits of the other processes.
    await loop.run_in_executor(None, barrier.wait)
    await asyncio.sleep(1)
    unanswered = sum(len(p.waiting) for p in people)

    if options.rejoin:
        await loop.run_in_executor(None, barrier.wait)
        await asyncio.gather(*(p.socket.close() for p in people))
        await asyncio.wait(listeners)
        await asyncio.sleep(1)
        await loop.run_in_executor(None, barrier.wait)
        started = now()
        for person in people:
            person.times.pop("join", None)
            person.times["rejoin"] = []
        again = await asyncio.gather(*(p.connect() for p in people), return_exceptions=True)
        failures = [repr(e) for e in again if isinstance(e, BaseException)]
        for person in people:
            person.times["rejoin"] = person.times.pop("join", [])
        listeners = [asyncio.create_task(p.listen()) for p in people]
        print(f"  rejoined in {now() - started:.0f} ms, failures: {failures[:3]}", file=sys.stderr)

    result = {
        "times": defaultdict(list),
        "count": defaultdict(int),
        "delays": delays,
        "unanswered": unanswered,
        "gone": sum(p.gone for p in people) if not options.rejoin else 0,
        "ends": [(p.project, p.first_revision, p.revision, p.checksum) for p in people],
        "history": {p.project: (p.before, p.edits) for p in people if p.number == 0},
    }
    for person in people:
        for name, values in person.times.items():
            result["times"][name].extend(values)
        for name, value in person.count.items():
            result["count"][name] += value
    await asyncio.gather(*(p.socket.close() for p in people))
    result["times"], result["count"] = dict(result["times"]), dict(result["count"])
    return result


def process(options, token, seats, barrier, results) -> None:
    results.put(asyncio.run(crowd(options, token, seats, barrier)))


async def ignore_everything(options, token: str, project: str, stop: asyncio.Event) -> None:
    """A client whose connection got stuck. It must not slow down anybody else."""
    address = options.url.replace("http", "ws", 1).rstrip("/")
    async with websockets.connect(
        f"{address}/api/projects/{project}/live", max_size=None, max_queue=1, ping_interval=None
    ) as socket:
        await socket.send(json.dumps({"type": "auth", "token": token}))
        await stop.wait()


def stuck(options, token, project, stop) -> None:
    async def run() -> None:
        done = asyncio.Event()
        loop = asyncio.get_running_loop()
        loop.run_in_executor(None, lambda: (stop.wait(), loop.call_soon_threadsafe(done.set)))
        jobs = (ignore_everything(options, token, project, done) for _ in range(options.stuck))
        await asyncio.gather(*jobs, return_exceptions=True)

    asyncio.run(run())


def replay(before: dict, edits: list[str], program: str) -> dict:
    """What the editing engine makes out of the edits, independent of the server."""
    requests = [{"method": "open", "project": before}]
    requests += [{"method": "apply", "command": json.loads(e)["command"]} for e in edits]
    requests.append({"method": "snapshot"})
    text = "".join(json.dumps(r) + "\n" for r in requests)
    output = subprocess.run([program, "engine"], input=text, capture_output=True, text=True)
    answers = [json.loads(line) for line in output.stdout.splitlines()]
    assert all("ok" in a for a in answers), "an edit that was sent to everybody is not valid"
    return answers[-1]["ok"]


def differences(a, b, path: str = "") -> list[str]:
    if isinstance(a, dict) and isinstance(b, dict):
        return [
            d for k in a.keys() | b.keys() for d in differences(a.get(k), b.get(k), f"{path}.{k}")
        ]
    if isinstance(a, list) and isinstance(b, list) and len(a) == len(b):
        return [
            d
            for i, (x, y) in enumerate(zip(a, b, strict=True))
            for d in differences(x, y, f"{path}[{i}]")
        ]
    return [] if a == b else [f"{path}: {str(a)[:80]} is not {str(b)[:80]}"]


async def stored(options, token: str, project: str) -> dict:
    person = Person(options, token, project, 0)
    await person.connect()
    await person.socket.close()
    return person.before


def summary(values: list[float]) -> dict[str, float]:
    if not values:
        return {}
    values = sorted(values)
    at = lambda share: round(values[min(len(values) - 1, int(len(values) * share))], 1)  # noqa: E731
    return {"p50": at(0.5), "p95": at(0.95), "p99": at(0.99), "max": round(values[-1], 1)}


def run(options: argparse.Namespace) -> dict:
    api = Api(options.url)
    api.sign_in()
    body = {"name": "Load test", "kind": "vertical", "document": document(options.clips)}
    projects = [api.call("POST", "/projects", body)["id"] for _ in range(options.projects)]
    try:
        # People of one project are spread over the processes.
        seats = [(p, n) for p in projects for n in range(options.people)]
        workers = min(options.processes, len(seats))
        context = multiprocessing.get_context("spawn")
        barrier, results, stop = context.Barrier(workers), context.Queue(), context.Event()
        crowds = [
            context.Process(
                target=process, args=(options, api.token, seats[i::workers], barrier, results)
            )
            for i in range(workers)
        ]
        idle = context.Process(target=stuck, args=(options, api.token, projects[0], stop))
        for p in crowds:
            p.start()
        if options.stuck:
            idle.start()
        parts = [results.get(timeout=options.warmup + options.seconds + 300) for _ in crowds]
        for p in crowds:
            p.join()
        stop.set()

        times: dict[str, list[float]] = defaultdict(list)
        count: dict[str, int] = defaultdict(int)
        for part in parts:
            for name, values in part["times"].items():
                times[name].extend(values)
            for name, value in part["count"].items():
                count[name] += value
        ends = defaultdict(set)
        for part in parts:
            for project, *end in part["ends"]:
                ends[project].add(tuple(end))
        same = all(len(e) == 1 for e in ends.values())
        program = shutil.which(options.cli)
        checked = None
        if program:
            history = {k: v for part in parts for k, v in part["history"].items()}
            wrong = [
                d
                for project, (before, edits) in list(history.items())[:20]
                for d in differences(
                    replay(before, edits, program), asyncio.run(stored(options, api.token, project))
                )
            ]
            checked = not wrong
            print("\n".join(wrong[:5]), file=sys.stderr)
        return {
            "projects": options.projects,
            "people": options.people,
            "clips": options.clips,
            "edits_per_second": round(count["applied"] / options.seconds, 1),
            "messages_received_per_second": round(count["messages"] / options.seconds),
            "ms": {name: summary(values) for name, values in sorted(times.items())},
            "rejected": count["rejected"],
            "unanswered": sum(p["unanswered"] for p in parts),
            "missed_revisions": count["gaps"],
            "lost_connections": sum(p["gone"] for p in parts),
            "everybody_got_the_same": same,
            "stored_project_is_correct": checked,
            "generator_delay_ms": summary([d for p in parts for d in p["delays"]]),
        }
    finally:
        for project in projects:
            api.call("DELETE", f"/projects/{project}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--url", default="http://localhost:8000")
    parser.add_argument("--people", type=int, default=10, help="per project")
    parser.add_argument("--projects", type=int, default=1)
    parser.add_argument("--clips", type=int, default=200, help="size of each project")
    parser.add_argument(
        "--edits", type=float, default=0.5, help="per person and second; -1: as fast as possible"
    )
    parser.add_argument("--pointer", type=float, default=10, help="movements per person and second")
    parser.add_argument("--seconds", type=float, default=20)
    parser.add_argument("--warmup", type=float, default=3)
    parser.add_argument("--stuck", type=int, default=0, help="extra clients that never read")
    parser.add_argument(
        "--rejoin", action="store_true", help="afterwards, everybody reconnects at once"
    )
    parser.add_argument("--no-compression", dest="compression", action="store_false")
    parser.add_argument(
        "--processes", type=int, default=max(1, (multiprocessing.cpu_count() or 2) // 2)
    )
    parser.add_argument("--cli", default="rustycut", help="the program that checks the result")
    print(json.dumps(run(parser.parse_args()), indent=2))


if __name__ == "__main__":
    main()
