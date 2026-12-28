---
name: hide-faces
description: Hides a face, a number plate, a name or a screen that must not be seen, also while it moves. Use when the user talks about privacy, blurring, pixels or making somebody unrecognisable.
---

# Hide something

What is hidden belongs to the file. It stays hidden in every clip of it, also when that is cut, zoomed
or reversed, so do this once for each file and not for each clip.

- **Everybody:** `hide_faces` with one clip of every video or picture that shows people.
- **One person:** `hide_faces` with `which` set to `left`, `middle`, `right` or `largest`. That is
  decided for every shot, so it only fits if the person is always in the same place. Otherwise use
  `hide_object` for every shot with this person, once for each.
- **Anything else:** find a moment when it can be seen well with `preview_frame` and call `hide_object`
  with a box around it. If you cannot see pictures, ask the user to press *Hide something* in the app
  and to draw the box.
- **Too much was hidden:** `show_hidden` with the ids of the hidden areas that `get_project` lists.

Then look at the first, a middle and the last moment of the clips with `preview_frame`. If something
is still visible, call `hide_object` at that moment. A blurred layer with a mask is only needed for
things that are not part of a video or picture.

Tell the user to watch the whole video before publishing it, because a single frame is enough to
recognise somebody, and a face from the side or far away can be missed.
