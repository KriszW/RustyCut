---
name: audio-mix
description: Balances speech, music and sound effects and smooths abrupt starts and ends. Use when something is too loud or too quiet, or when music drowns out a voice.
---

# Balanced sound

Use `set_audio` in one `batch`. `volume` 1 is unchanged and 2 is the maximum.

- Speech: 1.0. If the user says the voice is too quiet, lower the music before raising the voice.
- Music under speech: 0.12 to 0.2. Music without speech: 0.5 to 0.8.
- Sound effects: 0.4 to 0.7.
- Music: `fade_in_ms` 800, `fade_out_ms` 2000 at the end of the video.
- Cuts in continuous speech: 20 ms fades on both sides, which removes clicks.
- If music plays under speech in one part only, split the music clip there with `split_clip`, give
  the parts different volumes, and add fades of 300 ms at the split.
