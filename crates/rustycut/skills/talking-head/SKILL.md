---
name: talking-head
description: Tightens a video of one person speaking to the camera with jump cuts and small zooms. Use for vlogs, tutorials, podcasts and interviews that feel slow or have long pauses.
---

# Tighter talking head

1. Call `remove_silences` on each clip of the speaker. If the user wants to keep the original, call
   `smart_edit` instead, with only that video in `asset_ids`, `cut_silences` true and no music. That
   creates a new sequence.
2. Hide the jump cuts with punch-ins: on every second clip of the new sequence set `scale` to 1.12
   with `set_transform`. Shift `y` by at most 0.03 so the eyes stay at the same height. Do all of
   it in one `batch`.
3. Read the transcript with `get_transcript`. If a sentence is said twice, keep the last version
   and take the earlier one out with `cut_out`.
4. Do not add transitions between cuts of the same shot. Hard cuts look cleaner.
5. If the voice is noisy or uneven, use `enhance_voice`.
6. Never cut inside a word. When unsure, leave 100 ms more.

Report how much shorter the video became, and name the new sequence if there is one.
