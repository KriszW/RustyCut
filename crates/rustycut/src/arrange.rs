//! Edits that consist of several commands: moving a group of clips, taking the sound off a video
//! and similar. They only calculate, so the interface can use them directly.

use crate::command::{Command, EditError, Result};
use crate::evaluate::{local_at, played};
use crate::model::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

fn find<'a>(project: &'a Project, clip_id: &str) -> Result<(&'a Sequence, &'a Track, &'a Clip)> {
    project
        .find_clip(clip_id)
        .ok_or_else(|| EditError::NotFound("clip", clip_id.into()))
}

/// Moves several clips by the same time and the same number of tracks. Clips of other people or
/// tracks in between never get in the way of the group itself.
pub fn move_group(seq: &Sequence, clip_ids: &[String], delta: Ms, rows: i64) -> Result<Command> {
    let mut chosen: Vec<(usize, &Clip)> = Vec::new();
    for (t, track) in seq.tracks.iter().enumerate() {
        let clips = track.clips.iter().filter(|c| clip_ids.contains(&c.id));
        chosen.extend(clips.map(|c| (t, c)));
    }
    let first = chosen.iter().map(|(_, c)| c.start_ms).min().unwrap_or(0);
    let delta = delta.max(-first);
    let target = |t: usize| -> Option<&Track> {
        let to = usize::try_from(t as i64 + rows).ok()?;
        let track = seq.tracks.get(to)?;
        (track.kind == seq.tracks[t].kind && !track.locked).then_some(track)
    };
    // Either the whole group changes tracks or none of it.
    let change_tracks = rows != 0 && chosen.iter().all(|(t, _)| target(*t).is_some());
    // The clip in front goes first, so the others can follow into its place.
    chosen.sort_by_key(|(t, c)| {
        let row = if rows > 0 { -(*t as i64) } else { *t as i64 };
        let time = if delta > 0 { -c.start_ms } else { c.start_ms };
        if change_tracks {
            (row, time)
        } else {
            (0, time)
        }
    });
    let commands = chosen
        .iter()
        .map(|(t, c)| Command::MoveClip {
            clip_id: c.id.clone(),
            start_ms: c.start_ms + delta,
            track_id: target(*t).filter(|_| change_tracks).map(|t| t.id.clone()),
        })
        .collect();
    Ok(Command::batch("Move clips", commands))
}

/// Moves a clip to a time. If something else is there already, it goes to another track.
pub fn put(seq: &Sequence, clip_id: &str, start: Ms) -> Result<Vec<Command>> {
    let on = |t: &&Track| t.clips.iter().any(|c| c.id == clip_id);
    let missing = || EditError::NotFound("clip", clip_id.into());
    let own = seq.tracks.iter().find(on).ok_or_else(missing)?;
    let clip = own.clips.iter().find(|c| c.id == clip_id);
    let clip = clip.ok_or_else(missing)?;
    let free = |t: &&Track| t.free_start(start, clip.duration_ms, Some(clip_id)) == start;
    let others = seq.tracks.iter().filter(|t| t.accepts(own.kind));
    let (mut commands, mut track_id) = (Vec::new(), None);
    if !free(&own) {
        let track = match others.clone().find(free) {
            Some(track) => track.id.clone(),
            None => {
                let name = match own.kind {
                    TrackKind::Audio => "Audio",
                    TrackKind::Visual => "Overlay",
                };
                let count = seq.tracks.iter().filter(|t| t.is_counted(own.kind)).count();
                let track = Track::new(format!("{name} {}", count + 1), own.kind);
                let id = track.id.clone();
                commands.push(Command::AddTrack {
                    sequence_id: seq.id.clone(),
                    track,
                    index: None,
                });
                id
            }
        };
        track_id = Some(track);
    }
    commands.push(Command::MoveClip {
        clip_id: clip_id.into(),
        start_ms: start,
        track_id,
    });
    Ok(commands)
}

/// A clip together with where it comes from.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub track_id: String,
    pub kind: TrackKind,
    pub clip: Clip,
}

/// Puts copies of clips at `at`, keeping their distances and tracks. A track that has no room gets
/// a new one above it. Returns the edit and the ids of the copies.
pub fn paste(seq: &Sequence, clips: &[Placed], at: Ms) -> (Command, Vec<String>) {
    let first = clips.iter().map(|p| p.clip.start_ms).min().unwrap_or(0);
    let (mut commands, mut ids) = (Vec::new(), Vec::new());
    let mut tracks: Vec<(&String, TrackKind)> = Vec::new();
    for p in clips {
        if tracks.iter().all(|(id, _)| **id != p.track_id) {
            tracks.push((&p.track_id, p.kind));
        }
    }
    for (from, kind) in tracks {
        let copies: Vec<Clip> = clips
            .iter()
            .filter(|p| p.track_id == *from)
            .map(|p| Clip {
                id: new_id("clip"),
                start_ms: p.clip.start_ms - first + at,
                ..p.clip.clone()
            })
            .collect();
        ids.extend(copies.iter().map(|c| c.id.clone()));
        let has_room = |t: &&Track| {
            let free = |c: &Clip| t.free_start(c.start_ms, c.duration_ms, None) == c.start_ms;
            t.accepts(kind) && copies.iter().all(free)
        };
        // In another sequence the original track does not exist, but a similar one may have room.
        let own = seq.track(from).filter(has_room);
        match own.or_else(|| {
            seq.tracks
                .iter()
                .find(has_room)
                .filter(|_| seq.track(from).is_none())
        }) {
            Some(track) => commands.extend(copies.into_iter().map(|clip| Command::AddClip {
                track_id: track.id.clone(),
                clip,
            })),
            None => {
                let name = match kind {
                    TrackKind::Audio => "Audio",
                    TrackKind::Visual => "Overlay",
                };
                let count = seq.tracks.iter().filter(|t| t.is_counted(kind)).count();
                let mut track = Track::new(format!("{name} {}", count + 1), kind);
                track.clips = copies;
                track.clips.sort_by_key(|c| c.start_ms);
                commands.push(Command::AddTrack {
                    sequence_id: seq.id.clone(),
                    track,
                    index: None,
                });
            }
        }
    }
    (Command::batch("Paste", commands), ids)
}

/// Moves the sound of a video clip to an audio track, where it can be edited on its own.
pub fn detach_audio(project: &Project, clip_id: &str) -> Result<Command> {
    let (seq, track, clip) = find(project, clip_id)?;
    let has_sound = clip
        .media()
        .and_then(|m| project.asset(&m.asset_id))
        .is_some_and(|a| a.kind == AssetKind::Video && a.has_audio);
    if track.kind == TrackKind::Audio || !has_sound || clip.audio.muted {
        return Err(EditError::Invalid(
            "this clip has no sound to detach".into(),
        ));
    }
    let heard = |k: &&Keyframe| {
        matches!(
            k.property,
            KeyframeProperty::Volume | KeyframeProperty::Speed
        )
    };
    let mut sound = Clip::new(clip.start_ms, clip.duration_ms, clip.content.clone());
    sound.audio = clip.audio.clone();
    sound.keyframes = clip.keyframes.iter().filter(heard).cloned().collect();
    let free = seq.tracks.iter().find(|t| {
        t.accepts(TrackKind::Audio)
            && t.free_start(clip.start_ms, clip.duration_ms, None) == clip.start_ms
    });
    let add = match free {
        Some(track) => Command::AddClip {
            track_id: track.id.clone(),
            clip: sound,
        },
        None => {
            let mut track = Track::new("Sound", TrackKind::Audio);
            track.clips.push(sound);
            Command::AddTrack {
                sequence_id: seq.id.clone(),
                track,
                index: None,
            }
        }
    };
    let mute = Command::SetAudio {
        clip_id: clip_id.into(),
        patch: AudioPatch {
            muted: Some(true),
            ..Default::default()
        },
    };
    Ok(Command::batch("Detach audio", vec![add, mute]))
}

/// Shows the whole picture in front of a blurred copy that fills the canvas.
pub fn blurred_background(project: &Project, clip_id: &str) -> Result<Command> {
    let (seq, track, clip) = find(project, clip_id)?;
    let (Some(media), TrackKind::Visual) = (clip.media(), track.kind) else {
        return Err(EditError::Invalid(
            "only a video or an image can have a blurred background".into(),
        ));
    };
    let mut copy = Clip::new(
        clip.start_ms,
        clip.duration_ms,
        ClipContent::Media(MediaProps {
            fit: Fit::Cover,
            ..media.clone()
        }),
    );
    copy.effects = Effects {
        blur: seq.width.min(seq.height) as f64 / 36.0,
        brightness: 0.75,
        ..clip.effects.clone()
    };
    // Blurred edges would let the background through.
    copy.transform.scale = 1.1;
    copy.audio.muted = true;
    copy.fade_in_ms = clip.fade_in_ms;
    copy.fade_out_ms = clip.fade_out_ms;
    let row = seq
        .tracks
        .iter()
        .position(|t| t.id == track.id)
        .unwrap_or(0);
    let below = seq.tracks[..row].iter().rev().find(|t| {
        t.kind == TrackKind::Visual
            && !t.locked
            && t.name == BACKGROUND
            && t.free_start(clip.start_ms, clip.duration_ms, None) == clip.start_ms
    });
    let add = match below {
        Some(track) => Command::AddClip {
            track_id: track.id.clone(),
            clip: copy,
        },
        None => {
            let mut track = Track::new(BACKGROUND, TrackKind::Visual);
            track.clips.push(copy);
            Command::AddTrack {
                sequence_id: seq.id.clone(),
                track,
                index: Some(row),
            }
        }
    };
    let fit = Command::SetMedia {
        clip_id: clip_id.into(),
        patch: MediaPatch {
            fit: Some(Fit::Contain),
            ..Default::default()
        },
    };
    Ok(Command::batch("Blurred background", vec![add, fit]))
}

const BACKGROUND: &str = "Background";

/// Moves clips to the left until there are no gaps on the track.
pub fn close_gaps(track: &Track) -> Command {
    let mut end = 0;
    let mut commands = Vec::new();
    for clip in &track.clips {
        if clip.start_ms != end {
            commands.push(Command::MoveClip {
                clip_id: clip.id.clone(),
                start_ms: end,
                track_id: None,
            });
        }
        end += clip.duration_ms;
    }
    Command::batch("Close gaps", commands)
}

/// A copy of a sequence with new ids.
pub fn duplicate_sequence(seq: &Sequence, name: impl Into<String>) -> Sequence {
    let mut copy = seq.clone();
    copy.id = new_id("seq");
    copy.name = name.into();
    for track in &mut copy.tracks {
        track.id = new_id("trk");
        for clip in &mut track.clips {
            clip.id = new_id("clip");
        }
    }
    for marker in &mut copy.markers {
        marker.id = new_id("mrk");
    }
    copy
}

/// Ready-made animations for the picture of a clip. They are ordinary keyframes afterwards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Motion {
    ZoomIn,
    ZoomOut,
    PanLeft,
    PanRight,
    Shake,
    Pulse,
}

/// Lets a clip move, or stop moving. Changes of the volume, the speed and the colours stay.
pub fn set_motion(clip: &Clip, motion: Option<Motion>) -> Command {
    let others = |k: &&Keyframe| {
        use KeyframeProperty::{Opacity, Rotation, Scale, X, Y};
        !matches!(k.property, X | Y | Scale | Rotation | Opacity)
    };
    let mut keyframes: Vec<Keyframe> = clip.keyframes.iter().filter(others).cloned().collect();
    keyframes.extend(motion.map(|m| m.keyframes(clip)).unwrap_or_default());
    Command::SetKeyframes {
        clip_id: clip.id.clone(),
        keyframes,
    }
}

/// Ready-made changes of the speed within a clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Ramp {
    /// Slow motion in the middle, fast before and after it.
    SlowMiddle,
    /// The same with a sudden change, like in action films.
    Bullet,
    FastMiddle,
    SpeedUp,
    SlowDown,
    /// Very fast at first, then normal. Good after a cut.
    FlashIn,
    /// Normal, and very fast at the end. Good before a cut.
    FlashOut,
}

impl Ramp {
    /// The speed at places in the clip, which go from 0 to 1.
    pub fn points(self) -> &'static [(f64, f64)] {
        match self {
            Ramp::SlowMiddle => &[(0.0, 2.5), (0.35, 0.5), (0.65, 0.5), (1.0, 2.5)],
            Ramp::Bullet => &[
                (0.0, 4.0),
                (0.28, 4.0),
                (0.34, 0.35),
                (0.72, 0.35),
                (0.78, 4.0),
                (1.0, 4.0),
            ],
            Ramp::FastMiddle => &[(0.0, 1.0), (0.3, 4.0), (0.7, 4.0), (1.0, 1.0)],
            Ramp::SpeedUp => &[(0.0, 0.6), (1.0, 3.0)],
            Ramp::SlowDown => &[(0.0, 3.0), (1.0, 0.6)],
            Ramp::FlashIn => &[(0.0, 5.0), (0.45, 1.0), (1.0, 1.0)],
            Ramp::FlashOut => &[(0.0, 1.0), (0.55, 1.0), (1.0, 5.0)],
        }
    }
}

/// Changes the speed within a clip. `points` are places from 0 to 1 with the speed there, and none of
/// them bring back a constant speed. The clip still shows the same part of its file, so it gets
/// shorter or longer, and the later clips on the track move along with it.
pub fn set_ramp(project: &Project, clip_id: &str, points: &[(f64, f64)]) -> Result<Command> {
    let (_, track, clip) = find(project, clip_id)?;
    if clip.media().is_none() {
        return Err(EditError::Invalid(
            "only video and audio clips have a speed".into(),
        ));
    }
    let wanted = played(clip, clip.duration_ms as f64);
    let mut keyframes: Vec<Keyframe> = clip.keyframes.clone();
    keyframes.retain(|k| k.property != KeyframeProperty::Speed);
    let at_length = |length: f64| -> Clip {
        let speeds = points.iter().map(|(at, speed)| Keyframe {
            property: KeyframeProperty::Speed,
            at_ms: (at * length).round() as Ms,
            value: *speed,
            easing: Easing::EaseInOut,
        });
        let mut new = clip.clone();
        new.keyframes.clone_from(&keyframes);
        new.keyframes.extend(speeds);
        new
    };
    // The longer the clip, the more it plays, always in the same proportion.
    let usual = 10_000.0;
    let length = wanted / played(&at_length(usual), usual) * usual;
    let new = at_length(length);
    let duration_ms = (local_at(&new, wanted).floor() as Ms).max(1);
    let trim = Command::TrimClip {
        clip_id: clip_id.into(),
        start_ms: clip.start_ms,
        duration_ms,
    };
    let change = Command::SetKeyframes {
        clip_id: clip_id.into(),
        keyframes: new.keyframes,
    };
    let delta = duration_ms - clip.duration_ms;
    let later = track.clips.iter().filter(|c| c.start_ms >= clip.end_ms());
    let mut moves: Vec<Command> = later
        .map(|c| Command::MoveClip {
            clip_id: c.id.clone(),
            start_ms: c.start_ms + delta,
            track_id: None,
        })
        .collect();
    // Never needing more of the file or of the track than there is in between.
    let commands = if delta > 0 {
        moves.reverse();
        moves.push(change);
        moves.push(trim);
        moves
    } else {
        [vec![trim, change], moves].concat()
    };
    Ok(Command::batch("Change speed", commands))
}

impl Motion {
    fn keyframes(self, clip: &Clip) -> Vec<Keyframe> {
        let t = &clip.transform;
        let end = clip.duration_ms;
        let key = |property, at_ms, value| Keyframe {
            property,
            at_ms,
            value,
            easing: Easing::Linear,
        };
        use KeyframeProperty::{Rotation, Scale, X};
        let big = t.scale * 1.2;
        match self {
            Motion::ZoomIn => vec![key(Scale, 0, t.scale), key(Scale, end, big)],
            Motion::ZoomOut => vec![key(Scale, 0, big), key(Scale, end, t.scale)],
            // Enlarged a little, so that no edge comes into view.
            Motion::PanLeft | Motion::PanRight => {
                let way = if self == Motion::PanLeft { 0.08 } else { -0.08 };
                vec![
                    key(Scale, 0, big),
                    key(X, 0, t.x + way),
                    key(X, end, t.x - way),
                ]
            }
            Motion::Shake => (0..=(end / 80).min(120))
                .flat_map(|i| {
                    let side = if i % 2 == 0 { 1.0 } else { -1.0 };
                    let small = if i % 3 == 0 { 0.4 } else { 1.0 };
                    [
                        key(X, i * 80, t.x + 0.008 * side * small),
                        key(Rotation, i * 80, t.rotation + 0.8 * side * small),
                    ]
                })
                .collect(),
            Motion::Pulse => (0..=(end / 500).min(200))
                .flat_map(|i| {
                    let mut up = key(Scale, i * 500, t.scale * 1.08);
                    up.easing = Easing::EaseOut;
                    [up, key(Scale, i * 500 + 250, t.scale)]
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> Project {
        let mut p = Project::new("p", ProjectKind::Vertical);
        p.assets.push(Asset {
            id: "vid".into(),
            name: "a.mp4".into(),
            path: "a.mp4".into(),
            kind: AssetKind::Video,
            duration_ms: 10_000,
            width: 1920,
            height: 1080,
            has_audio: true,
            size_bytes: 1,
            color_space: String::new(),
            transfer: String::new(),
            missing: false,
            hidden_areas: Vec::new(),
        });
        for (track, id, start) in [(0, "a", 0), (0, "b", 1000), (0, "c", 2000), (1, "d", 1500)] {
            let content = ClipContent::Media(MediaProps {
                asset_id: "vid".into(),
                source_in_ms: 500,
                ..Default::default()
            });
            let mut clip = Clip::new(start, 1000, content);
            clip.id = id.into();
            p.sequences[0].tracks[track].clips.push(clip);
        }
        p
    }

    fn starts(p: &Project, track: usize) -> Vec<(String, Ms)> {
        let clips = p.sequences[0].tracks[track].clips.iter();
        clips.map(|c| (c.id.clone(), c.start_ms)).collect()
    }

    #[test]
    fn a_ramp_shows_the_same_part_of_the_file_and_moves_what_comes_later() {
        let mut project = Project::new("p", ProjectKind::Horizontal);
        let file = serde_json::json!({
            "id": "vid", "path": "a.mp4", "name": "a.mp4", "kind": "video", "duration_ms": 6000,
        });
        let asset = serde_json::from_value(file).unwrap();
        project.apply(&Command::AddAsset { asset }).unwrap();
        let track_id = project.sequences[0].tracks[0].id.clone();
        for (id, start) in [("first", 0), ("second", 6000)] {
            let content = ClipContent::Media(MediaProps {
                asset_id: "vid".into(),
                ..Default::default()
            });
            let mut clip = Clip::new(start, 6000, content);
            clip.id = id.into();
            let track_id = track_id.clone();
            project.apply(&Command::AddClip { track_id, clip }).unwrap();
        }
        let before = project.clone();
        let ramps = [
            Ramp::SlowMiddle,
            Ramp::Bullet,
            Ramp::FastMiddle,
            Ramp::SpeedUp,
            Ramp::SlowDown,
            Ramp::FlashIn,
            Ramp::FlashOut,
        ];
        for ramp in ramps {
            let change = set_ramp(&project, "first", ramp.points()).unwrap();
            let undo = project.apply(&change).unwrap();
            let clips = &project.sequences[0].tracks[0].clips;
            let all = played(&clips[0], clips[0].duration_ms as f64);
            assert!(all <= 6000.0 && all > 5990.0, "{ramp:?}: {all}");
            assert_eq!(clips[1].start_ms, clips[0].duration_ms);
            // Another one replaces it, whether the clip gets longer or shorter.
            let next = set_ramp(&project, "first", Ramp::SpeedUp.points()).unwrap();
            let back = project.apply(&next).unwrap();
            project.apply(&back).unwrap();
            let none = set_ramp(&project, "first", &[]).unwrap();
            let back = project.apply(&none).unwrap();
            let length = project.sequences[0].tracks[0].clips[0].duration_ms;
            assert!((5990..=6000).contains(&length), "{ramp:?}: {length}");
            project.apply(&back).unwrap();
            project.apply(&undo).unwrap();
            assert_eq!(project, before);
        }
    }

    #[test]
    fn a_group_can_move_into_its_own_place() {
        let ids = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut p = project();
        let before = p.clone();
        let right = move_group(&p.sequences[0], &ids(&["b", "c", "d"]), 400, 0).unwrap();
        let undo = p.apply(&right).unwrap();
        assert_eq!(starts(&p, 0)[1..], [("b".into(), 1400), ("c".into(), 2400)]);
        assert_eq!(starts(&p, 1), [("d".into(), 1900)]);
        p.apply(&undo).unwrap();
        assert_eq!(p, before);
        // Moving too far to the left stops at the beginning.
        let left = move_group(&p.sequences[0], &ids(&["a", "b", "c", "d"]), -900, 0).unwrap();
        p.apply(&left).unwrap();
        assert_eq!(p, before);
        // The track above is an audio track, so the group stays on its tracks.
        let up = move_group(&p.sequences[0], &ids(&["c", "d"]), 2000, 1).unwrap();
        p.apply(&up).unwrap();
        assert_eq!(starts(&p, 1), [("d".into(), 3500)]);
    }

    #[test]
    fn pasting_keeps_distances_and_finds_room() {
        let mut p = project();
        let seq = p.sequences[0].clone();
        let copied: Vec<Placed> = [(0, 1), (1, 0), (0, 2)]
            .map(|(t, c)| Placed {
                track_id: seq.tracks[t].id.clone(),
                kind: seq.tracks[t].kind,
                clip: seq.tracks[t].clips[c].clone(),
            })
            .to_vec();
        let (command, ids) = paste(&seq, &copied, 5000);
        p.apply(&command).unwrap();
        assert_eq!(
            starts(&p, 0)[3..],
            [(ids[0].clone(), 5000), (ids[1].clone(), 6000)]
        );
        assert_eq!(starts(&p, 1)[1], (ids[2].clone(), 5500));
        let (command, _) = paste(&p.sequences[0], &copied, 0);
        p.apply(&command).unwrap();
        assert_eq!(p.sequences[0].tracks.len(), 4, "one track had no room");
    }

    #[test]
    fn sound_stays_sound_when_it_is_pasted_into_another_sequence() {
        let mut p = project();
        p.apply(&detach_audio(&p, "b").unwrap()).unwrap();
        let from = &p.sequences[0].tracks;
        let copied = [(0, 1), (2, 0)].map(|(t, c)| Placed {
            track_id: from[t].id.clone(),
            kind: from[t].kind,
            clip: from[t].clips[c].clone(),
        });
        p.sequences
            .push(Sequence::new("Other", ProjectKind::Vertical));
        let (command, _) = paste(&p.sequences[1], &copied, 0);
        p.apply(&command).unwrap();
        let tracks = &p.sequences[1].tracks;
        let used: Vec<_> = tracks.iter().filter(|t| !t.clips.is_empty()).collect();
        assert_eq!(used.len(), 2);
        assert_eq!(
            (used[0].kind, used[1].kind),
            (TrackKind::Visual, TrackKind::Audio)
        );
    }

    #[test]
    fn sound_and_background_are_separate_clips() {
        let mut p = project();
        p.apply(&detach_audio(&p, "b").unwrap()).unwrap();
        let sound = &p.sequences[0].tracks[2].clips[0];
        assert_eq!((sound.start_ms, sound.duration_ms), (1000, 1000));
        assert_eq!(sound.media().unwrap().source_in_ms, 500);
        assert!(p.find_clip("b").unwrap().2.audio.muted);
        assert!(detach_audio(&p, "b").is_err(), "already detached");

        for id in ["a", "b"] {
            p.apply(&blurred_background(&p, id).unwrap()).unwrap();
        }
        let below = &p.sequences[0].tracks[0];
        assert_eq!((below.name.as_str(), below.clips.len()), ("Background", 2));
        assert!(below.clips[0].audio.muted && below.clips[0].effects.blur > 0.0);
    }
}
