//! Says in plain words what is different between two versions of a project. The assistant shows this
//! below its answer, because language models also claim things that they did not do.

use crate::facecam::{self, FacecamPlace, is_divided};
use crate::facecam_sync::followers;
use crate::model::*;

/// More than this is not read by anybody.
const MOST: usize = 8;

/// Empty only if nothing is different. `open` is the id of the sequence that the user is looking at.
pub fn changes(before: &Project, after: &Project, open: &str) -> Vec<String> {
    let mut list = Vec::new();
    if before.name != after.name {
        list.push(format!("Renamed the project to “{}”", after.name));
    }
    let new: Vec<&str> = after
        .sequences
        .iter()
        .filter(|s| before.sequence(&s.id).is_none())
        .map(|s| s.name.as_str())
        .collect();
    let gone: Vec<&str> = before
        .sequences
        .iter()
        .filter(|s| after.sequence(&s.id).is_none())
        .map(|s| s.name.as_str())
        .collect();
    for (word, names) in [("Created", new), ("Deleted", gone)] {
        match names[..] {
            [] => {}
            [name] => list.push(format!("{word} the sequence “{name}”")),
            _ => list.push(format!("{word} {} sequences", names.len())),
        }
    }
    let changed: Vec<(&Sequence, &Sequence)> = after
        .sequences
        .iter()
        .filter_map(|s| Some((before.sequence(&s.id)?, s)))
        .filter(|(old, new)| old != new)
        .collect();
    for (old, new) in &changed {
        let mut found = sequence(before, after, old, new);
        if found.is_empty() {
            found.push("Changed a setting".into());
        }
        // Without the name, everybody thinks of the sequence that is open.
        if new.id != open {
            for text in &mut found {
                *text = format!("In “{}”: {text}", new.name);
            }
        }
        list.extend(found);
    }
    for skill in &after.skills {
        if !before.skills.contains(skill) {
            list.push(format!("Saved the skill {}", skill.name));
        }
    }
    for skill in &before.skills {
        if !after.skills.iter().any(|s| s.name == skill.name) {
            list.push(format!("Deleted the skill {}", skill.name));
        }
    }
    for (old, new) in after
        .assets
        .iter()
        .filter_map(|a| Some((before.asset(&a.id)?, a)))
    {
        list.extend(hidden(old, new));
        list.extend(facecam(old, new));
    }
    let files = after.assets.iter();
    let files = files.filter(|a| before.asset(&a.id).is_none());
    list.extend(files.map(|a| format!("Created the file “{}”", a.name)));
    if list.is_empty() && before != after {
        list.push("Changed a setting of the project".into());
    }
    if list.len() > MOST {
        let more = list.len() - (MOST - 1);
        list.truncate(MOST - 1);
        list.push(format!("And {more} more changes"));
    }
    list
}

fn hidden(old: &Asset, new: &Asset) -> Vec<String> {
    let names = |areas: Vec<&HiddenArea>| match areas[..] {
        [one] if !one.name.is_empty() => format!("“{}”", one.name),
        [_] => "a part of the picture".into(),
        _ => format!("{} places", areas.len()),
    };
    let missing = |from: &Asset, other: &Asset| {
        from.hidden_areas
            .iter()
            .any(|a| !other.hidden_areas.contains(a))
    };
    let only = |of: &Asset, other: &Asset| -> Option<String> {
        let areas = of.hidden_areas.iter();
        let areas = areas.filter(|a| !other.hidden_areas.iter().any(|b| b.id == a.id));
        let areas: Vec<&HiddenArea> = areas.collect();
        (!areas.is_empty()).then(|| names(areas))
    };
    let mut list = Vec::new();
    if let Some(what) = only(new, old) {
        list.push(format!("Hid {what} in “{}”", new.name));
    }
    if let Some(what) = only(old, new) {
        list.push(format!("Showed {what} in “{}” again", new.name));
    }
    if list.is_empty() && missing(new, old) {
        list.push(format!("Changed what is hidden in “{}”", new.name));
    }
    list
}

fn facecam(old: &Asset, new: &Asset) -> Option<String> {
    let what = match (old.facecam, new.facecam) {
        (old, new) if old == new => return None,
        (None, _) => "Found the facecam in",
        (_, None) => "Forgot the facecam in",
        _ => "Changed where the facecam is in",
    };
    Some(format!("{what} “{}”", new.name))
}

/// Things that were changed in the same way are said together.
#[derive(Default)]
struct Groups<'a>(Vec<(&'static str, Vec<&'a Clip>)>);

impl<'a> Groups<'a> {
    fn add(&mut self, what: &'static str, clip: &'a Clip) {
        match self.0.iter_mut().find(|(w, _)| *w == what) {
            Some((_, clips)) => clips.push(clip),
            None => self.0.push((what, vec![clip])),
        }
    }
}

fn all_clips(seq: &Sequence) -> impl Iterator<Item = (&Track, &Clip)> {
    seq.tracks
        .iter()
        .flat_map(|t| t.clips.iter().map(move |c| (t, c)))
}

fn sequence(before: &Project, after: &Project, old: &Sequence, new: &Sequence) -> Vec<String> {
    let mut list = Vec::new();
    if old.name != new.name {
        list.push(format!("Renamed the sequence “{}”", old.name));
    }
    if (old.width, old.height) != (new.width, new.height) {
        list.push(format!(
            "Changed the picture size to {}×{}",
            new.width, new.height
        ));
    }
    if old.fps != new.fps {
        list.push(format!("Changed the frame rate to {}", new.fps));
    }
    if old.background != new.background {
        list.push("Changed the background colour".into());
    }

    let placed = facecam::place(new);
    let placed = (placed != facecam::place(old)).then_some(placed);
    list.extend(placed.map(|place| {
        let text = match place {
            FacecamPlace::Top => "Put the facecam at the top",
            FacecamPlace::Bottom => "Put the facecam at the bottom",
            FacecamPlace::None => "Made the facecam and the rest one picture again",
        };
        text.to_string()
    }));
    let followers = followers(old, new);
    let all_clips = |seq| all_clips(seq).filter(|(_, c)| !followers.contains(&c.id));
    let find = |seq, id: &str| all_clips(seq).any(|(_, c)| c.id == id);
    let mut added: Vec<&Clip> = Vec::new();
    let mut pieces: Vec<(&Clip, usize)> = Vec::new();
    for (_, clip) in all_clips(new).filter(|(_, c)| !find(old, &c.id)) {
        // A part of something that was there before is a cut and nothing new.
        let whole = all_clips(old).map(|(_, c)| c).find(|c| contains(c, clip));
        match whole {
            Some(whole) => match pieces.iter_mut().find(|(c, _)| same_file(c, whole)) {
                Some((_, count)) => *count += 1,
                None => pieces.push((whole, 1)),
            },
            None => added.push(clip),
        }
    }
    let removed: Vec<&Clip> = all_clips(old)
        .filter(|(_, c)| !find(new, &c.id))
        .map(|(_, c)| c)
        // It is still there, only in pieces.
        .filter(|c| !pieces.iter().any(|(p, _)| same_file(p, c)))
        .collect();
    for (word, clips, project) in [("Added", &added, after), ("Removed", &removed, before)] {
        for group in by_kind(clips) {
            list.push(format!("{word} {}", names(project, &group)));
        }
    }
    for (clip, count) in &pieces {
        let times = if *count == 1 { "place" } else { "places" };
        list.push(format!("Cut {} in {count} {times}", name(before, clip)));
    }

    let mut groups = Groups::default();
    for clip in &added {
        let ClipContent::Media(props) = &clip.content else {
            continue;
        };
        let props = MediaProps {
            speed: 1.0,
            ..props.clone()
        };
        let plain = Clip::new(clip.start_ms, clip.duration_ms, ClipContent::Media(props));
        for what in differences(&plain, clip, false) {
            groups.add(what, clip);
        }
    }
    for track in &new.tracks {
        // Everything behind a change in length moves along, which nobody asked for.
        let old_track = old.track(&track.id);
        let follows = first_change(old_track, track);
        for clip in &track.clips {
            let Some((from, was)) = all_clips(old).find(|(_, c)| c.id == clip.id) else {
                continue;
            };
            let cut = pieces.iter().any(|(p, _)| same_file(p, clip));
            let divided = placed.is_some() && (is_divided(old, was) || is_divided(new, clip));
            let makes_room = divided.then(|| in_the_place_of(was, clip));
            for what in differences(makes_room.as_ref().unwrap_or(was), clip, cut) {
                groups.add(what, clip);
            }
            let moved = was.start_ms != clip.start_ms && was.start_ms <= follows;
            if from.id != track.id || moved && !cut {
                groups.add("Moved on the timeline", clip);
            }
        }
    }
    for (what, clips) in groups.0 {
        match (what, &clips[..]) {
            (WORDS, [clip]) => list.push(format!("Changed a text to {}", name(after, clip))),
            _ => list.push(format!("{what}: {}", names(after, &clips))),
        }
    }

    for track in &new.tracks {
        let Some(was) = old.track(&track.id) else {
            if track.clips.is_empty() {
                list.push(format!("Added the track “{}”", track.name));
            }
            continue;
        };
        for (is, was, on, off) in [
            (track.muted, was.muted, "Muted", "Unmuted"),
            (track.hidden, was.hidden, "Hid", "Showed"),
            (track.locked, was.locked, "Locked", "Unlocked"),
        ] {
            if is != was {
                let word = if is { on } else { off };
                list.push(format!("{word} the track “{}”", track.name));
            }
        }
        if track.name != was.name {
            list.push(format!("Renamed the track “{}”", was.name));
        }
    }
    let marks = new.markers.iter().filter(|m| !old.markers.contains(m));
    match marks.count() {
        0 if old.markers.len() > new.markers.len() => list.push("Removed markers".into()),
        0 => {}
        1 => list.push("Set a marker".into()),
        n => list.push(format!("Set {n} markers")),
    }
    let (was, is) = (old.duration_ms(), new.duration_ms());
    if was > 0 && (is - was).abs() >= 100 {
        list.push(format!(
            "The video is now {} long, before it was {}",
            time(is),
            time(was)
        ));
    }
    if list.is_empty() && !followers.is_empty() {
        list.push("Adjusted the facecam".into());
    }
    list
}

/// A clip as it was, but where another version of it is and as large as that.
fn in_the_place_of(was: &Clip, is: &Clip) -> Clip {
    let place = |k: &&Keyframe| {
        use KeyframeProperty::{Scale, X, Y};
        matches!(k.property, X | Y | Scale)
    };
    let mut clip = was.clone();
    let t = &is.transform;
    (clip.transform.x, clip.transform.y, clip.transform.scale) = (t.x, t.y, t.scale);
    clip.keyframes.retain(|k| !place(&k));
    clip.keyframes
        .extend(is.keyframes.iter().filter(place).cloned());
    if let (ClipContent::Media(media), Some(now)) = (&mut clip.content, is.media()) {
        media.fit = now.fit;
    }
    clip
}

/// Where the first clip begins that is new, gone or has another length.
fn first_change(old: Option<&Track>, new: &Track) -> Ms {
    let Some(old) = old else {
        return Ms::MAX;
    };
    let same = |a: &Clip, b: &Clip| a.id == b.id && a.duration_ms == b.duration_ms;
    let of = |a: &Track, b: &Track| {
        let mut changed = a.clips.iter();
        let changed = changed.find(|c| !b.clips.iter().any(|d| same(c, d)));
        changed.map_or(Ms::MAX, |c| c.start_ms)
    };
    of(old, new).min(of(new, old))
}

fn same_file(a: &Clip, b: &Clip) -> bool {
    match (a.media(), b.media()) {
        (Some(a), Some(b)) => a.asset_id == b.asset_id,
        _ => a.id == b.id,
    }
}

/// Whether a clip shows a part of what another one shows.
fn contains(whole: &Clip, part: &Clip) -> bool {
    let (Some(w), Some(p)) = (whole.media(), part.media()) else {
        return false;
    };
    let end = |c: &Clip, m: &MediaProps| m.source_in_ms + (c.duration_ms as f64 * m.speed) as Ms;
    // Cuts are rounded to whole pictures.
    const ROUNDING: Ms = 50;
    w.asset_id == p.asset_id
        && part.duration_ms < whole.duration_ms
        && p.source_in_ms + ROUNDING >= w.source_in_ms
        && end(part, p) <= end(whole, w) + ROUNDING
}

const WORDS: &str = "Changed the words";

/// What is different about a clip that both versions have.
fn differences(old: &Clip, new: &Clip, cut: bool) -> Vec<&'static str> {
    let mut list = Vec::new();
    let mut add = |different: bool, what: &'static str| {
        if different && !list.contains(&what) {
            list.push(what);
        }
    };
    let speed = "Changed the speed";
    let mut trimmed = old.duration_ms != new.duration_ms;
    match (&old.content, &new.content) {
        (ClipContent::Text(a), ClipContent::Text(b)) => {
            add(a.text != b.text, WORDS);
            let look = TextProps {
                text: b.text.clone(),
                ..a.clone()
            };
            add(look != *b, "Changed the style");
        }
        (ClipContent::Media(a), ClipContent::Media(b)) => {
            add(a.asset_id != b.asset_id, "Replaced the file");
            add(a.speed != b.speed, speed);
            add(a.fit != b.fit, "Changed how the picture is filled");
            trimmed |= a.source_in_ms != b.source_in_ms;
            trimmed &= a.speed == b.speed;
        }
        (a, b) => add(a != b, "Changed the shape"),
    }

    let (a, b) = (&old.transform, &new.transform);
    let moved = match place(a) == place(b) {
        true => "Changed the position a little",
        false => place(b),
    };
    add((a.x, a.y) != (b.x, b.y), moved);
    add(a.scale != b.scale, "Changed the size");
    add(a.rotation != b.rotation, "Rotated");
    add(a.opacity != b.opacity, "Changed the opacity");
    add((a.flip_h, a.flip_v) != (b.flip_h, b.flip_v), "Mirrored");
    let crop = |t: &Transform| [t.crop_left, t.crop_right, t.crop_top, t.crop_bottom];
    add(crop(a) != crop(b), "Cropped");

    let (a, b) = (&old.effects, &new.effects);
    add(a.blur != b.blur, "Changed the blur");
    add(a.sharpen != b.sharpen, "Changed the sharpness");
    add(a.blend != b.blend, "Changed the blending");
    let colours = Effects {
        blur: b.blur,
        sharpen: b.sharpen,
        blend: b.blend,
        ..a.clone()
    };
    let colour = "Changed the colours";
    add(colours != *b, colour);

    add(old.key != new.key, "Changed the green screen");
    add(old.mask != new.mask, "Changed the mask");
    add(
        old.look_area != new.look_area,
        "Changed the area of the look",
    );
    add(old.audio != new.audio, "Changed the sound");
    let fades = |c: &Clip| {
        let fades = (c.fade_in_ms, c.fade_out_ms);
        (fades, c.transition.clone(), c.exit.clone())
    };
    add(fades(old) != fades(new), "Changed the transitions");

    // A cut also cuts the animation.
    if !cut {
        let keys = |c: &Clip, p| {
            let all = c.keyframes.iter().filter(|k| k.property == p);
            all.cloned().collect::<Vec<_>>()
        };
        for key in old.keyframes.iter().chain(&new.keyframes) {
            let p = key.property;
            let what = match p {
                KeyframeProperty::Speed => speed,
                KeyframeProperty::Volume => "Changed the sound",
                KeyframeProperty::X
                | KeyframeProperty::Y
                | KeyframeProperty::Scale
                | KeyframeProperty::Rotation
                | KeyframeProperty::Opacity => "Changed the movement",
                _ => colour,
            };
            add(keys(old, p) != keys(new, p), what);
        }
        let ramp = keys(old, KeyframeProperty::Speed) != keys(new, KeyframeProperty::Speed);
        add(trimmed && !ramp, "Changed the length");
    }
    list
}

/// Models mix up where 0 is and then say that something is at the top.
fn place(t: &Transform) -> &'static str {
    const EDGE: f64 = 1.0 / 6.0;
    let side = |v: f64| (v > -EDGE) as usize + (v > EDGE) as usize;
    [
        [
            "Moved to the top left",
            "Moved to the top",
            "Moved to the top right",
        ],
        [
            "Moved to the left",
            "Moved to the middle",
            "Moved to the right",
        ],
        [
            "Moved to the bottom left",
            "Moved to the bottom",
            "Moved to the bottom right",
        ],
    ][side(t.y)][side(t.x)]
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Media,
    Text,
    Shape,
    Adjustment,
}

fn kind(clip: &Clip) -> Kind {
    match clip.content {
        ClipContent::Media(_) => Kind::Media,
        ClipContent::Text(_) => Kind::Text,
        ClipContent::Shape(_) => Kind::Shape,
        ClipContent::Adjustment => Kind::Adjustment,
    }
}

fn by_kind<'a>(clips: &[&'a Clip]) -> Vec<Vec<&'a Clip>> {
    let mut groups: Vec<Vec<&Clip>> = Vec::new();
    for clip in clips {
        let fits = |g: &&mut Vec<&Clip>| {
            kind(g[0]) == kind(clip) && (kind(clip) != Kind::Media || same_file(g[0], clip))
        };
        match groups.iter_mut().find(fits) {
            Some(group) => group.push(clip),
            None => groups.push(vec![clip]),
        }
    }
    groups
}

fn name(project: &Project, clip: &Clip) -> String {
    const LONGEST: usize = 40;
    let label = clip.label(project);
    match kind(clip) {
        Kind::Media | Kind::Text => {
            let mut short: String = label.chars().take(LONGEST).collect();
            if short.len() < label.len() {
                short.push('…');
            }
            format!("“{short}”")
        }
        Kind::Shape => format!("the shape {}", label.to_lowercase()),
        Kind::Adjustment => "an adjustment layer".into(),
    }
}

fn names(project: &Project, clips: &[&Clip]) -> String {
    let count = clips.len();
    let first = clips[0];
    let all = |k: Kind| clips.iter().all(|c| kind(c) == k);
    if count == 1 {
        let text = if kind(first) == Kind::Text {
            "the text "
        } else {
            ""
        };
        return format!("{text}{}", name(project, first));
    }
    if all(Kind::Text) {
        format!("{count} texts")
    } else if all(Kind::Shape) {
        format!("{count} shapes")
    } else if all(Kind::Adjustment) {
        format!("{count} adjustment layers")
    } else if clips.iter().all(|c| same_file(c, first)) {
        format!("{count} clips of {}", name(project, first))
    } else {
        format!("{count} clips")
    }
}

pub(crate) fn time(ms: Ms) -> String {
    let tenths = (ms + 50) / 100;
    let (minutes, seconds) = (tenths / 600, tenths % 600);
    format!("{minutes}:{:02}.{}", seconds / 10, seconds % 10)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Command;
    use serde_json::{Value, json};

    fn project() -> Project {
        let mut p = Project::new("Test", ProjectKind::Horizontal);
        let talk = json!({"id": "talk", "path": "talk.mp4", "name": "talk.mp4", "kind": "video", "duration_ms": 60_000, "has_audio": true});
        p.assets = vec![serde_json::from_value(talk).unwrap()];
        p.sequences[0].tracks[1].id = "top".into();
        for (track, id, start, content) in [
            (0, "a", 0, json!({"type": "media", "asset_id": "talk"})),
            (
                0,
                "b",
                10_000,
                json!({"type": "media", "asset_id": "talk", "source_in_ms": 30_000}),
            ),
            (1, "title", 0, json!({"type": "text", "text": "Hello"})),
        ] {
            let clip =
                json!({"id": id, "start_ms": start, "duration_ms": 10_000, "content": content});
            let clip = serde_json::from_value(clip).unwrap();
            p.sequences[0].tracks[track].clips.push(clip);
        }
        p
    }

    fn after(edits: Value) -> Vec<String> {
        let before = project();
        let mut p = before.clone();
        for edit in edits.as_array().unwrap() {
            let mut edit: Command = serde_json::from_value(edit.clone()).unwrap();
            edit.assign_ids();
            p.apply(&edit).unwrap();
        }
        changes(&before, &p, &before.sequences[0].id)
    }

    #[test]
    fn edits_are_said_in_plain_words() {
        assert_eq!(after(json!([])), [""; 0]);
        let grey =
            |id: &str| json!({"op": "set_effects", "clip_id": id, "patch": {"saturation": 0.0}});
        assert_eq!(
            after(json!([grey("a"), grey("b")])),
            ["Changed the colours: 2 clips of “talk.mp4”"]
        );
        assert_eq!(
            after(json!([
                {"op": "set_text", "clip_id": "title", "patch": {"text": "Bye", "size": 50.0}},
                {"op": "set_transform", "clip_id": "title", "patch": {"y": 0.3}},
            ])),
            [
                "Changed a text to “Bye”",
                "Changed the style: the text “Bye”",
                "Moved to the bottom: the text “Bye”"
            ]
        );
        let face = |id: &str| json!({"id": id, "name": "Face", "path": [[0, 1, 1, 9, 9]]});
        let hide = |areas: Value| json!({"op": "set_hidden", "asset_id": "talk", "areas": areas});
        assert_eq!(
            after(json!([hide(json!([face("a")]))])),
            ["Hid “Face” in “talk.mp4”"]
        );
        let facecam = json!({"left": 0, "top": 0, "width": 3000, "height": 3000});
        assert_eq!(
            after(json!([{"op": "set_facecam", "asset_id": "talk", "facecam": facecam}])),
            ["Found the facecam in “talk.mp4”"]
        );
        // Nobody would look for it in a sequence that is not open.
        let before = project();
        let mut p = before.clone();
        p.sequences[0].fps = 60;
        let elsewhere = format!("In “{}”: Changed the frame rate to 60", p.sequences[0].name);
        assert_eq!(changes(&before, &p, "another"), [elsewhere]);
        // What was done to a new clip is not in “Added”.
        let zoom = json!([{"property": "scale", "at_ms": 0, "value": 1.0}, {"property": "scale", "at_ms": 900, "value": 1.2}]);
        let talk = json!({"type": "media", "asset_id": "talk"});
        let clip =
            json!({"start_ms": 20_000, "duration_ms": 40_000, "content": talk, "keyframes": zoom});
        assert_eq!(
            after(json!([{"op": "add_clip", "track_id": "top", "clip": clip}]))[..2],
            ["Added “talk.mp4”", "Changed the movement: “talk.mp4”"]
        );
        // Edits that cancel each other out are none.
        let colour = json!({"op": "set_effects", "clip_id": "a", "patch": {"saturation": 1.0}});
        assert_eq!(after(json!([grey("a"), colour])), [""; 0]);
    }

    #[test]
    fn a_facecam_is_one_thing_with_its_game() {
        use crate::facecam::correct;
        use crate::facecam::tests::{CORNER, arranged, project};
        use crate::facecam_sync::in_step;
        let whole = project(CORNER);
        let open = whole.sequences[0].id.clone();
        let mut top = whole.clone();
        arranged(&mut top, FacecamPlace::Top);
        assert_eq!(changes(&whole, &top, &open), ["Put the facecam at the top"]);
        assert_eq!(
            changes(&top, &whole, &open),
            ["Made the facecam and the rest one picture again"]
        );
        let after = |edit: Command| {
            let mut p = top.clone();
            p.apply(&in_step(&top, edit)).unwrap();
            changes(&top, &p, &open)
        };
        let edit = |edit: Value| after(serde_json::from_value(edit).unwrap());
        assert_eq!(
            edit(json!({"op": "split_clip", "clip_id": "b", "at_ms": 3000})),
            ["Cut “game” in 1 place"]
        );
        assert_eq!(
            edit(json!({"op": "set_speed", "clip_id": "b", "speed": 2.0}))[..1],
            ["Changed the speed: “game”"]
        );
        let elsewhere = Facecam::new([0.7, 0.0, 1.0, 0.3], FoundBy::Hand);
        let moved = correct(&top, "game", Some(elsewhere)).unwrap();
        assert!(after(moved).contains(&"Changed where the facecam is in “game”".to_string()));
        // What is only done to the camera is told.
        let track = top.sequences[0].tracks.iter();
        let camera = track
            .flat_map(|t| &t.clips)
            .find(|c| c.transform.crop_right > 0.0);
        let id = &camera.unwrap().id;
        assert_eq!(
            edit(json!({"op": "remove_clip", "clip_id": id})),
            ["Removed “game”"]
        );
        assert_eq!(
            edit(json!({"op": "set_effects", "clip_id": id, "patch": {"saturation": 0.0}})),
            ["Changed the colours: “game”"]
        );
    }

    #[test]
    fn a_cut_is_not_a_new_clip_and_what_moves_along_is_not_named() {
        let split = json!({"op": "split_clip", "clip_id": "a", "at_ms": 4000, "new_clip_id": "a2"});
        assert_eq!(
            after(json!([split, {"op": "remove_clip", "clip_id": "a2", "ripple": true}])),
            [
                "Changed the length: “talk.mp4”",
                "The video is now 0:14.0 long, before it was 0:20.0"
            ]
        );
        assert_eq!(after(json!([split])), ["Cut “talk.mp4” in 1 place"]);
    }
}
