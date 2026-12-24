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
- If music plays under speech in some parts only, call `duck_music` on the music clip. It lowers the
  music with keyframes wherever something else makes sound.
- Wind, hum or a fan: `remove_noise`. A voice that sounds dull or uneven: `enhance_voice`. Clips from
  different cameras: `normalize_sound` on each. Use only one of them per clip, because each one
  starts from the current sound.
