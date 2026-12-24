---
name: color-grade
description: Gives the video a consistent look such as cinematic, warm, cold, vintage, vivid or black and white. Use when the user talks about colours, mood, or footage that looks dull.
---

# Colour looks

Apply one look to every video and image clip of the sequence with `set_effects`, in one `batch`.
Leave text and shapes alone. For `brightness`, `contrast` and `saturation`, 1 is neutral. For all
others it is 0.

| Look | brightness | contrast | saturation | temperature | tint | shadows | highlights | fade | vignette |
|---|---|---|---|---|---|---|---|---|---|
| Cinematic | 0.98 | 1.10 | 0.90 | 0.12 | -0.08 | -0.25 | -0.10 | 0.12 | 0.35 |
| Vivid | 1.02 | 1.08 | 1.35 | 0.05 | 0 | 0.10 | 0 | 0 | 0 |
| Warm | 1.02 | 1.03 | 1.08 | 0.40 | 0.05 | 0.05 | 0 | 0 | 0 |
| Cold | 1.00 | 1.06 | 0.92 | -0.40 | 0 | 0 | 0.05 | 0 | 0 |
| Vintage | 1.04 | 0.92 | 0.72 | 0.30 | 0.10 | 0.20 | -0.30 | 0.55 | 0.30 |
| Moody | 0.88 | 1.12 | 0.70 | -0.15 | -0.10 | -0.30 | -0.20 | 0.15 | 0.50 |
| Black and white | 1.00 | 1.15 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |

- "A little" means halfway between neutral and the look. "More" means a third further.
- Even out the clips first: raise `brightness` or `shadows` of dark ones by at most 0.2, and correct
  a yellow or blue cast with `temperature` in the opposite direction.
- Keep skin natural: stay below 1.4 for `saturation` and within -0.2 to 0.2 for `tint`.
- Look at one frame of every clip with `preview_frame` when you are done, if you can see pictures.
