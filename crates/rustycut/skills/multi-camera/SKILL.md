---
name: multi-camera
description: Edits an event that several cameras or a separate microphone recorded at the same time. Use for interviews, podcasts, concerts and talks with more than one camera, or when sound and picture come from different devices.
---

# Several cameras

1. Put one clip of every camera on the timeline, each on its own track, starting at 0. If there is a
   separate recording of the sound, put it on an audio track.
2. Call `make_multicam` with all of them. The first one should be the camera that shows most, usually
   the widest view. The clips are moved to where they sound the same. If one of them does not sound
   like the others, tell the user which one and stop.
   For one camera and a microphone, use `sync_sound` instead and mute the camera with `set_audio`.
3. Decide on the cuts. Read who says what with `get_transcript` of the file with the best sound. If
   the answer says that its times are not on the timeline, add `start_ms` of the clip and subtract
   its `source_in_ms`.
   - Cut to a person shortly after they begin to speak, about 200 ms.
   - Stay for at least 2000 ms, and rarely longer than 15000 ms.
   - Go to the widest view at the beginning, at the end, and when people talk at the same time.
4. Make all cuts in one call of `switch_cameras`. Look at every camera once with `preview_frame`
   first, if you can see pictures. Otherwise ask who is in which camera.
5. If the cameras have different colours, correct the clips on the visible track with `set_effects`.

Never edit the hidden tracks named "Camera 1" and so on. They only provide the pictures.
