# RustyCut

An AI-assisted video editor for desktop, web and phone, with a server you host yourself.

- **Two kinds of projects:** vertical 9:16 for Shorts, Reels and TikTok, and standard 16:9.
- **Edit directly:** drag, scale and rotate on the picture; trim, split and layer on the timeline.
  [Everything it can do](#editing).
- **Say what you want:** the assistant edits with natural language and can use *skills*.
- **Smart edit and Reels (preview):** build a first cut from raw footage, or find the best moments
  of a long video. The results are normal sequences that you can keep editing.
- **Work together:** everybody sees each other's edits, selection and pointer live.
- **Open for agents:** an MCP server and a command line do everything without a window.

## Editing

| | |
|---|---|
| **Timeline** | Any number of tracks, several selected clips at once, copy and paste (also only the look), snapping, markers, waveforms, trimming to the playhead, several sequences per project |
| **Picture** | Position, scale, rotation, crop, mirroring, alignment, opacity, 9 blend modes, masks in 9 shapes with soft edges, green screen with spill removal |
| **Colour** | Brightness, contrast, saturation, hue, warmth, tint, shadows, highlights, fade, sharpness, blur, vignette, and 11 ready-made looks |
| **Motion** | Keyframes for position, scale, rotation, opacity and volume with 6 kinds of movement; 13 ways to enter and leave; ready-made zooms, pans, pulse and shake |
| **Text** | 8 fonts, outline, shadow, box, spacing; typed, fading, rising and spoken words; highlight for the word that is being said; automatic captions in 5 styles; 9 shapes |
| **Sound** | Volume, fades, detaching from video, voice recording, noise removal, clear voice, even loudness, music that gets quiet under speech |
| **Clip tools** | Speed, reverse, freeze frame, stabilise, smooth slow motion, remove silences, split at scenes, mark beats, blurred background |
| **Export** | MP4, WebM, GIF, MP3 and WAV, from 480p to 4K and 15 to 60 frames per second |

Tools that calculate new media, such as *Reverse*, save it as a new file in the project. The original
stays as it is.

| Key | | Key | |
|---|---|---|---|
| Space, K | Play and pause | Ctrl+C, X, V | Copy, cut, paste |
| S | Split at the playhead | Ctrl+Shift+V | Paste only the look |
| Q, W | Cut off what is before or after the playhead | Ctrl+D | Duplicate |
| M | Add a marker | Ctrl+A | Select everything |
| Left, Right | One frame; with Shift one second | Ctrl+Z, Ctrl+Shift+Z | Undo, redo |
| Up, Down | Previous or next cut or marker | Delete | Delete; with Shift the gap closes |

Shift+click adds a clip to the selection, and dragging on an empty part of the timeline selects
everything inside the rectangle.

## Run your own server

You need [Docker](https://docs.docker.com/get-docker/).

```sh
docker compose up -d
```

Open <http://localhost:8000> and **create the first account right away: it becomes the
administrator.** Everybody else needs an invitation from that account.

Settings are optional. Copy `.env.example` to `.env` to change the port or to set up the assistant.

- **From other devices:** put a reverse proxy with HTTPS in front, for example Caddy with
  `reverse_proxy localhost:8000`. WebSockets have to be passed on. Plain HTTP is only
  suitable inside your own network, because it does not protect passwords. iPhones refuse it.
- **Backup:** stop the containers and save the volumes `data` (media) and `db` (projects, accounts).
- **Update:** `git pull && docker compose up -d --build`. The database is updated automatically.
  Update the apps at the same time, because older ones may not understand a newer server.
- **Size:** 4 cores and 4 GB of memory are enough for a team, including exports.
- **Captions** need a speech model of 148 MB. The administrator can download it in the editor under
  *Auto*. It runs on your server.

## Desktop app

Projects are folders. Every video, sound and picture you put into a folder belongs to its project;
the edit itself is in `project.rustycut`. The app needs FFmpeg 7 or newer on the `PATH`, or next to
the program. Captions also need an FFmpeg build with Whisper (on Windows the "full" build from
`winget install Gyan.FFmpeg` has it) or `whisper-cli` from whisper.cpp.

Building it needs [Rust](https://rustup.rs), [Trunk](https://trunkrs.dev), Node.js and the
[system packages for Tauri](https://tauri.app/start/prerequisites/).

```sh
rustup target add wasm32-unknown-unknown
cd crates/rustycut-app
npm install
npm run tauri dev      # try it
npm run tauri build    # make an installer
```

## Phone app

The phone app opens the projects on your server and renders there. It is the same program as the
desktop app and needs the [mobile prerequisites](https://tauri.app/start/prerequisites/#configure-for-mobile-targets):
the Android SDK, or a Mac with Xcode for iOS.

```sh
cd crates/rustycut-app
npm install
npm run tauri android build -- --apk --debug --target aarch64   # signed with a test key
npm run tauri ios init && npm run tauri ios build               # not tried yet
```

Android only installs signed apps. For a release, leave out `--debug` and
[sign the app with your own key](https://tauri.app/distribute/sign/android/).

You can also open the server in the browser of the phone. The interface adapts to small screens.

## AI agents (MCP)

`rustycut mcp` speaks the [Model Context Protocol](https://modelcontextprotocol.io) over standard
input and output. Build it with `cargo build --release -p rustycut-cli`, then add it to your agent:

```json
{
  "mcpServers": {
    "rustycut": { "command": "/path/to/rustycut", "args": ["mcp", "--project", "/path/to/project"] }
  }
}
```

Agents can create projects, edit, look at single frames, caption, create reels and export. If the
same folder is open in the desktop app, their edits appear there at once.

## Skills

A skill is a set of instructions for the assistant in the common `SKILL.md` format:

```markdown
---
name: brand-titles
description: Titles in our brand style. Use for every title and name tag.
---

Use the font `anton` in "#ffe000" with a 10 px outline. Never use more than five words.
```

The assistant sees the description of every skill and reads the instructions when one fits. You can
also call one yourself: `/brand-titles add a title for the intro`. MCP clients get the skills as
prompts.

| Where | Who can use it |
|---|---|
| Saved in the editor under *Assistant → Skills* | Everybody working on the project |
| `skills/<name>/SKILL.md` in the data folder of the server | Everybody on the server |
| `skills/<name>/SKILL.md` in `%LOCALAPPDATA%\rustycut` or `~/.local/share/rustycut` | You, in the desktop app and on the command line |
| [Built in](crates/rustycut/skills) | Everybody |

If names clash, the one further up wins. Only add skills from people you trust: they steer what the
assistant does with your project.

## Command line

```sh
rustycut new trip --kind vertical             # every media file in the folder is included
rustycut smart-edit trip                      # build a rough cut
rustycut reels trip --options '{"count": 5}'
rustycut assistant trip "/color-grade make it warm"
rustycut frame trip --at 1500 -o frame.png
rustycut clip-tool trip '{"tool": "remove_silences", "clip_id": "clip_1"}'
rustycut export trip -o trip.mp4
rustycut export trip --format gif --size 360 -o trip.gif
rustycut export trip --renderer cpu --encoder x264 -o trip.mp4   # without the graphics card
```

`rustycut --help` lists everything. The assistant needs `RUSTYCUT_LLM_BASE_URL`,
`RUSTYCUT_LLM_MODEL` and, depending on the provider, `RUSTYCUT_LLM_API_KEY`.

## How it is built

| Folder | Content |
|---|---|
| `crates/rustycut` | The shared editing library: project model, edits, preview maths, collaboration client. With the feature `native` also rendering, analysis, the assistant and MCP. |
| `crates/rustycut-cli` | Command line, MCP server and the engine that the server uses |
| `crates/rustycut-ui` | The interface (Leptos, WebAssembly) |
| `crates/rustycut-app` | Desktop and phone app (Tauri) |
| `backend` | Server (FastAPI, Pydantic, SQLAlchemy) |
| `design-system` | Colours, type and spacing, generated with the UI/UX Pro Max skill |

- **Every change is a command.** Applying one returns the command that undoes it. The interface,
  collaboration, the assistant and agents all use the same commands, so they follow the same rules.
- **One actor per open project.** It receives the edits of all people one by one, lets its own engine
  process check them, stores each one in the database and then sends it to everybody. If anything
  fails, the actor is replaced by a new one that continues from the database.
- **Preview and export use the same maths.** Tests compare the two.
- **Two renderers make the same video.** One draws on the graphics card with its own shaders
  (`gpu.rs`, `gpu.wgsl`; Vulkan, DirectX 12 or Metal through wgpu). The other one uses the filters of
  FFmpeg. It takes over if there is no graphics card, or if anything goes wrong with it. FFmpeg
  always reads the files and compresses the result, on the graphics card if that can do it.

### Tests

They need FFmpeg.

```sh
cargo test                            # also compares both renderers if there is a graphics card
RUSTYCUT_RENDERER=gpu cargo test      # everything with the graphics card, or cpu for the other one
cargo build -p rustycut-cli
cd backend && pip install -e . --group dev && pytest
```

`e2e/test_editor.py` drives a running server in a real browser; see the top of that file.

### Performance

Measured on a Ryzen 7 5700X3D (8 cores) with an RTX 4070 Ti. Each script explains at its top how to
run it.

**Working together** (`loadtest/collaboration.py`). Everybody moves the pointer all the time and
edits every two seconds. The test also checks that everybody gets the same edits in the same order
and that the server stores the right project.

| | An edit reaches the others after (median / 95 %) | Server load |
|---|---|---|
| 10 people in one project | 4 / 75 ms | 0.1 cores |
| 50 people in one project | 5 / 76 ms | 0.2 cores |
| 100 people in one project | 16 / 97 ms | 0.5 cores |
| 100 projects with 3 people each | 33 / 86 ms | 1 core |
| 200 projects with 3 people each | 2.7 / 5.6 s | overloaded |

An edit is on the disk before anybody sees it. The 75 ms come from the virtual disk of Docker
Desktop, which now and then takes that long. An export on the same 4 cores makes edits 3 ms slower.
Every open project needs about 8 MB of memory.

**Interface** (`loadtest/interface.py`), from the input until the result is on the screen:

| Clips in the project | Open | Split or undo | Drag a clip |
|---|---|---|---|
| 100 | 0.3 s | 13 ms | 6 ms |
| 1,000 | 0.3 s | 12 ms | 6 ms |
| 5,000 | 0.6 s | 15 ms | 6 ms |

**Export** (`loadtest/export.py`) of 16:9 footage as a vertical video. 6x means that one minute of
video takes ten seconds.

| 1080 ? 1920, 30 frames per second | With graphics card | Processor draws | Processor only, 4 cores |
|---|---|---|---|
| 30 seconds, only cuts | 6.1x | 4.0x | 1.3x |
| 30 seconds with titles, zooms and fades | 6.1x | 1.5x | 0.6x |
| The same with a look | 6.1x | 1.1x | |
| 30 seconds, only cuts, in 4K | 3.5x | 1.5x | |
| 3 minutes, 60 cuts | 10.8x | 5.3x | |

In the second column the graphics card only compresses. The last one is the server in Docker, where
an export needs 1.6 GB of memory.

`cargo bench -p rustycut` measures the editing library alone. A single edit takes less than 0.1 ms,
even with 10,000 clips.

## Known limits

- The virality score is a rule of thumb: it compares moments of one video by loudness, pace, first
  words and natural breaks. It cannot predict views.
- HDR footage is not converted, so its colours look flat.
- The graphics card is tested with NVIDIA on Windows and with a software driver on Linux, but not yet
  with cards from AMD, Intel or Apple. In Docker, the processor draws.
- The server runs as a single process, which is enough for about 300 people at the same time. It is
  not made for a public service.
- Sharpness looks a little stronger in the preview than in the export, because the preview is smaller.
- Recording a voice needs HTTPS or `localhost`, because browsers block the microphone elsewhere.
- In the preview, sound is not louder than 100 %. The export applies volumes up to 200 %.
