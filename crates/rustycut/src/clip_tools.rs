//! Tools that work on one clip: playing it backwards, removing noise, cutting out silences and so
//! on. Some calculate new media. That becomes a file of the project next to the original, which
//! stays as it is.

use crate::analysis::Span;
use crate::arrange::{self, Part};
use crate::command::Command;
use crate::evaluate::{Mapping, animated, effects_at, local_at, natural_size, played, speed_at};
use crate::facecam::FacecamPlace;
use crate::folder::Folder;
use crate::hdr::Hdr;
use crate::hide::{self, WhichFaces};
use crate::media::{self, Cancel, Error, Result, io_err, other};
use crate::model::*;
use crate::render::{retimed, video_start};
use crate::smart::{self, CaptionOptions};
use crate::{cameras, facecam_tools, reframe, speaker, sync, track};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "tool", rename_all = "snake_case")]
pub enum ClipTool {
    /// Play a video or sound clip backwards.
    Reverse { clip_id: String },
    /// Hold the picture of a video clip at one moment. Later clips on the track move to the right.
    FreezeFrame {
        clip_id: String,
        /// Position on the timeline, inside the clip.
        at_ms: Ms,
        #[serde(default = "freeze_length")]
        duration_ms: Ms,
    },
    /// Move a clip that is wider than the canvas so that the person who speaks stays in the
    /// picture. Useful for horizontal footage in a vertical video. Replaces keyframes for x.
    FollowSpeaker { clip_id: String },
    /// Make faces in a video or picture unrecognisable. The blur follows them, and it stays wherever
    /// the file is used, also when a clip is zoomed, cut or reversed.
    HideFaces {
        clip_id: String,
        /// Decided for every shot. Somebody who is alone in a shot is hidden in any case.
        #[serde(default)]
        which: WhichFaces,
    },
    /// The same for anything else, such as a number plate, a screen or one certain person.
    HideObject {
        clip_id: String,
        /// A moment on the timeline when it can be seen well.
        at_ms: Ms,
        /// Its centre at that moment, as an offset from the centre of the canvas like in a transform.
        x: f64,
        y: f64,
        /// Its size as a fraction of the canvas.
        width: f64,
        height: f64,
    },
    /// Show again what hide_faces and hide_object have hidden.
    ShowHidden {
        clip_id: String,
        /// Empty for everything in the file.
        #[serde(default)]
        area_ids: Vec<String>,
    },
    /// Make a vertical version of a sequence for Shorts, Reels or TikTok. It becomes a new sequence.
    /// The picture follows whoever speaks, and texts are made to fit.
    MakeVertical {
        /// Empty for the main sequence.
        #[serde(default)]
        sequence_id: String,
        /// Always show the whole width in front of a blurred copy instead. That happens anyway where
        /// no faces are.
        #[serde(default)]
        whole_picture: bool,
        /// Puts the facecam of a game or screen recording above or below the rest. Top is usual,
        /// because apps cover the bottom.
        #[serde(default)]
        facecam: FacecamPlace,
    },
    /// Put the facecam of a game or screen recording above or below the rest in a vertical sequence,
    /// or make it one picture again. The facecam is found by itself.
    PlaceFacecam {
        /// Empty for the main sequence.
        #[serde(default)]
        sequence_id: String,
        /// `none` does not divide the picture.
        place: FacecamPlace,
    },
    /// Correct which part of a video is the facecam, also where it is shown already.
    MarkFacecam {
        asset_id: String,
        /// Left, top, right and bottom from 0 to 1. Leave out to search again.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        area: Option<[f64; 4]>,
    },
    /// Let a text, shape, picture or adjustment layer follow something that moves in a video, such as
    /// a face or a car. Replaces its keyframes for x and y.
    FollowObject {
        /// What should follow. It keeps its distance to the object.
        clip_id: String,
        /// The video with the object. Empty for the topmost one at this place.
        #[serde(default)]
        target_id: String,
        /// A moment on the timeline when the object can be seen well.
        at_ms: Ms,
        /// Centre of the object at that moment, as an offset from the centre of the canvas like in a
        /// transform.
        x: f64,
        y: f64,
        /// Size of the object as a fraction of the canvas.
        width: f64,
        height: f64,
        /// Whether the clip also gets larger and smaller with the object. Leave out for what suits
        /// the clip.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resize: Option<bool>,
    },
    /// Move clips so that their sound fits another clip: recordings of the same event by other
    /// cameras or a separate microphone.
    SyncSound {
        /// Stays where it is.
        clip_id: String,
        other_ids: Vec<String>,
    },
    /// Edit an event that several cameras recorded. Every camera gets a hidden track, Camera 1 and so
    /// on, and a track named Cameras shows one at a time. Then use switch_cameras.
    MakeMulticam {
        /// The videos, and the sound if it was recorded separately. The first camera is visible and
        /// heard at the beginning.
        clip_ids: Vec<String>,
        /// Whether to move them so that their sound fits. Turn off if they are in the right places.
        #[serde(default = "yes")]
        sync: bool,
    },
    /// Calm down shaky footage. The edges are cropped a little.
    Stabilize { clip_id: String },
    /// Reduce constant background noise such as wind, hum or a fan.
    RemoveNoise { clip_id: String },
    /// Make a voice clear and even: less noise and rumble, more presence, steady loudness.
    EnhanceVoice { clip_id: String },
    /// Bring the sound to the usual loudness of online videos without changing its character.
    NormalizeSound { clip_id: String },
    /// Calculate pictures in between for a clip that plays slower than normal. This is very slow.
    SmoothSlowMotion { clip_id: String },
    /// Cut out the parts of a clip where nobody speaks and close the gaps.
    RemoveSilences {
        clip_id: String,
        /// Shorter pauses stay. At least 300.
        #[serde(default = "min_silence")]
        min_silence_ms: Ms,
        /// What to keep before and after each sound. At least 100, or the ends of words get lost.
        #[serde(default = "padding")]
        padding_ms: Ms,
    },
    /// Split a clip wherever the picture changes to another scene.
    SplitScenes { clip_id: String },
    /// Lower a music clip while something else in the sequence makes sound, such as a voice.
    DuckMusic {
        /// The music.
        clip_id: String,
        /// Volume during speech as a fraction of the normal volume, 0 to 1.
        #[serde(default = "duck_level")]
        level: f64,
    },
    /// Add a marker to the timeline for every beat of a music clip.
    MarkBeats { clip_id: String },
    /// Move the sound of a video clip to its own audio track.
    DetachAudio { clip_id: String },
    /// Add captions for everything that is said in a sequence, on a track named Captions. Replaces
    /// an existing caption track.
    AddCaptions(Box<CaptionOptions>),
    /// Show the whole picture of a clip in front of a blurred copy that fills the canvas. Useful
    /// for horizontal footage in a vertical video.
    BlurBackground { clip_id: String },
}

fn yes() -> bool {
    true
}
fn freeze_length() -> Ms {
    2000
}
fn min_silence() -> Ms {
    500
}
fn padding() -> Ms {
    120
}
fn duck_level() -> f64 {
    0.2
}

const BEAT: &str = "Beat";
/// Reversing needs all pictures of a piece in memory.
const REVERSE_PIECE_FRAMES: i64 = 30;

impl ClipTool {
    pub fn clip_id(&self) -> &str {
        match self {
            ClipTool::Reverse { clip_id }
            | ClipTool::FreezeFrame { clip_id, .. }
            | ClipTool::FollowSpeaker { clip_id }
            | ClipTool::HideFaces { clip_id, .. }
            | ClipTool::HideObject { clip_id, .. }
            | ClipTool::ShowHidden { clip_id, .. }
            | ClipTool::FollowObject { clip_id, .. }
            | ClipTool::SyncSound { clip_id, .. }
            | ClipTool::Stabilize { clip_id }
            | ClipTool::RemoveNoise { clip_id }
            | ClipTool::EnhanceVoice { clip_id }
            | ClipTool::NormalizeSound { clip_id }
            | ClipTool::SmoothSlowMotion { clip_id }
            | ClipTool::RemoveSilences { clip_id, .. }
            | ClipTool::SplitScenes { clip_id }
            | ClipTool::DuckMusic { clip_id, .. }
            | ClipTool::MarkBeats { clip_id }
            | ClipTool::DetachAudio { clip_id }
            | ClipTool::BlurBackground { clip_id } => clip_id,
            ClipTool::MakeMulticam { clip_ids, .. } => clip_ids.first().map_or("", |id| id),
            ClipTool::AddCaptions(_)
            | ClipTool::MakeVertical { .. }
            | ClipTool::PlaceFacecam { .. }
            | ClipTool::MarkFacecam { .. } => "",
        }
    }
}

/// What a tool wants to do. New files are part of the folder already but not of the project.
pub struct Outcome {
    pub asset: Option<Asset>,
    /// Needs the asset to be part of the project.
    pub command: Command,
}

impl From<Command> for Outcome {
    fn from(command: Command) -> Self {
        Outcome {
            asset: None,
            command,
        }
    }
}

/// Everything there is to know about the clip a tool works on.
struct Subject<'a> {
    folder: &'a Folder,
    project: &'a Project,
    seq: &'a Sequence,
    track: &'a Track,
    clip: &'a Clip,
    media: &'a MediaProps,
    asset: &'a Asset,
    source: PathBuf,
    cancel: &'a Cancel,
}

pub fn run(
    folder: &Folder,
    project: &Project,
    tool: &ClipTool,
    cancel: &Cancel,
    mut progress: impl FnMut(f64),
) -> Result<Outcome> {
    let id = tool.clip_id();
    match tool {
        ClipTool::DetachAudio { .. } => return Ok(arrange::detach_audio(project, id)?.into()),
        ClipTool::BlurBackground { .. } => {
            return Ok(arrange::blurred_background(project, id)?.into());
        }
        ClipTool::AddCaptions(options) => {
            let (_, seq) = sequence(project, &options.sequence_id)?;
            return Ok(smart::caption_sequence(folder, project, seq, options)?.into());
        }
        ClipTool::MakeVertical {
            sequence_id,
            whole_picture,
            facecam,
        } => {
            let (index, seq) = sequence(project, sequence_id)?;
            let how = (*whole_picture, *facecam);
            let (sequence, mut found) =
                reframe::vertical(folder, project, seq, how, cancel, &mut progress)?;
            let add = Command::AddSequence {
                sequence,
                index: Some(index + 1),
            };
            if found.is_empty() {
                return Ok(add.into());
            }
            found.push(add);
            return Ok(Command::batch("Make vertical version", found).into());
        }
        ClipTool::PlaceFacecam { sequence_id, place } => {
            let (_, seq) = sequence(project, sequence_id)?;
            let place = *place;
            return Ok(
                facecam_tools::place(folder, project, seq, place, cancel, &mut progress)?.into(),
            );
        }
        ClipTool::MarkFacecam { asset_id, area } => {
            let job = |p| folder.job.progress(p);
            return Ok(facecam_tools::mark(folder, project, asset_id, *area, cancel, &job)?.into());
        }
        // These belong to the file, so it does not matter whether the track is locked.
        ClipTool::HideFaces { .. } | ClipTool::HideObject { .. } | ClipTool::ShowHidden { .. } => {
            return Ok(hide::run(folder, project, tool, cancel, &mut progress)?.into());
        }
        _ => {}
    }
    let (seq, track, clip) = project
        .find_clip(id)
        .ok_or_else(|| Error::Other(format!("clip not found: {id}")))?;
    if track.locked {
        // Otherwise this would only come up after all the work.
        return other(format!("track \"{}\" is locked", track.name));
    }
    match tool {
        ClipTool::FollowObject { .. } => {
            return follow_object(folder, project, (seq, clip), tool, cancel, &mut progress);
        }
        ClipTool::SyncSound { other_ids, .. } => {
            let mut ids = other_ids.clone();
            ids.retain(|other| other != id);
            ids.insert(0, id.into());
            let starts = matching_starts(folder, project, &ids, cancel, &mut progress)?;
            return Ok(move_to_match(project, &seq.id, &ids, &starts)?.into());
        }
        ClipTool::MakeMulticam { clip_ids, sync } => {
            let starts = if *sync {
                matching_starts(folder, project, clip_ids, cancel, &mut progress)?
            } else {
                let start = |id: &String| project.find_clip(id).map_or(0, |(_, _, c)| c.start_ms);
                clip_ids.iter().map(start).collect()
            };
            return Ok(cameras::multicam(project, clip_ids, &starts)?.into());
        }
        _ => {}
    }
    let media = clip
        .media()
        .ok_or_else(|| Error::Other("this only works with video and sound".into()))?;
    let asset = project
        .asset(&media.asset_id)
        .filter(|a| a.kind != AssetKind::Image)
        .ok_or_else(|| Error::Other("this only works with video and sound".into()))?;
    let s = Subject {
        folder,
        project,
        seq,
        track,
        clip,
        media,
        asset,
        source: folder.asset_path(asset)?,
        cancel,
    };
    match tool {
        ClipTool::Reverse { .. } => s.reverse(&mut progress),
        ClipTool::FreezeFrame {
            at_ms, duration_ms, ..
        } => s.freeze(*at_ms, *duration_ms),
        ClipTool::FollowSpeaker { .. } => s.follow_speaker(&mut progress),
        ClipTool::FollowObject { .. }
        | ClipTool::SyncSound { .. }
        | ClipTool::MakeMulticam { .. } => unreachable!("handled above"),
        ClipTool::Stabilize { .. } => s.stabilize(&mut progress),
        ClipTool::RemoveNoise { .. } => s.sound(
            "without noise",
            "highpass=f=70,afftdn=nr=24:nf=-35:tn=1",
            &mut progress,
        ),
        ClipTool::EnhanceVoice { .. } => s.sound(
            "clear voice",
            "highpass=f=85,afftdn=nr=12:nf=-40:tn=1,equalizer=f=250:t=q:w=1:g=-2,equalizer=f=3200:t=q:w=1:g=4,\
             acompressor=threshold=-20dB:ratio=3:attack=8:release=160:makeup=2,loudnorm=I=-16:TP=-1.5:LRA=9",
            &mut progress,
        ),
        ClipTool::NormalizeSound { .. } => {
            s.sound("normalised", "loudnorm=I=-16:TP=-1.5", &mut progress)
        }
        ClipTool::SmoothSlowMotion { .. } => {
            let moments = (0..=200).map(|i| clip.duration_ms as f64 * i as f64 / 200.0);
            let slowest = moments
                .map(|at| speed_at(clip, at))
                .fold(f64::MAX, f64::min);
            if slowest >= 1.0 {
                return other("lower the speed of the clip first");
            }
            let fps = (seq.fps as f64 / slowest).min(240.0);
            let filter = format!("minterpolate=fps={fps:.3}:mi_mode=mci:mc_mode=aobmc:vsbmc=1");
            s.convert("smooth", Some(&filter), None, &mut progress)
        }
        ClipTool::RemoveSilences {
            min_silence_ms,
            padding_ms,
            ..
        } => s.remove_silences(*min_silence_ms, *padding_ms),
        ClipTool::SplitScenes { .. } => s.split_scenes(),
        ClipTool::DuckMusic { level, .. } => s.duck(*level, &mut progress),
        ClipTool::MarkBeats { .. } => s.mark_beats(),
        ClipTool::DetachAudio { .. }
        | ClipTool::BlurBackground { .. }
        | ClipTool::HideFaces { .. }
        | ClipTool::HideObject { .. }
        | ClipTool::ShowHidden { .. }
        | ClipTool::MakeVertical { .. }
        | ClipTool::PlaceFacecam { .. }
        | ClipTool::MarkFacecam { .. }
        | ClipTool::AddCaptions(_) => unreachable!("handled above"),
    }
}

/// A sequence and its position. Without an id it is the main one.
fn sequence<'a>(project: &'a Project, id: &str) -> Result<(usize, &'a Sequence)> {
    let mut all = project.sequences.iter().enumerate();
    all.find(|(_, s)| id.is_empty() || s.id == id)
        .ok_or_else(|| Error::Other("sequence not found".into()))
}

/// The part of its file that a clip shows.
pub(crate) fn used(clip: &Clip, media: &MediaProps) -> Span {
    let length = played(clip, clip.duration_ms as f64).round() as Ms;
    Span {
        start: media.source_in_ms,
        end: media.source_in_ms + length,
    }
}

impl Subject<'_> {
    /// Only the sound matters on an audio track.
    fn has_picture(&self) -> bool {
        self.asset.kind == AssetKind::Video && self.track.kind == TrackKind::Visual
    }

    fn used(&self) -> Span {
        used(self.clip, self.media)
    }

    fn to_timeline(&self, source_ms: Ms) -> Ms {
        to_timeline(self.clip, self.media, source_ms)
    }

    fn input(&self) -> std::process::Command {
        let used = self.used();
        let mut c = media::ffmpeg();
        c.args(["-ss", &media::seconds(used.start)])
            .args(["-t", &media::seconds(used.duration())])
            .args(media::input(&self.source));
        c
    }

    fn sound(&self, suffix: &str, filter: &str, progress: &mut dyn FnMut(f64)) -> Result<Outcome> {
        if !self.asset.has_audio {
            return other("this clip has no sound");
        }
        self.convert(suffix, None, Some(filter), progress)
    }

    /// Runs filters over the used part of the source file.
    fn convert(
        &self,
        suffix: &str,
        picture: Option<&str>,
        sound: Option<&str>,
        progress: &mut dyn FnMut(f64),
    ) -> Result<Outcome> {
        let temp = self.folder.temp_dir()?;
        let mut c = self.input();
        if let Some(filter) = picture {
            c.args(["-vf", filter]);
        }
        if let Some(filter) = sound {
            c.args(["-af", &format!("{filter},aresample=48000")]);
        }
        let file = self.output(&mut c, temp.path());
        let seconds = self.used().duration() as f64 / 1000.0;
        media::run_with_progress(&mut c, self.cancel, |t| {
            progress((t / seconds).clamp(0.0, 0.99));
        })?;
        let used = self.used();
        let hidden = self.still_hidden(used, |ms| ms - used.start);
        self.replace(&file, suffix, hidden)
    }

    /// Adds the settings of the new file, which keeps nearly all of the quality.
    fn output(&self, c: &mut std::process::Command, dir: &Path) -> PathBuf {
        let file = if self.has_picture() {
            c.args(["-c:v", "libx264", "-preset", "fast", "-crf", "16"])
                .args(["-pix_fmt", "yuv420p", "-map", "0:v:0", "-map", "0:a:0?"]);
            dir.join("result.mp4")
        } else {
            c.args(["-vn", "-map", "0:a:0"]);
            dir.join("result.m4a")
        };
        c.args(["-c:a", "aac", "-b:a", "256k", "-movflags", "+faststart"])
            .args(["-map_metadata", "-1"])
            .arg(&file);
        file
    }

    fn adopt(&self, file: &Path, suffix: &str) -> Result<Asset> {
        let stem = Path::new(&self.asset.name)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();
        let stem: String = stem.chars().take(120).collect();
        let extension = file.extension().unwrap_or_default().to_string_lossy();
        let name = format!("{stem} ({suffix}).{extension}");
        self.folder.adopt(self.project, file, &name)
    }

    /// What nobody may recognise in a new file with a part of this one. `time` turns moments of the
    /// original into moments of the new file.
    fn still_hidden(&self, part: Span, time: impl Fn(Ms) -> Ms) -> Vec<HiddenArea> {
        let areas = self.asset.hidden_areas.iter();
        areas
            .filter_map(|a| a.moved(part.start, part.end, &time))
            .collect()
    }

    /// Makes the clip show a new file, which contains just the part that it needs.
    fn replace(&self, file: &Path, suffix: &str, hidden: Vec<HiddenArea>) -> Result<Outcome> {
        let mut asset = self.adopt(file, suffix)?;
        if asset.kind == AssetKind::Video {
            asset.hidden_areas = hidden;
            asset.facecam = self.asset.facecam;
        }
        let command = Command::SetMedia {
            clip_id: self.clip.id.clone(),
            patch: MediaPatch {
                asset_id: Some(asset.id.clone()),
                source_in_ms: Some(0),
                ..Default::default()
            },
        };
        Ok(Outcome {
            asset: Some(asset),
            command,
        })
    }

    fn reverse(&self, progress: &mut dyn FnMut(f64)) -> Result<Outcome> {
        let temp = self.folder.temp_dir()?;
        let used = self.used();
        if !self.has_picture() {
            if !self.asset.has_audio {
                return other("this clip has no sound");
            }
            return self.convert("reversed", None, Some("areverse"), progress);
        }
        let fps = self.seq.fps as i64;
        let total = ((used.duration() * fps) as f64 / 1000.0).round().max(1.0) as i64;
        let mut list = String::from("ffconcat version 1.0\n");
        let mut end = total;
        while end > 0 {
            self.cancel.check()?;
            let start = (end - REVERSE_PIECE_FRAMES).max(0);
            let name = format!("{start}.mkv");
            let from = used.start as f64 / 1000.0 + start as f64 / fps as f64;
            let mut c = media::ffmpeg();
            c.args(["-ss", &format!("{from:.6}")])
                .args(["-t", &format!("{:.6}", (end - start + 1) as f64 / fps as f64)])
                .args(media::input(&self.source))
                .args(["-an", "-vf"])
                .arg(format!(
                    "fps={fps}:start_time=0,tpad=stop=-1:stop_mode=clone,trim=end_frame={},reverse,setpts=N/{fps}/TB",
                    end - start
                ))
                .args(["-r", &fps.to_string()])
                .args(["-c:v", "libx264", "-preset", "fast", "-crf", "16"])
                .args(["-pix_fmt", "yuv420p"])
                .arg(temp.path().join(&name));
            media::run(&mut c, self.cancel)?;
            let seconds = (end - start) as f64 / fps as f64;
            list.push_str(&format!("file '{name}'\nduration {seconds:.6}\n"));
            end = start;
            progress((total - end) as f64 / total as f64 * 0.9);
        }
        let pieces = temp.path().join("pieces.ffconcat");
        std::fs::write(&pieces, list).map_err(io_err(pieces.display()))?;
        let file = temp.path().join("result.mp4");
        let mut c = media::ffmpeg();
        c.args(["-f", "concat", "-safe", "0", "-i"]).arg(&pieces);
        if self.asset.has_audio {
            c.args(["-ss", &media::seconds(used.start)])
                .args(["-t", &media::seconds(used.duration())])
                .args(media::input(&self.source))
                .args(["-map", "0:v", "-map", "1:a:0", "-af", "areverse"])
                .args(["-c:a", "aac", "-b:a", "256k"]);
        }
        c.args(["-c:v", "copy", "-movflags", "+faststart"])
            .arg(&file);
        media::run(&mut c, self.cancel)?;
        // The first picture is the last one of the original, which began a little before its end.
        let end = (used.end - 1000 / fps).max(used.start);
        let hidden = self.still_hidden(Span { end, ..used }, |ms| end - ms);
        self.replace(&file, "reversed", hidden)
    }

    fn follow_speaker(&self, progress: &mut dyn FnMut(f64)) -> Result<Outcome> {
        if !self.has_picture() {
            return other("this only works with video");
        }
        let (canvas, shown) = (
            self.seq.width as f64,
            natural_size(self.project, self.seq, self.clip).0,
        );
        if shown * self.clip.transform.scale <= canvas * 1.02 {
            return other(
                "the whole width of this clip is visible; make it fill the picture first",
            );
        }
        let analysis = self.folder.analysis(self.asset, None)?;
        let found = speaker::follow(
            &self.source,
            self.asset,
            &analysis,
            self.clip,
            (canvas, shown),
            self.cancel,
            progress,
        )?;
        let Some(path) = found else {
            return other("no faces were found in this clip");
        };
        let mut keyframes = self.clip.keyframes.clone();
        keyframes.retain(|k| k.property != KeyframeProperty::X);
        keyframes.extend(path);
        Ok(Command::SetKeyframes {
            clip_id: self.clip.id.clone(),
            keyframes,
        }
        .into())
    }

    fn stabilize(&self, progress: &mut dyn FnMut(f64)) -> Result<Outcome> {
        if !self.has_picture() {
            return other("this only works with video");
        }
        if !self.still_hidden(self.used(), |ms| ms).is_empty() {
            return other(
                "steadying moves the picture, so what is hidden in it would become visible; show it \
                 again, steady the clip and then hide it again",
            );
        }
        let temp = self.folder.temp_dir()?;
        // The name of the measurements is relative, because a full path would need escaping.
        let mut c = self.input();
        c.args(["-an", "-vf", "vidstabdetect=shakiness=6:result=moves.trf"])
            .args(["-f", "null", "-"])
            .current_dir(temp.path());
        let seconds = self.used().duration() as f64 / 1000.0;
        media::run_with_progress(&mut c, self.cancel, |t| {
            progress((t / seconds * 0.4).clamp(0.0, 0.4));
        })?;
        let mut c = self.input();
        c.args([
            "-vf",
            "vidstabtransform=input=moves.trf:smoothing=20:optzoom=1:interpol=bicubic,unsharp=5:5:0.4",
        ])
        .current_dir(temp.path());
        let file = self.output(&mut c, temp.path());
        media::run_with_progress(&mut c, self.cancel, |t| {
            progress((0.4 + t / seconds * 0.6).clamp(0.4, 0.99));
        })?;
        self.replace(&file, "steady", Vec::new())
    }

    fn freeze(&self, at_ms: Ms, duration_ms: Ms) -> Result<Outcome> {
        let clip = self.clip;
        if !self.has_picture() {
            return other("this only works with video");
        }
        if at_ms < clip.start_ms || at_ms >= clip.end_ms() {
            return other("the moment is outside the clip");
        }
        if !(100..=600_000).contains(&duration_ms) {
            return other("the length must be between 100 and 600000 ms");
        }
        let local = at_ms - clip.start_ms;
        let source = self.media.source_in_ms + played(self.clip, local as f64) as Ms;
        let temp = self.folder.temp_dir()?;
        let file = temp.path().join("frame.png");
        // The last picture up to this moment. Asking for the first one after it would find nothing
        // at the end of the file.
        let until = source as f64 / 1000.0 + 0.4 / self.seq.fps as f64;
        for before in [0.3, 3.0, 60.0] {
            let from = (until - before).max(0.0);
            let colors = match Hdr::of(self.asset) {
                Some(hdr) => hdr.filters("")?,
                None if media::is_untagged_hd(self.asset) => "scale=in_color_matrix=bt709".into(),
                None => "scale=in_color_matrix=auto".into(),
            };
            let mut c = media::ffmpeg();
            c.args(["-ss", &format!("{from:.4}")])
                .args(["-t", &format!("{:.4}", until - from)])
                .args(media::input(&self.source))
                .arg("-vf")
                .arg(format!("reverse,{colors}"))
                .args(["-frames:v", "1"])
                .arg(&file);
            media::run(&mut c, self.cancel)?;
            if file.is_file() {
                break;
            }
        }
        if !file.is_file() {
            return other("there is no picture at this moment");
        }
        let mut asset = self.adopt(&file, "frame")?;
        asset.facecam = self.asset.facecam;
        asset.hidden_areas = self.asset.hidden_areas.clone();
        asset.hidden_areas.retain_mut(|area| {
            let place = area.at(source as f64);
            let [x, y, w, h] = place
                .unwrap_or_default()
                .map(|v| (v * 10_000.0).round() as Ms);
            area.path = vec![[0, x, y, w, h]];
            place.is_some()
        });

        let mut still = Clip::new(
            at_ms,
            duration_ms,
            ClipContent::Media(MediaProps {
                asset_id: asset.id.clone(),
                fit: self.media.fit,
                ..Default::default()
            }),
        );
        still.transform = clip.transform.clone();
        let t = local as f64;
        still.transform.x = animated(clip, KeyframeProperty::X, t);
        still.transform.y = animated(clip, KeyframeProperty::Y, t);
        still.transform.scale = animated(clip, KeyframeProperty::Scale, t);
        still.transform.rotation = animated(clip, KeyframeProperty::Rotation, t);
        still.transform.opacity = animated(clip, KeyframeProperty::Opacity, t);
        still.effects = effects_at(clip, t);
        still.look_area = clip.look_area.clone();
        still.key = clip.key.clone();
        still.mask = clip.mask.clone();

        let mut commands = Vec::new();
        let mut later: Vec<(String, Ms)> = self
            .track
            .clips
            .iter()
            .filter(|c| c.start_ms >= at_ms)
            .map(|c| (c.id.clone(), c.start_ms))
            .collect();
        if at_ms > clip.start_ms {
            let new_clip_id = new_id("clip");
            commands.push(Command::SplitClip {
                clip_id: clip.id.clone(),
                at_ms,
                new_clip_id: new_clip_id.clone(),
            });
            later.insert(0, (new_clip_id, at_ms));
        }
        commands.extend(
            later
                .into_iter()
                .rev()
                .map(|(clip_id, start)| Command::MoveClip {
                    clip_id,
                    start_ms: start + duration_ms,
                    track_id: None,
                }),
        );
        commands.push(Command::AddClip {
            track_id: self.track.id.clone(),
            clip: still,
        });
        Ok(Outcome {
            asset: Some(asset),
            command: Command::batch("Freeze frame", commands),
        })
    }

    fn remove_silences(&self, min_silence: Ms, padding: Ms) -> Result<Outcome> {
        if !self.asset.has_audio {
            return other("this clip has no sound");
        }
        let analysis = self.folder.analysis(self.asset, None)?;
        let used = self.used();
        let sounds = analysis.sounding(
            self.asset.duration_ms,
            min_silence.max(100),
            padding.clamp(0, 2000),
        );
        // Silent parts on the timeline.
        let mut gaps = Vec::new();
        let mut at = self.clip.start_ms;
        for sound in sounds.iter().filter(|s| s.overlap(&used) > 0) {
            let start = self.to_timeline(sound.start.max(used.start));
            if start - at >= 50 {
                gaps.push((at, start));
            }
            at = self.to_timeline(sound.end.min(used.end));
        }
        if at == self.clip.start_ms {
            return other("this clip is silent from beginning to end");
        }
        if self.clip.end_ms() - at >= 50 {
            gaps.push((at, self.clip.end_ms()));
        }
        if gaps.is_empty() {
            return other("no silences were found in this clip");
        }
        let parts: Vec<Part> = (gaps.into_iter())
            .map(|(from_ms, to)| Part {
                from_ms,
                to_ms: Some(to),
            })
            .collect();
        // Texts and music belong to what is seen, but a voice on its own track does not change it.
        let only = (self.track.kind == TrackKind::Audio).then_some(&*self.track.id);
        let mut cut = arrange::cut_out(self.project, &self.seq.id, only, &parts)?;
        if let Command::Batch { label, .. } = &mut cut {
            *label = "Remove silences".into();
        }
        Ok(cut.into())
    }

    fn split_scenes(&self) -> Result<Outcome> {
        if !self.has_picture() {
            return other("this only works with video");
        }
        const EDGE: Ms = 200;
        let used = self.used();
        let scenes = self.folder.analysis(self.asset, None)?.scenes;
        let commands: Vec<Command> = scenes
            .into_iter()
            .filter(|s| (used.start..used.end).contains(s))
            .map(|s| self.to_timeline(s))
            .filter(|t| *t > self.clip.start_ms + EDGE && *t < self.clip.end_ms() - EDGE)
            .rev()
            .map(|at_ms| Command::SplitClip {
                clip_id: self.clip.id.clone(),
                at_ms,
                new_clip_id: new_id("clip"),
            })
            .collect();
        if commands.is_empty() {
            return other("no scene changes were found in this clip");
        }
        Ok(Command::batch("Split scenes", commands).into())
    }

    fn duck(&self, level: f64, progress: &mut dyn FnMut(f64)) -> Result<Outcome> {
        if !(0.0..=1.0).contains(&level) {
            return other("level must be between 0 and 1");
        }
        let others: Vec<(&Clip, &MediaProps, &Asset)> = self
            .seq
            .tracks
            .iter()
            .filter(|t| !t.muted && t.id != self.track.id)
            .flat_map(|t| &t.clips)
            .filter(|c| !c.audio.muted && c.start_ms < self.clip.end_ms())
            .filter(|c| c.end_ms() > self.clip.start_ms)
            .filter_map(|c| {
                let m = c.media()?;
                let asset = self.project.asset(&m.asset_id)?;
                asset.has_audio.then_some((c, m, asset))
            })
            .collect();
        let mut voices = Vec::new();
        for (i, (clip, media, asset)) in others.iter().enumerate() {
            self.cancel.check()?;
            let analysis = self.folder.analysis(asset, None)?;
            for sound in analysis.sounding(asset.duration_ms, 700, 100) {
                let start = to_timeline(clip, media, sound.start).max(clip.start_ms);
                let end = to_timeline(clip, media, sound.end).min(clip.end_ms());
                if end > start {
                    voices.push(Span { start, end });
                }
            }
            progress((i + 1) as f64 / others.len() as f64);
        }
        voices.sort_by_key(|v| v.start);
        let mut keyframes: Vec<Keyframe> = self
            .clip
            .keyframes
            .iter()
            .filter(|k| k.property != KeyframeProperty::Volume)
            .cloned()
            .collect();
        keyframes.extend(duck_keyframes(self.clip, voices, level));
        if keyframes
            .iter()
            .all(|k| k.property != KeyframeProperty::Volume)
        {
            return other("nothing else makes sound during this clip");
        }
        keyframes.sort_by_key(|k| k.at_ms);
        Ok(Command::SetKeyframes {
            clip_id: self.clip.id.clone(),
            keyframes,
        }
        .into())
    }

    fn mark_beats(&self) -> Result<Outcome> {
        let used = self.used();
        let range = self.clip.start_ms..self.clip.end_ms();
        let old = self.seq.markers.iter();
        let mut commands: Vec<Command> = old
            .filter(|m| m.label == BEAT && range.contains(&m.at_ms))
            .map(|m| Command::RemoveMarker {
                marker_id: m.id.clone(),
            })
            .collect();
        let removed = commands.len();
        let beats = self.folder.analysis(self.asset, None)?.beats;
        commands.extend(
            beats
                .into_iter()
                .filter(|b| (used.start..used.end).contains(b))
                .map(|b| Command::AddMarker {
                    sequence_id: self.seq.id.clone(),
                    marker: Marker::new(self.to_timeline(b), BEAT),
                }),
        );
        if commands.len() == removed {
            return other("no beat was found in this clip");
        }
        Ok(Command::batch("Mark beats", commands).into())
    }
}

/// Where each clip has to begin so that all of them sound the same at the same time. The first one
/// stays. The others can end up before the start of the timeline.
fn matching_starts(
    folder: &Folder,
    project: &Project,
    clip_ids: &[String],
    cancel: &Cancel,
    progress: &mut dyn FnMut(f64),
) -> Result<Vec<Ms>> {
    struct Recording<'a> {
        name: &'a str,
        clip: &'a Clip,
        /// Where in its file the clip begins.
        source_in: f64,
        sound: usize,
        /// Where its file begins on the timeline.
        zero: Option<f64>,
    }
    let mut sounds: Vec<(&str, sync::Sound)> = Vec::new();
    let mut all: Vec<Recording> = Vec::new();
    for (n, id) in clip_ids.iter().enumerate() {
        let found = project.find_clip(id);
        let (_, _, clip) = found.ok_or_else(|| Error::Other(format!("clip not found: {id}")))?;
        let asset = clip.media().and_then(|m| project.asset(&m.asset_id));
        let (Some(media), Some(asset)) = (clip.media(), asset.filter(|a| a.has_audio)) else {
            return other("only clips with sound can be matched");
        };
        let changing = |k: &Keyframe| k.property == KeyframeProperty::Speed;
        if media.speed != 1.0 || clip.keyframes.iter().any(changing) {
            return other(format!("\"{}\" has to play at normal speed", asset.name));
        }
        let known = sounds.iter().position(|(id, _)| *id == asset.id);
        let sound = match known {
            Some(i) => i,
            None => {
                sounds.push((&asset.id, sync::listen(&folder.asset_path(asset)?, cancel)?));
                sounds.len() - 1
            }
        };
        let source_in = media.source_in_ms as f64;
        all.push(Recording {
            name: &asset.name,
            clip,
            source_in,
            sound,
            zero: (n == 0).then_some(clip.start_ms as f64 - source_in),
        });
        progress(0.8 * (n + 1) as f64 / clip_ids.len() as f64);
    }
    if all.len() < 2 {
        return other("choose at least two clips");
    }
    // Two cameras may not have recorded at the same time, but a third one did with both.
    loop {
        let mut news = false;
        for i in 0..all.len() {
            if all[i].zero.is_some() {
                continue;
            }
            for k in 0..all.len() {
                let Some(zero) = all[k].zero else { continue };
                cancel.check()?;
                let begins = if all[k].sound == all[i].sound {
                    Some(0.0)
                } else {
                    sync::offset(&sounds[all[k].sound].1, &sounds[all[i].sound].1)
                };
                if let Some(ms) = begins {
                    all[i].zero = Some(zero + ms);
                    news = true;
                    break;
                }
            }
        }
        let missing = all.iter().find(|r| r.zero.is_none());
        match missing {
            Some(r) if !news => {
                return other(format!(
                    "\"{}\" does not sound like the others. Were they recorded at the same time?",
                    r.name
                ));
            }
            Some(_) => {}
            None => break,
        }
    }
    let start = |r: &Recording| match r.zero {
        Some(zero) => (zero + r.source_in).round() as Ms,
        None => r.clip.start_ms,
    };
    Ok(all.iter().map(start).collect())
}

/// Moves clips to where they fit. The first one stays, so what would begin before the timeline is
/// shortened.
fn move_to_match(
    project: &Project,
    seq_id: &str,
    ids: &[String],
    starts: &[Ms],
) -> Result<Command> {
    let mut work = project.clone();
    let mut commands = Vec::new();
    for (id, start) in ids.iter().zip(starts).skip(1) {
        let found = work.find_clip(id).filter(|(s, _, _)| s.id == seq_id);
        let Some((_, _, clip)) = found else {
            return other("the clips have to be in the same sequence");
        };
        let mut start = *start;
        if start < 0 {
            if clip.duration_ms + start <= 0 {
                return other("a part of the recording would begin before the timeline");
            }
            let trim = Command::TrimClip {
                clip_id: id.clone(),
                start_ms: clip.start_ms - start,
                duration_ms: clip.duration_ms + start,
            };
            work.apply(&trim)?;
            commands.push(trim);
            start = 0;
        }
        let Some(seq) = work.sequence(seq_id) else {
            return other("sequence not found");
        };
        for step in arrange::put(seq, id, start)? {
            work.apply(&step)?;
            commands.push(step);
        }
    }
    Ok(Command::batch("Match by sound", commands))
}

/// The most that a clip may be beside the object it follows, as a fraction of the canvas.
const FOLLOW_TOLERANCE: f64 = 0.0008;

fn follow_object(
    folder: &Folder,
    project: &Project,
    (seq, clip): (&Sequence, &Clip),
    tool: &ClipTool,
    cancel: &Cancel,
    progress: &mut dyn FnMut(f64),
) -> Result<Outcome> {
    let ClipTool::FollowObject {
        target_id,
        at_ms,
        x,
        y,
        width,
        height,
        resize,
        ..
    } = tool
    else {
        unreachable!("only called for this tool");
    };
    if !(0.005..=1.0).contains(width) || !(0.005..=1.0).contains(height) {
        return other("the area of the object must be between 0.005 and 1 of the canvas");
    }
    let is_video = |c: &Clip| {
        let asset = c.media().and_then(|m| project.asset(&m.asset_id));
        asset.is_some_and(|a| a.kind == AssetKind::Video)
    };
    let shows = |c: &&Clip| {
        let within = c.start_ms <= *at_ms && *at_ms < c.end_ms();
        let (u, v) = Mapping::new(project, seq, c, (*at_ms - c.start_ms) as f64).in_picture(*x, *y);
        within
            && c.id != clip.id
            && is_video(c)
            && (0.0..=1.0).contains(&u)
            && (0.0..=1.0).contains(&v)
    };
    let tracks = seq.tracks.iter().rev();
    let tracks = tracks.filter(|t| t.kind == TrackKind::Visual && !t.hidden);
    let mut videos = tracks.flat_map(|t| &t.clips).filter(shows);
    let target = videos.find(|c| target_id.is_empty() || c.id == *target_id);
    let Some(target) = target else {
        return other("there is no video at this place and moment");
    };
    let (Some(media), Some(asset)) = (
        target.media(),
        target.media().and_then(|m| project.asset(&m.asset_id)),
    ) else {
        return other("there is no video at this place and moment");
    };
    let (start, end) = (
        clip.start_ms.max(target.start_ms),
        clip.end_ms().min(target.end_ms()),
    );
    if !(start..end).contains(at_ms) {
        return other("both clips have to be visible at this moment");
    }

    // The pictures of the video at the same moments as in the export.
    let seconds = (end - start) as f64 / 1000.0;
    let (fps, w, h) = hide::small(asset, end - start);
    let fps = fps.min(seq.fps as f64);
    let local = (start - target.start_ms) as f64 / 1000.0;
    let from = video_start(target, media, local, fps);
    let filter = format!(
        "setpts={},fps={fps:.4}:start_time=0,scale={w}:{h}:flags=area,format=rgb24",
        retimed(target, local, from.early)
    );
    let mut c = media::ffmpeg();
    c.args(["-ss", &format!("{:.6}", from.source - from.early)])
        .args(["-t", &format!("{:.6}", from.early + from.length)])
        .args(media::input(&folder.asset_path(asset)?))
        .args(["-map", "0:v:0", "-an", "-vf", &filter])
        .args(["-frames:v", &((seconds * fps).ceil() as i64).to_string()])
        .args(["-f", "rawvideo", "pipe:1"]);
    let frames = track::Frames::new(w, h, media::output_unless(&mut c, cancel)?);
    progress(0.2);

    let mapping = |ms: f64| Mapping::new(project, seq, target, ms - target.start_ms as f64);
    let chosen = mapping(*at_ms as f64);
    let (u, v) = chosen.in_picture(*x, *y);
    let (across, down) = chosen.scale();
    let object = (
        width * seq.width as f64 / across * w as f64,
        height * seq.height as f64 / down * h as f64,
    );
    let first = ((*at_ms - start) as f64 / 1000.0 * fps).round() as usize;
    let first = first.min(frames.count().saturating_sub(1));
    let places = track::follow(
        &frames,
        first,
        (u * w as f64, v * h as f64),
        object,
        cancel,
        |p| progress(0.2 + 0.8 * p),
    )?;

    // From the pictures back to the canvas, where the video itself can move.
    let moment = |n: usize| start as f64 + n as f64 * 1000.0 / fps;
    let path: Vec<(f64, f64, f64)> = places
        .iter()
        .enumerate()
        .map(|(n, p)| {
            let map = mapping(moment(n));
            let (x, y) = map.on_canvas(p.x / w as f64, p.y / h as f64);
            (x, y, p.scale * map.scale().0 / across)
        })
        .collect();
    let chosen = path[first];
    let own = (*at_ms - clip.start_ms) as f64;
    let resize =
        resize.unwrap_or(clip.is_adjustment() || matches!(clip.content, ClipContent::Shape(_)));
    let now = |property| animated(clip, property, own);
    let mut lines = vec![
        (
            KeyframeProperty::X,
            now(KeyframeProperty::X) - chosen.0,
            1.0,
        ),
        (
            KeyframeProperty::Y,
            now(KeyframeProperty::Y) - chosen.1,
            1.0,
        ),
    ];
    if resize {
        lines.push((
            KeyframeProperty::Scale,
            0.0,
            now(KeyframeProperty::Scale) / chosen.2,
        ));
    }
    let mut keyframes: Vec<Keyframe> = clip.keyframes.clone();
    keyframes.retain(|k| lines.iter().all(|(property, ..)| *property != k.property));
    let room = 480usize.saturating_sub(keyframes.len()) / lines.len();
    for (property, add, times) in lines {
        let values = path.iter().map(|p| match property {
            KeyframeProperty::X => (p.0 + add).clamp(-10.0, 10.0),
            KeyframeProperty::Y => (p.1 + add).clamp(-10.0, 10.0),
            _ => (p.2 * times).clamp(0.01, 20.0),
        });
        let values: Vec<f64> = values.collect();
        let mut tolerance = FOLLOW_TOLERANCE;
        let mut needed = track::needed(&values, tolerance);
        while needed.len() > room {
            tolerance *= 1.5;
            needed = track::needed(&values, tolerance);
        }
        keyframes.extend(needed.into_iter().map(|n| Keyframe {
            property,
            at_ms: moment(n).round() as Ms - clip.start_ms,
            value: (values[n] * 100_000.0).round() / 100_000.0,
            easing: Easing::Linear,
        }));
    }
    Ok(Command::SetKeyframes {
        clip_id: clip.id.clone(),
        keyframes,
    }
    .into())
}

pub(crate) fn to_timeline(clip: &Clip, media: &MediaProps, source_ms: Ms) -> Ms {
    clip.start_ms + local_at(clip, (source_ms - media.source_in_ms) as f64).round() as Ms
}

/// Volume keyframes that are low during the given parts of the timeline.
fn duck_keyframes(clip: &Clip, voices: Vec<Span>, level: f64) -> Vec<Keyframe> {
    const DOWN: Ms = 250;
    const UP: Ms = 450;
    /// A clip can only have a limited number of keyframes.
    const MOST: usize = 100;
    let mut gap = DOWN + UP + 300;
    let merged = loop {
        let mut merged: Vec<Span> = Vec::new();
        for voice in &voices {
            match merged.last_mut() {
                Some(last) if voice.start - last.end < gap => last.end = last.end.max(voice.end),
                _ => merged.push(*voice),
            }
        }
        if merged.len() <= MOST {
            break merged;
        }
        gap *= 2;
    };
    let normal = clip.audio.volume;
    let inside = |v: &Span| v.start < clip.end_ms() && v.end > clip.start_ms;
    merged
        .into_iter()
        .filter(inside)
        .flat_map(|v| {
            let low = normal * level;
            [
                (v.start - DOWN, normal),
                (v.start, low),
                (v.end, low),
                (v.end + UP, normal),
            ]
        })
        .map(|(at, value)| Keyframe {
            property: KeyframeProperty::Volume,
            at_ms: at - clip.start_ms,
            value,
            easing: Easing::Linear,
        })
        .collect()
}
