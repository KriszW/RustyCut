# RustyCut

An AI-assisted video editor for desktop, web and phone, with a server you host yourself.

- **Two kinds of projects:** vertical 9:16 for Shorts, Reels and TikTok, and standard 16:9.
- **Edit directly:** drag, scale and rotate on the picture; trim, split and layer on the timeline.
  [Everything it can do](#editing).
- **Say what you want:** the assistant edits with natural language and can use *skills*.
- **Smart edit and Reels (preview):** build a first cut from raw footage, or find the best moments
  of a long video by what is said in them. Reels follow the person who speaks, or show the facecam
  of a stream above or below the game. The results are normal sequences that you can keep editing.
- **Work together:** everybody sees each other's edits, selection and pointer live.
- **Nothing gets lost:** earlier versions of every project, a trash, and undo that still works after
  you closed it.
- **Open for agents:** an MCP server and a command line do everything without a window.

## Editing

| | |
|---|---|
| **Timeline** | Any number of tracks, several selected clips at once, copy and paste (also only the look), snapping, markers, waveforms, trimming to the playhead, several sequences per project |
| **Picture** | Position, scale, rotation, crop, mirroring, alignment, opacity, 9 blend modes, masks in 9 shapes with soft edges, green screen with spill removal |
| **Colour** | Brightness, contrast, saturation, hue, warmth, tint, shadows, highlights, fade, sharpness, blur, vignette, and 11 ready-made looks; colour wheels, curves, looks from `.cube` files (LUT); adjustment layers, looks for one area of the picture; waveform, RGB parade, vectorscope and histogram |
| **Motion** | Keyframes for position, scale, rotation, opacity, volume, speed and all colours with 6 kinds of movement; clips that follow a moving object; 13 ways to enter and leave; ready-made zooms, pans, pulse and shake |
| **Text** | 8 fonts, outline, shadow, box, spacing; typed, fading, rising and spoken words; highlight for the word that is being said; automatic captions in 5 styles; 9 shapes |
| **Sound** | Volume, fades, detaching from video, voice recording, noise removal, clear voice, even loudness, music that gets quiet under speech |
| **Clip tools** | Speed, speed changes within a clip, reverse, freeze frame, stabilise, smooth slow motion, remove silences, split at scenes, mark beats, blurred background, follow the speaker, hide faces and other things |
| **Several cameras** | Matches recordings by their sound, also those of a separate microphone; all cameras next to each other; switching by click or key, also while playing |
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
| 1 to 9 | Switch to this camera | Escape | Select nothing |

Shift+click adds a clip to the selection, and dragging on an empty part of the timeline selects
everything inside the rectangle.

Some things are not obvious at first:

- **One look for everything:** *Text → Adjustment layer* adds a clip that changes the colours of
  everything underneath it.
- **Looks from other programs:** add a `.cube` file like a video, then choose it under *Look → LUT*.
- **Hide faces:** select a video or picture and press *Hide all faces*, or *Hide something* and draw a box
  around one person, a number plate or a screen. It stays hidden wherever the file is used, also when
  you cut, zoom or reverse it. Watch the whole video before you publish it: a face from the side or far
  away can be missed.
- **From 16:9 to 9:16:** *Auto → Make vertical version* turns an edit into a second one for Shorts, Reels and
  TikTok. The picture follows the person who speaks, and long texts get more lines.
- **Facecam and game:** choose *On top* or *At the bottom* before you make reels or a vertical version of
  a stream, a game or a screen recording. The facecam is found and gets a part of its own, and the game
  fills the rest. Where the camera fills the whole picture for a while, the clip is cut and that part
  follows the person. If the wrong area was found, press *Mark the facecam* and draw a box around it.
  When you cut the game, the facecam is cut with it.
- **Several cameras:** put one clip of each on the timeline, select all of them and press *Multi-camera*.
  Then click the camera that should be visible, or press its number.

## Run your own server

You need [Docker](https://docs.docker.com/get-docker/).

```sh
docker compose up -d
```

Open <http://localhost:8000> and **create the first account right away: it becomes the
administrator.** Everybody else needs an invitation from that account.

Settings are optional. Copy `.env.example` to `.env` to change the port or the limits.

- **From other devices:** put a reverse proxy with HTTPS in front, for example Caddy with
  `reverse_proxy localhost:8000`. WebSockets have to be passed on. Plain HTTP is only
  suitable inside your own network, because it does not protect passwords. iPhones refuse it.
- **Backup:** stop the containers and save the volumes `data` (media) and `db` (projects, accounts).
- **Update:** `git pull && docker compose up -d --build`. The database is updated automatically.
  Update the apps at the same time, because older ones may not understand a newer server.
- **Size:** 4 cores and 4 GB of memory are enough for a team, including exports.
- **Assistant:** the administrator chooses a language model with the gear on the start page:
  [Ollama](https://ollama.com) or LM Studio on the same computer, OpenAI, Google Gemini, OpenRouter, or
  any other server with the OpenAI chat format. On Linux, Ollama only listens to its own computer and
  not to containers. Start it with `OLLAMA_HOST=0.0.0.0` to change that, and do not open its port 11434
  to the internet.
- **Captions** need a speech model, which runs on your server. The administrator can download it in
  the editor under *Auto*. For languages other than English, choose at least the balanced one.
- **Forgotten passwords:** the administrator creates a link for somebody under *People*. If it is the
  administrator who cannot sign in, run
  `docker compose exec app rustycut-reset-password name@example.com`.
- **Deleted projects** stay in the trash of their owner for 30 days.

### What leaves your server

Only what you send to the language model, if you set one up: names, texts and what is said in a video
when somebody uses the assistant or makes reels. Single pictures of the video are only sent if you
allow it in the settings. Finding faces and writing down speech happen on your server. Speech models
are downloaded from Hugging Face.

## Desktop app

Projects are folders. Every video, sound and picture you put into a folder belongs to its project;
the edit itself is in `project.rustycut`.

The app needs FFmpeg 7 or newer. If it is missing, the *Media* panel says so and installs it for you
on Windows (with winget) and macOS (with Homebrew). You can also do it yourself:

- Windows: `winget install Gyan.FFmpeg`
- macOS: `brew install ffmpeg-full` (the one called `ffmpeg` cannot write captions or steady shaky
  videos)
- Linux: the package of your distribution, and `whisper-cli` from whisper.cpp for captions
- Any other build: on the `PATH`, or next to the program

**Assistant:** press *Set up* in the *Assistant* panel. For a free and private one, install
[Ollama](https://ollama.com/download); the app finds it and downloads a model. The recommended one has
6.2 GB and was tested with 12 GB of graphics memory. With a key, you can also use OpenAI, Google Gemini,
OpenRouter or any other server with the OpenAI chat format.

When it starts, the app asks GitHub whether there is a newer version, and offers to install it.

### Projects in Git

RustyCut does not need Git. But if you use it, a project folder can simply be a repository: the project
file only contains what differs from the usual settings, so moving a text changes one line, and preview
copies, earlier versions and exports stay out of it by themselves.

If several people work on branches, RustyCut can also merge them. That is optional as well:

```sh
rustycut git trip        # or Earlier versions → Set up for Git, in the app
```

This tells Git on your computer to merge projects with RustyCut, and writes `.gitattributes`. If you have
[Git LFS](https://git-lfs.com), the media files go there. Everybody who wants to merge does this once.

- Edits to different clips, or to different settings of one clip, fit together. If two clips end up at
  the same place, one of them moves to a new track.
- If both sides changed the same setting, `git merge` stops and lists what it was. The file is still a
  valid project with your version in these places. Open it, correct it if necessary, then `git add` it.
- Websites such as GitHub do not run RustyCut. If one of them reports a conflict, merge on your computer.
- Projects on a server are in its database, not in Git. They have live collaboration instead.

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
npm run tauri ios init && npm run tauri ios build
```

Android only installs signed apps. Without `--debug`, the key has to be named in
`gen/android/keystore.properties` with `storeFile`, `storePassword`, `keyAlias` and `keyPassword`.

You can also open the server in the browser of the phone. The interface adapts to small screens.

## Releasing a version

```sh
python scripts/version.py 0.3.0      # the app and the server always have the same version
git commit -am "Version 0.3.0" && git tag v0.3.0 && git push --follow-tags origin main v0.3.0
```

GitHub then builds the apps for Windows, macOS, Linux and Android and the server image, and puts them
into a draft on the releases page. **Once you publish the draft, installed apps offer the update.**

It needs these secrets in the settings of the repository:

| Secret | |
|---|---|
| `TAURI_SIGNING_PRIVATE_KEY` | Required. Content of the private key for updates. The public one is in `tauri.conf.json`. **If you lose it, installed apps can never be updated again.** |
| `ANDROID_KEYSTORE`, `ANDROID_KEYSTORE_PASSWORD` | For the Android app: the key store in Base64, with a key named `rustycut`, and its password |
| `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID` | Optional, from a paid Apple developer account. Without them, macOS warns before the first start |

Windows also warns before it installs an app without a paid certificate.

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
rustycut git trip                             # only if you use Git: let it merge projects
```

`rustycut --help` lists everything. The assistant needs `RUSTYCUT_LLM_BASE_URL`,
`RUSTYCUT_LLM_MODEL` and, depending on the provider, `RUSTYCUT_LLM_API_KEY`. With
`RUSTYCUT_LLM_PICTURES=true` it may look at pictures of the video. `rustycut check-assistant` tests
the settings. `rustycut local-models` lists what Ollama and LM Studio have to offer on this computer,
`rustycut use-local-model` gets one ready, and `rustycut download-model` gets a speech model.

## How it is built

| Folder | Content |
|---|---|
| `crates/rustycut` | The shared editing library: project model, edits, preview maths, collaboration client. With the feature `native` also rendering, analysis, the assistant and MCP. |
| `crates/rustycut-cli` | Command line, MCP server and the engine that the server uses |
| `crates/rustycut-ui` | The interface (Leptos, WebAssembly) |
| `crates/rustycut-app` | Desktop and phone app (Tauri) |
| `backend` | Server (FastAPI, Pydantic, SQLAlchemy) |
| `third_party` | Code from others that is not available as a package: face detection |
| `design-system` | Colours, type and spacing, generated with the UI/UX Pro Max skill |

- **Every change is a command.** Applying one returns the command that undoes it. The interface,
  collaboration, the assistant and agents all use the same commands, so they follow the same rules.
- **One actor per open project.** It receives the edits of all people one by one, lets its own engine
  process check them, stores each one in the database and then sends it to everybody. If anything
  fails, the actor is replaced by a new one that continues from the database.
- **Preview and export use the same maths.** Tests compare the two. `draw.rs` plans every step of a
  picture. The export carries the plan out with wgpu and the preview with WebGL, from the same shaders,
  whenever the browser cannot show something exactly by itself.
- **Cameras are ordinary clips.** Every camera has a hidden track, and a cut puts a copy of a piece of it
  on the visible one. Recordings are matched in two steps: by the moments in which they get louder, and
  then by the sound waves (`sync.rs`).
- **Usual settings are not in the project file.** Changing one of them would therefore change every saved
  project. A test compares them with `document-defaults.json` and fails if that happens.
- **Going back is an edit as well.** Restoring a version sends the difference to everybody like any
  other change, so it can be undone, and nobody has to load the project again.
- **Reels are chosen in two steps.** The language model reads the transcript in parts and suggests
  passages; the measurements of sound, pace and natural breaks count 40 %. Faces are found by a small
  neural network, and whoever moves their lips is the speaker.
- **A facecam is a small face that stays where it is** while the rest of the picture moves. Its box is
  found by the edges around that face, which are the same in all of 48 pictures (`facecam_finder.rs`). It
  is remembered with the video, so reels, vertical versions and corrections all use the same box.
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

| 1080 × 1920, 30 frames per second | With graphics card | Processor draws | Processor only, 4 cores |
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

- The virality score is a rule of thumb. It cannot predict views. Without a language model it only
  compares loudness, pace, first words and natural breaks, and often begins in the middle of a thought.
- Small language models make mistakes. The assistant shows them what they did and points out texts that
  cover a face, but look at the result before you publish it.
- The assistant cuts out pauses and whole sentences, but not single words such as "um" or "like". It is not
  good at finding a moment by what can be seen, so tell it the time. Give small models one task after
  the other.
- HDR footage is converted to normal colours. HDR cannot be exported.
- The renderer for the graphics card is tested with NVIDIA on Windows and with Apple chips. Cards from
  AMD and Intel have not been tried. In Docker, the processor draws.
- The server runs as a single process, which is enough for about 300 people at the same time. It is
  not made for a public service.
- Sharpness looks a little stronger in the preview than in the export, because the preview is smaller.
- FFmpeg rounds colours a little differently from the graphics card. In extreme looks the difference is up
  to 5 of 255.
- Objects are followed by what they look like. That fails if they turn around completely or leave the
  picture for longer. The clip can then be split and follow the object again.
- A person who is cut out in front of the game has no camera edges, so the box of such a facecam is only a
  guess around the face. Of a round camera, the largest box inside the circle is shown. Both can be
  corrected by hand. A video can have one facecam, in one place.
- The clocks of two cameras are never exactly the same. After an hour, sound and picture can be apart by
  a few hundredths of a second. For long recordings, split the clips and match the parts.
- Recording a voice needs HTTPS or `localhost`, because browsers block the microphone elsewhere.
- In the preview, sound is not louder than 100 %. The export applies volumes up to 200 %.

## Licence

RustyCut is available under the [MIT licence](LICENSE). Parts from others keep their own: the fonts
(SIL Open Font License), the icons (Phosphor, MIT) and the face detection (BSD-3-Clause). Their
licences are next to them.
