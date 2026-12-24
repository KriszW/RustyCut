---
name: kinetic-text
description: Creates text that moves, for quotes, lyrics, announcements and explainers. Use when the user wants animated, moving or typed text.
---

# Text that moves

1. Break the message into parts of at most 5 words. Each part is one text clip, one after the other
   on the same track, without gaps.
2. Show each part for 300 ms per word, but at least 900 ms.
3. Choose one style and keep it for the whole video:
   - Energetic: font `anton`, `uppercase` true, `transition` `pop` with 300 ms.
   - Elegant: font `dm_serif_display`, `animation` `rise` with `animation_ms` 700.
   - Technical: font `space_mono`, `animation` `typewriter` with `animation_ms` 60 per letter.
   - Playful: font `bangers`, `transition` `spin` with 400 ms, a different `color` for each part.
4. Size: about 1/8 of the shorter side of the canvas. The longest line has to stay inside 85 % of
   the width.
5. The last part stays 1000 ms longer and leaves with `set_exit` and `fade`.

If there is speech, use the times from `get_transcript` instead of step 2.
