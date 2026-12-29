//! Merges two versions of a project that were edited separately, for example on two branches in Git.
//!
//! Everything is compared by its id and setting by setting, so two people can change different
//! clips, or even different settings of one clip. If both changed the same thing, the own version
//! stays and the conflict is reported. The result is always a valid project.

use crate::media::{Result, other};
use crate::model::*;
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap};

/// Lists whose entries have a name of their own, and the field with it.
const LISTS: &[(&str, &str)] = &[
    ("assets", "id"),
    ("hidden_areas", "id"),
    ("sequences", "id"),
    ("tracks", "id"),
    ("markers", "id"),
    ("skills", "name"),
];
const ORDER: &str = "order";
const ITEMS: &str = "items";
/// Which track a clip is on. Clips are compared across tracks, because they can be moved.
const TRACK: &str = "track";

pub struct Merged {
    pub project: Project,
    /// What a person should look at. Empty if everything fitted together.
    pub conflicts: Vec<String>,
}

/// `base` is the last version that both sides had.
pub fn merge(base: &Project, ours: &Project, theirs: &Project) -> Result<Merged> {
    if ours.id != theirs.id {
        return other("these are two different projects");
    }
    let theirs = with_same_assets(ours, theirs);
    let (base, mine, other_side) = (flat(base), flat(ours), flat(&theirs));
    let mut job = Job::default();
    let merged = job.merge(Some(&base), Some(&mine), Some(&other_side), &mut Vec::new());
    let merged = merged.expect("both sides have a project");
    job.describe(&[&merged, &mine, &other_side]);
    let project = job.build(merged, &mine, &other_side)?;
    Ok(Merged {
        project: project.checked()?,
        conflicts: job.messages,
    })
}

/// Both sides may have found the same new file. It got a different id on each, but is one file.
fn with_same_assets(ours: &Project, theirs: &Project) -> Project {
    let ids: HashMap<&str, &str> = theirs
        .assets
        .iter()
        .filter_map(|t| {
            let same = ours.assets.iter().find(|o| o.path == t.path)?;
            (same.id != t.id).then_some((t.id.as_str(), same.id.as_str()))
        })
        .collect();
    let rename = |id: &mut String| {
        if let Some(new) = ids.get(id.as_str()) {
            *id = new.to_string();
        }
    };
    let mut result = theirs.clone();
    for asset in &mut result.assets {
        rename(&mut asset.id);
    }
    for sequence in &mut result.sequences {
        if let Some(reel) = &mut sequence.reel {
            rename(&mut reel.source_asset_id);
        }
        for clip in sequence.tracks.iter_mut().flat_map(|t| &mut t.clips) {
            if let ClipContent::Media(media) = &mut clip.content {
                rename(&mut media.asset_id);
            }
            rename(&mut clip.effects.lut);
        }
    }
    result
}

/// The project with every list as a map from ids, and all clips of a sequence in one map.
fn flat(project: &Project) -> Value {
    fn keyed(value: &mut Value) {
        let Some(object) = value.as_object_mut() else {
            return;
        };
        if let Some(tracks) = object.get_mut("tracks").and_then(Value::as_array_mut) {
            let mut clips = Map::new();
            for track in tracks {
                let id = track["id"].clone();
                let own = track.as_object_mut().and_then(|t| t.remove("clips"));
                for mut clip in own.into_iter().flat_map(into_list) {
                    clip[TRACK] = id.clone();
                    clips.insert(text(&clip["id"]), clip);
                }
            }
            object.insert("clips".into(), Value::Object(clips));
        }
        for (name, key) in LISTS {
            let Some(list) = object.get_mut(*name).filter(|l| l.is_array()) else {
                continue;
            };
            let mut entries = into_list(list.take());
            entries.iter_mut().for_each(keyed);
            let order: Vec<Value> = entries.iter().map(|e| e[*key].clone()).collect();
            let items = entries.into_iter().map(|e| (text(&e[*key]), e));
            *list = json!({ORDER: order, ITEMS: items.collect::<Map<_, _>>()});
        }
    }
    let mut value = json!(project);
    // Not stored in the file, and different on every computer.
    for asset in value["assets"].as_array_mut().into_iter().flatten() {
        asset["missing"] = json!(false);
        if asset.get("hidden_areas").is_none() {
            asset["hidden_areas"] = json!([]);
        }
    }
    // A list that is empty may not be there at all, which must not look like a change.
    if value.get("skills").is_none() {
        value["skills"] = json!([]);
    }
    for sequence in value["sequences"].as_array_mut().into_iter().flatten() {
        if sequence.get("markers").is_none() {
            sequence["markers"] = json!([]);
        }
    }
    keyed(&mut value);
    value
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

fn into_list(value: Value) -> Vec<Value> {
    match value {
        Value::Array(list) => list,
        _ => Vec::new(),
    }
}

#[derive(Default)]
struct Job {
    /// Where both sides differ, and how.
    conflicts: Vec<(Vec<String>, &'static str)>,
    messages: Vec<String>,
    /// Where clips go if their track has no room for them.
    overflow: HashMap<String, String>,
}

impl Job {
    fn merge(
        &mut self,
        base: Option<&Value>,
        ours: Option<&Value>,
        theirs: Option<&Value>,
        path: &mut Vec<String>,
    ) -> Option<Value> {
        if let (Some(Value::Array(o)), Some(Value::Array(t))) = (ours, theirs)
            && path.last().is_some_and(|name| name == ORDER)
        {
            let base = base.and_then(Value::as_array);
            return Some(merge_order(base.map_or(&[], Vec::as_slice), o, t));
        }
        if ours == theirs || base == theirs {
            return ours.cloned();
        }
        if base == ours {
            return theirs.cloned();
        }
        let (Some(o), Some(t)) = (ours, theirs) else {
            // Nobody's work is thrown away.
            let what = "was deleted on one side and changed on the other";
            self.conflicts.push((path.clone(), what));
            return ours.or(theirs).cloned();
        };
        match (o.as_object(), t.as_object()) {
            // A text and a video have no settings in common, and the left edge of one facecam does not
            // fit to the width of another.
            (Some(a), Some(b))
                if a.get("type") == b.get("type")
                    && path.last().is_none_or(|name| name != "facecam") =>
            {
                let names: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
                let mut result = Map::new();
                for name in names {
                    let before = base.and_then(|v| v.get(name));
                    path.push(name.clone());
                    if let Some(v) = self.merge(before, a.get(name), b.get(name), path) {
                        result.insert(name.clone(), v);
                    }
                    path.pop();
                }
                Some(Value::Object(result))
            }
            _ => {
                self.conflicts
                    .push((path.clone(), "was changed on both sides"));
                Some(o.clone())
            }
        }
    }

    /// Says in the words of the editor where the conflicts are.
    fn describe(&mut self, versions: &[&Value]) {
        for (path, what) in &self.conflicts {
            let message = format!("{} {what}", place(path, versions));
            self.messages.push(message);
        }
    }

    /// Turns the maps into lists again and finds a place for every clip.
    fn build(&mut self, mut merged: Value, ours: &Value, theirs: &Value) -> Result<Project> {
        let sequences = merged["sequences"][ITEMS].as_object_mut();
        for (id, sequence) in sequences.into_iter().flatten() {
            self.overflow.clear();
            let side = |v: &Value| v["sequences"][ITEMS][id].clone();
            self.place_clips(sequence, &side(ours), &side(theirs));
        }
        let sequences = merged["sequences"][ITEMS].as_object_mut();
        for sequence in sequences.into_iter().flatten().map(|(_, s)| s) {
            for name in ["tracks", "markers"] {
                sequence[name] = listed(&sequence[name]);
            }
            if let Some(markers) = sequence["markers"].as_array_mut() {
                markers.sort_by_key(|m| m["at_ms"].as_i64());
            }
        }
        // A file that one side removed can be in a new clip of the other.
        let sequences = merged["sequences"][ITEMS].as_object().into_iter().flatten();
        let tracks = sequences.flat_map(|(_, s)| s["tracks"].as_array().into_iter().flatten());
        let clips = tracks.flat_map(|t| t["clips"].as_array().into_iter().flatten());
        let used: BTreeSet<String> = clips
            .flat_map(|c| [&c["content"]["asset_id"], &c["effects"]["lut"]].map(text))
            .collect();
        for id in used {
            let mut sides = [ours, theirs].into_iter();
            let asset = sides.find_map(|side| side["assets"][ITEMS].get(&id));
            if let Some(asset) = asset.cloned() {
                put_back(&mut merged["assets"], &id, asset, None);
            }
        }
        for name in ["assets", "sequences", "skills"] {
            merged[name] = listed(&merged[name]);
        }
        for asset in merged["assets"].as_array_mut().into_iter().flatten() {
            asset["hidden_areas"] = listed(&asset["hidden_areas"]);
        }
        if let Some(skills) = merged["skills"].as_array_mut() {
            skills.sort_by_key(|s| text(&s["name"]));
        }
        serde_json::from_value(merged)
            .or_else(|e| other(format!("the versions do not fit together: {e}")))
    }

    fn place_clips(&mut self, sequence: &mut Value, ours: &Value, theirs: &Value) {
        let clips = sequence
            .as_object_mut()
            .and_then(|s| s.remove("clips"))
            .unwrap_or_default();
        let Value::Object(clips) = clips else { return };
        let mut clips: Vec<Value> = clips.into_iter().map(|(_, c)| c).collect();
        // What is new from the other side has to give way, so it comes last.
        let moved = |c: &Value| {
            let own = &ours["clips"][text(&c["id"])];
            ["start_ms", "duration_ms", TRACK]
                .iter()
                .any(|f| own[*f] != c[*f])
        };
        clips.sort_by_key(|c| (moved(c), c["start_ms"].as_i64(), text(&c["id"])));
        for mut clip in clips {
            let track = clip
                .as_object_mut()
                .and_then(|c| c.remove(TRACK))
                .map(|t| text(&t))
                .unwrap_or_default();
            if sequence["tracks"][ITEMS].get(&track).is_none() {
                // The track was deleted, but somebody put something on it.
                let old = [ours, theirs]
                    .into_iter()
                    .find_map(|side| side["tracks"][ITEMS].get(&track));
                let Some(old) = old.cloned() else { continue };
                put_back(&mut sequence["tracks"], &track, old, None);
            }
            let mut target = track;
            while !has_room(&sequence["tracks"][ITEMS][&target], &clip) {
                target = self.next_track(sequence, &target);
            }
            let list = &mut sequence["tracks"][ITEMS][&target]["clips"];
            if list.is_null() {
                *list = json!([]);
            }
            if let Some(list) = list.as_array_mut() {
                list.push(clip);
                list.sort_by_key(|c| c["start_ms"].as_i64());
            }
        }
    }

    /// Both sides used the same place on a track, so there has to be another one for the rest.
    fn next_track(&mut self, sequence: &mut Value, track: &str) -> String {
        if let Some(next) = self.overflow.get(track) {
            return next.clone();
        }
        let tracks = &sequence["tracks"][ITEMS];
        let short: String = track.chars().take(50).collect();
        let id = (1..)
            .map(|n| format!("{short}_m{n}"))
            .find(|id| tracks.get(id).is_none())
            .expect("some id is free");
        let old_name = text(&tracks[track]["name"]);
        let name = format!("{} (merged)", old_name.trim_end_matches(" (merged)"));
        let new = json!({"id": id, "name": name, "kind": tracks[track]["kind"]});
        self.messages.push(format!(
            "{}: both sides used the same place on \"{old_name}\", so some clips are on the new track \"{name}\"",
            text(&sequence["name"])
        ));
        put_back(&mut sequence["tracks"], &id, new, Some(track));
        self.overflow.insert(track.into(), id.clone());
        id
    }
}

/// For example `Main, "Hello" at 2.0 s, transform scale`.
fn place(path: &[String], versions: &[&Value]) -> String {
    let find = |steps: &[&str]| -> Value {
        let look = |v: &&Value| steps.iter().try_fold(*v, |at, s| at.get(*s)).cloned();
        versions.iter().find_map(look).unwrap_or_default()
    };
    let steps = path.iter().map(String::as_str);
    let steps: Vec<&str> = steps.filter(|s| *s != ITEMS && *s != "content").collect();
    let mut rest = &steps[..];
    let mut names = Vec::new();
    if let [list, id, more @ ..] = rest {
        let top = find(&[list, ITEMS, id]);
        names.push(text(&top["name"]));
        rest = more;
        if let [
            part @ ("clips" | "tracks" | "markers" | "hidden_areas"),
            id,
            more @ ..,
        ] = rest
        {
            let part: &[&str] = if *part == "clips" {
                &[part]
            } else {
                &[part, ITEMS]
            };
            let entry = find(&[&[*list, ITEMS, steps[1]], part, &[*id]].concat());
            let asset = find(&["assets", ITEMS, &text(&entry["content"]["asset_id"])]);
            names.push(label(&entry, &asset));
            rest = more;
        }
    }
    if !rest.is_empty() {
        let setting = rest.join(" ").replace('_', " ");
        names.push(setting.trim_end_matches(" ms").to_string());
    }
    names.join(", ")
}

/// What somebody would call a clip, a track or a marker.
fn label(entry: &Value, asset: &Value) -> String {
    let content = &entry["content"];
    let names = [
        &asset["name"],
        &content["text"],
        &content["type"],
        &entry["name"],
        &entry["label"],
    ];
    let name = names.iter().find_map(|n| n.as_str()).unwrap_or_default();
    let name: String = name.chars().take(40).collect();
    match entry["start_ms"].as_i64().or(entry["at_ms"].as_i64()) {
        Some(at) => format!("\"{name}\" at {:.1} s", at as f64 / 1000.0),
        None => format!("\"{name}\""),
    }
}

/// The own order, with the other entries after the one they followed on the other side. It also
/// has what one side deleted, because that can come back if the other side needs it.
fn merge_order(base: &[Value], ours: &[Value], theirs: &[Value]) -> Value {
    fn common(a: &[Value], b: &[Value]) -> Vec<Value> {
        a.iter().filter(|v| b.contains(v)).cloned().collect()
    }
    // If only the other side moved something, its order is used.
    let (first, second) = match common(ours, base) == common(base, ours) {
        true => (theirs, ours),
        false => (ours, theirs),
    };
    let mut result = first.to_vec();
    for (i, entry) in second.iter().enumerate() {
        if !result.contains(entry) {
            let mut previous = second[..i].iter().rev();
            let after = previous.find_map(|p| result.iter().position(|r| r == p));
            result.insert(after.map_or(0, |i| i + 1), entry.clone());
        }
    }
    Value::Array(result)
}

/// The entries in their order, without those that were deleted.
fn listed(list: &Value) -> Value {
    let order = list[ORDER].as_array().into_iter().flatten();
    let entries = order.filter_map(|id| list[ITEMS].get(text(id)).cloned());
    entries.collect()
}

/// Puts an entry into a list, unless it is there, after another one or at the end.
fn put_back(list: &mut Value, id: &str, entry: Value, after: Option<&str>) {
    if list[ITEMS].get(id).is_none() {
        list[ITEMS][id] = entry;
    }
    if let Some(order) = list[ORDER].as_array_mut()
        && !order.iter().any(|o| o == id)
    {
        let at = after.and_then(|a| order.iter().position(|o| o == a));
        order.insert(at.map_or(order.len(), |i| i + 1), json!(id));
    }
}

fn has_room(track: &Value, clip: &Value) -> bool {
    let span = |c: &Value| {
        let start = c["start_ms"].as_i64().unwrap_or_default();
        (start, start + c["duration_ms"].as_i64().unwrap_or_default())
    };
    let (start, end) = span(clip);
    let clips = track["clips"].as_array().into_iter().flatten();
    clips.map(span).all(|(s, e)| end <= s || e <= start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(id: &str, start: Ms, words: &str) -> Clip {
        let text = TextProps {
            text: words.into(),
            ..Default::default()
        };
        let mut clip = Clip::new(start, 1000, ClipContent::Text(text));
        clip.id = id.into();
        clip
    }

    fn base() -> Project {
        let mut project = Project::new("Trip", ProjectKind::Vertical);
        let sequence = &mut project.sequences[0];
        for (track, id) in sequence.tracks.iter_mut().zip(["video", "over", "sound"]) {
            track.id = id.into();
        }
        sequence.tracks[0].clips = vec![clip("a", 0, "One"), clip("b", 1000, "Two")];
        project
    }

    fn change(project: &Project, edit: impl FnOnce(&mut Project)) -> Project {
        let mut changed = project.clone();
        edit(&mut changed);
        changed
    }

    fn clips(project: &Project, track: usize) -> Vec<(&str, Ms)> {
        let clips = project.sequences[0].tracks[track].clips.iter();
        clips.map(|c| (c.id.as_str(), c.start_ms)).collect()
    }

    #[test]
    fn different_changes_fit_together() {
        let base = base();
        let ours = change(&base, |p| {
            let track = &mut p.sequences[0].tracks[0];
            track.clips[0].transform.scale = 2.0;
            track.clips.push(clip("mine", 2000, "Mine"));
        });
        let theirs = change(&base, |p| {
            p.name = "Holiday".into();
            let tracks = &mut p.sequences[0].tracks;
            tracks[0].clips[0].transform.y = 0.3;
            let moved = tracks[0].clips.remove(1);
            tracks[1].clips = vec![moved, clip("yours", 5000, "Yours")];
        });
        for (a, b) in [(&ours, &theirs), (&theirs, &ours)] {
            let merged = merge(&base, a, b).unwrap();
            assert_eq!(merged.conflicts, [""; 0]);
            let p = merged.project;
            assert_eq!(p.name, "Holiday");
            assert_eq!(clips(&p, 0), [("a", 0), ("mine", 2000)]);
            assert_eq!(clips(&p, 1), [("b", 1000), ("yours", 5000)]);
            let transform = &p.sequences[0].tracks[0].clips[0].transform;
            assert_eq!((transform.scale, transform.y), (2.0, 0.3));
        }
    }

    #[test]
    fn the_same_setting_changed_twice_is_reported_and_ours_stays() {
        let base = base();
        let words = |words: &str| {
            change(&base, |p| {
                p.sequences[0].tracks[0].clips[0] = clip("a", 0, words);
            })
        };
        let merged = merge(&base, &words("Mine"), &words("Yours")).unwrap();
        assert_eq!(
            merged.conflicts,
            ["Main, \"Mine\" at 0.0 s, text was changed on both sides"]
        );
        assert_eq!(merged.project, words("Mine"));
        // Deleting something is a change as well, and then the work of the other side stays.
        let without = change(&base, |p| {
            p.sequences[0].tracks[0].clips.remove(0);
        });
        let merged = merge(&base, &without, &words("Yours")).unwrap();
        assert!(merged.conflicts[0].contains("deleted on one side"));
        assert_eq!(clips(&merged.project, 0), [("a", 0), ("b", 1000)]);
        let merged = merge(&base, &without, &base).unwrap();
        assert_eq!(clips(&merged.project, 0), [("b", 1000)]);
    }

    #[test]
    fn clips_at_the_same_place_are_both_kept() {
        let base = base();
        let add = |id: &str, start: Ms| {
            change(&base, |p| {
                p.sequences[0].tracks[0].clips.push(clip(id, start, id));
            })
        };
        let merged = merge(&base, &add("mine", 2000), &add("yours", 2500)).unwrap();
        let sequence = &merged.project.sequences[0];
        assert_eq!(clips(&merged.project, 0).last(), Some(&("mine", 2000)));
        assert_eq!(clips(&merged.project, 1), [("yours", 2500)]);
        assert_eq!(sequence.tracks[1].name, "Video (merged)");
        assert_eq!(sequence.tracks.len(), 4);
        assert!(merged.conflicts[0].contains("same place"));
        // Three of them need two more tracks, and every id stays short enough.
        let long = "t".repeat(64);
        let base = change(&base, |p| p.sequences[0].tracks[0].id = long.clone());
        let add = |id: &str| {
            change(&base, |p| {
                p.sequences[0].tracks[0].clips.push(clip(id, 2000, ""));
            })
        };
        let once = merge(&base, &add("x"), &add("y")).unwrap().project;
        let twice = merge(&base, &once, &add("z")).unwrap().project;
        let places = (0..3).map(|track| clips(&twice, track).last().copied());
        assert_eq!(
            places.collect::<Vec<_>>(),
            [Some(("x", 2000)), Some(("z", 2000)), Some(("y", 2000))]
        );
    }

    #[test]
    fn tracks_and_sequences_are_kept_while_they_are_used() {
        let base = base();
        let ours = change(&base, |p| {
            p.sequences[0].tracks.remove(1);
        });
        let theirs = change(&base, |p| {
            p.sequences[0].tracks[1]
                .clips
                .push(clip("yours", 0, "Yours"));
            let mut second = Sequence::new("Second", ProjectKind::Vertical);
            second.id = "second".into();
            p.sequences.insert(0, second);
        });
        let merged = merge(&base, &ours, &theirs).unwrap().project;
        let names = merged.sequences.iter().map(|s| s.name.as_str());
        assert_eq!(names.collect::<Vec<_>>(), ["Second", "Main"]);
        let tracks = &merged.sequences[1].tracks;
        let over = tracks.iter().find(|t| t.id == "over").unwrap();
        assert_eq!(over.clips[0].id, "yours");
    }

    #[test]
    fn what_one_side_deleted_stays_if_the_other_needs_it() {
        let base = change(&base(), |p| {
            let file = json!({"id": "file", "path": "a.mp4", "name": "a.mp4", "kind": "video", "duration_ms": 5000});
            p.assets.push(serde_json::from_value(file).unwrap());
            for id in ["second", "third"] {
                let mut sequence = Sequence::new(id, ProjectKind::Vertical);
                sequence.id = id.into();
                sequence.tracks = vec![Track::new(id, TrackKind::Visual)];
                sequence.tracks[0].id = format!("{id}_track");
                p.sequences.push(sequence);
            }
        });
        let deleted = change(&base, |p| {
            p.assets.clear();
            p.sequences.remove(1);
            p.sequences[0].tracks.remove(1);
        });
        let used = change(&base, |p| {
            p.sequences[0].tracks[1].name = "Titles".into();
            let mut clip = clip("yours", 0, "");
            clip.content = ClipContent::Media(MediaProps {
                asset_id: "file".into(),
                ..Default::default()
            });
            p.sequences[1].tracks[0].clips.push(clip);
        });
        for (ours, theirs) in [(&deleted, &used), (&used, &deleted)] {
            let merged = merge(&base, ours, theirs).unwrap();
            assert_eq!(merged.conflicts.len(), 2, "{:?}", merged.conflicts);
            let p = merged.project;
            assert_eq!(p.assets, base.assets);
            let names = p.sequences.iter().map(|s| s.name.as_str());
            assert_eq!(names.collect::<Vec<_>>(), ["Main", "second", "third"]);
            let tracks = p.sequences[0].tracks.iter().map(|t| t.name.as_str());
            assert_eq!(tracks.collect::<Vec<_>>(), ["Video", "Titles", "Audio"]);
        }
    }

    #[test]
    fn whatever_one_side_hid_stays_hidden() {
        let base = change(&base(), |p| {
            let file = json!({"id": "file", "path": "a.mp4", "name": "a.mp4", "kind": "video", "duration_ms": 5000});
            p.assets.push(serde_json::from_value(file).unwrap());
        });
        let hide = |on: &Project, id: &str, x: Ms| {
            change(on, |p| {
                let hidden = &mut p.assets[0].hidden_areas;
                hidden.retain(|a| a.id != id);
                hidden.push(HiddenArea {
                    id: id.into(),
                    name: "Face".into(),
                    path: vec![[0, x, 5000, 1000, 1000]],
                });
            })
        };
        let (ours, theirs) = (hide(&base, "mine", 1000), hide(&base, "yours", 2000));
        let merged = merge(&base, &ours, &theirs).unwrap();
        assert_eq!(merged.conflicts, [""; 0]);
        let hidden = &merged.project.assets[0].hidden_areas;
        assert_eq!(
            hidden.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            ["mine", "yours"]
        );
        let merged = merge(&ours, &ours, &base).unwrap().project;
        assert!(merged.assets[0].hidden_areas.is_empty());
        let moved = merge(
            &ours,
            &hide(&ours, "mine", 3000),
            &hide(&ours, "mine", 4000),
        )
        .unwrap();
        assert_eq!(
            moved.conflicts,
            ["a.mp4, \"Face\", path was changed on both sides"]
        );

        let cam = |on: &Project, edges| {
            change(on, |p| {
                p.assets[0].facecam = Some(Facecam::new(edges, FoundBy::Hand));
            })
        };
        let base = cam(&base, [0.0, 0.0, 0.5, 0.5]);
        let (ours, theirs) = (
            cam(&base, [0.4, 0.0, 0.9, 0.5]),
            cam(&base, [0.0, 0.0, 0.8, 0.5]),
        );
        let merged = merge(&base, &ours, &theirs).unwrap();
        assert_eq!(merged.project.assets, ours.assets);
        assert_eq!(
            merged.conflicts,
            ["a.mp4, facecam was changed on both sides"]
        );
    }

    #[test]
    fn a_file_that_both_sides_found_is_one_file() {
        let base = base();
        let with_file = |id: &str| {
            change(&base, |p| {
                let file = json!({"id": id, "path": "new.mp4", "name": "new.mp4", "kind": "video", "duration_ms": 5000});
                p.assets.push(serde_json::from_value(file).unwrap());
                let mut clip = clip(&format!("clip_{id}"), 3000, "");
                clip.content = ClipContent::Media(MediaProps {
                    asset_id: id.into(),
                    ..Default::default()
                });
                let track = if id == "mine" { 0 } else { 1 };
                p.sequences[0].tracks[track].clips.push(clip);
            })
        };
        let merged = merge(&base, &with_file("mine"), &with_file("yours")).unwrap();
        assert_eq!(merged.conflicts, [""; 0]);
        assert_eq!(merged.project.assets.len(), 1);
        let theirs = &merged.project.sequences[0].tracks[1].clips[0];
        assert_eq!(theirs.media().unwrap().asset_id, "mine");
    }
}
