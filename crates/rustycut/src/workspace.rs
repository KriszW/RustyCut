//! An open project plus the tools that AI agents and the assistant can use on it.
//!
//! Editing tools are generated from [`Command`], so a new command is available to agents
//! without extra work.

use crate::analysis::{Segment, ends_sentence};
use crate::arrange::{Motion, Part, Ramp, cut_out, set_motion, set_ramp};
use crate::cameras::{self, Cut};
use crate::changes::time;
use crate::clip_tools::{self, ClipTool};
use crate::command::Command;
use crate::document;
use crate::facecam::{self, FacecamPlace};
use crate::facecam_sync::in_step;
use crate::folder::{Folder, PROJECT_FILE, parse_project};
use crate::llm::LlmConfig;
use crate::media::{Error, Result, io_err, other};
use crate::model::*;
use crate::render::{self, ExportOptions};
use crate::skills::{self, Skill};
use crate::smart::{self, ReelOptions, SmartEditOptions};
use crate::svg;
use schemars::{JsonSchema, generate::SchemaSettings};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;

#[derive(Clone)]
pub struct Workspace {
    pub folder: Folder,
    /// The language model for tools that use one. Read from the environment at first.
    pub llm: LlmConfig,
    project: Project,
    /// Whether edits are written to the project file. Off for projects stored elsewhere.
    persistent: bool,
    /// Content of the project file when it was last read or written.
    on_disk: String,
    changed_outside: bool,
    undo: Vec<Command>,
    redo: Vec<Command>,
    log: Vec<Command>,
}

impl Workspace {
    pub fn create(root: &Path, name: &str, kind: ProjectKind) -> Result<Workspace> {
        let (folder, _) = Folder::create(root, name, kind)?;
        Self::open(folder.root())
    }

    pub fn open(root: &Path) -> Result<Workspace> {
        let (folder, project) = Folder::open(root)?;
        let mut ws = Workspace {
            on_disk: read_file(&folder)?,
            folder,
            llm: LlmConfig::from_env(),
            project,
            persistent: true,
            changed_outside: false,
            undo: Vec::new(),
            redo: Vec::new(),
            log: Vec::new(),
        };
        ws.folder.clean_up();
        ws.rescan()?;
        Ok(ws)
    }

    /// Works on a project whose document is stored elsewhere. Nothing is written to the file.
    pub fn detached(folder: Folder, project: Project) -> Workspace {
        Workspace {
            folder,
            llm: LlmConfig::from_env(),
            project,
            persistent: false,
            changed_outside: false,
            on_disk: String::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            log: Vec::new(),
        }
    }

    /// Keeps what is about to be replaced as a version, unless there is a recent one.
    fn keep_previous(&self) -> Result<()> {
        let file = self.folder.root().join(PROJECT_FILE);
        let saved = std::fs::metadata(&file).and_then(|m| m.modified());
        let saved = saved.map_err(io_err(file.display()))?;
        self.folder.keep_version_sometimes(&self.on_disk, saved)
    }

    /// Keeps the project as it is now as a version.
    pub fn keep_version(&mut self, name: Option<&str>) -> Result<()> {
        self.reload_if_changed()?;
        self.folder
            .keep_version(&self.on_disk, std::time::SystemTime::now(), name)
    }

    /// A copy for trying out edits. Collect them with [`Workspace::take_log`].
    pub fn scratch(&self) -> Workspace {
        Workspace {
            llm: self.llm.clone(),
            ..Workspace::detached(self.folder.clone(), self.project.clone())
        }
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    /// The edits that were made since the log was taken.
    pub fn log(&self) -> &[Command] {
        &self.log
    }

    pub fn take_log(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.log)
    }

    /// Loads edits made by another program, such as an agent working on the same folder.
    pub fn reload_if_changed(&mut self) -> Result<bool> {
        if !self.persistent {
            return Ok(false);
        }
        let text = read_file(&self.folder)?;
        if text == self.on_disk {
            return Ok(false);
        }
        let mut project = parse_project(&text)?;
        for asset in &mut project.assets {
            // This is not in the file. The next scan finds out whether it is still true.
            asset.missing = self.project.asset(&asset.id).is_some_and(|a| a.missing);
        }
        self.on_disk = text;
        if project == self.project {
            return Ok(false);
        }
        self.project = project;
        self.changed_outside = true;
        // Old undo steps may not fit the new content.
        self.undo.clear();
        self.redo.clear();
        Ok(true)
    }

    /// Whether the project changed since the last call in another way than through edits made here:
    /// by another program, or because files were added to the folder.
    pub fn take_changed_outside(&mut self) -> bool {
        std::mem::take(&mut self.changed_outside)
    }

    /// Writes the file only if something in it is different.
    fn save(&mut self, keep_previous: bool) -> Result<()> {
        if !self.persistent {
            return Ok(());
        }
        let text = document::write(&self.project);
        if text != self.on_disk {
            if keep_previous {
                // Without the history, editing still has to work.
                let _ = self.keep_previous();
            }
            self.folder.write(&text)?;
            self.on_disk = text;
        }
        Ok(())
    }

    /// Changes the latest version of the project and saves it, without letting anybody in between.
    fn update<T>(&mut self, change: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let _lock = self.persistent.then(|| self.folder.lock()).transpose()?;
        self.reload_if_changed()?;
        let (project, edits) = (self.project.clone(), self.log.len());
        let was_empty = project.sequences.iter().all(|s| s.duration_ms() == 0);
        let result = change(self).and_then(|result| self.save(!was_empty).map(|()| result));
        if result.is_err() {
            // Otherwise an edit that was reported as failed would be saved with the next one.
            self.project = project;
            self.log.truncate(edits);
        }
        result
    }

    fn run(&mut self, mut command: Command) -> Result<(Command, Command)> {
        command.assign_ids();
        self.run_on(|_| command)
    }

    fn run_on(&mut self, edit: impl FnOnce(&Project) -> Command) -> Result<(Command, Command)> {
        self.update(|ws| {
            let command = edit(&ws.project);
            let inverse = ws.project.apply(&command)?;
            ws.log.push(command.clone());
            Ok((command, inverse))
        })
    }

    /// Applies an edit and returns it with all ids filled in.
    pub fn apply(&mut self, mut command: Command) -> Result<Command> {
        command.assign_ids();
        let (command, inverse) = self.run_on(|project| in_step(project, command))?;
        self.undo.push(inverse);
        self.redo.clear();
        Ok(command)
    }

    /// How many edits can be undone.
    pub(crate) fn undo_steps(&self) -> usize {
        self.undo.len()
    }

    pub fn undo(&mut self) -> Result<bool> {
        self.reload_if_changed()?;
        let Some(command) = self.undo.pop() else {
            return Ok(false);
        };
        let (_, inverse) = self.run(command)?;
        self.redo.push(inverse);
        Ok(true)
    }

    pub fn redo(&mut self) -> Result<bool> {
        self.reload_if_changed()?;
        let Some(command) = self.redo.pop() else {
            return Ok(false);
        };
        let (_, inverse) = self.run(command)?;
        self.undo.push(inverse);
        Ok(true)
    }

    pub fn rescan(&mut self) -> Result<Vec<Command>> {
        self.reload_if_changed()?;
        // Reading new files can take a while, so the project is not locked during that.
        let found = self.folder.rescan(&mut self.project.clone())?;
        if found.is_empty() {
            return Ok(found);
        }
        self.update(|ws| {
            // Another program may have found the same files in the meantime.
            let added = found.into_iter().filter(|c| ws.project.apply(c).is_ok());
            let changes: Vec<Command> = added.collect();
            ws.changed_outside |= !changes.is_empty();
            ws.log.extend(changes.iter().cloned());
            Ok(changes)
        })
    }

    /// Skills that can be used in this project.
    pub fn skills(&self) -> Vec<Skill> {
        skills::available(&self.project, &skills::installed())
    }

    /// The requested sequence, or the main one for an empty id.
    pub fn sequence(&self, id: &str) -> Result<&Sequence> {
        if id.is_empty() {
            return Ok(&self.project.sequences[0]);
        }
        self.project
            .sequence(id)
            .ok_or_else(|| Error::Other(format!("sequence not found: {id}")))
    }

    pub fn smart_edit(&mut self, options: &SmartEditOptions) -> Result<Command> {
        let sequence = smart::smart_edit(&self.folder, &self.project, options)?;
        self.apply(Command::AddSequence {
            sequence,
            index: None,
        })
    }

    /// Runs a tool on a clip. The returned edit still has to be applied. New files are part of the
    /// project already.
    pub fn clip_tool(&mut self, tool: &ClipTool) -> Result<(Vec<Asset>, Command)> {
        let job = &self.folder.job;
        let report = |p| job.progress(p);
        let outcome = clip_tools::run(&self.folder, &self.project, tool, &job.cancel, report)?;
        let assets: Vec<Asset> = outcome.asset.into_iter().collect();
        self.add_assets(&assets)?;
        Ok((assets, outcome.command))
    }

    /// Makes files part of the project unless they are already. This is not an undoable step, just
    /// like finding a new file in the folder.
    pub fn add_assets(&mut self, assets: &[Asset]) -> Result<()> {
        if assets.is_empty() {
            return Ok(());
        }
        self.update(|ws| {
            for asset in assets {
                if ws.project.asset(&asset.id).is_some() {
                    continue;
                }
                let command = Command::AddAsset {
                    asset: asset.clone(),
                };
                ws.project.apply(&command)?;
                ws.log.push(command);
                ws.changed_outside = true;
            }
            Ok(())
        })
    }

    pub fn reels(&mut self, options: &ReelOptions) -> Result<Command> {
        let commands = smart::reels(&self.folder, &self.project, options, &self.llm)?;
        self.apply(Command::batch("Create reels", commands))
    }
}

fn read_file(folder: &Folder) -> Result<String> {
    let path = folder.root().join(PROJECT_FILE);
    std::fs::read_to_string(&path).map_err(io_err(path.display()))
}

#[derive(Clone, Debug)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

pub enum ToolOutput {
    Json(Value),
    Png(Vec<u8>),
}

/// Commands that only make sense for the app itself.
const INTERNAL: &[&str] = &[
    "batch",
    "add_asset",
    "update_asset",
    "remove_asset",
    "set_hidden",
    "set_facecam",
    "join_clip",
];

#[derive(Deserialize, JsonSchema)]
#[serde(default)]
#[derive(Default)]
struct SequenceArgs {
    /// Empty for the main sequence.
    sequence_id: String,
    /// Only clips after this time. Useful for long videos.
    from_ms: Option<Ms>,
    /// Only clips before this time.
    to_ms: Option<Ms>,
}

#[derive(Deserialize, JsonSchema)]
struct SkillArgs {
    /// Name of the skill, without a slash.
    name: String,
}

#[derive(Deserialize, JsonSchema)]
struct MotionArgs {
    clip_id: String,
    motion: Option<Motion>,
    /// Where on the timeline the movement begins. Leave out for the start of the clip.
    from_ms: Option<Ms>,
    /// Where it ends. Leave out for the end of the clip.
    to_ms: Option<Ms>,
}

#[derive(Deserialize, JsonSchema)]
struct CutOutArgs {
    /// Empty for the main sequence.
    #[serde(default)]
    sequence_id: String,
    /// What disappears; everything else stays. Times on the timeline before the cut.
    parts: Vec<Part>,
}

#[derive(Deserialize, JsonSchema)]
struct RampArgs {
    clip_id: String,
    /// Null brings back a constant speed.
    ramp: Option<Ramp>,
}

#[derive(Deserialize, JsonSchema)]
struct SwitchArgs {
    /// Empty for the main sequence.
    #[serde(default)]
    sequence_id: String,
    cuts: Vec<Cut>,
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(default)]
struct TranscriptArgs {
    /// Empty for the main sequence.
    sequence_id: String,
    /// Only what is said in this file. Empty for everything. A file that is not in the sequence, or is
    /// muted there, is read with its own times.
    asset_id: String,
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(default)]
struct FrameArgs {
    /// Empty for the main sequence.
    sequence_id: String,
    at_ms: Ms,
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(default)]
struct ExportArgs {
    /// Empty for the main sequence.
    sequence_id: String,
    /// Plain file name whose ending fits the format, such as .mp4. It is written to the "exports"
    /// folder of the project.
    file_name: String,
    #[serde(flatten)]
    options: ExportOptions,
}

fn schema_of<T: JsonSchema>() -> Value {
    let mut settings = SchemaSettings::draft2020_12();
    settings.inline_subschemas = true;
    let mut schema = settings
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value();
    if let Some(o) = schema.as_object_mut() {
        for key in ["$schema", "title", "description"] {
            o.remove(key);
        }
        o.entry("properties").or_insert_with(|| json!({}));
    }
    schema
}

/// Everything that is said about the tools is sent to the model again with every step. Without this,
/// the same description of a clip would be in there three times and be more than half of it.
fn shorten(tool: &str, schema: &mut Value) {
    fn drop_noise(schema: &mut Value) {
        match schema {
            Value::Object(o) => {
                // Whether a number has 64 bits does not matter to anybody, and nobody tries less than 0
                // where that makes no sense.
                if o.get("format").is_some_and(Value::is_string) {
                    o.remove("format");
                }
                if o.get("minimum").is_some_and(|m| m.as_f64() == Some(0.0)) {
                    o.remove("minimum");
                }
                if o.get("default")
                    .is_some_and(|d| d.is_object() || d.is_null())
                {
                    o.remove("default");
                }
                // Settings that can be null can also be left out, which means the same.
                if let Some(Value::Array(kinds)) = o.get_mut("type") {
                    kinds.retain(|k| k != "null");
                    if let [kind] = &kinds[..] {
                        let kind = kind.clone();
                        o.insert("type".into(), kind);
                    }
                }
                if o.get("additionalProperties") == Some(&json!(false)) {
                    o.remove("additionalProperties");
                }
                o.values_mut().for_each(drop_noise);
            }
            Value::Array(all) => all.iter_mut().for_each(drop_noise),
            _ => {}
        }
    }
    drop_noise(schema);
    // Only create_reels knows how good a reel is.
    if let Some(Value::Object(sequence)) = schema.pointer_mut("/properties/sequence/properties") {
        sequence.remove("reel");
    }
    let mut refer = |path: &str, text: &str| {
        if let Some(part) = schema.pointer_mut(path) {
            let kind = part["type"].clone();
            *part = json!({"description": text});
            // Lists stay lists, but most settings can also be left out.
            if kind.is_string() {
                part["type"] = kind;
            }
        }
    };
    match tool {
        "add_sequence" => refer(
            "/properties/sequence/properties/tracks/items",
            "A track in the form that add_track takes.",
        ),
        "add_captions" => refer("/properties/style", "The same as patch of set_text."),
        "set_look_area" => refer(
            "/properties/area",
            "A shape in the form that set_mask takes.",
        ),
        "add_track" => refer(
            "/properties/track/properties/clips/items",
            "A clip in the form that add_clip takes.",
        ),
        "add_clip" => {
            for (field, setter) in [
                ("transform", "patch of set_transform"),
                ("effects", "patch of set_effects"),
                ("audio", "patch of set_audio"),
                ("key", "key of set_key"),
                ("mask", "mask of set_mask"),
                ("look_area", "mask of set_mask"),
                ("transition", "transition of set_transition"),
                ("exit", "exit of set_exit"),
                ("keyframes", "keyframes of set_keyframes"),
            ] {
                let path = format!("/properties/clip/properties/{field}");
                refer(&path, &format!("The same as {setter}."));
            }
        }
        _ => {}
    }
}

/// One tool for every variant of an enum. `tag` is the field that holds the name of the variant.
fn variants_of<T: JsonSchema>(tag: &str) -> Vec<ToolSpec> {
    let schema = schema_of::<T>();
    let variants = schema["oneOf"].as_array().cloned().unwrap_or_default();
    variants
        .into_iter()
        .filter_map(|mut v| {
            let name = v["properties"][tag]["const"].as_str()?.to_string();
            if INTERNAL.contains(&name.as_str()) {
                return None;
            }
            let description = v["description"].as_str().unwrap_or(&name).to_string();
            shorten(&name, &mut v);
            let o = v.as_object_mut()?;
            o.remove("description");
            o["properties"].as_object_mut()?.remove(tag);
            if let Some(required) = o.get_mut("required").and_then(Value::as_array_mut) {
                required.retain(|r| r != tag);
            }
            Some(ToolSpec {
                name,
                description,
                input_schema: v,
            })
        })
        .collect()
}

/// Every tool that works on an open project.
pub fn specs() -> Vec<ToolSpec> {
    let tool = |name: &str, description: &str, mut input_schema: Value| {
        shorten(name, &mut input_schema);
        ToolSpec {
            name: name.into(),
            description: description.into(),
            input_schema,
        }
    };
    let nothing = json!({"type": "object", "properties": {}});
    let mut all = vec![
        tool(
            "get_project",
            "Overview of the project: media files, sequences and tracks. Call this first.",
            nothing.clone(),
        ),
        tool(
            "get_sequence",
            "All tracks and clips of one sequence with their exact settings. Settings with their usual value are left out.",
            schema_of::<SequenceArgs>(),
        ),
        tool(
            "use_skill",
            "Read the instructions of a skill. Do this before starting work that matches the description of a skill.",
            schema_of::<SkillArgs>(),
        ),
        tool(
            "batch",
            "Run several editing tools as one undoable step. Either all succeed or none do.",
            json!({
                "type": "object",
                "properties": {
                    "label": {"type": "string"},
                    "commands": {
                        "type": "array",
                        "description": "Each item has \"op\" set to the name of an editing tool, plus the arguments of that tool.",
                        "items": {"type": "object", "properties": {"op": {"type": "string"}}, "required": ["op"]}
                    }
                },
                "required": ["commands"]
            }),
        ),
        tool(
            "set_motion",
            "Let a clip move slowly from its start to its end, or only between two moments: zoom in, zoom out or pan. It can also pulse or shake, or stop moving with null.",
            schema_of::<MotionArgs>(),
        ),
        tool(
            "cut_out",
            "Cut parts out of the video on all tracks and close the gaps. The best way to remove a passage, the beginning or the end. Too coarse for single words: whole sentences would go. The answer says what was removed; undo it if that is wrong.",
            schema_of::<CutOutArgs>(),
        ),
        tool(
            "set_speed_ramp",
            "Let the speed change over a whole video or sound clip, or go back to a constant speed with null. Slow motion in the middle also makes the rest faster. To slow down one moment only, use split_clip before and after it and set_speed for that part. The clip keeps showing the same part of its file, so it gets shorter or longer and later clips on the track move along.",
            schema_of::<RampArgs>(),
        ),
        tool(
            "switch_cameras",
            "Show other cameras after make_multicam, each until the next cut.",
            schema_of::<SwitchArgs>(),
        ),
        tool("undo", "Undo the last edit made here.", nothing.clone()),
        tool("redo", "Redo the last undone edit.", nothing.clone()),
        tool(
            "rescan_media",
            "Look for files that were added to or removed from the project folder.",
            nothing,
        ),
        tool(
            "get_transcript",
            "What is said in a sequence, with times on the timeline. Each line is `from_ms (minutes:seconds): words` and lasts until the next one. With … at its end, the sentence goes on in the next line. The first call can take a while.",
            schema_of::<TranscriptArgs>(),
        ),
        tool(
            "smart_edit",
            "Preview feature: build a rough cut from the footage as a new sequence.",
            schema_of::<SmartEditOptions>(),
        ),
        tool(
            "create_reels",
            "Preview feature: find the most engaging moments of a long video and add each one as a vertical sequence with a virality score.",
            schema_of::<ReelOptions>(),
        ),
        tool(
            "preview_frame",
            "See what the video looks like at one moment. Returns a picture.",
            schema_of::<FrameArgs>(),
        ),
        tool(
            "export_video",
            "Render a sequence to a video, GIF or sound file in the exports folder. This can take minutes.",
            schema_of::<ExportArgs>(),
        ),
    ];
    all.extend(variants_of::<ClipTool>("tool"));
    all.extend(variants_of::<Command>("op"));
    all
}

fn parse<T: DeserializeOwned>(args: Value) -> Result<T> {
    let args = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(args).map_err(|e| Error::Other(format!("invalid arguments: {e}")))
}

/// Models know what they want to set, but often not where: they look for the position of a text in
/// `set_text`, or put its words next to the times of the clip. This puts settings where they belong,
/// which can need a second edit.
fn in_place(mut command: Value) -> Vec<Value> {
    let op = command["op"].as_str().unwrap_or_default().to_string();
    if op == "batch" {
        if let Some(Value::Array(all)) = command.get_mut("commands") {
            *all = std::mem::take(all).into_iter().flat_map(in_place).collect();
        }
        return vec![command];
    }
    if op == "add_clip" {
        clip_in_place(&mut command["clip"]);
        return vec![command];
    }
    let places = [
        ("set_transform", schema_of::<TransformPatch>()),
        ("set_effects", schema_of::<EffectsPatch>()),
        ("set_text", schema_of::<TextPatch>()),
        ("set_shape", schema_of::<ShapePatch>()),
    ];
    let clip_id = command["clip_id"].clone();
    let own = places.iter().find(|(name, _)| *name == op);
    let (Some((_, own)), Some(patch)) = (own, command["patch"].as_object_mut()) else {
        return vec![command];
    };
    let mut others: Vec<Value> = Vec::new();
    for field in unknown(patch, own) {
        let mut fits = places.iter().filter(|(_, s)| has(s, &field));
        let (Some((place, _)), None) = (fits.next(), fits.next()) else {
            continue;
        };
        let value = patch.remove(&field);
        match others.iter_mut().find(|c| c["op"] == *place) {
            Some(other) => other["patch"][field] = json!(value),
            None => {
                others.push(json!({"op": place, "clip_id": clip_id, "patch": {field: value}}));
            }
        }
    }
    let nothing_left = patch.is_empty() && !others.is_empty();
    let first = (!nothing_left).then_some(command);
    first.into_iter().chain(others).collect()
}

pub(crate) fn clip_in_place(clip: &mut Value) {
    let Some(clip) = clip.as_object_mut() else {
        return;
    };
    let (outside, placement) = (schema_of::<Clip>(), schema_of::<TransformPatch>());
    let strays = unknown(clip, &outside);
    let mut content = match clip.remove("content") {
        Some(Value::Object(content)) => content,
        None if clip.contains_key("type") => Default::default(),
        Some(other) => {
            clip.insert("content".into(), other);
            return;
        }
        None => return,
    };
    for field in strays {
        let value = clip.remove(&field).unwrap_or_default();
        content.entry(field).or_insert(value);
    }
    let inside: Vec<String> = content.keys().cloned().collect();
    for field in inside {
        let target = if has(&placement, &field) {
            let transform = clip.entry("transform").or_insert_with(|| json!({}));
            transform.as_object_mut()
        } else {
            has(&outside, &field).then_some(&mut *clip)
        };
        if let Some(target) = target {
            let value = content.remove(&field).unwrap_or_default();
            target.entry(field).or_insert(value);
        }
    }
    clip.insert("content".into(), Value::Object(content));
}

/// The settings that an edit does not change. Who wants something bigger has to know how big it is.
fn already_so(project: &Project, edits: &[Value]) -> serde_json::Map<String, Value> {
    let mut same = serde_json::Map::new();
    for edit in edits {
        let clip = edit["clip_id"]
            .as_str()
            .and_then(|id| project.find_clip(id));
        let (Some((_, _, clip)), Some(patch)) = (clip, edit["patch"].as_object()) else {
            continue;
        };
        let now = match edit["op"].as_str() {
            Some("set_transform") => json!(clip.transform),
            Some("set_effects") => json!(clip.effects),
            Some("set_audio") => json!(clip.audio),
            _ => json!(clip.content),
        };
        for (field, wanted) in patch {
            // 144 and 144.0 are not the same in JSON.
            let is_same = match (wanted.as_f64(), now[field].as_f64()) {
                (Some(a), Some(b)) => a == b,
                _ => *wanted == now[field],
            };
            if is_same {
                same.insert(field.clone(), wanted.clone());
            }
        }
    }
    same
}

fn has(schema: &Value, field: &str) -> bool {
    schema["properties"].get(field).is_some()
}

fn unknown(settings: &serde_json::Map<String, Value>, schema: &Value) -> Vec<String> {
    let fields = settings.keys().filter(|field| !has(schema, field));
    fields.cloned().collect()
}

const SHORTEST_PART: Ms = 200;

/// Only where each line begins: models took the end of a line for its beginning.
fn transcript_lines(times: &str, said: &[Segment]) -> Value {
    const PAUSE: Ms = 2000;
    let mut lines = Vec::new();
    let mut add = |at: Ms, text: &str| lines.push(format!("{at} ({}): {text}", time(at)));
    for (i, s) in said.iter().enumerate() {
        let goes_on = if ends_sentence(&s.text) { "" } else { " …" };
        add(s.start_ms, &format!("{}{goes_on}", s.text));
        match said.get(i + 1) {
            Some(next) if next.start_ms - s.end_ms < PAUSE => {}
            Some(_) => add(s.end_ms, "(nobody speaks)"),
            None => add(s.end_ms, "(end of the last line)"),
        }
    }
    json!({
        "times": times,
        "lines": lines,
        "note": "Only whole lines have a known time. Do not guess the time of a single word.",
    })
}

/// A short description of the project, its content and the skills that can be used.
pub fn overview(ws: &Workspace) -> Value {
    let project = &ws.project;
    let asset = |a: &Asset| {
        let mut asset = json!({
            "id": a.id, "name": a.name, "kind": a.kind, "duration_ms": a.duration_ms,
            "length": time(a.duration_ms), "width": a.width, "height": a.height, "has_audio": a.has_audio, "missing": a.missing,
        });
        if !a.hidden_areas.is_empty() {
            let area = |h: &HiddenArea| match h.span() {
                Some((from, to)) => {
                    json!({"id": h.id, "name": h.name, "from_ms": from, "to_ms": to})
                }
                None => json!({"id": h.id, "name": h.name}),
            };
            asset["hidden_areas"] = a.hidden_areas.iter().map(area).collect();
        }
        if a.facecam.is_some() {
            asset["has_facecam"] = json!(true);
        }
        asset
    };
    json!({
        "name": project.name,
        "kind": project.kind,
        "assets": project.assets.iter().map(asset).collect::<Vec<_>>(),
        "sequences": project.sequences.iter().map(|s| json!({
            "id": s.id, "name": s.name, "width": s.width, "height": s.height, "fps": s.fps,
            "duration_ms": s.duration_ms(), "length": time(s.duration_ms()),
            "virality_score": s.reel.as_ref().map(|r| r.score.total),
            "tracks_bottom_to_top": s.tracks.iter().map(|t| json!({
                "id": t.id, "name": t.name, "kind": t.kind, "clips": t.clips.len(), "locked": t.locked,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "skills": ws.skills().iter().map(|s| json!({
            "name": s.name, "description": s.description,
        })).collect::<Vec<_>>(),
    })
}

/// Ids of everything that an edit added, in the order in which it was described.
fn new_ids(command: &Command) -> Vec<&str> {
    fn track(t: &Track) -> Vec<&str> {
        let clips = t.clips.iter().map(|c| c.id.as_str());
        [t.id.as_str()].into_iter().chain(clips).collect()
    }
    match command {
        Command::Batch { commands, .. } => commands.iter().flat_map(new_ids).collect(),
        Command::AddClip { clip, .. } => vec![&clip.id],
        Command::AddTrack { track: t, .. } => track(t),
        Command::AddSequence { sequence, .. } => [sequence.id.as_str()]
            .into_iter()
            .chain(sequence.tracks.iter().flat_map(track))
            .collect(),
        Command::AddMarker { marker, .. } => vec![&marker.id],
        Command::SplitClip { new_clip_id, .. } => vec![new_clip_id],
        _ => Vec::new(),
    }
}

/// Agents cannot tell how wide a text gets, so it could leave the picture on both sides.
#[derive(Default)]
struct TextWidths {
    wrapped: bool,
    too_wide: bool,
}

impl TextWidths {
    /// Gives texts more lines where an edit would make them wider than the picture.
    fn check(&mut self, project: &Project, command: &mut Command) {
        match command {
            Command::Batch { commands, .. } => {
                commands.iter_mut().for_each(|c| self.check(project, c));
            }
            Command::AddClip { track_id, clip } => {
                let has_track = |s: &&Sequence| s.tracks.iter().any(|t| t.id == *track_id);
                if let Some(seq) = project.sequences.iter().find(has_track) {
                    self.wrap(clip, seq.width);
                }
            }
            Command::AddTrack {
                sequence_id, track, ..
            } => {
                if let Some(seq) = project.sequence(sequence_id) {
                    track.clips.iter_mut().for_each(|c| self.wrap(c, seq.width));
                }
            }
            Command::AddSequence { sequence, .. } => {
                let clips = sequence.tracks.iter_mut().flat_map(|t| &mut t.clips);
                clips.for_each(|c| self.wrap(c, sequence.width));
            }
            Command::SetText { clip_id, patch } => {
                let Some((seq, _, clip)) = project.find_clip(clip_id) else {
                    return;
                };
                let mut clip = clip.clone();
                let ClipContent::Text(text) = &mut clip.content else {
                    return;
                };
                let before = svg::text(text).width;
                patch.apply(text);
                // Somebody may want it like this, and only its colour changes now.
                if patch.text.is_none() && svg::text(text).width <= before {
                    return;
                }
                let wording = text.text.clone();
                self.wrap(&mut clip, seq.width);
                if let ClipContent::Text(text) = clip.content
                    && text.text != wording
                {
                    patch.text = Some(text.text);
                }
            }
            _ => {}
        }
    }

    fn wrap(&mut self, clip: &mut Clip, canvas: u32) {
        let moves = |k: &Keyframe| k.property == KeyframeProperty::X;
        // Like the news at the bottom of a picture, or at an angle.
        if clip.keyframes.iter().any(moves) || clip.transform.rotation != 0.0 {
            return;
        }
        let ClipContent::Text(text) = &mut clip.content else {
            return;
        };
        let room = canvas as f64 / clip.transform.scale;
        if svg::text(text).width <= room {
            return;
        }
        let before = text.text.clone();
        svg::wrap(text, room * 0.92);
        self.wrapped |= text.text != before;
        self.too_wide |= svg::text(text).width > room;
    }

    fn note(&self) -> Option<&'static str> {
        match (self.too_wide, self.wrapped) {
            (true, _) => Some("The text is wider than the picture. Use a smaller size."),
            (_, true) => Some("The text got more lines, because it was wider than the picture."),
            _ => None,
        }
    }
}

/// A sequence with the clips in a range of time, without settings that have their usual value.
pub fn describe(seq: &Sequence, range: std::ops::Range<Ms>) -> Value {
    let mut shown = json!(seq);
    for (track, value) in seq
        .tracks
        .iter()
        .zip(shown["tracks"].as_array_mut().into_iter().flatten())
    {
        let clips = track.clips.iter();
        let near = clips.filter(|c| c.start_ms < range.end && c.end_ms() > range.start);
        value["clips"] = near.map(document::short_clip).collect();
    }
    shown
}

pub fn call(ws: &mut Workspace, name: &str, args: Value) -> Result<ToolOutput> {
    let done = |v: Value| Ok(ToolOutput::Json(v));
    match name {
        "get_project" => {
            ws.reload_if_changed()?;
            done(overview(ws))
        }
        "get_sequence" => {
            ws.reload_if_changed()?;
            let args: SequenceArgs = parse(args)?;
            let range = args.from_ms.unwrap_or(0)..args.to_ms.unwrap_or(Ms::MAX);
            done(describe(ws.sequence(&args.sequence_id)?, range))
        }
        "use_skill" => {
            ws.reload_if_changed()?;
            let args: SkillArgs = parse(args)?;
            match ws.skills().into_iter().find(|s| s.name == args.name) {
                Some(s) => done(json!({"name": s.name, "instructions": s.instructions})),
                None => other(format!("skill not found: {}", args.name)),
            }
        }
        "set_motion" => {
            ws.reload_if_changed()?;
            let args: MotionArgs = parse(args)?;
            let Some((seq, _, clip)) = ws.project.find_clip(&args.clip_id) else {
                return other(format!("clip not found: {}", args.clip_id));
            };
            let from = args.from_ms.map_or(0, |at| at - clip.start_ms).max(0);
            let to = args.to_ms.map_or(Ms::MAX, |at| at - clip.start_ms);
            let to = to.min(clip.duration_ms);
            if from >= to {
                let (start, end) = (clip.start_ms, clip.end_ms());
                return other(format!("the clip is only there from {start} to {end} ms"));
            }
            let part = Part {
                from_ms: clip.start_ms + from,
                to_ms: Some(clip.start_ms + to),
            };
            let words = smart::said_during(&ws.folder, &ws.project, seq, &part);
            let end = time(clip.start_ms + to);
            let moves = format!("{} to {end}{words}", time(part.from_ms));
            ws.apply(set_motion(clip, args.motion, from..to))?;
            done(json!({"applied": name, "during": moves}))
        }
        "cut_out" => {
            ws.reload_if_changed()?;
            let args: CutOutArgs = parse(args)?;
            let seq = ws.sequence(&args.sequence_id)?;
            let (id, before) = (seq.id.clone(), seq.duration_ms());
            for part in &args.parts {
                // Models guess such times to get rid of single words, and hit something else.
                if part
                    .to_ms
                    .is_some_and(|to| to - part.from_ms < SHORTEST_PART)
                {
                    return other(format!(
                        "the part from {} is too short to be a passage, so nothing was cut. Single words cannot be cut out. If the user wanted that, say that it does not work",
                        part.from_ms
                    ));
                }
            }
            let removed = args.parts.iter().map(|part| {
                let words = smart::said_during(&ws.folder, &ws.project, seq, part);
                let to = part.to_ms.map_or(before, |to| to.min(before));
                format!("{} to {}{words}", time(part.from_ms), time(to))
            });
            let removed: Vec<String> = removed.collect();
            ws.apply(cut_out(&ws.project, &id, None, &args.parts)?)?;
            let after = ws.sequence(&id)?.duration_ms();
            done(json!({
                "applied": name,
                "removed": removed,
                "removed_ms": before - after,
                "duration_ms": after,
            }))
        }
        "set_speed_ramp" => {
            ws.reload_if_changed()?;
            let args: RampArgs = parse(args)?;
            let points = args.ramp.map_or(&[][..], Ramp::points);
            let change = set_ramp(&ws.project, &args.clip_id, points)?;
            ws.apply(change)?;
            let clip = ws.project.find_clip(&args.clip_id);
            let length = clip.map(|(_, _, c)| c.duration_ms);
            done(json!({"applied": name, "duration_ms": length}))
        }
        "switch_cameras" => {
            ws.reload_if_changed()?;
            let args: SwitchArgs = parse(args)?;
            let id = ws.sequence(&args.sequence_id)?.id.clone();
            ws.apply(cameras::switch(&ws.project, &id, &args.cuts)?)?;
            done(json!({"applied": name}))
        }
        "undo" => done(json!({"undone": ws.undo()?})),
        "redo" => done(json!({"redone": ws.redo()?})),
        "rescan_media" => {
            let changes = ws.rescan()?.len();
            done(json!({"changes": changes, "project": overview(ws)}))
        }
        "get_transcript" => {
            ws.reload_if_changed()?;
            let args: TranscriptArgs = parse(args)?;
            let everything = args.asset_id.is_empty();
            let chosen = if everything {
                vec![]
            } else {
                vec![args.asset_id.clone()]
            };
            let seq = ws.sequence(&args.sequence_id)?;
            let said = smart::sequence_transcript(&ws.folder, &ws.project, seq, &chosen)?;
            if everything && seq.duration_ms() == 0 {
                return Err(Error::Other(
                    "the timeline is empty. Give the asset_id of a file to read what is said in it"
                        .into(),
                ));
            }
            if everything || !said.is_empty() {
                return done(transcript_lines("on the timeline", &said));
            }
            let asset = ws
                .project
                .asset(&args.asset_id)
                .ok_or_else(|| Error::Other(format!("asset not found: {}", args.asset_id)))?;
            let said = smart::transcript(&ws.folder, asset)?;
            done(transcript_lines("in the file, not on the timeline", &said))
        }
        "smart_edit" => {
            ws.smart_edit(&parse(args)?)?;
            let seq = ws.project.sequences.last().expect("one was just added");
            done(json!({
                "sequence_id": seq.id,
                "duration_ms": seq.duration_ms(),
                "clips": seq.tracks[0].clips.len(),
            }))
        }
        "create_reels" => {
            let options: ReelOptions = parse(args)?;
            ws.reels(&options)?;
            let reels: Vec<Value> = ws
                .project
                .sequences
                .iter()
                .filter_map(|s| {
                    let r = s.reel.as_ref()?;
                    let mut reel = json!({"sequence_id": s.id, "name": s.name, "duration_ms": s.duration_ms(), "score": r.score});
                    if options.facecam != FacecamPlace::None {
                        reel["facecam"] = json!(facecam::place(s));
                    }
                    Some(reel)
                })
                .collect();
            done(json!({"reels": reels}))
        }
        "preview_frame" => {
            ws.reload_if_changed()?;
            let args: FrameArgs = parse(args)?;
            let temp = tempfile::NamedTempFile::new().map_err(io_err("temporary file"))?;
            let seq = ws.sequence(&args.sequence_id)?;
            render::frame(&ws.folder, &ws.project, seq, args.at_ms, 960, temp.path())?;
            let png = std::fs::read(temp.path()).map_err(io_err("reading the picture"))?;
            Ok(ToolOutput::Png(png))
        }
        "export_video" => {
            ws.reload_if_changed()?;
            let args: ExportArgs = parse(args)?;
            let seq = ws.sequence(&args.sequence_id)?;
            let ending = format!(".{}", args.options.format.extension());
            let name = if args.file_name.is_empty() {
                format!("{}{ending}", seq.id)
            } else {
                args.file_name
            };
            if !name.to_ascii_lowercase().ends_with(&ending) {
                return other(format!("the file name must end in {ending}"));
            }
            let target = ws.folder.export_path(&name)?;
            let how = render::export(
                &ws.folder,
                &ws.project,
                seq,
                &args.options,
                &target,
                &ws.folder.job.cancel,
                |p| ws.folder.job.progress(p),
            )?;
            done(json!({"file": target, "renderer": how.renderer, "gpu_error": how.gpu_error}))
        }
        _ if name == "batch" || !INTERNAL.contains(&name) => {
            let mut args = if args.is_null() { json!({}) } else { args };
            let Some(o) = args.as_object_mut() else {
                return other("arguments must be an object");
            };
            let is_clip_tool = variants_of::<ClipTool>("tool")
                .iter()
                .any(|t| t.name == name);
            if is_clip_tool {
                o.insert("tool".into(), json!(name));
                let mut tool: ClipTool = serde_json::from_value(args)
                    .map_err(|e| Error::Other(format!("invalid arguments for {name}: {e}")))?;
                if let ClipTool::RemoveSilences {
                    min_silence_ms,
                    padding_ms,
                    ..
                } = &mut tool
                {
                    // Models like to choose so little that quiet words disappear.
                    *min_silence_ms = (*min_silence_ms).max(300);
                    *padding_ms = (*padding_ms).max(100);
                }
                ws.reload_if_changed()?;
                let (assets, command) = ws.clip_tool(&tool)?;
                // Some tools make hundreds of edits, which would only fill the memory of an agent.
                let edits = match ws.apply(command)? {
                    Command::Batch { commands, .. } => commands,
                    one => vec![one],
                };
                let new = edits.iter().find_map(|c| match c {
                    Command::AddSequence { sequence, .. } => Some(sequence.id.clone()),
                    _ => None,
                });
                let mut result = json!({
                    "new_files": assets,
                    "edits": edits.len(),
                    "note": "Call get_sequence to see the result.",
                });
                if let Some(id) = new {
                    result["new_sequence_id"] = json!(id);
                }
                if let ClipTool::RemoveSilences { .. } = tool {
                    result["note"] = json!(
                        "Only silence was cut. Spoken sounds like \"um\" are still there; say so if the user wanted them gone."
                    );
                }
                return done(result);
            }
            o.insert("op".into(), json!(name));
            ws.reload_if_changed()?;
            let mut edits = in_place(args);
            let same = already_so(&ws.project, &edits);
            let args = match edits.len() {
                1 => edits.remove(0),
                _ => json!({"op": "batch", "commands": edits}),
            };
            let mut command: Command = serde_json::from_value(args)
                .map_err(|e| Error::Other(format!("invalid arguments for {name}: {e}")))?;
            let mut widths = TextWidths::default();
            widths.check(&ws.project, &mut command);
            // Facecams that follow the game are added again with the ids that they had.
            let clips = ws.project.sequences.iter().flat_map(|s| &s.tracks);
            let clips = clips.flat_map(|t| &t.clips);
            let old: HashSet<String> = clips.map(|c| c.id.clone()).collect();
            let applied = ws.apply(command)?;
            let mut new = new_ids(&applied);
            new.retain(|id| !old.contains(*id));
            let mut result = json!({"applied": name, "new_ids": new});
            if let Some(note) = widths.note() {
                result["note"] = json!(note);
            }
            if !same.is_empty() {
                result["these_were_already_so"] = Value::Object(same);
            }
            done(result)
        }
        _ => other(format!("unknown tool: {name}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_get_a_self_contained_schema_for_every_edit() {
        let specs = specs();
        let find = |n: &str| specs.iter().find(|s| s.name == n);
        for name in [
            "add_clip",
            "move_clip",
            "set_transform",
            "split_clip",
            "set_keyframes",
            "set_motion",
            "freeze_frame",
            "add_captions",
        ] {
            let tool = find(name).unwrap_or_else(|| panic!("{name} is missing"));
            assert_eq!(tool.input_schema["type"], "object");
            assert!(tool.description.len() > 20);
            let text = tool.input_schema.to_string();
            assert!(!text.contains("$ref"), "{name}: {text}");
            assert!(tool.input_schema["properties"].get("op").is_none());
            assert!(tool.input_schema["properties"].get("tool").is_none());
        }
        assert!(find("remove_asset").is_none());
        // Models on a home computer often cannot remember more than this and the project.
        let letters: usize = specs
            .iter()
            .map(|s| s.name.len() + s.description.len() + s.input_schema.to_string().len())
            .sum();
        assert!(letters < 42_000, "{letters}");
    }

    #[test]
    fn texts_of_agents_do_not_leave_the_picture() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Wide", ProjectKind::Vertical).unwrap();
        let track = ws.project().sequences[0].tracks[0].id.clone();
        let long = "Five things nobody tells you about coffee";
        let mut run = |name: &str, args: Value| {
            let ToolOutput::Json(answer) = call(&mut ws, name, args).ok().unwrap() else {
                panic!("a picture");
            };
            let (_, _, clip) = ws.project().find_clip("a").unwrap();
            let ClipContent::Text(text) = clip.content.clone() else {
                panic!("not a text");
            };
            (answer["note"].to_string(), text)
        };
        let clip = json!({"id": "a", "start_ms": 0, "duration_ms": 900, "content": {"type": "text", "text": long}});
        let (note, text) = run("add_clip", json!({"track_id": track, "clip": clip}));
        assert!(note.contains("more lines"), "{note}");
        assert!(svg::text(&text).width < 1080.0);
        assert_eq!(text.text.replace('\n', " "), long);

        // Without a new wording, larger letters need more lines as well.
        let set = |patch: Value| json!({"clip_id": "a", "patch": patch});
        let (note, larger) = run("set_text", set(json!({"size": 180.0})));
        assert!(note.contains("more lines"), "{note}");
        assert!(svg::text(&larger).width < 1080.0);
        assert_eq!(larger.size, 180.0);

        let (note, word) = run(
            "set_text",
            set(json!({"text": "Unbelievable", "size": 400.0})),
        );
        assert!(note.contains("smaller size"), "{note}");
        assert_eq!((word.text.as_str(), word.size), ("Unbelievable", 400.0));
        let (note, _) = run("set_text", set(json!({"color": "#ff0000"})));
        assert_eq!(note, "null");

        // A ticker is meant to be wider.
        let from = json!({"property": "x", "at_ms": 0, "value": 1.0});
        run(
            "set_keyframes",
            json!({"clip_id": "a", "keyframes": [from]}),
        );
        let (note, ticker) = run("set_text", set(json!({"text": long})));
        assert_eq!((note.as_str(), ticker.text.as_str()), ("null", long));
    }

    #[test]
    fn settings_in_the_wrong_place_are_put_where_they_belong() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Misplaced", ProjectKind::Vertical).unwrap();
        let track = ws.project().sequences[0].tracks[0].id.clone();
        let mut same = Vec::new();
        let mut run = |name: &str, args: Value| {
            let error = match call(&mut ws, name, args) {
                Ok(ToolOutput::Json(answer)) => {
                    same.push(answer["these_were_already_so"].clone());
                    None
                }
                Ok(_) => panic!("a picture"),
                Err(e) => Some(e.to_string()),
            };
            let found = |id| ws.project().find_clip(id).map(|(_, _, clip)| clip);
            let clips = [found("a"), found("b")].into_iter().flatten();
            let look = clips.map(|clip| {
                let ClipContent::Text(text) = &clip.content else {
                    panic!("not a text");
                };
                assert_eq!((text.text.as_str(), clip.duration_ms), ("Hi", 900));
                (text.size, clip.transform.y, clip.effects.blur)
            });
            (look.collect::<Vec<_>>(), error)
        };
        let flat = json!({"id": "a", "type": "text", "text": "Hi", "start_ms": 0, "duration_ms": 900, "y": -0.4});
        let deep = json!({"id": "b", "content": {"type": "text", "text": "Hi", "start_ms": 900, "duration_ms": 900, "y": 0.2}});
        run("add_clip", json!({"track_id": track, "clip": flat}));
        let add = json!({"op": "add_clip", "track_id": track, "clip": deep});
        let added = vec![(96.0, -0.4, 0.0), (96.0, 0.2, 0.0)];
        assert_eq!(
            run("batch", json!({"commands": [add]})),
            (added.clone(), None)
        );

        let set = |patch: Value| json!({"clip_id": "a", "patch": patch});
        let all = set(json!({"size": 50.0, "y": 0.1, "blur": 3.0}));
        let changed = vec![(50.0, 0.1, 3.0), added[1]];
        assert_eq!(run("set_text", all), (changed, None));
        assert_eq!(run("undo", json!({})), (added.clone(), None));
        let (look, error) = run("set_text", set(json!({"size": 50.0, "wibble": 1})));
        assert_eq!(look, added);
        assert!(error.unwrap().contains("wibble"));
        run("set_text", set(json!({"size": 96, "y": 0.3})));
        assert_eq!(same.pop(), Some(json!({"size": 96})));
        assert!(same.iter().all(Value::is_null), "{same:?}");
    }

    #[test]
    fn a_movement_replaces_the_last_one_and_keeps_the_volume() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Move", ProjectKind::Vertical).unwrap();
        let track = ws.project().sequences[0].tracks[0].id.clone();
        let quiet = json!({"property": "volume", "at_ms": 0, "value": 0.5});
        let clip = json!({"id": "a", "start_ms": 0, "duration_ms": 900, "keyframes": [quiet], "content": {"type": "text", "text": "Hi"}});
        let add = json!({"track_id": track, "clip": clip});
        call(&mut ws, "add_clip", add).ok().unwrap();
        let mut moves = |motion: Value| {
            let args = json!({"clip_id": "a", "motion": motion});
            call(&mut ws, "set_motion", args).ok().unwrap();
            let (_, _, clip) = ws.project().find_clip("a").unwrap();
            let keys = clip.keyframes.iter().map(|k| (k.property, k.value));
            keys.collect::<Vec<_>>()
        };
        use KeyframeProperty::{Scale, Volume};
        assert_eq!(
            moves(json!("zoom_in")),
            [(Volume, 0.5), (Scale, 1.0), (Scale, 1.2)]
        );
        assert_eq!(
            moves(json!("zoom_out")),
            [(Volume, 0.5), (Scale, 1.2), (Scale, 1.0)]
        );
        assert_eq!(moves(Value::Null), [(Volume, 0.5)]);
    }

    #[test]
    fn a_facecam_that_follows_the_game_is_not_reported_as_new() {
        use crate::facecam::tests::{CORNER, arranged, project};
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Test", ProjectKind::Vertical).unwrap();
        ws.project = project(CORNER);
        arranged(&mut ws.project, FacecamPlace::Top);
        let count = |ws: &Workspace| {
            let tracks = ws.project.sequences[0].tracks.iter();
            tracks.map(|t| t.clips.len()).sum::<usize>()
        };
        let before = count(&ws);
        let split = json!({"clip_id": "b", "at_ms": 3000, "new_clip_id": "b2"});
        let Ok(ToolOutput::Json(done)) = call(&mut ws, "split_clip", split) else {
            panic!("the split failed");
        };
        // The second half of the game and that of the camera.
        let new = done["new_ids"].as_array().unwrap();
        assert_eq!((new.len(), &new[0]), (2, &json!("b2")));
        assert_eq!(count(&ws), before + 2);
        // An agent takes back all of it at once.
        assert!(ws.undo().unwrap());
        assert_eq!(count(&ws), before);
    }

    #[test]
    fn descriptions_only_contain_what_is_special() {
        let mut seq = Sequence::new("s", ProjectKind::Vertical);
        let text = TextProps {
            text: "Text".into(),
            color: "#ff0000".into(),
            ..Default::default()
        };
        for start in [0, 5000, 9000] {
            let mut clip = Clip::new(start, 1000, ClipContent::Text(text.clone()));
            clip.id = format!("at{start}");
            clip.transform.x = 0.25;
            seq.tracks[0].clips.push(clip);
        }
        let shown = describe(&seq, 4000..9000);
        assert_eq!(
            shown["tracks"][0]["clips"],
            json!([{
                "id": "at5000", "start_ms": 5000, "duration_ms": 1000, "transform": {"x": 0.25},
                "content": {"type": "text", "text": "Text", "color": "#ff0000"},
            }])
        );
        // What is left out must not change anything.
        let again: Sequence = serde_json::from_value(describe(&seq, 0..Ms::MAX)).unwrap();
        assert_eq!(again, seq);
    }

    /// Built-in skills name tools and settings, which must keep existing.
    #[test]
    fn built_in_skills_only_mention_things_that_exist() {
        let known: String = specs()
            .iter()
            .map(|s| format!("\"{}\" {}", s.name, s.input_schema))
            .collect();
        for skill in skills::built_in() {
            let quoted = skill.instructions.split('`').skip(1).step_by(2);
            for word in quoted.filter(|w| w.chars().all(|c| c.is_ascii_lowercase() || c == '_')) {
                assert!(
                    known.contains(&format!("\"{word}\"")),
                    "{} mentions {word}",
                    skill.name
                );
            }
        }
    }

    #[test]
    fn edits_from_two_programs_on_one_folder_are_both_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = Workspace::create(dir.path(), "Shared", ProjectKind::Vertical).unwrap();
        let mut agent = Workspace::open(dir.path()).unwrap();
        let track = agent.project().sequences[0].tracks[0].id.clone();
        let text = |start: Ms| json!({"track_id": track, "clip": {"start_ms": start, "duration_ms": 500, "content": {"type": "text", "text": "Hi"}}});
        call(&mut agent, "add_clip", text(0)).ok().unwrap();
        call(&mut app, "add_clip", text(1000)).ok().unwrap();
        assert!(agent.reload_if_changed().unwrap());
        assert_eq!(agent.project().sequences[0].tracks[0].clips.len(), 2);
        assert_eq!(app.project(), agent.project());
        // The app met the edit of the agent while making its own, and still has to show it.
        assert!(app.take_changed_outside());
        assert!(!app.take_changed_outside());
    }

    #[test]
    fn earlier_versions_are_kept_while_editing() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "First", ProjectKind::Vertical).unwrap();
        let track_id = ws.project().sequences[0].tracks[0].id.clone();
        let rename = |name: &str| Command::RenameProject { name: name.into() };
        let shape = ClipContent::Shape(ShapeProps::default());
        let clip = Clip::new(0, 1000, shape);
        ws.apply(Command::AddClip { track_id, clip }).unwrap();
        assert_eq!(ws.folder.versions().unwrap(), [], "it was empty before");

        // The project was left alone for an hour.
        let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let file = std::fs::File::options()
            .write(true)
            .open(dir.path().join(PROJECT_FILE));
        file.unwrap().set_modified(hour_ago).unwrap();
        ws.apply(rename("Second")).unwrap();
        ws.apply(rename("Third")).unwrap();
        ws.apply(rename("Fourth")).unwrap();
        ws.keep_version(Some("Good")).unwrap();
        let versions = ws.folder.versions().unwrap();
        let names: Vec<_> = versions
            .iter()
            .map(|v| (v.name.as_deref(), ws.folder.version(&v.id).unwrap().name))
            .collect();
        // Nothing was kept between "Second" and "Fourth", which took no time.
        let expected = [(Some("Good"), "Fourth"), (None, "Second"), (None, "First")];
        assert_eq!(names, expected.map(|(n, p)| (n, p.to_string())));

        let old = ws.folder.version(&versions[2].id).unwrap();
        ws.apply(ws.project().change_into(&old)).unwrap();
        assert_eq!(ws.project(), &old);
        assert!(ws.folder.version("../../project").is_err());
    }

    /// Like after cloning without the videos. Saving that would delete them for everybody.
    #[test]
    fn files_that_git_did_not_download_leave_the_project_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Shared", ProjectKind::Vertical).unwrap();
        let file = json!({"id": "beach", "path": "beach.mp4", "name": "beach.mp4", "kind": "video", "duration_ms": 9000, "size_bytes": 5_000_000});
        let asset: Asset = serde_json::from_value(file).unwrap();
        ws.add_assets(std::slice::from_ref(&asset)).unwrap();
        let pointer = "version https://git-lfs.github.com/spec/v1\noid sha256:4d7a\nsize 5000000\n";
        std::fs::write(dir.path().join("beach.mp4"), pointer).unwrap();
        let read = || std::fs::read_to_string(dir.path().join(PROJECT_FILE)).unwrap();
        let before = read();

        let mut ws = Workspace::open(dir.path()).unwrap();
        assert!(ws.project().assets[0].missing);
        assert_eq!(read(), before);
        let error = ws.folder.asset_path(&asset).unwrap_err().to_string();
        assert!(error.contains("git lfs pull"), "{error}");
        // It is still known after somebody else changed the project.
        let mut other = Workspace::open(dir.path()).unwrap();
        let name = "Renamed".to_string();
        other.apply(Command::RenameProject { name }).unwrap();
        assert!(ws.reload_if_changed().unwrap());
        assert!(ws.project().assets[0].missing);
        assert_eq!(ws.rescan().unwrap(), []);
        assert_eq!(read(), before.replace("Shared", "Renamed"));
    }

    /// The app looks for new files while an agent edits, so nothing may be lost in between.
    #[test]
    fn simultaneous_edits_and_rescans_lose_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let project = Workspace::create(dir.path(), "Shared", ProjectKind::Vertical).unwrap();
        let tracks = project.project().sequences[0].tracks.clone();
        std::thread::scope(|scope| {
            for track in &tracks[..2] {
                scope.spawn(|| {
                    let mut ws = Workspace::open(dir.path()).unwrap();
                    for i in 0..40 {
                        let clip =
                            Clip::new(i * 100, 100, ClipContent::Shape(ShapeProps::default()));
                        let track_id = track.id.clone();
                        ws.apply(Command::AddClip { track_id, clip }).unwrap();
                        ws.rescan().unwrap();
                    }
                });
            }
        });
        let project = Workspace::open(dir.path()).unwrap();
        for track in &project.project().sequences[0].tracks[..2] {
            assert_eq!(track.clips.len(), 40);
        }
    }
}
