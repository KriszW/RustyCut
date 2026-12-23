---
name: bold-captions
description: Adds large, high-contrast captions in the style of popular short videos, or restyles existing ones. Use when the user asks for captions, subtitles or text for what is being said.
---

# Bold captions

1. Call `get_sequence`. If there already is a track named "Captions", restyle its clips with
   `set_text` inside one `batch` instead of adding a second set.
2. Otherwise call `add_captions`:
   - Vertical video: `words_per_caption` 3, `y` 0.22, size 88, font `poppins`.
   - Horizontal video: `words_per_caption` 7, `y` 0.38, size 60, font `poppins`.
   - `stroke_width` about size / 12, `shadow` on, `color` "#ffffff".
3. For a louder look use font `anton`, a larger size and `color` "#ffe000".
4. Vertical video: keep `y` between -0.25 and 0.27. Apps cover the bottom and the top with buttons.
5. Check that captions do not cover other text. Move the other text if they do.

If `add_captions` reports that the speech model is missing, tell the user to download it in the
app. Do not invent what was said.
