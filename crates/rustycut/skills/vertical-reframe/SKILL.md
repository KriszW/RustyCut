---
name: vertical-reframe
description: Turns a horizontal edit into a 9:16 version for Shorts, Reels and TikTok, or fixes the framing of a vertical one. Use when the subject is cut off or the user wants another format.
---

# Vertical framing

To find the best moments of a long recording, use `create_reels` instead. This skill converts an
edit that already exists.

1. Create the new version with `add_sequence`: `width` 1080, `height` 1920, the same `fps`, and the
   same tracks and clips as the original. Leave out all ids; new ones are assigned. Never change the
   size of the original sequence.
2. Set `fit` to `cover` with `set_media` on every video and image clip.
3. Horizontal footage now overflows on the left and right. Its picture is about 3.16 times as wide
   as the canvas, so `x` from -1.08 to 1.08 pans without showing borders. Ask where the subject is
   if you cannot tell; 0 keeps the centre.
4. Text: keep it within 85 % of the width by adding line breaks or reducing the size, and keep `y`
   between -0.25 and 0.27, because apps cover the rest with buttons.
5. If everything in the picture matters, for example a screen recording, use `fit` `contain` and put
   a second copy on a lower track with `fit` `cover`, `blur` 40 and `brightness` 0.6 as background.
