---
name: lower-third
description: Adds a name tag or a title bar near the bottom of the picture. Use to introduce a person, a place or a chapter.
---

# Lower third

1. Ask for the name if the user did not give it and it is not in the project. Never guess names.
2. Use a track above the video. The name appears 500 ms after the person does and stays 4000 ms.
3. Add two text clips with the same start and duration:
   - Name: font `poppins`, size about canvas height / 20, `align` `left`, `background` "#ec4899",
     `color` "#000000", `y` 0.30 (vertical video: 0.20).
   - Role or place: about 60 % of that size, `background` "#0f172a", `color` "#ffffff", placed
     directly below. They need separate tracks because clips on one track cannot overlap.
4. Place both on the left, with `x` around -0.25. Longer text needs a value closer to 0.
5. Give both a `transition` of `wipe_right` with 400 ms, and use `set_exit` with `wipe_left` and
   300 ms, so that they leave the way they came.
