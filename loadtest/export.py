"""Measures how fast videos are exported, compared with their length.

    cargo build --release -p rustycut-cli
    python loadtest/export.py --cli target/release/rustycut

1x means that a video of one minute takes one minute. Needs FFmpeg.
"""

# A test tool that only runs FFmpeg and RustyCut.
# ruff: noqa: S603, S607

import argparse
import itertools
import json
import subprocess
import tempfile
import time
from pathlib import Path

SOURCE_SECONDS = 60
LOOK = {"temperature": 0.3, "shadows": 0.2, "highlights": -0.2, "sharpen": 0.5, "vignette": 0.4}


def make_source(file: Path, size: str) -> None:
    command = ["ffmpeg", "-v", "error", "-f", "lavfi", "-i"]
    command += [f"testsrc2=s={size}:r=30:d={SOURCE_SECONDS}"]
    command += ["-f", "lavfi", "-i", f"sine=440:d={SOURCE_SECONDS}", "-c:v", "libx264"]
    command += ["-preset", "veryfast", "-pix_fmt", "yuv420p", "-c:a", "aac", str(file)]
    subprocess.run(command, check=True)


class Project:
    def __init__(self, cli: str, folder: Path, kind: str = "vertical") -> None:
        self.cli, self.folder = cli, folder
        self.run("new", str(folder), "--kind", kind)
        self.project = self.run("show", str(folder))
        self.sequence = self.project["sequences"][0]
        self.tracks = [t["id"] for t in self.sequence["tracks"]]
        self.asset = self.project["assets"][0]["id"]

    def run(self, *arguments: str, text: str | None = None) -> dict:
        command = [self.cli, *arguments]
        done = subprocess.run(command, input=text, capture_output=True, text=True, check=False)
        if done.returncode:
            raise SystemExit(done.stderr.splitlines()[-1])
        return json.loads(done.stdout)

    def fill(self, seconds: int, clip_seconds: int, *, titles: bool, effects: dict | None) -> None:
        commands = []
        for i in range(seconds // clip_seconds):
            times = {"start_ms": i * clip_seconds * 1000, "duration_ms": clip_seconds * 1000}
            source = i * 7000 % ((SOURCE_SECONDS - clip_seconds) * 1000)
            media = {"type": "media", "asset_id": self.asset, "source_in_ms": source}
            clip = {**times, "content": {**media, "fit": "cover"}, "effects": effects or {}}
            if titles:
                zoom = [(0, 1), (clip_seconds * 1000, 1.15)]
                clip["keyframes"] = [
                    {"property": "scale", "at_ms": at, "value": value} for at, value in zoom
                ]
                clip["transition"] = {"kind": "fade", "duration_ms": 400}
                text = {"type": "text", "text": f"Title number {i}", "animation": "rise"}
                title = {**times, "content": text}
                commands.append({"op": "add_clip", "track_id": self.tracks[1], "clip": title})
            commands.append({"op": "add_clip", "track_id": self.tracks[0], "clip": clip})
        edit = {"op": "batch", "label": "Fill", "commands": commands}
        self.run("apply", str(self.folder), "-", text=json.dumps(edit))

    def resize(self, width: int, height: int) -> None:
        size = {"sequence_id": self.sequence["id"], "width": width, "height": height}
        self.run("apply", str(self.folder), "-", text=json.dumps({"op": "update_sequence", **size}))

    def export(self, renderer: str, encoder: str) -> float:
        begin = time.perf_counter()
        output = str(self.folder.with_suffix(".mp4"))
        options = ["--renderer", renderer, "--encoder", encoder, "-o", output]
        self.run("export", str(self.folder), *options)
        return time.perf_counter() - begin


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--cli", default="rustycut")
    parser.add_argument("--renderers", nargs="+", default=["auto"], help="gpu and cpu")
    parser.add_argument("--encoders", nargs="+", default=["auto"], help="hardware and x264")
    options = parser.parse_args()
    short, long = {"seconds": 30, "clip_seconds": 3}, {"seconds": 180, "clip_seconds": 3}
    plain = {"titles": False, "effects": None}
    scenarios = {
        "cuts only": ((1080, 1920), {**short, **plain}),
        "titles, zooms, fades": ((1080, 1920), {**short, "titles": True, "effects": None}),
        "the same with a look": ((1080, 1920), {**short, "titles": True, "effects": LOOK}),
        "4K, cuts only": ((2160, 3840), {**short, **plain}),
        "3 minutes, 60 cuts": ((1080, 1920), {**long, **plain}),
    }
    with tempfile.TemporaryDirectory() as root:
        source = Path(root) / "source.mp4"
        make_source(source, "1920x1080")
        for n, (name, (size, content)) in enumerate(scenarios.items()):
            folder = Path(root) / str(n)
            folder.mkdir()
            (folder / "source.mp4").hardlink_to(source)
            project = Project(options.cli, folder)
            project.resize(*size)
            project.fill(**content)
            for renderer, encoder in itertools.product(options.renderers, options.encoders):
                took = project.export(renderer, encoder)
                speed = content["seconds"] / took
                how = f"{renderer} {encoder}"
                print(f"{name:24} {how:14} {took:6.1f} s  {speed:5.2f}x", flush=True)


if __name__ == "__main__":
    main()
