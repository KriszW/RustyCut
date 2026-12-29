//! How a project is written into its file. The file is meant to be kept in Git: the same project
//! always gives the same text, a small edit changes few lines, and nothing in it depends on the
//! computer.

use crate::model::*;
use serde_json::{Map, Value, json};
use std::fmt::Write;
use std::sync::LazyLock;

/// Longer groups of settings get one line for each of them.
const LINE: usize = 160;

/// These come first, so that it is clear what something is. The rest follows by name.
const FIRST: &[&str] = &[
    "schema_version",
    "id",
    "type",
    "name",
    "kind",
    "path",
    "property",
    "at_ms",
    "start_ms",
    "duration_ms",
    "width",
    "height",
    "fps",
    "value",
    "text",
    "content",
    "x",
    "y",
    "scale",
];
/// And these are long, so they come last.
const LAST: &[&str] = &[
    "reel",
    "facecam",
    "hidden_areas",
    "keyframes",
    "markers",
    "tracks",
    "clips",
    "assets",
    "sequences",
    "skills",
];

/// The text of the project file.
pub fn write(project: &Project) -> String {
    let mut document = json!(project);
    for asset in list(&mut document, "assets") {
        // Whether the file is there is different on every computer.
        remove(asset, "missing");
        drop_usual(asset, &ASSET);
    }
    let sequences = list(&mut document, "sequences").iter_mut();
    for (sequence, value) in project.sequences.iter().zip(sequences) {
        drop_usual(value, &SEQUENCE);
        for marker in list(value, "markers") {
            drop_usual(marker, &MARKER);
        }
        for (track, value) in sequence.tracks.iter().zip(list(value, "tracks")) {
            value["clips"] = track.clips.iter().map(short_clip).collect();
            drop_usual(value, &TRACK);
        }
    }
    let mut text = String::new();
    print(&document, 0, &mut text);
    text.push('\n');
    text
}

/// A clip without the settings that have their usual value. Reading it gives the same clip again.
pub(crate) fn short_clip(clip: &Clip) -> Value {
    let mut value = json!(clip);
    drop_usual(
        &mut value,
        match &clip.content {
            ClipContent::Text(_) => &TEXT_CLIP,
            ClipContent::Shape(_) => &SHAPE_CLIP,
            ClipContent::Media(_) => &MEDIA_CLIP,
            ClipContent::Adjustment => &ADJUSTMENT_CLIP,
        },
    );
    for keyframe in list(&mut value, "keyframes") {
        drop_usual(keyframe, &KEYFRAME);
    }
    value
}

// What is left out of the file. All of it has to be what the model uses if it is not there.
static ASSET: LazyLock<Value> = LazyLock::new(|| {
    json!({
        "duration_ms": 0, "width": 0, "height": 0, "has_audio": false, "size_bytes": 0,
        "color_space": "",
    })
});
static SEQUENCE: LazyLock<Value> = LazyLock::new(|| json!({"background": "#000000"}));
static MARKER: LazyLock<Value> = LazyLock::new(|| {
    let mut usual = json!(Marker::new(0, ""));
    remove(&mut usual, "id");
    remove(&mut usual, "at_ms");
    usual
});
static TRACK: LazyLock<Value> =
    LazyLock::new(|| json!({"muted": false, "hidden": false, "locked": false, "clips": []}));
static KEYFRAME: LazyLock<Value> = LazyLock::new(|| json!({"easing": Easing::default()}));
static MEDIA_CLIP: LazyLock<Value> =
    LazyLock::new(|| usual_clip(ClipContent::Media(MediaProps::default())));
static SHAPE_CLIP: LazyLock<Value> =
    LazyLock::new(|| usual_clip(ClipContent::Shape(ShapeProps::default())));
static ADJUSTMENT_CLIP: LazyLock<Value> = LazyLock::new(|| usual_clip(ClipContent::Adjustment));
static TEXT_CLIP: LazyLock<Value> =
    LazyLock::new(|| usual_clip(ClipContent::Text(TextProps::default())));

fn usual_clip(content: ClipContent) -> Value {
    let mut usual = json!(Clip::new(0, 0, content));
    for name in ["id", "start_ms", "duration_ms"] {
        remove(&mut usual, name);
    }
    // These say what a clip is, so they are always there.
    for name in ["type", "text", "shape", "asset_id"] {
        remove(&mut usual["content"], name);
    }
    usual
}

fn remove(object: &mut Value, name: &str) {
    if let Some(o) = object.as_object_mut() {
        o.remove(name);
    }
}

fn list<'a>(object: &'a mut Value, name: &str) -> &'a mut [Value] {
    let list = object.get_mut(name).and_then(Value::as_array_mut);
    list.map_or(&mut [], Vec::as_mut_slice)
}

fn drop_usual(value: &mut Value, usual: &Value) {
    let (Some(o), Some(usual)) = (value.as_object_mut(), usual.as_object()) else {
        return;
    };
    o.retain(|name, v| {
        let Some(usual) = usual.get(name) else {
            return true;
        };
        drop_usual(v, usual);
        v != usual && v.as_object().is_none_or(|o| !o.is_empty())
    });
}

/// The order must not depend on how the map stores its entries, which other libraries can change.
fn in_order(object: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let rank = |name: &str| match FIRST.iter().position(|f| *f == name) {
        Some(i) => i,
        None => match LAST.iter().position(|l| *l == name) {
            Some(i) => FIRST.len() + 1 + i,
            None => FIRST.len(),
        },
    };
    let mut entries: Vec<_> = object.iter().collect();
    entries.sort_by_key(|(name, _)| (rank(name), *name));
    entries
}

fn is_simple(value: &Value) -> bool {
    match value {
        Value::Object(o) => o.is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => true,
    }
}

/// Everything in one line, if there is nothing nested in it and it is short enough.
fn one_line(value: &Value) -> Option<String> {
    let line = match value {
        Value::Object(o) if !o.is_empty() => {
            if !o.values().all(is_simple) {
                return None;
            }
            let entries = in_order(o).into_iter();
            let entries: Vec<_> = entries.map(|(k, v)| format!("{}: {v}", json!(k))).collect();
            format!("{{ {} }}", entries.join(", "))
        }
        Value::Array(a) if !a.is_empty() => {
            if !a.iter().all(is_simple) {
                return None;
            }
            let entries: Vec<_> = a.iter().map(Value::to_string).collect();
            format!("[{}]", entries.join(", "))
        }
        _ => return Some(value.to_string()),
    };
    (line.chars().count() <= LINE).then_some(line)
}

fn print(value: &Value, depth: usize, out: &mut String) {
    if let Some(line) = one_line(value) {
        out.push_str(&line);
        return;
    }
    let new_line = |out: &mut String, depth: usize| {
        let _ = write!(out, "\n{:width$}", "", width = depth * 2);
    };
    match value {
        Value::Object(o) => {
            out.push('{');
            for (i, (name, v)) in in_order(o).into_iter().enumerate() {
                out.push_str(if i > 0 { "," } else { "" });
                new_line(out, depth + 1);
                let _ = write!(out, "{}: ", json!(name));
                print(v, depth + 1, out);
            }
            new_line(out, depth);
            out.push('}');
        }
        Value::Array(a) => {
            out.push('[');
            for (i, v) in a.iter().enumerate() {
                out.push_str(if i > 0 { "," } else { "" });
                new_line(out, depth + 1);
                print(v, depth + 1, out);
            }
            new_line(out, depth);
            out.push(']');
        }
        _ => unreachable!("everything else fits on one line"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Project {
        let mut project = Project::new("Trip", ProjectKind::Vertical);
        project.id = "prj".into();
        let file = json!({
            "id": "beach", "path": "beach.mp4", "name": "beach.mp4", "kind": "video",
            "duration_ms": 9000, "width": 1920, "height": 1080, "has_audio": true, "missing": true,
        });
        project.assets = vec![serde_json::from_value(file).unwrap()];
        let sequence = &mut project.sequences[0];
        sequence.id = "main".into();
        for (track, id) in sequence.tracks.iter_mut().zip(["video", "over", "sound"]) {
            track.id = id.into();
        }
        let mut clip = Clip::new(
            0,
            4000,
            ClipContent::Media(MediaProps {
                asset_id: "beach".into(),
                ..Default::default()
            }),
        );
        clip.id = "a".into();
        clip.transform.scale = 1.5;
        clip.mask = Some(Mask::default());
        clip.keyframes = vec![Keyframe {
            property: KeyframeProperty::X,
            at_ms: 0,
            value: 0.25,
            easing: Easing::default(),
        }];
        sequence.tracks[0].clips.push(clip);
        // The usual text is "Text", so an empty one has to be written down.
        let empty = TextProps {
            text: String::new(),
            ..Default::default()
        };
        for (id, text) in [("b", empty), ("c", TextProps::default())] {
            let start = sequence.tracks[1].end_ms();
            let mut clip = Clip::new(start, 1000, ClipContent::Text(text));
            clip.id = id.into();
            sequence.tracks[1].clips.push(clip);
        }
        project
    }

    #[test]
    fn the_file_only_contains_what_is_special_in_a_fixed_order() {
        let text = write(&sample());
        let expected = r#"{
  "schema_version": 1,
  "id": "prj",
  "name": "Trip",
  "kind": "vertical",
  "assets": [
    { "id": "beach", "name": "beach.mp4", "kind": "video", "path": "beach.mp4", "duration_ms": 9000, "width": 1920, "height": 1080, "has_audio": true }
  ],
  "sequences": [
    {
      "id": "main",
      "name": "Main",
      "width": 1080,
      "height": 1920,
      "fps": 30,
      "tracks": [
        {
          "id": "video",
          "name": "Video",
          "kind": "visual",
          "clips": [
            {
              "id": "a",
              "start_ms": 0,
              "duration_ms": 4000,
              "content": { "type": "media", "asset_id": "beach" },
              "mask": { "width": 1.0, "height": 1.0, "x": 0.0, "y": 0.0, "corner_radius": 0.0, "feather": 0.0, "invert": false, "rotation": 0.0, "shape": "rectangle" },
              "transform": { "scale": 1.5 },
              "keyframes": [
                { "property": "x", "at_ms": 0, "value": 0.25 }
              ]
            }
          ]
        },
        {
          "id": "over",
          "name": "Overlay",
          "kind": "visual",
          "clips": [
            {
              "id": "b",
              "start_ms": 0,
              "duration_ms": 1000,
              "content": { "type": "text", "text": "" }
            },
            {
              "id": "c",
              "start_ms": 1000,
              "duration_ms": 1000,
              "content": { "type": "text", "text": "Text" }
            }
          ]
        },
        { "id": "sound", "name": "Audio", "kind": "audio" }
      ]
    }
  ]
}
"#;
        assert_eq!(text, expected);
    }

    #[test]
    fn reading_the_file_gives_the_same_project() {
        for template in &crate::templates::TEMPLATES {
            let project = template.project("Template");
            let again: Project = serde_json::from_str(&write(&project)).unwrap();
            assert_eq!(again, project, "{}", template.id);
        }
        let mut project = sample();
        let again: Project = serde_json::from_str(&write(&project)).unwrap();
        project.assets[0].missing = false;
        assert_eq!(again, project);
    }

    /// Settings with these values are not in the files. Whoever changes one of them changes every
    /// project that was saved before, so the old value has to be written into those first.
    #[test]
    fn what_is_left_out_never_changes() {
        let usual = json!([
            *ASSET,
            *SEQUENCE,
            *MARKER,
            *TRACK,
            *KEYFRAME,
            *MEDIA_CLIP,
            *SHAPE_CLIP,
            *TEXT_CLIP,
            *ADJUSTMENT_CLIP
        ]);
        let mut text = String::new();
        print(&usual, 0, &mut text);
        assert_eq!(text, include_str!("document-defaults.json").trim_end());
    }
}
