---
name: color-grade
description: Gives the video a consistent look such as cinematic, warm, cold, vintage, vivid or black and white. Use when the user talks about colours, mood, or footage that looks dull.
---

# Colour looks

Apply one look to every video and image clip of the sequence with `set_effects`, in one `batch`.
Leave text and shapes alone. Values around 1 are neutral; `hue` is in degrees.

| Look | brightness | contrast | saturation | hue |
|---|---|---|---|---|
| Cinematic | 0.94 | 1.14 | 0.86 | 0 |
| Vivid | 1.03 | 1.10 | 1.30 | 0 |
| Warm | 1.03 | 1.04 | 1.10 | -6 |
| Cold | 0.98 | 1.08 | 0.90 | 8 |
| Vintage | 1.06 | 0.88 | 0.72 | -8 |
| Black and white | 1.00 | 1.18 | 0 | 0 |

- "A little" means halfway between neutral and the look. "More" means a third further.
- If one clip is clearly darker than the others, raise its brightness first, by at most 0.2.
- Keep skin natural: stay within -10 to 10 for `hue` and below 1.4 for `saturation`.
