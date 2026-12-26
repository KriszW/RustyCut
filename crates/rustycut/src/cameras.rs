//! An event that several cameras recorded.
//!
//! Every camera has a hidden track. One visible track shows a piece of one camera at a time. These
//! pieces are ordinary clips, so everything else works with them as usual.

use crate::arrange::put;
use crate::command::{Command, EditError, Result, split};
use crate::model::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const CUT_TRACK: &str = "Cameras";

/// The tracks of the cameras. The first camera is on top.
pub fn cameras(seq: &Sequence) -> Vec<&Track> {
    let tracks = seq.tracks.iter().rev();
    tracks.filter(|t| t.role == TrackRole::Camera).collect()
}

fn cut_track(seq: &Sequence) -> Option<&Track> {
    seq.tracks.iter().find(|t| t.role == TrackRole::Cut)
}

/// What is on a track at a moment.
pub fn clip_at(track: &Track, at: Ms) -> Option<&Clip> {
    let mut clips = track.clips.iter();
    clips.find(|c| (c.start_ms..c.end_ms()).contains(&at))
}

fn file_of(clip: &Clip) -> Option<&str> {
    clip.media().map(|m| m.asset_id.as_str())
}

/// Which of the [`cameras`] is visible at a moment.
pub fn shown(seq: &Sequence, at: Ms) -> Option<usize> {
    camera_of(seq, clip_at(cut_track(seq)?, at)?)
}

/// From which of the [`cameras`] a piece on the visible track comes.
pub fn camera_of(seq: &Sequence, clip: &Clip) -> Option<usize> {
    let file = file_of(clip)?;
    let has_it = |t: &&Track| t.clips.iter().any(|c| file_of(c) == Some(file));
    cameras(seq).iter().position(has_it)
}

/// A part of a clip as if everything else had been cut off.
fn piece(clip: &Clip, from: Ms, to: Ms) -> Clip {
    let id = new_id("clip");
    let mut part = clip.clone();
    if from > part.start_ms {
        part = split(&part, from, &id).1;
    }
    if to < part.end_ms() {
        part = split(&part, to, "").0;
    }
    Clip { id, ..part }
}

/// Fills the whole time in which any of the clips is visible. Earlier ones go first.
fn cover(clips: &[Clip]) -> Vec<Clip> {
    let mut at = clips.iter().map(|c| c.start_ms).min().unwrap_or(0);
    let end = clips.iter().map(Clip::end_ms).max().unwrap_or(0);
    let mut pieces = Vec::new();
    while at < end {
        let i = clips
            .iter()
            .position(|c| (c.start_ms..c.end_ms()).contains(&at));
        let better = &clips[..i.unwrap_or(clips.len())];
        let next = better.iter().map(|c| c.start_ms).filter(|s| *s > at).min();
        let own_end = i.map_or(end, |i| clips[i].end_ms());
        let until = next.map_or(own_end, |n| n.min(own_end));
        if let Some(i) = i {
            pieces.push(piece(&clips[i], at, until));
        }
        at = until;
    }
    pieces
}

/// Edits that build on each other.
struct Edits {
    project: Project,
    commands: Vec<Command>,
}

impl Edits {
    fn new(project: &Project) -> Edits {
        Edits {
            project: project.clone(),
            commands: Vec::new(),
        }
    }

    fn make(&mut self, command: Command) -> Result<()> {
        self.project.apply(&command)?;
        self.commands.push(command);
        Ok(())
    }

    fn sequence(&self, id: &str) -> &Sequence {
        let found = self.project.sequence(id);
        found.expect("no edit here removes a sequence")
    }
}

/// Turns clips into cameras. `starts` says where each clip has to begin to fit the others. The first
/// video is visible, and heard unless there are sound clips as well.
pub fn multicam(project: &Project, clip_ids: &[String], starts: &[Ms]) -> Result<Command> {
    let invalid = |text: &str| EditError::Invalid(text.into());
    let mut clips = Vec::new();
    for (id, start) in clip_ids.iter().zip(starts) {
        let found = project.find_clip(id);
        let (seq, track, clip) = found.ok_or_else(|| EditError::NotFound("clip", id.clone()))?;
        clips.push((seq, track, clip, *start));
    }
    let Some((seq, ..)) = clips.first().copied() else {
        return Err(invalid("choose the clips of at least two cameras"));
    };
    if clips.iter().any(|(s, ..)| s.id != seq.id) {
        return Err(invalid("the clips have to be in the same sequence"));
    }
    if clips.iter().any(|(_, t, ..)| t.role != TrackRole::Normal) {
        return Err(invalid("these clips are cameras already"));
    }
    let first = clips.iter().map(|c| c.3).min().unwrap_or(0).min(0);
    clips.iter_mut().for_each(|c| c.3 -= first);

    // A camera can stop and go on in another file. Those files are on the same track.
    let mut found: Vec<(&str, Vec<Clip>)> = Vec::new();
    let mut sounds = Vec::new();
    for (_, track, clip, start) in &clips {
        let asset = clip.media().and_then(|m| project.asset(&m.asset_id));
        match asset.map(|a| a.kind) {
            Some(AssetKind::Video) if track.kind == TrackKind::Visual => {}
            Some(_) if track.kind == TrackKind::Audio => {
                sounds.push((clip.id.as_str(), *start));
                continue;
            }
            _ => return Err(invalid("cameras need videos")),
        }
        let moved = Clip {
            start_ms: *start,
            ..(*clip).clone()
        };
        let apart = |c: &Clip| c.end_ms() <= moved.start_ms || moved.end_ms() <= c.start_ms;
        let same = found
            .iter_mut()
            .find(|(t, clips)| *t == track.id && clips.iter().all(apart));
        match same {
            Some((_, clips)) => clips.push(moved),
            None => found.push((&track.id, vec![moved])),
        }
    }
    if found.len() < 2 {
        return Err(invalid(
            "choose videos of at least two cameras that recorded at the same time",
        ));
    }

    let mut edits = Edits::new(project);
    let is_source = |t: &Track| found.iter().any(|(id, _)| *id == t.id);
    let row = seq.tracks.iter().position(is_source).unwrap_or(0);
    for (n, (_, clips)) in found.iter().enumerate() {
        let track = Track {
            hidden: true,
            muted: true,
            role: TrackRole::Camera,
            ..Track::new(format!("Camera {}", n + 1), TrackKind::Visual)
        };
        let track_id = track.id.clone();
        edits.make(Command::AddTrack {
            sequence_id: seq.id.clone(),
            track,
            index: Some(row),
        })?;
        for clip in clips {
            edits.make(Command::MoveClip {
                clip_id: clip.id.clone(),
                start_ms: clip.start_ms,
                track_id: Some(track_id.clone()),
            })?;
        }
    }
    let has_sounds = !sounds.is_empty();
    // From the right to the left or the other way round, so that they do not get in each other's way.
    for (id, start) in sounds {
        for command in put(edits.sequence(&seq.id), id, start)? {
            edits.make(command)?;
        }
    }
    let all: Vec<Clip> = found.iter().flat_map(|(_, c)| c.clone()).collect();
    let mut cut = Track {
        role: TrackRole::Cut,
        ..Track::new(CUT_TRACK, TrackKind::Visual)
    };
    cut.clips = cover(&all);
    cut.clips.iter_mut().for_each(|c| c.audio.muted = true);
    edits.make(Command::AddTrack {
        sequence_id: seq.id.clone(),
        track: cut,
        index: Some(row + found.len()),
    })?;
    if !has_sounds {
        let heard = |c: &Clip| {
            let asset = c.media().and_then(|m| project.asset(&m.asset_id));
            asset.is_some_and(|a| a.has_audio) && !c.audio.muted
        };
        let sources: Vec<Clip> = all.iter().filter(|c| heard(c)).map(sound_of).collect();
        let pieces = cover(&sources);
        let room = edits.sequence(&seq.id).tracks.iter().find(|t| {
            let free = |c: &Clip| t.free_start(c.start_ms, c.duration_ms, None) == c.start_ms;
            t.accepts(TrackKind::Audio) && pieces.iter().all(free)
        });
        match room.map(|t| t.id.clone()) {
            Some(track_id) => {
                for clip in pieces {
                    let track_id = track_id.clone();
                    edits.make(Command::AddClip { track_id, clip })?;
                }
            }
            None => {
                let mut track = Track::new("Sound", TrackKind::Audio);
                track.clips = pieces;
                edits.make(Command::AddTrack {
                    sequence_id: seq.id.clone(),
                    track,
                    index: None,
                })?;
            }
        }
    }
    // What is left of the old tracks would only be in the way.
    let sequence = edits.sequence(&seq.id);
    let empty = sequence.tracks.iter().filter(|t| t.clips.is_empty());
    let empty: Vec<String> = empty
        .filter(|t| is_source(t))
        .map(|t| t.id.clone())
        .collect();
    for track_id in empty {
        edits.make(Command::RemoveTrack { track_id })?;
    }
    Ok(Command::batch("Multi-camera", edits.commands))
}

/// Only what can be heard of a clip.
fn sound_of(clip: &Clip) -> Clip {
    let mut sound = Clip::new(clip.start_ms, clip.duration_ms, clip.content.clone());
    sound.audio = clip.audio.clone();
    let keys = clip.keyframes.iter();
    let volume = keys.filter(|k| k.property == KeyframeProperty::Volume);
    sound.keyframes = volume.cloned().collect();
    sound
}

/// From this moment on another camera is visible.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Cut {
    pub at_ms: Ms,
    /// 1 is the first camera.
    pub camera: usize,
}

/// Shows other cameras, each until the next cut that is there already. The edit is empty if they
/// are visible anyway.
pub fn switch(project: &Project, sequence_id: &str, cuts: &[Cut]) -> Result<Command> {
    let mut edits = Edits::new(project);
    if project.sequence(sequence_id).is_none() {
        return Err(EditError::NotFound("sequence", sequence_id.into()));
    }
    for cut in cuts {
        switch_one(&mut edits, sequence_id, *cut)?;
    }
    Ok(Command::batch("Switch camera", edits.commands))
}

fn switch_one(edits: &mut Edits, sequence_id: &str, cut: Cut) -> Result<()> {
    let invalid = |text: String| Err(EditError::Invalid(text));
    let seq = edits.sequence(sequence_id);
    let Some(track) = cut_track(seq) else {
        return invalid("this sequence has no cameras".into());
    };
    let track_id = track.id.clone();
    let all = cameras(seq);
    let Some(camera) = cut.camera.checked_sub(1).and_then(|n| all.get(n)) else {
        return invalid(format!("there are only {} cameras", all.len()));
    };
    // Nobody wants a piece that is shorter than a picture, next to an existing cut.
    let frame = 1000 / seq.fps.max(1) as Ms + 1;
    let mut at = cut.at_ms;
    let edges = track.clips.iter().flat_map(|c| [c.start_ms, c.end_ms()]);
    let nearest = edges.min_by_key(|e| e.abs_diff(at));
    if let Some(edge) = nearest.filter(|e| e.abs_diff(at) < frame as u64) {
        let covered = clip_at(track, edge).is_some();
        at = if covered { edge } else { at };
    }
    let Some(source) = clip_at(camera, at).cloned() else {
        return invalid(format!("camera {} did not record this moment", cut.camera));
    };
    let Some(old) = clip_at(track, at).cloned() else {
        // Nothing is visible here so far.
        let later = track.clips.iter().map(|c| c.start_ms).find(|s| *s > at);
        let until = later.map_or(source.end_ms(), |l| l.min(source.end_ms()));
        let mut clip = piece(&source, at, until);
        clip.audio.muted = true;
        return edits.make(Command::AddClip { track_id, clip });
    };
    if file_of(&old) == file_of(&source) {
        return Ok(());
    }

    let mut part = old.id.clone();
    for edge in [at, source.end_ms()] {
        let within = edits.project.find_clip(&part).map(|(_, _, c)| c);
        if within.is_some_and(|c| c.start_ms < edge && edge < c.end_ms()) {
            let new_clip_id = new_id("clip");
            edits.make(Command::SplitClip {
                clip_id: part.clone(),
                at_ms: edge,
                new_clip_id: new_clip_id.clone(),
            })?;
            if edge == at {
                part = new_clip_id;
            }
        }
    }
    let found = edits.project.find_clip(&part);
    let old = found.expect("it was only cut").2.clone();
    let mut new = piece(&source, old.start_ms, old.end_ms());
    // What was set for this place in the video stays.
    new.audio = old.audio.clone();
    new.transition = old.transition.clone();
    new.exit = old.exit.clone();
    (new.fade_in_ms, new.fade_out_ms) = (old.fade_in_ms, old.fade_out_ms);
    let id = new.id.clone();
    edits.make(Command::RemoveClip {
        clip_id: part,
        ripple: false,
    })?;
    edits.make(Command::AddClip {
        track_id: track_id.clone(),
        clip: new,
    })?;

    // Without a cut between two pieces of the same camera. That is not possible if one of them was
    // changed since.
    let clips = edits.sequence(sequence_id).track(&track_id);
    let ids: Vec<String> = clips
        .map(|t| t.clips.iter().map(|c| c.id.clone()).collect())
        .unwrap_or_default();
    let i = ids.iter().position(|c| *c == id).unwrap_or(0);
    let pairs = [
        ids.get(i + 1).map(|next| (id.clone(), next.clone())),
        i.checked_sub(1).map(|p| (ids[p].clone(), id.clone())),
    ];
    for (clip_id, next_clip_id) in pairs.into_iter().flatten() {
        let _ = edits.make(Command::JoinClip {
            clip_id,
            next_clip_id,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(id: &str) -> Asset {
        let value = serde_json::json!({"id": id, "name": id, "path": format!("{id}.mp4"), "kind": "video",
            "duration_ms": 20_000, "width": 640, "height": 360, "has_audio": true});
        serde_json::from_value(value).unwrap()
    }

    fn clip(id: &str, start: Ms, duration: Ms) -> Clip {
        let media = MediaProps {
            asset_id: format!("file-{id}"),
            source_in_ms: 1000,
            ..Default::default()
        };
        Clip {
            id: id.into(),
            ..Clip::new(start, duration, ClipContent::Media(media))
        }
    }

    /// Two one after another, as they are after they were added, and one on its own track.
    fn project() -> Project {
        let mut p = Project::new("Cameras", ProjectKind::Horizontal);
        for id in ["a", "b", "c"] {
            let asset = video(&format!("file-{id}"));
            p.apply(&Command::AddAsset { asset }).unwrap();
        }
        for (row, clip) in [
            (0, clip("a", 0, 10_000)),
            (0, clip("b", 10_000, 6000)),
            (1, clip("c", 1000, 8000)),
        ] {
            let track_id = p.sequences[0].tracks[row].id.clone();
            p.apply(&Command::AddClip { track_id, clip }).unwrap();
        }
        p
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    fn cut(p: &Project) -> Vec<(String, Ms, Ms, Ms)> {
        let track = cut_track(&p.sequences[0]).unwrap();
        let clips = track.clips.iter();
        clips
            .map(|c| {
                let m = c.media().unwrap();
                (m.asset_id.clone(), c.start_ms, c.end_ms(), m.source_in_ms)
            })
            .collect()
    }

    fn change(p: &mut Project, cuts: &[(Ms, usize)]) -> Result<()> {
        let cuts: Vec<Cut> = cuts
            .iter()
            .map(|(at_ms, camera)| Cut {
                at_ms: *at_ms,
                camera: *camera,
            })
            .collect();
        let sequence = p.sequences[0].id.clone();
        p.apply(&switch(p, &sequence, &cuts)?).map(|_| ())
    }

    #[test]
    fn clips_become_cameras_that_can_be_switched() {
        let mut p = project();
        let before = p.clone();
        // The second camera began two seconds before the first one.
        let make = multicam(&p, &ids(&["a", "b", "c"]), &[0, -2000, 7000]).unwrap();
        let undo = p.apply(&make).unwrap();
        let seq = &p.sequences[0];
        let names: Vec<&str> = seq.tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            ["Camera 3", "Camera 2", "Camera 1", "Cameras", "Audio"]
        );
        assert!(cameras(seq).iter().all(|t| t.hidden && t.muted));
        let a = |from, to, source| ("file-a".to_string(), from, to, source);
        let b = |from, to, source| ("file-b".to_string(), from, to, source);
        let c = |from, to, source| ("file-c".to_string(), from, to, source);
        assert_eq!(
            cut(&p),
            [
                b(0, 2000, 1000),
                a(2000, 12_000, 1000),
                c(12_000, 17_000, 4000)
            ]
        );
        // The sound comes from the same cameras, but only once.
        let sound: Vec<(Ms, bool)> = seq.tracks[4]
            .clips
            .iter()
            .map(|c| (c.start_ms, c.audio.muted))
            .collect();
        assert_eq!(sound, [(0, false), (2000, false), (12_000, false)]);
        assert!(seq.tracks[3].clips.iter().all(|c| c.audio.muted));

        assert_eq!(shown(seq, 1000), Some(1));
        assert_eq!(shown(seq, 5000), Some(0));
        change(&mut p, &[(4000, 2)]).unwrap();
        // The second camera stopped before the next cut, so the first one comes back.
        assert_eq!(
            cut(&p)[1..4],
            [
                a(2000, 4000, 1000),
                b(4000, 6000, 5000),
                a(6000, 12_000, 5000)
            ]
        );
        // Back again, which leaves no unnecessary cuts.
        change(&mut p, &[(4010, 1)]).unwrap();
        assert_eq!(cut(&p)[1], a(2000, 12_000, 1000));
        change(&mut p, &[(9500, 3), (10_000, 1), (11_000, 3)]).unwrap();
        assert_eq!(
            cut(&p)[1..],
            [
                a(2000, 9500, 1000),
                c(9500, 10_000, 1500),
                a(10_000, 11_000, 9000),
                c(11_000, 17_000, 3000),
            ]
        );
        assert!(change(&mut p, &[(3000, 3)]).is_err());
        assert!(change(&mut p, &[(3000, 4)]).is_err());
        assert!(change(&mut p, &[(3000, 0)]).is_err());

        let mut p = before.clone();
        p.apply(&make).unwrap();
        p.apply(&undo).unwrap();
        assert_eq!(p, before);
    }

    #[test]
    fn a_separate_microphone_replaces_the_sound_of_the_cameras() {
        let mut p = project();
        let audio = p.sequences[0].tracks[2].id.clone();
        let sound = clip("c", 3000, 8000);
        p.apply(&Command::RemoveClip {
            clip_id: "c".into(),
            ripple: false,
        })
        .unwrap();
        p.apply(&Command::AddClip {
            track_id: audio,
            clip: sound,
        })
        .unwrap();
        let make = multicam(&p, &ids(&["b", "c", "a"]), &[500, 200, 0]).unwrap();
        p.apply(&make).unwrap();
        let seq = &p.sequences[0];
        let sounds: Vec<(&str, Ms)> = seq
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio)
            .flat_map(|t| &t.clips)
            .map(|c| (c.id.as_str(), c.start_ms))
            .collect();
        assert_eq!(sounds, [("c", 200)]);
        assert_eq!(cut(&p)[1], ("file-b".into(), 500, 6500, 1000));
        assert!(multicam(&p, &ids(&["a", "b"]), &[0, 0]).is_err());
    }

    #[test]
    fn a_camera_can_go_on_in_another_file() {
        let mut p = project();
        let make = multicam(&p, &ids(&["a", "b", "c"]), &[0, 11_000, 5000]).unwrap();
        p.apply(&make).unwrap();
        let all = cameras(&p.sequences[0]);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].clips.len(), 2);
        // Clips that do not fit are not lost.
        let only = multicam(&project(), &ids(&["a", "b"]), &[0, 12_000]);
        assert!(only.is_err());
    }
}
