//! Every edit is a [`Command`]. Applying one is deterministic and returns the command that undoes
//! it, which is what makes undo, collaboration and AI editing share a single code path.

use crate::evaluate::played;
use crate::look::KeyPlan;
use crate::model::*;
use crate::skills::{self, Skill};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum EditError {
    #[error("{0} not found: {1}")]
    NotFound(&'static str, String),
    #[error("track \"{0}\" is locked")]
    Locked(String),
    #[error("clip would overlap {other} ({from}-{to} ms) on track \"{track}\"")]
    Overlap {
        other: String,
        from: Ms,
        to: Ms,
        track: String,
    },
    #[error("{0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, EditError>;

fn invalid<T>(message: impl Into<String>) -> Result<T> {
    Err(EditError::Invalid(message.into()))
}

const MAX_BATCH: usize = 5_000;
const MAX_TEXT: usize = 2_000;
const MAX_MARKERS: usize = 2_000;
const MAX_CURVE_POINTS: usize = 16;
/// How many areas of a picture can be hidden at the same moment.
pub(crate) const MAX_HIDDEN: usize = 128;
const MAX_HIDDEN_POINTS: usize = 100_000;
const MAX_DURATION: Ms = 24 * 60 * 60 * 1000;
/// Container durations are rounded, so allow clips to run slightly past the reported end.
const SOURCE_SLACK_MS: f64 = 60.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
// Commands are short-lived, so their size does not matter.
#[allow(clippy::large_enum_variant)]
pub enum Command {
    /// Apply several commands as one undoable step. Either all of them succeed or none do.
    Batch {
        #[serde(default)]
        label: String,
        commands: Vec<Command>,
    },
    /// Rename the project.
    RenameProject { name: String },
    /// Register a media file that is already in the project folder.
    AddAsset { asset: Asset },
    /// Replace the stored details of a media file. Its hidden areas and its facecam stay as they are.
    UpdateAsset { asset: Asset },
    /// Replace all hidden areas of a media file.
    SetHidden {
        asset_id: String,
        areas: Vec<HiddenArea>,
    },
    /// Say where the camera of the person is in a video, or that there is none with null.
    SetFacecam {
        asset_id: String,
        facecam: Option<Facecam>,
    },
    /// Forget a media file. It must not be used by any clip.
    RemoveAsset { asset_id: String },
    /// Add a sequence (a separate timeline in the same project). Without an index it goes to the
    /// end. The sequence with index 0 is the main video.
    AddSequence {
        sequence: Sequence,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    /// Remove a sequence. The last one cannot be removed.
    RemoveSequence { sequence_id: String },
    /// Change the name, size, frame rate or background of a sequence.
    UpdateSequence {
        sequence_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fps: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        background: Option<String>,
    },
    /// Add a marker to the timeline of a sequence.
    AddMarker { sequence_id: String, marker: Marker },
    /// Move, rename or recolour a marker.
    UpdateMarker {
        marker_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<Ms>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    /// Remove a marker.
    RemoveMarker { marker_id: String },
    /// Add a track. Without an index it goes on top.
    AddTrack {
        sequence_id: String,
        track: Track,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    /// Remove a track and everything on it.
    RemoveTrack { track_id: String },
    /// Rename, mute, hide or lock a track.
    UpdateTrack {
        track_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        muted: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hidden: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        locked: Option<bool>,
    },
    /// Change the drawing order. Index 0 is the bottom.
    MoveTrack { track_id: String, index: usize },
    /// Put a video, image, audio, text or shape clip on a track. It must not overlap other clips.
    AddClip { track_id: String, clip: Clip },
    /// Remove a clip. With ripple, later clips on the track move left to close the gap.
    RemoveClip {
        clip_id: String,
        #[serde(default)]
        ripple: bool,
    },
    /// Move a clip in time and optionally to another track.
    MoveClip {
        clip_id: String,
        start_ms: Ms,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        track_id: Option<String>,
    },
    /// Change where a clip starts and how long it is. Moving the start also moves the source
    /// position, so the picture at a given time stays the same.
    TrimClip {
        clip_id: String,
        start_ms: Ms,
        duration_ms: Ms,
    },
    /// Cut a clip in two at a timeline position.
    SplitClip {
        clip_id: String,
        at_ms: Ms,
        /// Id for the right half. Leave empty to have one assigned.
        #[serde(default)]
        new_clip_id: String,
    },
    /// Join a clip with the clip that continues it. This is the reverse of a split.
    JoinClip {
        clip_id: String,
        next_clip_id: String,
    },
    /// Move, scale, rotate, crop, flip or change the opacity of a clip on the canvas. This stays the
    /// same for the whole clip. For a zoom or another movement over time, use set_motion.
    SetTransform {
        clip_id: String,
        patch: TransformPatch,
    },
    /// Change colours, blur, sharpness, vignette or the blend mode. Black and white is saturation 0.
    SetEffects {
        clip_id: String,
        patch: EffectsPatch,
    },
    /// Make one colour of a video or image transparent (green screen), or stop doing so with null.
    SetKey {
        clip_id: String,
        key: Option<ChromaKey>,
    },
    /// Show only the part of a clip inside a shape, or everything again with null.
    SetMask { clip_id: String, mask: Option<Mask> },
    /// Use the colours, blur and sharpness of a clip only inside a shape, or everywhere again with
    /// null. The rest of the picture stays visible without them.
    SetLookArea { clip_id: String, area: Option<Mask> },
    /// Change volume, mute or audio fades.
    SetAudio { clip_id: String, patch: AudioPatch },
    /// Change the wording or style of a text clip.
    SetText { clip_id: String, patch: TextPatch },
    /// Change a shape clip.
    SetShape { clip_id: String, patch: ShapePatch },
    /// Change how a media clip fits the canvas, or which part of the source it shows.
    SetMedia { clip_id: String, patch: MediaPatch },
    /// Change playback speed. The clip gets shorter or longer and later clips on the track move
    /// along with it.
    SetSpeed {
        clip_id: String,
        speed: f64,
        /// Leave empty to calculate it from the speed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<Ms>,
    },
    /// Fade the picture in from, or out to, what is underneath.
    SetFades {
        clip_id: String,
        fade_in_ms: Ms,
        fade_out_ms: Ms,
    },
    /// Set how a clip enters, or remove the transition with null.
    SetTransition {
        clip_id: String,
        transition: Option<Transition>,
    },
    /// Set how a clip leaves, or remove the animation with null.
    SetExit {
        clip_id: String,
        exit: Option<Transition>,
    },
    /// Replace all keyframes of a clip, for movements that set_motion does not have.
    SetKeyframes {
        clip_id: String,
        keyframes: Vec<Keyframe>,
    },
    /// Store reusable instructions in the project, or replace the ones with the same name. Only do
    /// this when the user asks to remember a style or a way of working.
    SaveSkill { skill: Skill },
    /// Remove a skill that was stored in the project.
    RemoveSkill { name: String },
}

impl Command {
    pub fn batch(label: impl Into<String>, commands: Vec<Command>) -> Self {
        Command::Batch {
            label: label.into(),
            commands,
        }
    }

    /// Assigns missing ids. Do this once, before the command is shared with other replicas.
    pub fn assign_ids(&mut self) {
        fn fill(id: &mut String, prefix: &str) {
            if id.is_empty() {
                *id = new_id(prefix);
            }
        }
        fn fill_track(track: &mut Track) {
            fill(&mut track.id, "trk");
            for clip in &mut track.clips {
                fill(&mut clip.id, "clip");
            }
        }
        match self {
            Command::Batch { commands, .. } => commands.iter_mut().for_each(Command::assign_ids),
            Command::AddAsset { asset } => {
                fill(&mut asset.id, "ast");
                asset
                    .hidden_areas
                    .iter_mut()
                    .for_each(|a| fill(&mut a.id, "hid"));
            }
            Command::SetHidden { areas, .. } => {
                areas.iter_mut().for_each(|a| fill(&mut a.id, "hid"));
            }
            Command::AddSequence { sequence, .. } => {
                fill(&mut sequence.id, "seq");
                sequence.tracks.iter_mut().for_each(fill_track);
                for marker in &mut sequence.markers {
                    fill(&mut marker.id, "mrk");
                }
            }
            Command::AddMarker { marker, .. } => fill(&mut marker.id, "mrk"),
            Command::AddTrack { track, .. } => fill_track(track),
            Command::AddClip { clip, .. } => fill(&mut clip.id, "clip"),
            Command::SplitClip { new_clip_id, .. } => fill(new_clip_id, "clip"),
            _ => {}
        }
    }
}

/// Whether a clip has to fit its source file.
#[derive(Clone, Copy, PartialEq)]
enum Source {
    Check,
    /// Files can be replaced by shorter ones at any time. A clip that has become too long shows its
    /// last frame, and it must still be possible to open the project and to move the clip.
    Trust,
}

/// Cuts a clip in two at a position inside it.
pub(crate) fn split(clip: &Clip, at_ms: Ms, new_id: &str) -> (Clip, Clip) {
    let left_len = at_ms - clip.start_ms;
    let mut right = clip.clone();
    right.id = new_id.to_string();
    right.start_ms = at_ms;
    right.duration_ms = clip.duration_ms - left_len;
    right.transition = None;
    right.fade_in_ms = 0;
    right.audio.fade_in_ms = 0;
    shift_source(&mut right, left_len);
    let mut left = clip.clone();
    left.duration_ms = left_len;
    left.exit = None;
    left.fade_out_ms = 0;
    left.audio.fade_out_ms = 0;
    (left, right)
}

impl Project {
    /// Checks a project that was read from a file or sent by somebody else, which can contain
    /// anything.
    pub fn checked(self) -> Result<Project> {
        let mut project = Project {
            assets: Vec::new(),
            sequences: Vec::new(),
            skills: Vec::new(),
            ..self
        };
        check_name(&project.name)?;
        for skill in self.skills {
            project.apply(&Command::SaveSkill { skill })?;
        }
        for asset in self.assets {
            project.apply(&Command::AddAsset { asset })?;
        }
        for sequence in self.sequences {
            project.apply(&Command::AddSequence {
                sequence,
                index: None,
            })?;
        }
        if project.sequences.is_empty() {
            return invalid("the project has no sequences");
        }
        Ok(project)
    }

    /// Applies a command and returns its inverse. On error the project is unchanged.
    pub fn apply(&mut self, command: &Command) -> Result<Command> {
        if let Command::Batch { label, commands } = command {
            if commands.len() > MAX_BATCH {
                return invalid(format!("a batch can hold at most {MAX_BATCH} commands"));
            }
            let mut next = self.clone();
            let mut inverse = Vec::with_capacity(commands.len());
            for c in commands {
                inverse.push(next.apply(c)?);
            }
            inverse.reverse();
            *self = next;
            return Ok(Command::batch(label.clone(), inverse));
        }
        self.apply_single(command)
    }

    fn apply_single(&mut self, command: &Command) -> Result<Command> {
        match command {
            Command::Batch { .. } => unreachable!("handled in apply"),
            Command::RenameProject { name } => {
                check_name(name)?;
                Ok(Command::RenameProject {
                    name: std::mem::replace(&mut self.name, name.clone()),
                })
            }
            Command::AddAsset { asset } => {
                check_asset(asset)?;
                if self
                    .assets
                    .iter()
                    .any(|a| a.id == asset.id || a.path == asset.path)
                {
                    return invalid(format!("{} is already in the project", asset.path));
                }
                self.assets.push(asset.clone());
                Ok(Command::RemoveAsset {
                    asset_id: asset.id.clone(),
                })
            }
            Command::UpdateAsset { asset } => {
                check_asset(asset)?;
                if self
                    .assets
                    .iter()
                    .any(|a| a.id != asset.id && a.path == asset.path)
                {
                    return invalid(format!("{} is already in the project", asset.path));
                }
                let slot = self
                    .assets
                    .iter_mut()
                    .find(|a| a.id == asset.id)
                    .ok_or_else(|| EditError::NotFound("asset", asset.id.clone()))?;
                let asset = Asset {
                    hidden_areas: slot.hidden_areas.clone(),
                    facecam: slot.facecam,
                    ..asset.clone()
                };
                Ok(Command::UpdateAsset {
                    asset: std::mem::replace(slot, asset),
                })
            }
            Command::SetHidden { asset_id, areas } => {
                check_hidden(areas)?;
                let asset = self
                    .assets
                    .iter_mut()
                    .find(|a| a.id == *asset_id)
                    .ok_or_else(|| EditError::NotFound("asset", asset_id.clone()))?;
                if !asset.kind.is_visible() && !areas.is_empty() {
                    return invalid("only videos and pictures can have hidden areas");
                }
                Ok(Command::SetHidden {
                    asset_id: asset_id.clone(),
                    areas: std::mem::replace(&mut asset.hidden_areas, areas.clone()),
                })
            }
            Command::SetFacecam { asset_id, facecam } => {
                check_facecam(facecam.as_ref())?;
                let asset = self
                    .assets
                    .iter_mut()
                    .find(|a| a.id == *asset_id)
                    .ok_or_else(|| EditError::NotFound("asset", asset_id.clone()))?;
                if !asset.kind.is_visible() && facecam.is_some() {
                    return invalid("only videos and pictures can have a facecam");
                }
                Ok(Command::SetFacecam {
                    asset_id: asset_id.clone(),
                    facecam: std::mem::replace(&mut asset.facecam, *facecam),
                })
            }
            Command::RemoveAsset { asset_id } => {
                let index = self
                    .assets
                    .iter()
                    .position(|a| a.id == *asset_id)
                    .ok_or_else(|| EditError::NotFound("asset", asset_id.clone()))?;
                let used = self
                    .sequences
                    .iter()
                    .flat_map(|s| &s.tracks)
                    .flat_map(|t| &t.clips)
                    .filter(|c| c.uses(asset_id))
                    .count();
                if used > 0 {
                    return invalid(format!(
                        "{} is used by {used} clip(s); remove them first",
                        self.assets[index].name
                    ));
                }
                Ok(Command::AddAsset {
                    asset: self.assets.remove(index),
                })
            }
            Command::AddSequence { sequence, index } => {
                check_id(&sequence.id)?;
                if self.sequence(&sequence.id).is_some() {
                    return invalid("a sequence with this id already exists");
                }
                check_sequence(sequence)?;
                for track in &sequence.tracks {
                    self.check_new_track(track)?;
                }
                let mut ids: Vec<&str> = sequence
                    .tracks
                    .iter()
                    .flat_map(|t| {
                        std::iter::once(t.id.as_str()).chain(t.clips.iter().map(|c| c.id.as_str()))
                    })
                    .chain(sequence.markers.iter().map(|m| m.id.as_str()))
                    .collect();
                let total = ids.len();
                ids.sort_unstable();
                ids.dedup();
                if ids.len() != total {
                    return invalid("ids inside the sequence are not unique");
                }
                let index = index.unwrap_or(usize::MAX).min(self.sequences.len());
                self.sequences.insert(index, sequence.clone());
                Ok(Command::RemoveSequence {
                    sequence_id: sequence.id.clone(),
                })
            }
            Command::RemoveSequence { sequence_id } => {
                if self.sequences.len() == 1 {
                    return invalid("the last sequence cannot be removed");
                }
                let index = self
                    .sequences
                    .iter()
                    .position(|s| s.id == *sequence_id)
                    .ok_or_else(|| EditError::NotFound("sequence", sequence_id.clone()))?;
                Ok(Command::AddSequence {
                    sequence: self.sequences.remove(index),
                    index: Some(index),
                })
            }
            Command::UpdateSequence {
                sequence_id,
                name,
                width,
                height,
                fps,
                background,
            } => {
                let seq = self
                    .sequences
                    .iter_mut()
                    .find(|s| s.id == *sequence_id)
                    .ok_or_else(|| EditError::NotFound("sequence", sequence_id.clone()))?;
                let mut next = seq.clone();
                let inverse = Command::UpdateSequence {
                    sequence_id: sequence_id.clone(),
                    name: swap(&mut next.name, name),
                    width: swap(&mut next.width, width),
                    height: swap(&mut next.height, height),
                    fps: swap(&mut next.fps, fps),
                    background: swap(&mut next.background, background),
                };
                check_sequence(&next)?;
                *seq = next;
                Ok(inverse)
            }
            Command::AddMarker {
                sequence_id,
                marker,
            } => {
                if self.locate_marker(&marker.id).is_ok() {
                    return invalid(format!("marker id {} is already used", marker.id));
                }
                self.edit_markers(sequence_id, |markers| markers.push(marker.clone()))?;
                Ok(Command::RemoveMarker {
                    marker_id: marker.id.clone(),
                })
            }
            Command::UpdateMarker {
                marker_id,
                at_ms,
                label,
                color,
            } => {
                let (s, m) = self.locate_marker(marker_id)?;
                let mut marker = self.sequences[s].markers[m].clone();
                let inverse = Command::UpdateMarker {
                    marker_id: marker_id.clone(),
                    at_ms: swap(&mut marker.at_ms, at_ms),
                    label: swap(&mut marker.label, label),
                    color: swap(&mut marker.color, color),
                };
                let sequence = self.sequences[s].id.clone();
                self.edit_markers(&sequence, |markers| markers[m] = marker)?;
                Ok(inverse)
            }
            Command::RemoveMarker { marker_id } => {
                let (s, m) = self.locate_marker(marker_id)?;
                Ok(Command::AddMarker {
                    sequence_id: self.sequences[s].id.clone(),
                    marker: self.sequences[s].markers.remove(m),
                })
            }
            Command::AddTrack {
                sequence_id,
                track,
                index,
            } => {
                self.check_new_track(track)?;
                let seq = self
                    .sequences
                    .iter_mut()
                    .find(|s| s.id == *sequence_id)
                    .ok_or_else(|| EditError::NotFound("sequence", sequence_id.clone()))?;
                let index = index.unwrap_or(seq.tracks.len()).min(seq.tracks.len());
                seq.tracks.insert(index, track.clone());
                Ok(Command::RemoveTrack {
                    track_id: track.id.clone(),
                })
            }
            Command::RemoveTrack { track_id } => {
                let (s, t) = self.locate_track(track_id)?;
                if self.sequences[s].tracks[t].locked {
                    return Err(EditError::Locked(self.sequences[s].tracks[t].name.clone()));
                }
                let track = self.sequences[s].tracks.remove(t);
                Ok(Command::AddTrack {
                    sequence_id: self.sequences[s].id.clone(),
                    track,
                    index: Some(t),
                })
            }
            Command::UpdateTrack {
                track_id,
                name,
                muted,
                hidden,
                locked,
            } => {
                if let Some(n) = name {
                    check_name(n)?;
                }
                let (s, t) = self.locate_track(track_id)?;
                let track = &mut self.sequences[s].tracks[t];
                Ok(Command::UpdateTrack {
                    track_id: track_id.clone(),
                    name: swap(&mut track.name, name),
                    muted: swap(&mut track.muted, muted),
                    hidden: swap(&mut track.hidden, hidden),
                    locked: swap(&mut track.locked, locked),
                })
            }
            Command::MoveTrack { track_id, index } => {
                let (s, t) = self.locate_track(track_id)?;
                let tracks = &mut self.sequences[s].tracks;
                let track = tracks.remove(t);
                let index = (*index).min(tracks.len());
                tracks.insert(index, track);
                Ok(Command::MoveTrack {
                    track_id: track_id.clone(),
                    index: t,
                })
            }
            Command::AddClip { track_id, clip } => {
                let (s, t) = self.locate_track(track_id)?;
                self.check_new_clip_id(&clip.id)?;
                self.check_clip(clip, self.sequences[s].tracks[t].kind, Source::Check)?;
                insert_clip(&mut self.sequences[s].tracks[t], clip.clone())?;
                Ok(Command::RemoveClip {
                    clip_id: clip.id.clone(),
                    ripple: false,
                })
            }
            Command::RemoveClip { clip_id, ripple } => {
                let (s, t, c) = self.locate_unlocked(clip_id)?;
                let track = &mut self.sequences[s].tracks[t];
                let clip = track.clips.remove(c);
                let mut inverse = Vec::new();
                if *ripple {
                    for later in &mut track.clips[c..] {
                        inverse.push(Command::MoveClip {
                            clip_id: later.id.clone(),
                            start_ms: later.start_ms,
                            track_id: None,
                        });
                        later.start_ms -= clip.duration_ms;
                    }
                    inverse.reverse();
                }
                let add = Command::AddClip {
                    track_id: track.id.clone(),
                    clip,
                };
                if inverse.is_empty() {
                    return Ok(add);
                }
                inverse.push(add);
                Ok(Command::batch("Restore clip", inverse))
            }
            Command::MoveClip {
                clip_id,
                start_ms,
                track_id,
            } => {
                let (s, t, c) = self.locate_unlocked(clip_id)?;
                let target = match track_id {
                    Some(id) => {
                        let (ts, tt) = self.locate_track(id)?;
                        if ts != s {
                            return invalid("a clip can only move within its own sequence");
                        }
                        tt
                    }
                    None => t,
                };
                let mut clip = self.sequences[s].tracks[t].clips[c].clone();
                let old_start = clip.start_ms;
                clip.start_ms = *start_ms;
                self.check_clip(&clip, self.sequences[s].tracks[target].kind, Source::Trust)?;
                check_space(&self.sequences[s].tracks[target], &clip)?;
                let old_track = self.sequences[s].tracks[t].id.clone();
                self.sequences[s].tracks[t].clips.remove(c);
                insert_clip(&mut self.sequences[s].tracks[target], clip)?;
                Ok(Command::MoveClip {
                    clip_id: clip_id.clone(),
                    start_ms: old_start,
                    track_id: Some(old_track),
                })
            }
            Command::TrimClip {
                clip_id,
                start_ms,
                duration_ms,
            } => self.edit_clip(clip_id, |clip| {
                let inverse = Command::TrimClip {
                    clip_id: clip_id.clone(),
                    start_ms: clip.start_ms,
                    duration_ms: clip.duration_ms,
                };
                shift_source(clip, *start_ms - clip.start_ms);
                clip.start_ms = *start_ms;
                clip.duration_ms = *duration_ms;
                Ok(inverse)
            }),
            Command::SplitClip {
                clip_id,
                at_ms,
                new_clip_id,
            } => {
                self.check_new_clip_id(new_clip_id)?;
                let (s, t, c) = self.locate_unlocked(clip_id)?;
                let clip = &self.sequences[s].tracks[t].clips[c];
                if *at_ms <= clip.start_ms || *at_ms >= clip.end_ms() {
                    return invalid(format!(
                        "split position {at_ms} is outside the clip ({}-{} ms)",
                        clip.start_ms,
                        clip.end_ms()
                    ));
                }
                let (left, right) = split(clip, *at_ms, new_clip_id);
                let track = &mut self.sequences[s].tracks[t];
                track.clips[c] = left;
                track.clips.insert(c + 1, right);
                Ok(Command::JoinClip {
                    clip_id: clip_id.clone(),
                    next_clip_id: new_clip_id.clone(),
                })
            }
            Command::JoinClip {
                clip_id,
                next_clip_id,
            } => {
                let (s, t, c) = self.locate_unlocked(clip_id)?;
                let track = &self.sequences[s].tracks[t];
                let left = &track.clips[c];
                let right = match track.clips.get(c + 1) {
                    Some(r) if r.id == *next_clip_id => r.clone(),
                    _ => return invalid("the clips are not next to each other"),
                };
                let mut whole = left.clone();
                whole.duration_ms += right.duration_ms;
                whole.exit = right.exit.clone();
                whole.fade_out_ms = right.fade_out_ms;
                whole.audio.fade_out_ms = right.audio.fade_out_ms;
                // Joining must not throw away what somebody did to one of the halves.
                if split(&whole, right.start_ms, &right.id) != (left.clone(), right.clone()) {
                    return invalid("the two parts were changed since the clip was split");
                }
                let track = &mut self.sequences[s].tracks[t];
                track.clips[c] = whole;
                track.clips.remove(c + 1);
                Ok(Command::SplitClip {
                    clip_id: clip_id.clone(),
                    at_ms: right.start_ms,
                    new_clip_id: next_clip_id.clone(),
                })
            }
            Command::SetTransform { clip_id, patch } => self.edit_clip(clip_id, |clip| {
                Ok(Command::SetTransform {
                    clip_id: clip_id.clone(),
                    patch: patch.apply(&mut clip.transform),
                })
            }),
            Command::SetEffects { clip_id, patch } => self.edit_clip(clip_id, |clip| {
                Ok(Command::SetEffects {
                    clip_id: clip_id.clone(),
                    patch: patch.apply(&mut clip.effects),
                })
            }),
            Command::SetKey { clip_id, key } => self.edit_clip(clip_id, |clip| {
                Ok(Command::SetKey {
                    clip_id: clip_id.clone(),
                    key: std::mem::replace(&mut clip.key, key.clone()),
                })
            }),
            Command::SetLookArea { clip_id, area } => self.edit_clip(clip_id, |clip| {
                Ok(Command::SetLookArea {
                    clip_id: clip_id.clone(),
                    area: std::mem::replace(&mut clip.look_area, area.clone()),
                })
            }),
            Command::SetMask { clip_id, mask } => self.edit_clip(clip_id, |clip| {
                Ok(Command::SetMask {
                    clip_id: clip_id.clone(),
                    mask: std::mem::replace(&mut clip.mask, mask.clone()),
                })
            }),
            Command::SetAudio { clip_id, patch } => self.edit_clip(clip_id, |clip| {
                Ok(Command::SetAudio {
                    clip_id: clip_id.clone(),
                    patch: patch.apply(&mut clip.audio),
                })
            }),
            Command::SetText { clip_id, patch } => {
                self.edit_clip(clip_id, |clip| match &mut clip.content {
                    ClipContent::Text(text) => Ok(Command::SetText {
                        clip_id: clip_id.clone(),
                        patch: patch.apply(text),
                    }),
                    _ => invalid("this clip is not text"),
                })
            }
            Command::SetShape { clip_id, patch } => {
                self.edit_clip(clip_id, |clip| match &mut clip.content {
                    ClipContent::Shape(shape) => Ok(Command::SetShape {
                        clip_id: clip_id.clone(),
                        patch: patch.apply(shape),
                    }),
                    _ => invalid("this clip is not a shape"),
                })
            }
            Command::SetMedia { clip_id, patch } => {
                self.edit_clip(clip_id, |clip| match &mut clip.content {
                    ClipContent::Media(media) => Ok(Command::SetMedia {
                        clip_id: clip_id.clone(),
                        patch: patch.apply(media),
                    }),
                    _ => invalid("this clip has no media file"),
                })
            }
            Command::SetSpeed {
                clip_id,
                speed,
                duration_ms,
            } => self.set_speed(clip_id, *speed, *duration_ms),
            Command::SetFades {
                clip_id,
                fade_in_ms,
                fade_out_ms,
            } => self.edit_clip(clip_id, |clip| {
                Ok(Command::SetFades {
                    clip_id: clip_id.clone(),
                    fade_in_ms: std::mem::replace(&mut clip.fade_in_ms, *fade_in_ms),
                    fade_out_ms: std::mem::replace(&mut clip.fade_out_ms, *fade_out_ms),
                })
            }),
            Command::SetTransition {
                clip_id,
                transition,
            } => self.edit_clip(clip_id, |clip| {
                Ok(Command::SetTransition {
                    clip_id: clip_id.clone(),
                    transition: std::mem::replace(&mut clip.transition, transition.clone()),
                })
            }),
            Command::SetExit { clip_id, exit } => self.edit_clip(clip_id, |clip| {
                Ok(Command::SetExit {
                    clip_id: clip_id.clone(),
                    exit: std::mem::replace(&mut clip.exit, exit.clone()),
                })
            }),
            Command::SetKeyframes { clip_id, keyframes } => self.edit_clip(clip_id, |clip| {
                let mut next = keyframes.clone();
                next.sort_by_key(|k| k.at_ms);
                Ok(Command::SetKeyframes {
                    clip_id: clip_id.clone(),
                    keyframes: std::mem::replace(&mut clip.keyframes, next),
                })
            }),
            Command::SaveSkill { skill } => {
                skill.check()?;
                match self.skills.binary_search_by(|s| s.name.cmp(&skill.name)) {
                    Ok(index) => Ok(Command::SaveSkill {
                        skill: std::mem::replace(&mut self.skills[index], skill.clone()),
                    }),
                    Err(_) if self.skills.len() >= skills::MAX_PER_PROJECT => invalid(format!(
                        "a project can have at most {} skills",
                        skills::MAX_PER_PROJECT
                    )),
                    Err(index) => {
                        self.skills.insert(index, skill.clone());
                        Ok(Command::RemoveSkill {
                            name: skill.name.clone(),
                        })
                    }
                }
            }
            Command::RemoveSkill { name } => {
                let index = self
                    .skills
                    .binary_search_by(|s| s.name.cmp(name))
                    .map_err(|_| EditError::NotFound("skill", name.clone()))?;
                Ok(Command::SaveSkill {
                    skill: self.skills.remove(index),
                })
            }
        }
    }

    fn set_speed(&mut self, clip_id: &str, speed: f64, duration: Option<Ms>) -> Result<Command> {
        if !speed.is_finite() || !(0.1..=10.0).contains(&speed) {
            return invalid("speed must be between 0.1 and 10");
        }
        let (s, t, c) = self.locate_unlocked(clip_id)?;
        let kind = self.sequences[s].tracks[t].kind;
        let mut clip = self.sequences[s].tracks[t].clips[c].clone();
        let old_duration = clip.duration_ms;
        let speeds = |k: &Keyframe| k.property == KeyframeProperty::Speed;
        let has_ramp = clip.keyframes.iter().any(speeds);
        let ClipContent::Media(media) = &mut clip.content else {
            return invalid("only video and audio clips have a speed");
        };
        if has_ramp {
            return invalid("the speed of this clip has keyframes; remove those first");
        }
        let old_speed = std::mem::replace(&mut media.speed, speed);
        clip.duration_ms = duration
            .unwrap_or_else(|| (old_duration as f64 * old_speed / speed).round() as Ms)
            .max(1);
        self.check_clip(&clip, kind, Source::Check)?;
        let delta = clip.duration_ms - old_duration;
        let track = &mut self.sequences[s].tracks[t];
        track.clips[c] = clip;
        for later in &mut track.clips[c + 1..] {
            later.start_ms += delta;
        }
        Ok(Command::SetSpeed {
            clip_id: clip_id.to_string(),
            speed: old_speed,
            duration_ms: Some(old_duration),
        })
    }

    /// Runs an edit on a copy of the clip and stores it only if the result is valid.
    fn edit_clip(
        &mut self,
        clip_id: &str,
        edit: impl FnOnce(&mut Clip) -> Result<Command>,
    ) -> Result<Command> {
        let (s, t, c) = self.locate_unlocked(clip_id)?;
        let mut clip = self.sequences[s].tracks[t].clips[c].clone();
        let inverse = edit(&mut clip)?;
        let track = &self.sequences[s].tracks[t];
        let old = &track.clips[c];
        let same_source = clip.media() == old.media() && clip.duration_ms <= old.duration_ms;
        let source = if same_source {
            Source::Trust
        } else {
            Source::Check
        };
        self.check_clip(&clip, track.kind, source)?;
        check_space(track, &clip)?;
        let track = &mut self.sequences[s].tracks[t];
        track.clips[c] = clip;
        track.clips.sort_by_key(|c| c.start_ms);
        Ok(inverse)
    }

    fn locate_marker(&self, marker_id: &str) -> Result<(usize, usize)> {
        for (s, seq) in self.sequences.iter().enumerate() {
            if let Some(m) = seq.markers.iter().position(|m| m.id == marker_id) {
                return Ok((s, m));
            }
        }
        Err(EditError::NotFound("marker", marker_id.into()))
    }

    fn edit_markers(
        &mut self,
        sequence_id: &str,
        edit: impl FnOnce(&mut Vec<Marker>),
    ) -> Result<()> {
        let seq = self
            .sequences
            .iter_mut()
            .find(|s| s.id == sequence_id)
            .ok_or_else(|| EditError::NotFound("sequence", sequence_id.into()))?;
        let mut markers = seq.markers.clone();
        edit(&mut markers);
        // Everybody needs the same order, even if several markers are at the same place.
        markers.sort_by(|a, b| (a.at_ms, &a.id).cmp(&(b.at_ms, &b.id)));
        check_markers(&markers)?;
        seq.markers = markers;
        Ok(())
    }

    fn locate_track(&self, track_id: &str) -> Result<(usize, usize)> {
        for (s, seq) in self.sequences.iter().enumerate() {
            if let Some(t) = seq.tracks.iter().position(|t| t.id == track_id) {
                return Ok((s, t));
            }
        }
        Err(EditError::NotFound("track", track_id.into()))
    }

    fn locate_unlocked(&self, clip_id: &str) -> Result<(usize, usize, usize)> {
        for (s, seq) in self.sequences.iter().enumerate() {
            for (t, track) in seq.tracks.iter().enumerate() {
                if let Some(c) = track.clips.iter().position(|c| c.id == clip_id) {
                    if track.locked {
                        return Err(EditError::Locked(track.name.clone()));
                    }
                    return Ok((s, t, c));
                }
            }
        }
        Err(EditError::NotFound("clip", clip_id.into()))
    }

    fn check_new_clip_id(&self, id: &str) -> Result<()> {
        check_id(id)?;
        if self.find_clip(id).is_some() {
            return invalid(format!("clip id {id} is already used"));
        }
        Ok(())
    }

    fn check_new_track(&self, track: &Track) -> Result<()> {
        check_id(&track.id)?;
        check_name(&track.name)?;
        if self.locate_track(&track.id).is_ok() {
            return invalid(format!("track id {} is already used", track.id));
        }
        let mut ids: Vec<&str> = track.clips.iter().map(|c| c.id.as_str()).collect();
        ids.sort_unstable();
        if ids.windows(2).any(|w| w[0] == w[1]) {
            return invalid("clip ids on the track are not unique");
        }
        let mut end = 0;
        for clip in &track.clips {
            self.check_new_clip_id(&clip.id)?;
            self.check_clip(clip, track.kind, Source::Trust)?;
            if clip.start_ms < end {
                return invalid("clips on a track must be sorted and must not overlap");
            }
            end = clip.end_ms();
        }
        Ok(())
    }

    fn check_clip(&self, clip: &Clip, track: TrackKind, source: Source) -> Result<()> {
        if clip.start_ms < 0 {
            return invalid("a clip cannot start before 0");
        }
        if clip.duration_ms < 1 || clip.end_ms() > MAX_DURATION {
            return invalid("clip duration is out of range");
        }
        let t = &clip.transform;
        range("x", t.x, -10.0, 10.0)?;
        range("y", t.y, -10.0, 10.0)?;
        range("scale", t.scale, 0.01, 20.0)?;
        range("rotation", t.rotation, -36_000.0, 36_000.0)?;
        range("opacity", t.opacity, 0.0, 1.0)?;
        for (name, v) in [
            ("crop_left", t.crop_left),
            ("crop_right", t.crop_right),
            ("crop_top", t.crop_top),
            ("crop_bottom", t.crop_bottom),
        ] {
            range(name, v, 0.0, 0.95)?;
        }
        if t.crop_left + t.crop_right > 0.95 || t.crop_top + t.crop_bottom > 0.95 {
            return invalid("crop removes the whole picture");
        }
        let e = &clip.effects;
        range("brightness", e.brightness, 0.0, 2.0)?;
        range("contrast", e.contrast, 0.0, 2.0)?;
        range("saturation", e.saturation, 0.0, 2.0)?;
        range("hue", e.hue, -180.0, 180.0)?;
        range("blur", e.blur, 0.0, 100.0)?;
        range("temperature", e.temperature, -1.0, 1.0)?;
        range("tint", e.tint, -1.0, 1.0)?;
        range("shadows", e.shadows, -1.0, 1.0)?;
        range("highlights", e.highlights, -1.0, 1.0)?;
        range("fade", e.fade, 0.0, 1.0)?;
        range("sharpen", e.sharpen, 0.0, 1.0)?;
        range("vignette", e.vignette, 0.0, 1.0)?;
        range("lut_strength", e.lut_strength, 0.0, 1.0)?;
        for v in [e.wheels.lift, e.wheels.gamma, e.wheels.gain].concat() {
            range("a colour wheel", v, -1.0, 1.0)?;
        }
        let c = &e.curves;
        for points in [&c.master, &c.red, &c.green, &c.blue] {
            check_curve(points)?;
        }
        if !e.lut.is_empty() {
            let asset = self.asset(&e.lut);
            let asset = asset.ok_or_else(|| EditError::NotFound("asset", e.lut.clone()))?;
            if asset.kind != AssetKind::Lut {
                return invalid(format!("{} is not a .cube file", asset.name));
            }
        }
        if let Some(key) = &clip.key {
            check_color("key colour", &key.color, false)?;
            range("tolerance", key.tolerance, 0.0, 1.0)?;
            range("softness", key.softness, 0.0, 1.0)?;
            range("spill", key.spill, 0.0, 1.0)?;
            if KeyPlan::new(key).is_none() {
                return invalid("grey, black and white cannot be keyed; choose a colour");
            }
        }
        if clip.is_adjustment() && clip.look_area.is_some() {
            return invalid("an adjustment layer is limited with its mask");
        }
        for mask in [&clip.mask, &clip.look_area].into_iter().flatten() {
            range("mask position", mask.x, -5.0, 5.0)?;
            range("mask position", mask.y, -5.0, 5.0)?;
            range("mask width", mask.width, 0.01, 3.0)?;
            range("mask height", mask.height, 0.01, 3.0)?;
            range("mask rotation", mask.rotation, -36_000.0, 36_000.0)?;
            range("corner_radius", mask.corner_radius, 0.0, 1.0)?;
            range("feather", mask.feather, 0.0, 1.0)?;
        }
        range("volume", clip.audio.volume, 0.0, 2.0)?;
        for v in [
            clip.fade_in_ms,
            clip.fade_out_ms,
            clip.audio.fade_in_ms,
            clip.audio.fade_out_ms,
        ] {
            if !(0..=MAX_DURATION).contains(&v) {
                return invalid("fade length is out of range");
            }
        }
        for tr in [&clip.transition, &clip.exit].into_iter().flatten() {
            if !(1..=10_000).contains(&tr.duration_ms) {
                return invalid("transition length must be between 1 and 10000 ms");
            }
        }
        if clip.keyframes.len() > 500 {
            return invalid("a clip can have at most 500 keyframes");
        }
        for k in &clip.keyframes {
            if k.at_ms.abs() > MAX_DURATION {
                return invalid("keyframe time is out of range");
            }
            match k.property {
                KeyframeProperty::X | KeyframeProperty::Y => {
                    range("keyframe position", k.value, -10.0, 10.0)?
                }
                KeyframeProperty::Scale => range("keyframe scale", k.value, 0.01, 20.0)?,
                KeyframeProperty::Rotation => {
                    range("keyframe rotation", k.value, -36_000.0, 36_000.0)?
                }
                KeyframeProperty::Opacity => range("keyframe opacity", k.value, 0.0, 1.0)?,
                KeyframeProperty::Volume => range("keyframe volume", k.value, 0.0, 2.0)?,
                KeyframeProperty::Speed => range("keyframe speed", k.value, 0.1, 10.0)?,
                KeyframeProperty::Brightness
                | KeyframeProperty::Contrast
                | KeyframeProperty::Saturation => range("keyframe colour", k.value, 0.0, 2.0)?,
                KeyframeProperty::Hue => range("keyframe hue", k.value, -180.0, 180.0)?,
                KeyframeProperty::Blur => range("keyframe blur", k.value, 0.0, 100.0)?,
                KeyframeProperty::Temperature
                | KeyframeProperty::Tint
                | KeyframeProperty::Shadows
                | KeyframeProperty::Highlights => range("keyframe colour", k.value, -1.0, 1.0)?,
                KeyframeProperty::Fade | KeyframeProperty::LutStrength => {
                    range("keyframe colour", k.value, 0.0, 1.0)?
                }
            }
        }
        match &clip.content {
            ClipContent::Media(m) => self.check_media(clip, m, track, source),
            _ if track == TrackKind::Audio => {
                invalid("text, shapes and adjustments cannot be placed on an audio track")
            }
            ClipContent::Adjustment => Ok(()),
            ClipContent::Text(t) => {
                if t.text.chars().count() > MAX_TEXT {
                    return invalid(format!("text can have at most {MAX_TEXT} characters"));
                }
                if t.text.chars().any(|c| c.is_control() && c != '\n') {
                    return invalid("text contains control characters");
                }
                range("size", t.size, 4.0, 1000.0)?;
                range("stroke_width", t.stroke_width, 0.0, 100.0)?;
                range("line_height", t.line_height, 0.5, 4.0)?;
                range("letter_spacing", t.letter_spacing, -50.0, 200.0)?;
                if !(1..=60_000).contains(&t.animation_ms) {
                    return invalid("animation_ms must be between 1 and 60000");
                }
                check_color("color", &t.color, false)?;
                check_color("highlight_color", &t.highlight_color, true)?;
                check_color("background", &t.background, true)?;
                check_color("stroke_color", &t.stroke_color, true)
            }
            ClipContent::Shape(s) => {
                range("width", s.width, 1.0, 8000.0)?;
                range("height", s.height, 1.0, 8000.0)?;
                range("stroke_width", s.stroke_width, 0.0, 500.0)?;
                range("corner_radius", s.corner_radius, 0.0, 4000.0)?;
                check_color("fill", &s.fill, true)?;
                check_color("stroke_color", &s.stroke_color, true)
            }
        }
    }

    fn check_media(
        &self,
        clip: &Clip,
        m: &MediaProps,
        track: TrackKind,
        source: Source,
    ) -> Result<()> {
        let asset = self
            .asset(&m.asset_id)
            .ok_or_else(|| EditError::NotFound("asset", m.asset_id.clone()))?;
        range("speed", m.speed, 0.1, 10.0)?;
        if m.source_in_ms < 0 {
            return invalid("the clip would start before the beginning of the file");
        }
        if source == Source::Trust {
            return Ok(());
        }
        if asset.kind == AssetKind::Lut {
            return invalid(format!(
                "{} is a look for other clips; set it as their lut",
                asset.name
            ));
        }
        if track == TrackKind::Audio && !asset.has_audio {
            return invalid(format!("{} has no sound", asset.name));
        }
        if track == TrackKind::Visual && asset.kind == AssetKind::Audio {
            return invalid(format!("{} belongs on an audio track", asset.name));
        }
        if asset.kind != AssetKind::Image {
            let end = m.source_in_ms as f64 + played(clip, clip.duration_ms as f64);
            if end > asset.duration_ms as f64 + SOURCE_SLACK_MS {
                return invalid(format!(
                    "the clip needs {} ms of {} but the file is only {} ms long",
                    end.round(),
                    asset.name,
                    asset.duration_ms
                ));
            }
        }
        Ok(())
    }
}

fn swap<T: Clone>(slot: &mut T, new: &Option<T>) -> Option<T> {
    new.as_ref().map(|v| std::mem::replace(slot, v.clone()))
}

/// Moves the source position and keyframes when the start of a clip moves by `delta` ms.
fn shift_source(clip: &mut Clip, delta: Ms) {
    let skipped = played(clip, delta as f64).round() as Ms;
    if let ClipContent::Media(m) = &mut clip.content {
        m.source_in_ms += skipped;
    }
    for k in &mut clip.keyframes {
        k.at_ms -= delta;
    }
}

fn check_space(track: &Track, clip: &Clip) -> Result<()> {
    if track.locked {
        return Err(EditError::Locked(track.name.clone()));
    }
    match track
        .clips
        .iter()
        .find(|c| c.id != clip.id && clip.start_ms < c.end_ms() && c.start_ms < clip.end_ms())
    {
        Some(other) => Err(EditError::Overlap {
            other: other.id.clone(),
            from: other.start_ms,
            to: other.end_ms(),
            track: track.name.clone(),
        }),
        None => Ok(()),
    }
}

fn insert_clip(track: &mut Track, clip: Clip) -> Result<()> {
    check_space(track, &clip)?;
    let index = track.clips.partition_point(|c| c.start_ms < clip.start_ms);
    track.clips.insert(index, clip);
    Ok(())
}

fn range(name: &str, v: f64, min: f64, max: f64) -> Result<()> {
    if v.is_finite() && (min..=max).contains(&v) {
        Ok(())
    } else {
        invalid(format!("{name} must be between {min} and {max}"))
    }
}

fn check_curve(points: &[[f64; 2]]) -> Result<()> {
    if points.len() > MAX_CURVE_POINTS {
        return invalid(format!(
            "a curve can have at most {MAX_CURVE_POINTS} points"
        ));
    }
    for v in points.iter().flatten() {
        range("a point of a curve", *v, 0.0, 1.0)?;
    }
    if points.windows(2).any(|p| p[1][0] - p[0][0] < 0.001) {
        return invalid("the points of a curve must be sorted and not above each other");
    }
    Ok(())
}

fn check_id(id: &str) -> Result<()> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if ok {
        Ok(())
    } else {
        invalid("ids may only contain letters, digits, _ and -")
    }
}

fn check_name(name: &str) -> Result<()> {
    if name.trim().is_empty() || name.chars().count() > 200 {
        return invalid("a name must have 1 to 200 characters");
    }
    Ok(())
}

/// Colours end up inside SVG markup, so only plain hex is accepted.
fn check_color(name: &str, color: &str, allow_empty: bool) -> Result<()> {
    if allow_empty && color.is_empty() {
        return Ok(());
    }
    let ok = color.strip_prefix('#').is_some_and(|hex| {
        matches!(hex.len(), 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
    });
    if ok {
        Ok(())
    } else {
        invalid(format!("{name} must look like #rrggbb or #rrggbbaa"))
    }
}

fn check_sequence(seq: &Sequence) -> Result<()> {
    check_name(&seq.name)?;
    if !(16..=7680).contains(&seq.width) || !(16..=7680).contains(&seq.height) {
        return invalid("width and height must be between 16 and 7680");
    }
    if !seq.width.is_multiple_of(2) || !seq.height.is_multiple_of(2) {
        return invalid("width and height must be even");
    }
    if !(1..=120).contains(&seq.fps) {
        return invalid("fps must be between 1 and 120");
    }
    check_markers(&seq.markers)?;
    check_color("background", &seq.background, false)
}

fn check_markers(markers: &[Marker]) -> Result<()> {
    if markers.len() > MAX_MARKERS {
        return invalid(format!("a sequence can have at most {MAX_MARKERS} markers"));
    }
    for m in markers {
        check_id(&m.id)?;
        if !(0..=MAX_DURATION).contains(&m.at_ms) {
            return invalid("marker time is out of range");
        }
        if m.label.chars().count() > 200 {
            return invalid("a marker can have at most 200 characters");
        }
        check_color("color", &m.color, false)?;
    }
    if markers.windows(2).any(|w| w[0].at_ms > w[1].at_ms) {
        return invalid("markers must be sorted by time");
    }
    Ok(())
}

/// Asset paths come from project files and from other users, so they must stay inside the folder.
pub fn is_safe_relative_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && !path.starts_with('/')
        && !path.contains(['\\', ':', '\0'])
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
}

fn check_asset(asset: &Asset) -> Result<()> {
    check_id(&asset.id)?;
    check_name(&asset.name)?;
    if !is_safe_relative_path(&asset.path) {
        return invalid("the media path must stay inside the project folder");
    }
    if !(0..=MAX_DURATION).contains(&asset.duration_ms) {
        return invalid("media duration is out of range");
    }
    check_facecam(asset.facecam.as_ref())?;
    check_hidden(&asset.hidden_areas)
}

fn check_facecam(facecam: Option<&Facecam>) -> Result<()> {
    let fits = |from: u32, size: u32| {
        let end = from.checked_add(size);
        size >= Facecam::SMALLEST && end.is_some_and(|end| end <= 10_000)
    };
    match facecam {
        Some(f) if !fits(f.left, f.width) || !fits(f.top, f.height) => {
            invalid("the facecam has to be inside the picture and not too small")
        }
        _ => Ok(()),
    }
}

fn check_hidden(areas: &[HiddenArea]) -> Result<()> {
    if areas.iter().map(|a| a.path.len()).sum::<usize>() > MAX_HIDDEN_POINTS {
        return invalid("the hidden areas of this file move too much to be stored");
    }
    // How many there are changes at these moments. An area is still there at its last one.
    let mut changes = Vec::with_capacity(areas.len() * 2);
    for (i, area) in areas.iter().enumerate() {
        check_id(&area.id)?;
        if areas[..i].iter().any(|a| a.id == area.id) {
            return invalid(format!("hidden area id {} is already used", area.id));
        }
        if area.name.chars().count() > 200 {
            return invalid("the name of a hidden area can have at most 200 characters");
        }
        let (Some(first), Some(last)) = (area.path.first(), area.path.last()) else {
            return invalid("a hidden area needs a position");
        };
        if area.path.windows(2).any(|p| p[0][0] >= p[1][0]) {
            return invalid("the positions of a hidden area must be sorted by time");
        }
        for [at, x, y, width, height] in &area.path {
            let inside = (-10_000..=20_000).contains(x) && (-10_000..=20_000).contains(y);
            let sized = (1..=20_000).contains(width) && (1..=20_000).contains(height);
            if !(0..=MAX_DURATION).contains(at) || !inside || !sized {
                return invalid("a position of a hidden area is out of range");
            }
        }
        if area.path.len() == 1 {
            changes.push((0, 1));
        } else {
            changes.extend([(first[0], 1), (last[0] + 1, -1)]);
        }
    }
    changes.sort_unstable();
    let mut now = 0;
    for (_, change) in changes {
        now += change;
        if now > MAX_HIDDEN as i32 {
            return invalid(format!(
                "at most {MAX_HIDDEN} areas can be hidden at the same moment; blur the whole \
                 picture instead"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Project, String) {
        let mut p = Project::new("Test", ProjectKind::Horizontal);
        p.apply(&Command::AddAsset {
            asset: Asset {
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
                facecam: None,
            },
        })
        .unwrap();
        let track = p.sequences[0].tracks[0].id.clone();
        (p, track)
    }

    fn add(p: &mut Project, track: &str, id: &str, start: Ms, dur: Ms, source: Ms) {
        let mut clip = Clip::new(
            start,
            dur,
            ClipContent::Media(MediaProps {
                asset_id: "vid".into(),
                source_in_ms: source,
                ..Default::default()
            }),
        );
        clip.id = id.into();
        p.apply(&Command::AddClip {
            track_id: track.into(),
            clip,
        })
        .unwrap();
    }

    /// Each command must be undone exactly by its inverse, and redone by the inverse of that.
    #[test]
    fn every_edit_can_be_undone_and_redone() {
        let (mut p, track) = setup();
        add(&mut p, &track, "a", 0, 4000, 0);
        add(&mut p, &track, "b", 4000, 3000, 5000);
        add(&mut p, &track, "c", 8000, 1000, 0);
        let overlay = p.sequences[0].tracks[1].id.clone();
        let seq = p.sequences[0].id.clone();
        p.apply(&Command::AddSequence {
            sequence: Sequence::new("Second", ProjectKind::Vertical),
            index: None,
        })
        .unwrap();
        p.apply(
            &serde_json::from_str(
                r#"{"op":"save_skill","skill":{"name":"b","description":"d","instructions":"i"}}"#,
            )
            .unwrap(),
        )
        .unwrap();
        for (id, at) in [("m1", 500), ("m2", 500), ("m3", 900)] {
            let marker = format!(
                r#"{{"op":"add_marker","sequence_id":"{seq}","marker":{{"id":"{id}","at_ms":{at}}}}}"#
            );
            p.apply(&serde_json::from_str(&marker).unwrap()).unwrap();
        }
        let edits = [
            r#"{"op":"rename_project","name":"New"}"#.to_string(),
            format!(r#"{{"op":"add_marker","sequence_id":"{seq}","marker":{{"id":"m0","at_ms":500,"label":"Drop"}}}}"#),
            r#"{"op":"update_marker","marker_id":"m1","at_ms":2000,"label":"Later"}"#.into(),
            r#"{"op":"remove_marker","marker_id":"m2"}"#.into(),
            r#"{"op":"set_hidden","asset_id":"vid","areas":[{"id":"h","path":[[0,5000,5000,900,900]]}]}"#.into(),
            r#"{"op":"set_facecam","asset_id":"vid","facecam":{"left":7000,"top":7000,"width":3000,"height":3000}}"#.into(),
            r#"{"op":"save_skill","skill":{"name":"a","description":"d","instructions":"i"}}"#.into(),
            r#"{"op":"save_skill","skill":{"name":"b","description":"new","instructions":"i"}}"#.into(),
            r#"{"op":"remove_skill","name":"b"}"#.into(),
            r#"{"op":"remove_clip","clip_id":"a","ripple":true}"#.into(),
            r#"{"op":"remove_clip","clip_id":"b"}"#.into(),
            format!(r#"{{"op":"move_clip","clip_id":"a","start_ms":500,"track_id":"{overlay}"}}"#),
            r#"{"op":"trim_clip","clip_id":"b","start_ms":4500,"duration_ms":1500}"#.into(),
            r#"{"op":"split_clip","clip_id":"a","at_ms":1234,"new_clip_id":"a2"}"#.into(),
            r#"{"op":"set_speed","clip_id":"a","speed":0.7}"#.into(),
            r#"{"op":"set_transform","clip_id":"a","patch":{"x":0.2,"rotation":45}}"#.into(),
            r#"{"op":"set_effects","clip_id":"a","patch":{"saturation":0}}"#.into(),
            r##"{"op":"set_key","clip_id":"a","key":{"color":"#00ff00"}}"##.into(),
            r#"{"op":"set_mask","clip_id":"a","mask":{"shape":"heart","feather":0.2}}"#.into(),
            r#"{"op":"set_audio","clip_id":"a","patch":{"volume":0.5}}"#.into(),
            r#"{"op":"set_media","clip_id":"a","patch":{"fit":"cover"}}"#.into(),
            r#"{"op":"set_fades","clip_id":"a","fade_in_ms":300,"fade_out_ms":0}"#.into(),
            r#"{"op":"set_transition","clip_id":"b","transition":{"kind":"fade","duration_ms":400}}"#.into(),
            r#"{"op":"set_exit","clip_id":"a","exit":{"kind":"wipe_up","duration_ms":400}}"#.into(),
            r#"{"op":"set_keyframes","clip_id":"a","keyframes":[{"property":"x","at_ms":0,"value":0}]}"#.into(),
            format!(r#"{{"op":"remove_track","track_id":"{track}"}}"#),
            format!(r#"{{"op":"remove_sequence","sequence_id":"{seq}"}}"#),
            format!(r#"{{"op":"move_track","track_id":"{track}","index":2}}"#),
            format!(r#"{{"op":"update_track","track_id":"{track}","locked":true}}"#),
            format!(r#"{{"op":"update_sequence","sequence_id":"{seq}","width":1080,"fps":60}}"#),
        ];
        for json in edits {
            let before = p.clone();
            let command: Command = serde_json::from_str(&json).unwrap();
            let undo = p.apply(&command).unwrap_or_else(|e| panic!("{json}: {e}"));
            let after = p.clone();
            assert_ne!(before, after, "{json} changed nothing");
            let redo = p
                .apply(&undo)
                .unwrap_or_else(|e| panic!("undo {json}: {e}"));
            assert_eq!(before, p, "undo of {json}");
            p.apply(&redo)
                .unwrap_or_else(|e| panic!("redo {json}: {e}"));
            assert_eq!(after, p, "redo of {json}");
            p = before;
        }
    }

    #[test]
    fn hidden_areas_follow_their_path_and_stay_when_the_file_changes() {
        let (mut p, _) = setup();
        let area = |id: &str, path: Vec<[Ms; 5]>| HiddenArea {
            id: id.into(),
            name: String::new(),
            path,
        };
        let hide = |areas: Vec<HiddenArea>| Command::SetHidden {
            asset_id: "vid".into(),
            areas,
        };
        let moving = vec![
            [1000, 2000, 5000, 1000, 1000],
            [3000, 4000, 5000, 3000, 1000],
        ];
        p.apply(&hide(vec![area("a", moving.clone())])).unwrap();
        let at = |p: &Project, ms: f64| p.assets[0].hidden_at(ms).collect::<Vec<_>>();
        assert_eq!(at(&p, 999.0), [[0.0; 4]; 0]);
        assert_eq!(at(&p, 1000.0), [[0.2, 0.5, 0.1, 0.1]]);
        assert_eq!(
            at(&p, 2000.0)[0].map(|v| (v * 1000.0).round()),
            [300.0, 500.0, 200.0, 100.0]
        );
        assert_eq!(at(&p, 3000.0), [[0.4, 0.5, 0.3, 0.1]]);
        assert_eq!(at(&p, 3001.0), [[0.0; 4]; 0]);

        // Replacing a file must not show a face again.
        let facecam = Facecam::new([0.7, 0.7, 1.2, 0.71], FoundBy::Hand);
        p.apply(&Command::SetFacecam {
            asset_id: "vid".into(),
            facecam: Some(facecam),
        })
        .unwrap();
        let mut other = p.assets[0].clone();
        other.hidden_areas.clear();
        other.facecam = None;
        other.size_bytes = 5;
        let back = p.apply(&Command::UpdateAsset { asset: other }).unwrap();
        assert_eq!(
            (p.assets[0].hidden_areas.len(), p.assets[0].size_bytes),
            (1, 5)
        );
        assert_eq!(p.assets[0].facecam, Some(facecam));
        let outside = Command::SetFacecam {
            asset_id: "vid".into(),
            facecam: Some(Facecam {
                left: 7001,
                ..facecam
            }),
        };
        assert!(p.apply(&outside).is_err());
        p.apply(&hide(Vec::new())).unwrap();
        p.apply(&back).unwrap();
        assert_eq!(
            (p.assets[0].hidden_areas.len(), p.assets[0].size_bytes),
            (0, 1)
        );

        // A clip that is too long holds the last picture, so what is hidden in it stays hidden.
        p.apply(&hide(vec![area(
            "a",
            vec![moving[0], [10_000, 0, 0, 9, 9]],
        )]))
        .unwrap();
        assert_eq!(at(&p, 12_000.0).len(), 1);

        let many = |count: usize, path: &dyn Fn(Ms) -> Vec<[Ms; 5]>| {
            let areas = (0..count).map(|i| area(&format!("h{i}"), path(i as Ms)));
            hide(areas.collect())
        };
        let always = |_: Ms| vec![[0, 5000, 5000, 10, 10]];
        let in_turn = |i: Ms| vec![[i * 10, 1, 1, 9, 9], [i * 10 + 9, 1, 1, 9, 9]];
        p.apply(&many(MAX_HIDDEN, &always)).unwrap();
        p.apply(&many(500, &in_turn)).unwrap();
        let before = p.clone();
        for wrong in [
            many(MAX_HIDDEN + 1, &always),
            many(1, &|_| vec![]),
            many(1, &|_| vec![moving[1], moving[0]]),
            many(1, &|_| vec![[0, 5000, 5000, 0, 10]]),
            many(1, &|_| vec![[0, 50_000, 5000, 10, 10]]),
        ] {
            assert!(p.apply(&wrong).is_err());
        }
        assert_eq!(p, before);
    }

    #[test]
    fn a_failed_batch_changes_nothing() {
        let (mut p, track) = setup();
        add(&mut p, &track, "a", 0, 4000, 0);
        let before = p.clone();
        let result = p.apply(&Command::batch(
            "x",
            vec![
                Command::RemoveClip {
                    clip_id: "a".into(),
                    ripple: false,
                },
                Command::RemoveClip {
                    clip_id: "nope".into(),
                    ripple: false,
                },
            ],
        ));
        assert!(result.is_err());
        assert_eq!(before, p);
    }

    #[test]
    fn rejects_overlaps_missing_source_and_locked_tracks() {
        let (mut p, track) = setup();
        add(&mut p, &track, "a", 0, 4000, 0);
        add(&mut p, &track, "b", 4000, 4000, 0);
        let move_b = Command::MoveClip {
            clip_id: "b".into(),
            start_ms: 3999,
            track_id: None,
        };
        assert!(matches!(p.apply(&move_b), Err(EditError::Overlap { .. })));
        let too_long = Command::TrimClip {
            clip_id: "b".into(),
            start_ms: 4000,
            duration_ms: 11_000,
        };
        assert!(matches!(p.apply(&too_long), Err(EditError::Invalid(_))));
        p.apply(&Command::UpdateTrack {
            track_id: track,
            name: None,
            muted: None,
            hidden: None,
            locked: Some(true),
        })
        .unwrap();
        let remove = Command::RemoveClip {
            clip_id: "a".into(),
            ripple: false,
        };
        assert!(matches!(p.apply(&remove), Err(EditError::Locked(_))));
    }

    #[test]
    fn rejects_values_that_could_escape_the_folder_or_the_svg() {
        for path in ["../x.mp4", "/etc/passwd", "C:/x", "a//b", "a\\..\\b", ""] {
            assert!(!is_safe_relative_path(path), "{path}");
        }
        assert!(is_safe_relative_path("clips/day 1/a.mp4"));
        assert!(check_color("c", "#fff\"/><script>", false).is_err());
        assert!(check_color("c", "#11223344", false).is_ok());
    }

    #[test]
    fn free_start_finds_the_nearest_gap() {
        let (mut p, track) = setup();
        add(&mut p, &track, "a", 1000, 1000, 0);
        add(&mut p, &track, "b", 2500, 1000, 0);
        let t = &p.sequences[0].tracks[0];
        assert_eq!(t.free_start(1800, 500, None), 2000);
        assert_eq!(t.free_start(1800, 600, None), 400);
        assert_eq!(t.free_start(2400, 600, None), 3500);
        assert_eq!(t.free_start(100, 900, None), 100);
        assert_eq!(t.free_start(1100, 1000, Some("a")), 1100);
    }

    #[test]
    fn a_shorter_source_file_does_not_lock_people_out() {
        let (mut p, track) = setup();
        add(&mut p, &track, "a", 0, 8000, 2000);
        let mut asset = p.assets[0].clone();
        asset.duration_ms = 5000;
        asset.has_audio = false;
        p.apply(&Command::UpdateAsset { asset }).unwrap();
        let mut p = p.checked().unwrap();
        for edit in [
            r#"{"op":"move_clip","clip_id":"a","start_ms":500}"#,
            r#"{"op":"set_transform","clip_id":"a","patch":{"x":0.1}}"#,
            r#"{"op":"trim_clip","clip_id":"a","start_ms":500,"duration_ms":7000}"#,
        ] {
            p.apply(&serde_json::from_str(edit).unwrap()).unwrap();
        }
        let longer = r#"{"op":"trim_clip","clip_id":"a","start_ms":500,"duration_ms":7500}"#;
        assert!(p.apply(&serde_json::from_str(longer).unwrap()).is_err());
    }

    #[test]
    fn undoing_a_split_never_discards_later_changes() {
        let (mut p, track) = setup();
        add(&mut p, &track, "a", 0, 4000, 0);
        let split = r#"{"op":"split_clip","clip_id":"a","at_ms":1500,"new_clip_id":"b"}"#;
        let undo = p.apply(&serde_json::from_str(split).unwrap()).unwrap();
        let colour = r#"{"op":"set_effects","clip_id":"b","patch":{"saturation":0}}"#;
        let undo_colour = p.apply(&serde_json::from_str(colour).unwrap()).unwrap();
        assert!(p.apply(&undo).is_err());
        p.apply(&undo_colour).unwrap();
        p.apply(&undo).unwrap();
        assert_eq!(p.find_clip("a").unwrap().2.duration_ms, 4000);
    }

    #[test]
    fn duplicate_ids_and_paths_are_rejected() {
        let (mut p, _) = setup();
        let mut track = Track::new("t", TrackKind::Visual);
        for start in [0, 1000] {
            let mut clip = Clip::new(start, 500, ClipContent::Shape(ShapeProps::default()));
            clip.id = "same".into();
            track.clips.push(clip);
        }
        let sequence_id = p.sequences[0].id.clone();
        let command = Command::AddTrack {
            sequence_id,
            track,
            index: None,
        };
        assert!(p.apply(&command).is_err());
        let mut other = p.assets[0].clone();
        (other.id, other.path) = ("other".into(), "b.mp4".into());
        p.apply(&Command::AddAsset {
            asset: other.clone(),
        })
        .unwrap();
        other.path = "a.mp4".into();
        assert!(p.apply(&Command::UpdateAsset { asset: other }).is_err());
    }
}
