---
name: vertical-reframe
description: Turns a horizontal edit into a 9:16 version for Shorts, Reels and TikTok, or fixes the framing of a vertical one. Use when the subject is cut off or the user wants another format.
---

# Vertical framing

To find the best moments of a long recording, use `create_reels` instead. This skill converts an
edit that already exists.

1. Call `make_vertical`. It adds a new vertical sequence and leaves the original as it is. The picture
   follows whoever speaks, and texts are made to fit. If everything in the picture matters, for
   example in a screen recording, set `whole_picture`.
2. Look at the new sequence, whose id is in the answer, with `preview_frame`, once for every clip.
3. If the wrong thing is in the picture, move the clip with `set_transform`. Horizontal footage is
   about 3.16 times as wide as the canvas, so `x` from -1.08 to 1.08 pans without showing borders.
   A clip that follows somebody has keyframes for x; remove them first with `set_keyframes`.
4. Keep texts between -0.25 and 0.27 for `y`, because apps cover the rest with buttons.

For a sequence that is vertical already, start with step 3. `follow_speaker` lets one clip follow
whoever speaks, and `blur_background` shows its whole picture in front of a blurred copy.
