---
name: green-screen
description: Puts a person or object that was filmed in front of a green or blue screen onto another background. Use when the user mentions green screen, keying, or replacing the background.
---

# Green screen

1. The background goes on a lower track than the person. Both need the same start and length. If the
   user did not say which background to use, ask.
2. Call `set_key` on the clip with the screen. `color` is the colour of the screen as it looks in the
   video, for example "#20b040". Look at it with `preview_frame` if you can see pictures. Start with
   `tolerance` 0.5, `softness` 0.2 and `spill` 0.8.
3. Parts of the screen are still visible: raise `tolerance` by 0.1. The person gets holes: lower it.
   Hard, flickering edges: raise `softness`. A green rim: raise `spill` to 1.
4. Lamps or stands at the edge of the picture: cut them off with `crop_left` and similar in
   `set_transform`, or use `set_mask` with a large `feather`.
5. Match the person to the background with `set_effects`: the same `temperature` helps most.

This only works with a clearly coloured screen. Grey, black and white cannot be made transparent.
