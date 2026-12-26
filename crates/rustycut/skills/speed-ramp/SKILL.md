---
name: speed-ramp
description: Changes the speed within a clip, for example slow motion at the best moment or a fast start. Use for sport, travel, dance and product footage, or when the user mentions slow motion, speed or time lapse.
---

# Changing speed

1. Find the moment that matters, for example the highest point of a jump. Ask if you cannot tell.
2. Cut the clip with `split_clip` so that this moment is in its middle. One to four seconds are best.
3. Call `set_speed_ramp`:
   - `slow_middle` for a jump or a hit, `bullet` for a stronger effect.
   - `speed_up` or `slow_down` for the first or last clip of a scene.
   - `flash_out` on one clip and `flash_in` on the next make a cut that looks like one movement.
   - `fast_middle` shortens a walk or a drive.
4. The clip gets longer or shorter, and later clips on its track move along. Check that titles and
   music on other tracks still fit.
5. Mute speech in such a clip with `set_audio`. Music belongs on its own track, where it stays even.

For something special use `set_keyframes` with `speed`. The same speed for the whole clip is `speed`
in `set_media`. If slow motion below 0.5 looks jerky, call `smooth_slow_motion`, which takes long.
