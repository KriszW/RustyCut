---
name: beat-montage
description: Builds a fast montage that is cut to the beat of music. Use for travel, sport, event and product footage, or when the user mentions music, beat or rhythm.
---

# Montage on the beat

1. Call `get_project` and find the music: an `audio` asset, usually the longest. If there is none,
   ask the user to add a song and stop.
2. Call `smart_edit` with `music_asset_id`, `cut_silences` false, and `target_ms` 20000 for
   vertical or 45000 for horizontal video, unless the user gave a length.
3. In the new sequence, vary the pace. If several clips in a row are longer than 2000 ms, shorten
   them with `trim_clip`, and move the following clips so that no gap is left. Only shorten by whole
   beats: compare the start times of neighbouring clips to see how long a beat is.
4. To place titles or effects on the beat, call `mark_beats` on the music clip and use the times of
   the markers in `get_sequence`.
5. Mute the original sound with `set_audio` unless people are speaking.
6. Use a `zoom` transition of 200 ms on at most every fourth cut. More looks restless.
