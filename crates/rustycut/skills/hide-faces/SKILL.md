---
name: hide-faces
description: Hides a face, a number plate, a name or a screen that must not be seen, also while it moves. Use when the user talks about privacy, blurring, pixels or making somebody unrecognisable.
---

# Hide something

1. Find a moment when it can be seen well with `preview_frame`. If you cannot see pictures, ask the
   user to select a layer on it and to use *Follow an object* in the app.
2. Add an adjustment layer on a track above the video with `add_clip`, for exactly the time in which
   it is visible: content type `adjustment`, `scale` in its transform about 1.3 times the size of the
   object as a fraction of the canvas, `x` and `y` at its centre.
3. Give it a `blur` of 40 with `set_effects`, and `set_mask` with the shape `ellipse` for a face or
   `rectangle` for a sign, with a `feather` of 0.15.
4. If it moves, call `follow_object` with the layer, the moment and the place of the object. The box
   should be as tight as possible around it.
5. Check at least the first, the middle and the last moment with `preview_frame`. If the layer lost
   the object, split the layer there and follow it again in the second part.

One layer for every object. Tell the user to watch the whole video before publishing it, because a
single frame is enough to recognise somebody.
