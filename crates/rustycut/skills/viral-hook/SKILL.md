---
name: viral-hook
description: Makes the first three seconds stronger so viewers keep watching. Use when the user wants a better hook, intro or opening, or wants more people to stay.
---

# Stronger opening

Goal: something worth watching is visible and audible within the first second.

1. Call `get_sequence`, then `get_transcript` for the main video, to find the strongest line. Good
   lines ask a question, make a surprising claim, name a mistake or promise a result.
2. Remove dead time at the start: use `split_clip` where the first strong moment begins, then
   `remove_clip` with `ripple` on the part before it. Keep the rest unless the user asked for more.
3. Add a title on a track above the video for the first 2500 ms, at `y` between -0.32 and -0.22:
   - At most 6 words, taken from what is really said. Never promise what the video does not show.
   - Font `anton`, size about 1/7 of the canvas width, `stroke_width` about size / 14, `shadow` on.
   - Break lines with a newline so that the text stays inside 85 % of the canvas width.
4. Add movement to the first clip with two `scale` keyframes: 1.0 at 0 ms, 1.12 at 2500 ms,
   easing `ease_in_out`.
5. Do not put transitions or fades on the first clip. The picture must be there at once.

Tell the user which line you chose and why.
