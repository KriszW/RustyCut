//! What can be done with the selected clips: clipboard, trimming to the playhead, clip tools.

use crate::session::{Session, added_sequences};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;
use rustycut::arrange::Placed;
use rustycut::{
    AssetKind, Clip, ClipContent, Command, EffectsPatch, Marker, Ms, TrackKind, arrange, new_id,
};
use serde_json::{Value, json};

/// A tool that needs FFmpeg or measurements of the media, so it runs as a job.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ClipTool {
    /// Name in the shared library.
    pub name: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub needs: Needs,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Needs {
    /// A video that is shown in the picture.
    Picture,
    /// The same, or an image.
    Visible,
    Sound,
    /// Something on an audio track.
    Music,
    Either,
    SlowMotion,
}

const fn tool(
    name: &'static str,
    label: &'static str,
    hint: &'static str,
    needs: Needs,
) -> ClipTool {
    ClipTool {
        name,
        label,
        hint,
        needs,
    }
}

pub const TOOLS: [ClipTool; 12] = [
    tool(
        "follow_speaker",
        "Follow the speaker",
        "Keeps the person who speaks in the picture",
        Needs::Picture,
    ),
    tool(
        "remove_silences",
        "Remove silences",
        "Cuts out pauses and closes the gaps",
        Needs::Sound,
    ),
    tool(
        "split_scenes",
        "Split at scenes",
        "Cuts wherever the picture changes",
        Needs::Picture,
    ),
    tool(
        "enhance_voice",
        "Clear voice",
        "Less noise, more presence, even loudness",
        Needs::Sound,
    ),
    tool(
        "remove_noise",
        "Remove noise",
        "Reduces wind, hum and fans",
        Needs::Sound,
    ),
    tool(
        "normalize_sound",
        "Even loudness",
        "Usual loudness for online videos",
        Needs::Sound,
    ),
    tool(
        "duck_music",
        "Lower under speech",
        "Gets quiet while somebody speaks",
        Needs::Music,
    ),
    tool(
        "mark_beats",
        "Mark beats",
        "Adds a marker for every beat",
        Needs::Music,
    ),
    tool(
        "stabilize",
        "Stabilise",
        "Calms down shaky footage",
        Needs::Picture,
    ),
    tool("reverse", "Reverse", "Plays backwards", Needs::Either),
    tool(
        "freeze_frame",
        "Freeze frame",
        "Holds the picture at the playhead",
        Needs::Picture,
    ),
    tool(
        "smooth_slow_motion",
        "Smooth slow motion",
        "Calculates pictures in between. Takes long",
        Needs::SlowMotion,
    ),
];

/// Also for images, and with its own place in the settings.
pub const HIDE_FACES: ClipTool = tool(
    "hide_faces",
    "Hide all faces",
    "Finds every face and blurs it wherever it moves",
    Needs::Visible,
);

impl Session {
    /// Selects one clip, or nothing with an empty id.
    pub fn select(self, id: &str) {
        self.group.set(Vec::new());
        self.selected.set(id.to_string());
    }

    /// Changes what is selected to exactly these clips.
    pub fn select_many(self, ids: Vec<String>) {
        let first = ids.first().cloned().unwrap_or_default();
        self.group.set(ids);
        self.selected.set(first);
    }

    /// Adds a clip to the selection or takes it out again.
    pub fn toggle_selected(self, id: &str) {
        let mut ids = self.selection.get_untracked();
        match ids.iter().position(|i| i == id) {
            Some(i) => {
                ids.remove(i);
            }
            None => ids.insert(0, id.to_string()),
        }
        self.select_many(ids);
    }

    pub fn select_all(self) {
        let ids = self.sequence.with_untracked(|s| {
            let clips = s.tracks.iter().filter(|t| !t.locked).flat_map(|t| &t.clips);
            clips.map(|c| c.id.clone()).collect()
        });
        self.select_many(ids);
    }

    /// The selected clips in the order of the timeline.
    pub fn selected_clips(self) -> Vec<Placed> {
        let ids = self.selection.get_untracked();
        self.sequence.with_untracked(|s| {
            let mut clips = Vec::new();
            for track in &s.tracks {
                let chosen = track.clips.iter().filter(|c| ids.contains(&c.id));
                clips.extend(chosen.map(|c| Placed {
                    track_id: track.id.clone(),
                    kind: track.kind,
                    clip: c.clone(),
                }));
            }
            clips
        })
    }

    /// One edit for all selected clips of the same type as the main one.
    pub fn for_selected(self, edit: impl Fn(&Clip) -> Command) -> Option<Command> {
        let main = self.clip.get_untracked()?;
        let kind = std::mem::discriminant(&main.content);
        let mut commands: Vec<Command> = self
            .selected_clips()
            .iter()
            .filter(|p| std::mem::discriminant(&p.clip.content) == kind)
            .map(|p| edit(&p.clip))
            .collect();
        if commands.len() > 1 {
            return Some(Command::batch("Change clips", commands));
        }
        commands.pop()
    }

    fn apply_all(self, label: &str, mut commands: Vec<Command>) -> bool {
        match commands.len() {
            0 => false,
            1 => self.apply(commands.remove(0)),
            _ => self.apply(Command::batch(label, commands)),
        }
    }

    pub fn split(self) {
        let at_ms = self.playhead.get_untracked();
        let commands = self
            .clips_at_playhead()
            .into_iter()
            .map(|c| Command::SplitClip {
                clip_id: c.id,
                at_ms,
                new_clip_id: String::new(),
            })
            .collect();
        self.apply_all("Split", commands);
    }

    /// Cuts off what is before or after the playhead.
    pub fn trim_to_playhead(self, start: bool) {
        let at = self.playhead.get_untracked();
        let commands = self
            .clips_at_playhead()
            .into_iter()
            .map(|c| Command::TrimClip {
                start_ms: if start { at } else { c.start_ms },
                duration_ms: if start {
                    c.end_ms() - at
                } else {
                    at - c.start_ms
                },
                clip_id: c.id,
            })
            .collect();
        self.apply_all("Trim", commands);
    }

    /// The selected clips that the playhead is in. If there are none, the one on the lowest track.
    fn clips_at_playhead(self) -> Vec<Clip> {
        let at = self.playhead.get_untracked();
        let inside = |c: &Clip| c.start_ms < at && c.end_ms() > at;
        let mut clips: Vec<Clip> = self.selected_clips().into_iter().map(|p| p.clip).collect();
        clips.retain(inside);
        if clips.is_empty() {
            clips.extend(self.sequence.with_untracked(|s| {
                let open = s.tracks.iter().filter(|t| !t.locked);
                open.flat_map(|t| &t.clips).find(|c| inside(c)).cloned()
            }));
        }
        clips
    }

    pub fn delete(self, ripple: bool) {
        let mut clips = self.selected_clips();
        // From the end, so that closing a gap does not get in the way of the next one.
        clips.sort_by_key(|p| -p.clip.start_ms);
        let commands = clips
            .into_iter()
            .map(|p| Command::RemoveClip {
                clip_id: p.clip.id,
                ripple,
            })
            .collect();
        if self.apply_all("Delete clips", commands) {
            self.select("");
        }
    }

    pub fn duplicate(self) {
        let clips = self.selected_clips();
        if let [Placed { track_id, clip, .. }] = &clips[..] {
            let start = self.sequence.with_untracked(|s| {
                let track = s.track(track_id)?;
                Some(track.free_start(clip.end_ms(), clip.duration_ms, None))
            });
            let copy = Clip {
                id: new_id("clip"),
                start_ms: start.unwrap_or(clip.end_ms()),
                ..clip.clone()
            };
            let id = copy.id.clone();
            let track_id = track_id.clone();
            if self.apply(Command::AddClip {
                track_id,
                clip: copy,
            }) {
                self.select(&id);
            }
            return;
        }
        let end = clips.iter().map(|p| p.clip.end_ms()).max().unwrap_or(0);
        self.insert_copies(&clips, end);
    }

    /// Returns whether there was something to copy.
    pub fn copy(self) -> bool {
        let clips = self.selected_clips();
        let some = !clips.is_empty();
        if some {
            self.clipboard.set(clips);
        }
        some
    }

    pub fn cut(self) {
        self.copy();
        self.delete(false);
    }

    pub fn paste(self) {
        let at = self.playhead.get_untracked();
        self.clipboard
            .with_untracked(|clips| self.insert_copies(clips, at));
    }

    fn insert_copies(self, clips: &[Placed], at: Ms) {
        if clips.is_empty() {
            return;
        }
        let sequence = self.sequence.get_untracked();
        let (command, ids) = arrange::paste(&sequence, clips, at);
        if self.apply(command) {
            self.select_many(ids);
        }
    }

    /// Gives the selected clips the colours, key and mask of the copied one.
    pub fn paste_look(self) {
        let Some(from) = self.clipboard.with_untracked(|c| c.first().cloned()) else {
            return;
        };
        let from = from.clip;
        let e = from.effects.clone();
        let patch = EffectsPatch {
            brightness: Some(e.brightness),
            contrast: Some(e.contrast),
            saturation: Some(e.saturation),
            hue: Some(e.hue),
            blur: Some(e.blur),
            temperature: Some(e.temperature),
            tint: Some(e.tint),
            shadows: Some(e.shadows),
            highlights: Some(e.highlights),
            fade: Some(e.fade),
            sharpen: Some(e.sharpen),
            vignette: Some(e.vignette),
            curves: Some(e.curves),
            wheels: Some(e.wheels),
            lut: Some(e.lut),
            lut_strength: Some(e.lut_strength),
            blend: Some(e.blend),
        };
        let commands = self
            .selected_clips()
            .into_iter()
            .flat_map(|p| {
                let c = p.clip;
                [
                    Command::SetEffects {
                        clip_id: c.id.clone(),
                        patch: patch.clone(),
                    },
                    Command::SetKey {
                        clip_id: c.id.clone(),
                        key: from.key.clone(),
                    },
                    Command::SetMask {
                        clip_id: c.id,
                        mask: from.mask.clone(),
                    },
                ]
            })
            .collect();
        self.apply_all("Paste look", commands);
    }

    pub fn add_marker(self) {
        let count = self.sequence.with_untracked(|s| s.markers.len());
        self.apply(Command::AddMarker {
            sequence_id: self.sequence.with_untracked(|s| s.id.clone()),
            marker: Marker::new(
                self.playhead.get_untracked(),
                format!("Marker {}", count + 1),
            ),
        });
    }

    /// Moves the playhead to the next or previous cut or marker.
    pub fn jump(self, forward: bool) {
        let at = self.playhead.get_untracked();
        let target = self.sequence.with_untracked(|s| {
            let clips = s.tracks.iter().flat_map(|t| &t.clips);
            let cuts = clips.flat_map(|c| [c.start_ms, c.end_ms()]);
            let points = cuts.chain(s.markers.iter().map(|m| m.at_ms));
            if forward {
                points.filter(|p| *p > at).min()
            } else {
                points.filter(|p| *p < at).max()
            }
        });
        if let Some(target) = target {
            self.seek(target);
        }
    }

    pub fn detach_audio(self) {
        self.arrange(arrange::detach_audio);
    }

    pub fn blur_background(self) {
        self.arrange(arrange::blurred_background);
    }

    fn arrange(self, edit: fn(&rustycut::Project, &str) -> Result<Command, rustycut::EditError>) {
        let id = self.selected.get_untracked();
        match self.project.with_untracked(|p| edit(p, &id)) {
            Ok(command) => {
                self.apply(command);
            }
            Err(e) => self.toasts.error(e.to_string()),
        }
    }

    /// Whether a tool makes sense for the selected clip.
    pub fn can_use(self, needs: Needs) -> bool {
        let Some(clip) = self.clip.get() else {
            return false;
        };
        let ClipContent::Media(media) = &clip.content else {
            return false;
        };
        let on_audio_track = self.sequence.with(|s| {
            let mut tracks = s.tracks.iter();
            tracks.any(|t| t.kind == TrackKind::Audio && t.clips.iter().any(|c| c.id == clip.id))
        });
        self.project.with(|p| {
            let Some(asset) = p.asset(&media.asset_id).filter(|a| !a.missing) else {
                return false;
            };
            let picture = asset.kind == AssetKind::Video && !on_audio_track;
            match needs {
                Needs::Picture => picture,
                Needs::Visible => asset.kind.is_visible() && !on_audio_track,
                Needs::Sound => asset.has_audio && !clip.audio.muted,
                Needs::Music => on_audio_track,
                Needs::Either => asset.kind != AssetKind::Image,
                Needs::SlowMotion => picture && media.speed < 1.0,
            }
        })
    }

    pub fn use_tool(self, tool: ClipTool) {
        let mut options = json!({"tool": tool.name, "clip_id": self.selected.get_untracked()});
        if tool.name == "freeze_frame" {
            let at = self.playhead.get_untracked();
            let clip = self.clip.get_untracked();
            // Without a playhead inside the clip, hold its first picture.
            let inside = clip.is_some_and(|c| (c.start_ms..c.end_ms()).contains(&at));
            let start = self
                .clip
                .with_untracked(|c| c.as_ref().map_or(0, |c| c.start_ms));
            options["at_ms"] = json!(if inside { at } else { start });
        }
        self.run_tool(tool.label, options);
    }

    /// Runs a tool in the background and applies its result as one edit.
    pub fn run_tool(self, label: &'static str, options: Value) {
        if let Some(running) = self.tool.running() {
            self.toasts
                .info(format!("Please wait for \"{running}\" to finish"));
            return;
        }
        self.tool.begin(label);
        let clip_id = options["clip_id"].as_str().unwrap_or_default().to_string();
        // Only this one changes a whole sequence. The others add a new one.
        let arranged = (options["tool"] == "place_facecam").then(|| {
            options["sequence_id"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        });
        let subject = move || {
            let found = self.project.try_with_untracked(|p| {
                let clip = p.find_clip(&clip_id)?.2.clone();
                let asset = clip.media().and_then(|m| p.asset(&m.asset_id));
                let hidden = asset.map(|a| a.hidden_areas.clone());
                Some((clip, hidden))
            });
            let (clip, hidden) = found.flatten()?;
            Some((
                hidden,
                clip.start_ms,
                clip.duration_ms,
                clip.content,
                clip.keyframes,
            ))
        };
        let sequence = move || {
            let id = arranged.as_ref()?;
            let project = self.project.try_get_untracked()?;
            project.sequence(id).cloned()
        };
        let before = (subject(), sequence());
        spawn_local(async move {
            match self.run_job("clip_tool", options, self.tool).await {
                Ok(_) if (subject(), sequence()) != before => {
                    let text = "this was changed in the meantime. Please try again.";
                    self.toasts.error(format!("{label}: {text}"));
                }
                Ok(result) => {
                    if self.apply_result(&result).await {
                        let command = serde_json::from_value::<Command>(result["command"].clone());
                        if let Some(id) = command.iter().flat_map(added_sequences).next() {
                            self.select_sequence(&id);
                        }
                        self.toasts.info(format!("{label}: done"));
                    }
                }
                Err(e) => self.explain_failure(label, &e),
            }
        });
    }

    /// Applies the edit that a job returned. New files have to arrive first.
    pub async fn apply_result(self, result: &Value) -> bool {
        let Ok(Some(command)) =
            serde_json::from_value::<Option<Command>>(result["command"].clone())
        else {
            return false;
        };
        let assets = result["assets"].as_array().cloned().unwrap_or_default();
        for _ in 0..150 {
            let all = self.project.try_with_untracked(|p| {
                let known = |a: &Value| a["id"].as_str().is_some_and(|id| p.asset(id).is_some());
                assets.iter().all(known)
            });
            match all {
                Some(true) => return self.apply(command),
                Some(false) => TimeoutFuture::new(100).await,
                None => return false,
            }
        }
        self.toasts
            .error("The new file did not arrive. Look in the media list and try again.");
        false
    }
}
