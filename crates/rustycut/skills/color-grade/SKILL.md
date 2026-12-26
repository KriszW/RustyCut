---
name: color-grade
description: Gives the video a consistent look such as cinematic, warm, cold, vintage, vivid or black and white. Use when the user talks about colours, mood, or footage that looks dull.
---

# Colour looks

To give the whole video one look, add a clip with the content type `adjustment` on a track above the
footage and below the text, as long as the video, and use `set_effects` on it. It changes everything
underneath. To give only some clips a look, use `set_effects` on those in one `batch`. For
`brightness`, `contrast` and `saturation`, 1 is neutral. For all others it is 0.

| Look | brightness | contrast | saturation | temperature | tint | shadows | highlights | fade | vignette |
|---|---|---|---|---|---|---|---|---|---|
| Cinematic | 0.98 | 1.10 | 0.90 | 0.12 | -0.08 | -0.25 | -0.10 | 0.12 | 0.35 |
| Vivid | 1.02 | 1.08 | 1.35 | 0.05 | 0 | 0.10 | 0 | 0 | 0 |
| Warm | 1.02 | 1.03 | 1.08 | 0.40 | 0.05 | 0.05 | 0 | 0 | 0 |
| Cold | 1.00 | 1.06 | 0.92 | -0.40 | 0 | 0 | 0.05 | 0 | 0 |
| Vintage | 1.04 | 0.92 | 0.72 | 0.30 | 0.10 | 0.20 | -0.30 | 0.55 | 0.30 |
| Moody | 0.88 | 1.12 | 0.70 | -0.15 | -0.10 | -0.30 | -0.20 | 0.15 | 0.50 |
| Black and white | 1.00 | 1.15 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |

- Teal and orange: `wheels` with `lift` [-0.08, 0.02, 0.1] and `gain` [0.1, 0.02, -0.08].
- A look from a file: if the project has a file of the kind `lut`, set `lut` to its id. Begin with a
  `lut_strength` of 0.7. Do not combine it with a look from the table.
- Exact contrast: `curves`, for example `master` [[0, 0], [0.25, 0.18], [0.75, 0.82], [1, 1]].
- Only a part of the picture, such as the sky or a face: `set_look_area` with a `feather` of 0.4.
- Colours that change over time, such as from black and white to colour: `set_keyframes` with
  `saturation` or another colour.
- "A little" means halfway between neutral and the look. "More" means a third further.
- Even out the clips themselves first, before the common look: raise `brightness` or `shadows` of dark ones by at most 0.2, and correct
  a yellow or blue cast with `temperature` in the opposite direction.
- Keep skin natural: stay below 1.4 for `saturation` and within -0.2 to 0.2 for `tint`.
- Look at one frame of every clip with `preview_frame` when you are done, if you can see pictures.
