//! Keeps the facecam of a divided picture in step with the game. They are two clips, so cutting or
//! moving only one of them would show a face from another moment.

use crate::command::Command;
use crate::facecam::{holds_main, is_camera};
use crate::model::*;

/// An edit together with what the facecams have to do because of it. A facecam that somebody moved
/// or cut on purpose stays as it is, during this edit and later.
pub fn in_step(project: &Project, mut command: Command) -> Command {
    let has_camera = |s: &Sequence| cameras(s).next().is_some();
    if !project.sequences.iter().any(has_camera) {
        return command;
    }
    command.assign_ids();
    let mut after = project.clone();
    if after.apply(&command).is_err() {
        return command;
    }
    let mut more = Vec::new();
    for old in project.sequences.iter().filter(|s| has_camera(s)) {
        let Some(new) = after.sequence(&old.id) else {
            continue;
        };
        let edits = Command::batch("", follow((project, old), (&after, new)));
        // The edit itself matters more.
        if after.apply(&edits).is_ok()
            && let Command::Batch { commands, .. } = edits
        {
            more.extend(commands);
        }
    }
    if more.is_empty() {
        return command;
    }
    match command {
        Command::Batch {
            label,
            mut commands,
        } => {
            commands.extend(more);
            Command::Batch { label, commands }
        }
        one => {
            more.insert(0, one);
            Command::batch("", more)
        }
    }
}

fn cameras(seq: &Sequence) -> impl Iterator<Item = &Clip> {
    let tracks = seq.tracks.iter().filter(|t| is_camera(t));
    tracks.flat_map(|t| &t.clips)
}

fn games(seq: &Sequence) -> impl Iterator<Item = &Clip> {
    let tracks = seq.tracks.iter().filter(|t| holds_main(t));
    tracks.flat_map(|t| &t.clips)
}

type State<'a> = (&'a Project, &'a Sequence);

/// The edits that the facecams of a sequence need after it was changed.
fn follow((before, old): State, (after, new): State) -> Vec<Command> {
    let pairs: Vec<(&Clip, &Clip)> = cameras(old)
        .filter_map(|camera| Some((camera, games(old).find(|game| same_time(camera, game))?)))
        .collect();
    let find = |id: &str| {
        let mut all = new.tracks.iter().flat_map(|t| &t.clips);
        all.find(|c| c.id == id)
    };
    let same_camera = |was: &Clip, is: &Clip| {
        let known = known(before, was);
        known.is_some() && known == self::known(after, is)
    };

    let (mut gone, mut added) = (Vec::new(), Vec::new());
    for track in new.tracks.iter().filter(|t| is_camera(t) && !t.locked) {
        for camera in &track.clips {
            let mut same = pairs.iter().filter(|(c, _)| c.id == camera.id);
            let Some((was, game)) = same.next() else {
                continue;
            };
            if !same_time(was, camera) {
                continue;
            }
            let moved = match find(&game.id) {
                Some(now) if same_camera(game, now) => Some(adapt(camera, game, now)),
                Some(_) => continue,
                None => None,
            };
            if moved.as_ref() != Some(camera) {
                gone.push(Command::RemoveClip {
                    clip_id: camera.id.clone(),
                    ripple: false,
                });
                added.extend(moved.map(|clip| (track, clip)));
            }
        }
    }

    // Parts that were cut off or copied.
    let was_there = |clip: &Clip| games(old).any(|c| c.id == clip.id);
    let alone = |clip: &Clip| !cameras(new).any(|c| same_time(c, clip));
    for part in games(new).filter(|c| !was_there(c) && alone(c)) {
        let similar = |game: &Clip| {
            (game.transform.y - part.transform.y).abs() < 1e-9 && same_camera(game, part)
        };
        let from = pairs.iter().filter(|(_, game)| similar(game));
        let Some((camera, game)) = from.min_by_key(|(_, g)| (g.start_ms - part.start_ms).abs())
        else {
            continue;
        };
        let holds = |t: &&Track| t.clips.iter().any(|c| c.id == camera.id);
        let row = old.tracks.iter().find(holds).map(|t| t.id.as_str());
        let track = new.tracks.iter().find(|t| Some(t.id.as_str()) == row);
        if let Some(track) = track.filter(|t| !t.locked) {
            let mut clip = adapt(camera, game, part);
            clip.id = new_id("clip");
            added.push((track, clip));
        }
    }
    gone.extend(added.into_iter().map(|(track, clip)| Command::AddClip {
        track_id: track.id.clone(),
        clip,
    }));
    gone
}

fn known(project: &Project, clip: &Clip) -> Option<Facecam> {
    project.asset(&clip.media()?.asset_id)?.facecam
}

fn speeds(clip: &Clip) -> impl Iterator<Item = &Keyframe> {
    let keys = clip.keyframes.iter();
    keys.filter(|k| k.property == KeyframeProperty::Speed)
}

/// Ids of the facecams that only did what their game did, or that were placed together with it. For
/// everybody who reads what was changed, they are not a change of their own.
#[cfg(feature = "native")]
pub(crate) fn followers(old: &Sequence, new: &Sequence) -> Vec<String> {
    let placed = crate::facecam::place(old) != crate::facecam::place(new);
    let find = |seq: &'_ Sequence, id: &str| cameras(seq).any(|c| c.id == id);
    let goes_along = |camera: &Clip, here: &Sequence, there: &Sequence| {
        let Some(game) = games(here).find(|g| same_time(camera, g)) else {
            return false;
        };
        let other = games(there).find(|g| g.id == game.id);
        placed || other.is_none_or(|game| cameras(there).any(|c| same_time(c, game)))
    };
    let gone = cameras(old).filter(|c| !find(new, &c.id) && goes_along(c, old, new));
    let added = cameras(new).filter(|c| !find(old, &c.id) && goes_along(c, new, old));
    let adapted = cameras(new).filter(|camera| {
        let was = cameras(old).find(|c| c.id == camera.id);
        let game = was.and_then(|was| games(old).find(|g| same_time(was, g)));
        let now = game.and_then(|game| games(new).find(|g| g.id == game.id));
        match (was, game, now) {
            (Some(was), Some(game), Some(now)) => adapt(was, game, now) == **camera,
            _ => false,
        }
    });
    gone.chain(added)
        .chain(adapted)
        .map(|c| c.id.clone())
        .collect()
}

/// Whether two clips show the same moments of the same file at the same time.
fn same_time(a: &Clip, b: &Clip) -> bool {
    let (Some(x), Some(y)) = (a.media(), b.media()) else {
        return false;
    };
    (a.start_ms, a.duration_ms, x.source_in_ms, x.speed)
        == (b.start_ms, b.duration_ms, y.source_in_ms, y.speed)
        && x.asset_id == y.asset_id
        && speeds(a).eq(speeds(b))
}

/// The camera after its game changed from `was` to `now`.
fn adapt(camera: &Clip, was: &Clip, now: &Clip) -> Clip {
    let mut new = camera.clone();
    (new.start_ms, new.duration_ms) = (now.start_ms, now.duration_ms);
    let (Some(before), Some(after)) = (was.media(), now.media()) else {
        return new;
    };
    if let ClipContent::Media(media) = &mut new.content {
        media.asset_id.clone_from(&after.asset_id);
        (media.source_in_ms, media.speed) = (after.source_in_ms, after.speed);
    }
    // Another part of the same recording, and not the same part at another time.
    let cut = before.source_in_ms != after.source_in_ms
        && before.asset_id == after.asset_id
        && now.start_ms < was.end_ms()
        && now.end_ms() > was.start_ms;
    let skipped = if cut { now.start_ms - was.start_ms } else { 0 };
    new.keyframes
        .retain(|k| k.property != KeyframeProperty::Speed);
    new.keyframes.iter_mut().for_each(|k| k.at_ms -= skipped);
    new.keyframes.splice(0..0, speeds(now).cloned());
    if camera.fade_in_ms == was.fade_in_ms {
        new.fade_in_ms = now.fade_in_ms;
    }
    if camera.fade_out_ms == was.fade_out_ms {
        new.fade_out_ms = now.fade_out_ms;
    }
    if camera.transition == was.transition {
        new.transition.clone_from(&now.transition);
    }
    if camera.exit == was.exit {
        new.exit.clone_from(&now.exit);
    }
    new
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrange::cut_out;
    use crate::facecam::tests::{CORNER, arranged, project};
    use crate::facecam::{FacecamPlace, place};
    use serde_json::{Value, json};

    fn divided() -> Project {
        let mut p = project(CORNER);
        arranged(&mut p, FacecamPlace::Bottom);
        p
    }

    fn edit(p: &mut Project, command: Command) -> Command {
        p.apply(&in_step(p, command)).unwrap()
    }

    fn command(value: Value) -> Command {
        serde_json::from_value(value).unwrap()
    }

    /// The part of the timeline and the first moment of the recording of every game and camera.
    fn times(p: &Project) -> [Vec<(Ms, Ms, Ms)>; 2] {
        let time = |c: &Clip| (c.start_ms, c.end_ms(), c.media().unwrap().source_in_ms);
        let seq = &p.sequences[0];
        let shown = games(seq).filter(|c| known(p, c).is_some());
        [shown.map(time).collect(), cameras(seq).map(time).collect()]
    }

    #[test]
    fn the_camera_follows_every_change_of_the_game() {
        let edits = [
            json!({"op": "split_clip", "clip_id": "b", "at_ms": 3000}),
            json!({"op": "trim_clip", "clip_id": "a", "start_ms": 500, "duration_ms": 1200}),
            json!({"op": "remove_clip", "clip_id": "a", "ripple": true}),
            json!({"op": "move_clip", "clip_id": "a", "start_ms": 9000}),
            json!({"op": "set_speed", "clip_id": "a", "speed": 0.5}),
            json!({"op": "set_media", "clip_id": "b", "patch": {"source_in_ms": 7000}}),
            json!({"op": "batch", "commands": [
                {"op": "split_clip", "clip_id": "a", "at_ms": 600, "new_clip_id": "a2"},
                {"op": "split_clip", "clip_id": "a2", "at_ms": 1200, "new_clip_id": "a3"},
                {"op": "remove_clip", "clip_id": "a2", "ripple": true},
            ]}),
        ];
        for edit in edits {
            let mut p = divided();
            let before = p.clone();
            let [games, cameras] = times(&p);
            assert_eq!(games, cameras);
            let undo = super::tests::edit(&mut p, command(edit.clone()));
            let [now, cameras] = times(&p);
            assert_ne!(now, games, "{edit}");
            assert_eq!(now, cameras, "{edit}");
            assert_eq!(place(&p.sequences[0]), FacecamPlace::Bottom);
            // One step takes all of it back.
            p.apply(&undo).unwrap();
            assert_eq!(times(&p), times(&before), "{edit}");
        }
    }

    #[test]
    fn edits_that_change_both_parts_are_complete_already() {
        let p = divided();
        let part = crate::arrange::Part {
            from_ms: 500,
            to_ms: Some(2500),
        };
        let cut = cut_out(&p, &p.sequences[0].id, None, &[part]).unwrap();
        let recolour = command(json!({
            "op": "set_effects", "clip_id": "a", "patch": {"brightness": 1.2}
        }));
        let ids: Vec<&str> = cameras(&p.sequences[0]).map(|c| c.id.as_str()).collect();
        let splits =
            ["a", ids[0]].map(|id| json!({"op": "split_clip", "clip_id": id, "at_ms": 900}));
        for mut whole in [
            cut,
            recolour,
            command(json!({"op": "batch", "commands": splits})),
        ] {
            whole.assign_ids();
            assert_eq!(in_step(&p, whole.clone()), whole);
        }
    }

    #[test]
    fn a_camera_that_was_moved_on_purpose_stays_alone() {
        let mut p = divided();
        let id = cameras(&p.sequences[0]).next().unwrap().id.clone();
        let shorter = json!({"op": "trim_clip", "clip_id": id, "start_ms": 0, "duration_ms": 1000});
        edit(&mut p, command(shorter));
        let speed = json!({"op": "set_speed", "clip_id": "a", "speed": 2.0});
        edit(&mut p, command(speed));
        let [games, cameras] = times(&p);
        assert_eq!((games[0].1, cameras[0].1), (1000, 1000));
        assert_eq!(
            p.sequences[0].tracks[1].clips[0].media().unwrap().speed,
            1.0
        );
        assert_eq!(games[1], cameras[1], "the other one still follows");
    }

    #[test]
    fn looks_of_the_camera_survive_a_cut() {
        let mut p = divided();
        let camera = cameras(&p.sequences[0]).nth(1).unwrap().clone();
        let bright =
            |at_ms, value| json!({"property": "brightness", "at_ms": at_ms, "value": value});
        edit(
            &mut p,
            command(json!({
                "op": "set_keyframes", "clip_id": camera.id,
                "keyframes": [bright(0, 0.5), bright(3000, 1.5)],
            })),
        );
        edit(
            &mut p,
            command(json!({"op": "split_clip", "clip_id": "b", "at_ms": 3000})),
        );
        edit(
            &mut p,
            command(json!({
                "op": "set_transition", "clip_id": "b", "transition": {"kind": "fade", "duration_ms": 300},
            })),
        );
        let seq = &p.sequences[0];
        let new: Vec<&Clip> = cameras(seq).skip(1).collect();
        assert_eq!(new[0].id, camera.id);
        let keys = |c: &Clip| c.keyframes.iter().map(|k| k.at_ms).collect::<Vec<_>>();
        assert_eq!(
            (keys(new[0]), keys(new[1])),
            (vec![0, 3000], vec![-1000, 2000])
        );
        assert!(new[0].transition.is_some() && new[1].transition.is_none());
        assert_eq!(new[1].transform, camera.transform);
    }
}
