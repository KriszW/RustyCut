---
name: vertical-reframe
description: Turns a horizontal edit into a 9:16 version for Shorts, Reels and TikTok, fixes the framing of a vertical one, or puts the facecam of a gaming or screen recording above or below the rest. Use when the subject is cut off or the user wants another format.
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

## Facecam

In a recording of a game or a screen with a small camera picture, that picture can get a part of its
own. Put it on top if the user does not say where, because apps cover the bottom with buttons.

- For a new vertical version or new reels, set `facecam` in `make_vertical` or `create_reels`.
- For a sequence that is vertical already, call `place_facecam`. The same tool moves it to the other
  side or makes it one picture again.
- If it is not found or the wrong thing is shown, look at the horizontal sequence with
  `preview_frame` and give the edges of the camera picture to `mark_facecam`. Everything that shows
  it is corrected.
- The camera is a clip on the track Facecam. When the game is cut or moved, it goes along, so only
  edit the game.
- Where the camera fills the whole picture for a while, the clip is cut, and that part is not divided.
  This is right.

## Other framing

For a sequence that is vertical already, start with step 3. `follow_speaker` lets one clip follow
whoever speaks, and `blur_background` shows its whole picture in front of a blurred copy.
