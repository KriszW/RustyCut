//! Preview features that build new sequences from raw footage: smart edit and reels.
//!
//! The results are ordinary sequences, so everything in them can be edited afterwards. The
//! original sequences are never changed.

use crate::analysis::{Analysis, Segment, Span, captions};
use crate::arrange::Part;
use crate::command::Command;
use crate::evaluate::{local_at, natural_size};
use crate::facecam::{self, FacecamPlace};
use crate::folder::Folder;
use crate::highlights::{self, Highlight};
use crate::llm::LlmConfig;
use crate::media::{Error, Result, other};
use crate::model::*;
use crate::{facecam_tools, speaker, transcribe};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const MIN_SILENCE_MS: Ms = 500;
const PADDING_MS: Ms = 120;
const IMAGE_MS: Ms = 3000;
/// Longer takes are divided so that the best part of each can be chosen.
const MAX_SEGMENT_MS: Ms = 8000;
const MIN_SEGMENT_MS: Ms = 400;

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SmartEditOptions {
    /// Media to use, in order. Empty means every video and image in the project.
    pub asset_ids: Vec<String>,
    pub cut_silences: bool,
    /// Keep only the strongest moments until this length is reached. 0 keeps everything.
    pub target_ms: Ms,
    /// Music to put underneath. Cuts are moved onto its beat.
    pub music_asset_id: Option<String>,
    /// Needs the speech model.
    pub captions: bool,
    pub transitions: bool,
}

impl Default for SmartEditOptions {
    fn default() -> Self {
        SmartEditOptions {
            asset_ids: Vec::new(),
            cut_silences: true,
            target_ms: 0,
            music_asset_id: None,
            captions: false,
            transitions: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ReelOptions {
    /// Video to take the reels from. Empty means the longest one.
    pub asset_id: String,
    pub count: usize,
    pub min_ms: Ms,
    pub max_ms: Ms,
    /// Adds captions if the speech model is installed.
    pub captions: bool,
    /// Lets the language model choose by what is said, if there is one and the speech model is
    /// installed.
    pub judge_content: bool,
    /// Moves the picture so that the person who speaks stays in it. Otherwise the middle of the
    /// video is shown.
    pub follow_speaker: bool,
    /// Puts the facecam of a game or screen recording above or below the rest. Top is usual.
    pub facecam: FacecamPlace,
}

impl Default for ReelOptions {
    fn default() -> Self {
        ReelOptions {
            asset_id: String::new(),
            count: 3,
            min_ms: 12_000,
            max_ms: 60_000,
            captions: true,
            judge_content: true,
            follow_speaker: true,
            facecam: FacecamPlace::None,
        }
    }
}

struct Piece<'a> {
    asset: &'a Asset,
    analysis: Option<&'a Analysis>,
    span: Span,
    score: f64,
}

pub fn smart_edit(
    folder: &Folder,
    project: &Project,
    options: &SmartEditOptions,
) -> Result<Sequence> {
    let mut assets: Vec<&Asset> = Vec::new();
    if options.asset_ids.is_empty() {
        assets.extend(
            project
                .assets
                .iter()
                .filter(|a| a.kind != AssetKind::Audio && !a.missing),
        );
    }
    for id in &options.asset_ids {
        match project.asset(id) {
            Some(a) if a.kind != AssetKind::Audio => assets.push(a),
            Some(a) => return other(format!("{} is not a video or image", a.name)),
            None => return other(format!("asset not found: {id}")),
        }
    }
    if assets.is_empty() {
        return other("add at least one video or image to the project first");
    }
    let model = options.captions.then(require_model).transpose()?;
    let mut analysed = Vec::new();
    for (i, asset) in assets.iter().enumerate() {
        folder.job.cancel.check()?;
        analysed.push(match asset.kind {
            AssetKind::Video => Some(folder.analysis(asset, model.as_deref())?),
            _ => None,
        });
        let share = (i + 1) as f64 / (assets.len() + 1) as f64;
        folder.job.progress(share);
    }
    let music = match options
        .music_asset_id
        .as_deref()
        .filter(|id| !id.is_empty())
    {
        Some(id) => match project.asset(id).filter(|a| a.has_audio) {
            Some(a) => Some((a, folder.analysis(a, None)?)),
            None => return other("the chosen music has no sound"),
        },
        None => None,
    };
    let sources: Vec<(&Asset, Option<&Analysis>)> = assets
        .iter()
        .copied()
        .zip(analysed.iter().map(Option::as_ref))
        .collect();
    Ok(plan_smart_edit(
        project.kind,
        &sources,
        music.as_ref().map(|(a, m)| (*a, m)),
        options,
    ))
}

/// The decisions behind a smart edit, separate from reading any files.
pub fn plan_smart_edit(
    kind: ProjectKind,
    sources: &[(&Asset, Option<&Analysis>)],
    music: Option<(&Asset, &Analysis)>,
    options: &SmartEditOptions,
) -> Sequence {
    let mut pieces = Vec::new();
    for &(asset, analysis) in sources {
        for span in segments(asset, analysis, options.cut_silences) {
            pieces.push(Piece {
                asset,
                analysis,
                span,
                score: analysis.map_or(0.4, |a| interest(a, asset, span)),
            });
        }
    }
    if options.target_ms > 0 {
        keep_best(&mut pieces, options.target_ms);
    }
    let beats = music.map(|(_, a)| a.beats.as_slice()).unwrap_or_default();
    if !beats.is_empty() {
        snap_to_beats(&mut pieces, beats);
    }

    let mut seq = Sequence::new("Smart edit", kind);
    let mut at = 0;
    let mut has_speech = false;
    for (i, piece) in pieces.iter().enumerate() {
        let mut clip = media_clip(piece.asset, at, piece.span, Fit::Cover);
        if piece.asset.kind == AssetKind::Image {
            // A slow zoom keeps still pictures alive.
            clip.keyframes = vec![
                Keyframe {
                    property: KeyframeProperty::Scale,
                    at_ms: 0,
                    value: 1.0,
                    easing: Easing::Linear,
                },
                Keyframe {
                    property: KeyframeProperty::Scale,
                    at_ms: clip.duration_ms,
                    value: 1.08,
                    easing: Easing::Linear,
                },
            ];
        }
        let new_source = i > 0 && pieces[i - 1].asset.id != piece.asset.id;
        if options.transitions && new_source {
            clip.transition = Some(Transition {
                kind: TransitionKind::Fade,
                duration_ms: 300.min(clip.duration_ms / 2).max(1),
            });
        }
        if let Some(transcript) = piece.analysis.and_then(|a| a.transcript.as_ref()) {
            has_speech |= !transcript.is_empty();
            // The transcript can be left over from something else.
            if options.captions {
                let style = CaptionStyle::default_for(kind);
                let spoken = spoken_during(&clip, transcript, style.words);
                place_captions(&mut seq.tracks[1], spoken, &style);
            }
        }
        at += clip.duration_ms;
        seq.tracks[0].clips.push(clip);
    }
    if let Some((asset, _)) = music {
        let mut start = 0;
        while start < at {
            let length = asset.duration_ms.min(at - start);
            let span = Span {
                start: 0,
                end: length,
            };
            let mut clip = media_clip(asset, start, span, Fit::Contain);
            clip.audio.volume = if has_speech { 0.2 } else { 0.4 };
            if start + length == at {
                clip.audio.fade_out_ms = 1500.min(length);
            }
            seq.tracks[2].clips.push(clip);
            if length < 1000 {
                break;
            }
            start += length;
        }
    }
    seq
}

fn media_clip(asset: &Asset, start: Ms, span: Span, fit: Fit) -> Clip {
    Clip::new(
        start,
        span.duration(),
        ClipContent::Media(MediaProps {
            asset_id: asset.id.clone(),
            source_in_ms: span.start,
            speed: 1.0,
            fit,
        }),
    )
}

fn segments(asset: &Asset, analysis: Option<&Analysis>, cut_silences: bool) -> Vec<Span> {
    let whole = Span {
        start: 0,
        end: asset.duration_ms,
    };
    let Some(a) = analysis else {
        return vec![Span {
            start: 0,
            end: IMAGE_MS,
        }];
    };
    let mut spans = vec![whole];
    if cut_silences && !a.loudness.is_empty() {
        let sounding = a.sounding(asset.duration_ms, MIN_SILENCE_MS, PADDING_MS);
        // A clip without any sound may still have been filmed for its picture.
        if !sounding.is_empty() {
            spans = sounding;
        }
    }
    let mut out = Vec::new();
    for span in spans {
        let mut start = span.start;
        let cuts = a
            .scenes
            .iter()
            .copied()
            .filter(|&c| c > span.start && c < span.end);
        for end in cuts.chain([span.end]) {
            if end - start < MIN_SEGMENT_MS && end != span.end {
                continue;
            }
            let parts = ((end - start) as f64 / MAX_SEGMENT_MS as f64)
                .ceil()
                .max(1.0) as Ms;
            for i in 0..parts {
                out.push(Span {
                    start: start + (end - start) * i / parts,
                    end: start + (end - start) * (i + 1) / parts,
                });
            }
            start = end;
        }
    }
    out.retain(|s| s.duration() >= MIN_SEGMENT_MS.min(asset.duration_ms));
    out
}

/// How interesting a moment is compared with the rest of its file, from 0 to 1.
fn interest(a: &Analysis, asset: &Asset, span: Span) -> f64 {
    let whole = Span {
        start: 0,
        end: asset.duration_ms,
    };
    let sounding = a.sounding(asset.duration_ms, MIN_SILENCE_MS, 0);
    let loudness = |s| a.audible_loudness(&sounding, s).unwrap_or(-90.0);
    let louder = (loudness(span) - loudness(whole)) / 12.0;
    let cuts = a
        .scenes
        .iter()
        .filter(|&&c| c >= span.start && c < span.end)
        .count();
    let speech: Ms = a.transcript.iter().flatten().map(|s| s.overlap(span)).sum();
    let speech = speech as f64 / span.duration().max(1) as f64;
    (0.4 + 0.35 * louder.clamp(-1.0, 1.0) + 0.1 * cuts.min(2) as f64 + 0.15 * speech)
        .clamp(0.0, 1.0)
}

impl Segment {
    fn overlap(&self, span: Span) -> Ms {
        Span {
            start: self.start_ms,
            end: self.end_ms,
        }
        .overlap(&span)
    }
}

/// Drops the weakest pieces and keeps the order of the rest.
fn keep_best(pieces: &mut Vec<Piece>, target: Ms) {
    let mut order: Vec<usize> = (0..pieces.len()).collect();
    order.sort_by(|&a, &b| pieces[b].score.total_cmp(&pieces[a].score));
    let mut keep = vec![false; pieces.len()];
    let mut left = target;
    for i in order {
        if left < MIN_SEGMENT_MS {
            break;
        }
        let piece = &mut pieces[i];
        let length = piece.span.duration().min(left);
        piece.span.end = piece.span.start + length;
        left -= length;
        keep[i] = true;
    }
    let mut keep = keep.into_iter();
    pieces.retain(|_| keep.next().unwrap_or(false));
}

/// Shortens pieces so that every cut falls on a beat.
fn snap_to_beats(pieces: &mut Vec<Piece>, beats: &[Ms]) {
    let mut at = 0;
    pieces.retain_mut(|piece| {
        let end = at + piece.span.duration();
        let beat = beats
            .iter()
            .copied()
            .rfind(|&b| b <= end && b >= at + MIN_SEGMENT_MS);
        if let Some(beat) = beat {
            piece.span.end = piece.span.start + (beat - at);
        }
        at += piece.span.duration();
        piece.span.duration() > 0
    });
}

/// How captions look and where they are.
struct CaptionStyle {
    words: usize,
    y: f64,
    text: TextProps,
}

impl CaptionStyle {
    fn default_for(kind: ProjectKind) -> Self {
        let (words, size, y) = match kind {
            ProjectKind::Vertical => (3, 84.0, 0.22),
            ProjectKind::Horizontal => (7, 60.0, 0.38),
        };
        CaptionStyle {
            words,
            y,
            text: TextProps {
                size,
                stroke_width: size / 12.0,
                shadow: true,
                ..Default::default()
            },
        }
    }
}

/// What is said during a clip, in timeline positions. Of what goes on in the next clip, only the words
/// that are heard in this one.
fn spoken_during(clip: &Clip, transcript: &[Segment], words: usize) -> Vec<Segment> {
    let Some(media) = clip.media() else {
        return Vec::new();
    };
    let to_timeline =
        |ms: Ms| clip.start_ms + local_at(clip, (ms - media.source_in_ms) as f64).round() as Ms;
    captions(transcript, words)
        .iter()
        .filter_map(|c| {
            let mut words = captions(std::slice::from_ref(c), 1);
            words.retain(|w| {
                let middle = to_timeline((w.start_ms + w.end_ms) / 2);
                middle >= clip.start_ms && middle < clip.end_ms()
            });
            let start_ms = to_timeline(words.first()?.start_ms).max(clip.start_ms);
            let end_ms = to_timeline(words.last()?.end_ms).min(clip.end_ms());
            let words: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
            (end_ms - start_ms >= 80).then(|| Segment {
                start_ms,
                end_ms,
                text: words.join(" "),
            })
        })
        .collect()
}

fn place_captions(track: &mut Track, mut spoken: Vec<Segment>, style: &CaptionStyle) {
    spoken.sort_by_key(|s| s.start_ms);
    for s in spoken {
        let start = s.start_ms.max(track.end_ms());
        if s.end_ms <= start {
            continue;
        }
        let mut clip = Clip::new(
            start,
            s.end_ms - start,
            ClipContent::Text(TextProps {
                text: s.text,
                ..style.text.clone()
            }),
        );
        clip.transform.y = style.y;
        track.clips.push(clip);
    }
}

pub(crate) const CAPTION_TRACK: &str = "Captions";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct CaptionOptions {
    /// Empty for the main sequence.
    pub sequence_id: String,
    /// Media whose speech is captioned. Empty means every video and every recorded voice. Other audio
    /// files are usually music, so they only count if nobody speaks in the videos.
    pub asset_ids: Vec<String>,
    /// 0 chooses a number that suits the format.
    pub words_per_caption: usize,
    /// Vertical position. Leave out to choose one that suits the format.
    pub y: Option<f64>,
    /// Text settings that differ from the default style.
    pub style: TextPatch,
}

/// Everything that is said in a sequence. `listen` writes down what is said in one file.
fn speech(
    project: &Project,
    seq: &Sequence,
    chosen: &[String],
    words: usize,
    listen: impl Fn(&Asset) -> Result<Vec<Segment>>,
) -> Result<Vec<Segment>> {
    let said_in = |wanted: &dyn Fn(&Asset) -> bool| {
        let mut spoken = Vec::new();
        let audible = seq.tracks.iter().filter(|t| !t.muted);
        for clip in audible.flat_map(|t| &t.clips).filter(|c| !c.audio.muted) {
            let asset = clip.media().and_then(|m| project.asset(&m.asset_id));
            if let Some(asset) = asset.filter(|a| a.has_audio && wanted(a)) {
                spoken.extend(spoken_during(clip, &listen(asset)?, words));
            }
        }
        Ok(spoken)
    };
    if !chosen.is_empty() {
        return said_in(&|a| chosen.contains(&a.id));
    }
    let spoken: Vec<Segment> = said_in(&|a| a.kind == AssetKind::Video || a.is_recording())?;
    if spoken.is_empty() {
        return said_in(&|a| a.kind == AssetKind::Audio);
    }
    Ok(spoken)
}

/// Short enough to say where something begins, and long enough to understand it.
const WORDS_PER_LINE: usize = 16;

/// What is said in a sequence, with times on its timeline. `asset_ids` as in [`CaptionOptions`].
pub fn sequence_transcript(
    folder: &Folder,
    project: &Project,
    seq: &Sequence,
    asset_ids: &[String],
) -> Result<Vec<Segment>> {
    let model = require_model()?;
    let mut said = speech(project, seq, asset_ids, WORDS_PER_LINE, |asset| {
        Ok(folder.analysis(asset, Some(&model))?.sentences())
    })?;
    said.sort_by_key(|s| s.start_ms);
    Ok(said)
}

/// What is said in a part of a sequence as `: “words”`, as far as somebody listened to its files before.
pub(crate) fn said_during(
    folder: &Folder,
    project: &Project,
    seq: &Sequence,
    part: &Part,
) -> String {
    let heard = |asset: &Asset| {
        let known = folder.known_analysis(asset);
        Ok(known.map(|a| a.sentences()).unwrap_or_default())
    };
    let mut words = speech(project, seq, &[], 1, heard).unwrap_or_default();
    words.sort_by_key(|w| w.start_ms);
    words.retain(|w| {
        let middle = (w.start_ms + w.end_ms) / 2;
        middle >= part.from_ms && part.to_ms.is_none_or(|to| middle < to)
    });
    if words.is_empty() {
        return String::new();
    }
    let words: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
    format!(": “{}”", beginning_and_end(&words))
}

fn beginning_and_end(words: &[&str]) -> String {
    const EACH: usize = 10;
    if words.len() <= 2 * EACH {
        return words.join(" ");
    }
    let (start, end) = (&words[..EACH], &words[words.len() - EACH..]);
    format!("{} … {}", start.join(" "), end.join(" "))
}

/// Captions for a timeline that already exists, on their own track. An older caption track is
/// replaced.
pub fn caption_sequence(
    folder: &Folder,
    project: &Project,
    seq: &Sequence,
    options: &CaptionOptions,
) -> Result<Command> {
    let model = require_model()?;
    let kind = if seq.height > seq.width {
        ProjectKind::Vertical
    } else {
        ProjectKind::Horizontal
    };
    let mut style = CaptionStyle::default_for(kind);
    if options.words_per_caption > 0 {
        style.words = options.words_per_caption;
    }
    style.y = options.y.unwrap_or(style.y);
    options.style.apply(&mut style.text);

    let spoken = speech(project, seq, &options.asset_ids, style.words, |asset| {
        let transcript = folder.analysis(asset, Some(&model))?.transcript;
        Ok(transcript.unwrap_or_default())
    })?;
    let mut track = Track::new(CAPTION_TRACK, TrackKind::Visual);
    place_captions(&mut track, spoken, &style);
    if track.clips.is_empty() {
        return other("no speech was found in this sequence");
    }
    if options.y.is_none() {
        facecam::make_room(project, seq, &mut track);
    }
    let mut commands: Vec<Command> = seq
        .tracks
        .iter()
        .filter(|t| t.name == CAPTION_TRACK)
        .map(|t| Command::RemoveTrack {
            track_id: t.id.clone(),
        })
        .collect();
    commands.push(Command::AddTrack {
        sequence_id: seq.id.clone(),
        track,
        index: None,
    });
    Ok(Command::batch("Add captions", commands))
}

/// What is said in a media file.
pub fn transcript(folder: &Folder, asset: &Asset) -> Result<Vec<Segment>> {
    if !asset.has_audio {
        return other(format!("{} has no sound", asset.name));
    }
    let analysis = folder.analysis(asset, Some(&require_model()?))?;
    Ok(captions(&analysis.sentences(), WORDS_PER_LINE))
}

fn require_model() -> Result<std::path::PathBuf> {
    transcribe::installed_model().ok_or(Error::NoSpeechModel)
}

/// New sequences with the best moments of a video, and the facecam if it was found for them.
pub fn reels(
    folder: &Folder,
    project: &Project,
    options: &ReelOptions,
    llm: &LlmConfig,
) -> Result<Vec<Command>> {
    let job = &folder.job;
    let asset = if options.asset_id.is_empty() {
        project
            .assets
            .iter()
            .filter(|a| a.kind == AssetKind::Video && !a.missing)
            .max_by_key(|a| a.duration_ms)
    } else {
        project.asset(&options.asset_id)
    };
    let Some(asset) = asset.filter(|a| a.kind == AssetKind::Video) else {
        return other("choose a video to make reels from");
    };
    if options.min_ms < 1000 || options.max_ms < options.min_ms || options.count == 0 {
        return other("the reel length or count is not valid");
    }
    let mut commands = Vec::new();
    let mut facecam = asset.facecam;
    if options.facecam != FacecamPlace::None && facecam.is_none() {
        // Before everything else, because the rest can take long.
        job.step("Looking for the facecam");
        facecam = Some(facecam_tools::find(folder, asset, &job.cancel, &|_| ())?);
        commands.push(Command::SetFacecam {
            asset_id: asset.id.clone(),
            facecam,
        });
    }
    job.progress(0.05);
    let analysis = folder.analysis(asset, transcribe::installed_model().as_deref())?;
    job.progress(0.6);
    let said = analysis.transcript.as_deref().unwrap_or_default();
    let mut picks = Vec::new();
    let mut problem = None;
    if options.judge_content && llm.is_complete() && !said.is_empty() {
        let length = (options.min_ms, options.max_ms);
        let report = |p| job.progress(0.6 + 0.2 * p);
        job.step("Judging what is said");
        match highlights::find(llm, said, length, options.count, &job.cancel, report) {
            Ok(found) => picks = pick_highlights(asset, &analysis, found, options),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            // The measurements alone are still useful.
            Err(e) => problem = Some(format!("What is said was not judged: {e}")),
        }
    }
    job.progress(0.8);
    if picks.is_empty() {
        picks = pick_reels(asset, &analysis, options);
    }
    if picks.is_empty() {
        return other(format!(
            "{} is too short; it needs at least {} seconds",
            asset.name,
            options.min_ms / 1000
        ));
    }
    let source = folder.asset_path(asset)?;
    let count = picks.len() as f64;
    let mut reels = picks
        .into_iter()
        .enumerate()
        .map(|(i, pick)| {
            let Pick {
                span,
                mut score,
                title,
            } = pick;
            score.reasons.extend(problem.clone());
            let title = match title.is_empty() {
                true => reel_title(&analysis, span, i),
                false => format!("Reel {}: {title}", i + 1),
            };
            let mut seq = Sequence::new(title, ProjectKind::Vertical);
            let clip = media_clip(asset, 0, span, Fit::Cover);
            if let Some(t) = analysis.transcript.as_ref().filter(|_| options.captions) {
                let style = CaptionStyle::default_for(ProjectKind::Vertical);
                let spoken = spoken_during(&clip, t, style.words);
                place_captions(&mut seq.tracks[1], spoken, &style);
            }
            seq.tracks[0].clips.push(clip);
            seq.reel = Some(ReelInfo {
                source_asset_id: asset.id.clone(),
                source_start_ms: span.start,
                source_end_ms: span.end,
                score,
            });
            seq
        })
        .collect::<Vec<_>>();
    if let Some(facecam) = facecam.filter(|_| options.facecam != FacecamPlace::None) {
        let mut work = project.clone();
        for command in &commands {
            work.apply(command)?;
        }
        for seq in &mut reels {
            let clip = &seq.tracks[0].clips[0];
            let pieces = facecam_tools::pieces(folder, clip, asset, &facecam, &job.cancel)?;
            if !pieces.shown {
                continue;
            }
            work.sequences.push(seq.clone());
            for cut in &pieces.cuts {
                work.apply(cut)?;
            }
            let layout = facecam::arrange(&work, &seq.id, options.facecam, &pieces.skip)?;
            work.apply(&layout)?;
            if let Some(new) = work.sequences.pop() {
                *seq = new;
            }
        }
    }
    if options.follow_speaker {
        for (i, seq) in reels.iter_mut().enumerate() {
            let canvas = seq.width as f64;
            let whole: Vec<String> = facecam::main_clips(project, seq)
                .filter(|(clip, _)| !facecam::is_divided(seq, clip))
                .map(|(clip, _)| clip.id.clone())
                .collect();
            for (n, id) in whole.iter().enumerate() {
                job.step("Following who is talking");
                let Some(at) = seq.tracks[0].clips.iter().position(|c| c.id == *id) else {
                    continue;
                };
                let shown = natural_size(project, seq, &seq.tracks[0].clips[at]).0;
                let clip = &mut seq.tracks[0].clips[at];
                let found = speaker::follow(
                    &source,
                    asset,
                    &analysis,
                    clip,
                    (canvas, shown),
                    &job.cancel,
                    |p| {
                        let p = (n as f64 + p) / whole.len() as f64;
                        job.progress(0.8 + 0.2 * (i as f64 + p) / count)
                    },
                )?;
                clip.keyframes = found.unwrap_or_default();
            }
        }
    }
    commands.extend(reels.into_iter().map(|sequence| Command::AddSequence {
        sequence,
        index: None,
    }));
    Ok(commands)
}

fn reel_title(a: &Analysis, span: Span, index: usize) -> String {
    let words: Vec<String> = captions(a.transcript.as_deref().unwrap_or_default(), 1)
        .into_iter()
        .filter(|w| w.start_ms >= span.start && w.end_ms <= span.end)
        .take(6)
        .map(|w| w.text)
        .collect();
    if words.is_empty() {
        format!("Reel {}", index + 1)
    } else {
        format!("Reel {}: {}", index + 1, words.join(" "))
    }
}

/// A part of a video for a reel.
pub struct Pick {
    pub span: Span,
    pub score: ViralityScore,
    /// Empty if nothing fitting is known.
    pub title: String,
}

/// How much what is said counts, compared with how it sounds and looks.
const CONTENT_SHARE: f64 = 0.6;

/// Joins the opinion of the language model with the measurements.
fn pick_highlights(
    asset: &Asset,
    a: &Analysis,
    found: Vec<Highlight>,
    options: &ReelOptions,
) -> Vec<Pick> {
    let listener = Listener::new(a, asset.duration_ms);
    let candidates = found.into_iter().map(|h| {
        // Room for the first and the last sound, which Whisper often cuts off.
        let span = Span {
            start: (h.span.start - 80).max(0),
            end: (h.span.end + 200).min(asset.duration_ms),
        };
        let mut score = listener.virality(span);
        let total = CONTENT_SHARE * h.score as f64 + (1.0 - CONTENT_SHARE) * score.total as f64;
        score.total = total.round() as u32;
        score.content = Some(h.score);
        if !h.reason.is_empty() {
            score.reasons.insert(0, h.reason);
        }
        Pick {
            span,
            score,
            title: h.title,
        }
    });
    best_apart(candidates.collect(), options.count)
}

/// The best ones that do not overlap, strongest first.
fn best_apart(mut candidates: Vec<Pick>, count: usize) -> Vec<Pick> {
    candidates.sort_by_key(|p| (std::cmp::Reverse(p.score.total), p.span.start));
    let mut picks: Vec<Pick> = Vec::new();
    for c in candidates {
        if picks.len() == count {
            break;
        }
        if picks.iter().all(|p| p.span.overlap(&c.span) == 0) {
            picks.push(c);
        }
    }
    picks
}

/// The best non-overlapping moments by how they sound and look, strongest first.
pub fn pick_reels(asset: &Asset, a: &Analysis, options: &ReelOptions) -> Vec<Pick> {
    let duration = asset.duration_ms;
    let listener = Listener::new(a, duration);
    let sounding = &listener.sounding;
    let mut starts: Vec<Ms> = vec![0];
    let mut ends: Vec<Ms> = vec![duration];
    for s in sounding {
        starts.push(s.start);
        ends.push(s.end);
    }
    for s in a.transcript.iter().flatten() {
        starts.push(s.start_ms);
        ends.push(s.end_ms.min(duration));
    }
    for &c in &a.scenes {
        starts.push(c);
        ends.push(c);
    }
    // Footage without pauses or cuts still needs places to start.
    let step = (options.min_ms / 2).max(1000);
    starts.extend((0..duration).step_by(step as usize));
    ends.extend((0..duration).step_by(step as usize));
    for list in [&mut starts, &mut ends] {
        list.sort_unstable();
        list.dedup_by(|b, a| *b - *a < 250);
    }

    let mut candidates = Vec::new();
    for &start in &starts {
        let from = ends.partition_point(|&e| e < start + options.min_ms);
        for &end in &ends[from..] {
            if end > start + options.max_ms {
                break;
            }
            let span = Span { start, end };
            candidates.push(Pick {
                span,
                score: listener.virality(span),
                title: String::new(),
            });
        }
    }
    best_apart(candidates, options.count)
}

const HOOK_WORDS: &[&str] = &[
    "you", "why", "how", "what", "never", "always", "secret", "mistake", "stop", "best", "worst",
    "nobody", "everyone", "imagine", "wait", "crazy", "free", "first", "truth", "wrong",
];

fn near(at: Ms, mut points: impl Iterator<Item = Ms>) -> bool {
    points.any(|p| (p - at).abs() <= 250)
}

struct Listener<'a> {
    analysis: &'a Analysis,
    sounding: Vec<Span>,
    /// Every spoken word with its estimated time.
    words: Vec<Segment>,
    typical_loudness: f64,
}

impl<'a> Listener<'a> {
    fn new(analysis: &'a Analysis, duration: Ms) -> Self {
        let sounding = analysis.sounding(duration, 350, 80);
        let whole = Span {
            start: 0,
            end: duration,
        };
        Listener {
            typical_loudness: analysis.audible_loudness(&sounding, whole).unwrap_or(-90.0),
            words: captions(analysis.transcript.as_deref().unwrap_or_default(), 1),
            sounding,
            analysis,
        }
    }

    fn virality(&self, span: Span) -> ViralityScore {
        let (a, sounding) = (self.analysis, self.sounding.as_slice());
        let mut reasons = Vec::new();
        let opening = Span {
            start: span.start,
            end: (span.start + 3000).min(span.end),
        };
        let relative = |s: Span| {
            a.audible_loudness(sounding, s).map_or(-1.0, |v| {
                ((v - self.typical_loudness) / 10.0).clamp(-1.0, 1.0)
            })
        };

        let first_words: String = self
            .words
            .iter()
            .filter(|w| w.start_ms >= opening.start - 100 && w.start_ms < opening.end)
            .map(|w| w.text.to_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        let mut hook =
            35.0 * a.activity(sounding, opening) + 25.0 * (0.5 + 0.5 * relative(opening));
        let quick_start = a.activity(
            sounding,
            Span {
                start: span.start,
                end: span.start + 500,
            },
        );
        hook += 15.0 * quick_start;
        if first_words.contains(['?', '？', '¿', '؟']) {
            hook += 15.0;
            reasons.push("Opens with a question".into());
        }
        let strong = first_words
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| HOOK_WORDS.contains(w) || w.parse::<u32>().is_ok())
            .count();
        if strong > 0 {
            hook += 5.0 * strong.min(2) as f64;
            reasons.push("Strong words in the first seconds".into());
        }
        if relative(opening) > 0.3 {
            reasons.push("Starts louder than the rest of the video".into());
        }

        let energy = 50.0 + 50.0 * relative(span);
        if energy > 65.0 {
            reasons.push("High energy".into());
        }

        let activity = a.activity(sounding, span);
        let cuts = a
            .scenes
            .iter()
            .filter(|&&c| c > span.start && c < span.end)
            .count();
        let cuts_per_10s = cuts as f64 * 10_000.0 / span.duration() as f64;
        let pace = 65.0 * activity + 35.0 * (cuts_per_10s / 3.0).min(1.0);
        if activity > 0.92 {
            reasons.push("Hardly any pauses".into());
        }
        if cuts_per_10s > 2.0 {
            reasons.push("Fast cuts".into());
        }

        let spoken = || a.transcript.iter().flatten();
        let clean_start = near(span.start, spoken().map(|s| s.start_ms))
            || near(span.start, sounding.iter().map(|s| s.start))
            || near(span.start, a.scenes.iter().copied());
        let sentence_end = near(
            span.end,
            spoken()
                .filter(|s| s.text.ends_with(['.', '!', '?']))
                .map(|s| s.end_ms),
        );
        let clean_end = sentence_end
            || near(span.end, sounding.iter().map(|s| s.end))
            || near(span.end, a.scenes.iter().copied());
        let completeness = match (clean_start, clean_end) {
            (true, true) => 100.0,
            (false, false) => 20.0,
            _ => 60.0,
        };
        if clean_start && clean_end {
            reasons.push("Begins and ends at natural breaks".into());
        }

        let seconds = span.duration() as f64 / 1000.0;
        let length: f64 = match seconds {
            s if s < 15.0 => 60.0 + 40.0 * (s / 15.0),
            s if s <= 40.0 => 100.0,
            s => (100.0 - (s - 40.0) * 2.0).max(30.0),
        };

        let part = |v: f64| v.clamp(0.0, 100.0).round() as u32;
        let total = 0.35 * hook.clamp(0.0, 100.0)
            + 0.2 * energy
            + 0.2 * pace
            + 0.15 * completeness
            + 0.1 * length;
        ViralityScore {
            total: part(total),
            content: None,
            hook: part(hook),
            energy: part(energy),
            pace: part(pace),
            completeness: part(completeness),
            length: part(length),
            reasons,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::WINDOW_MS;

    fn asset(id: &str, duration_ms: Ms) -> Asset {
        Asset {
            id: id.into(),
            name: format!("{id}.mp4"),
            path: format!("{id}.mp4"),
            kind: AssetKind::Video,
            duration_ms,
            width: 1920,
            height: 1080,
            has_audio: true,
            size_bytes: 1,
            color_space: String::new(),
            transfer: String::new(),
            missing: false,
            hidden_areas: Vec::new(),
            facecam: None,
        }
    }

    /// Quiet everywhere except for the given ranges in seconds.
    fn sound(seconds: usize, loud: &[(usize, usize, f32)]) -> Analysis {
        let per_second = (1000 / WINDOW_MS) as usize;
        let mut loudness = vec![-75.0; seconds * per_second];
        for &(from, to, db) in loud {
            loudness[from * per_second..to * per_second].fill(db);
        }
        Analysis {
            loudness,
            ..Default::default()
        }
    }

    /// Generated sequences must pass the same checks as edits made by hand.
    fn assert_valid(seq: &Sequence, assets: &[&Asset]) {
        let mut p = Project::new("t", ProjectKind::Vertical);
        p.assets = assets.iter().map(|a| (*a).clone()).collect();
        p.apply(&Command::AddSequence {
            sequence: seq.clone(),
            index: None,
        })
        .unwrap();
    }

    #[test]
    fn silences_are_removed_and_the_best_moments_kept_in_order() {
        let a = asset("a", 30_000);
        let an = sound(30, &[(2, 6, -30.0), (10, 14, -12.0), (20, 24, -28.0)]);
        let all = plan_smart_edit(
            ProjectKind::Horizontal,
            &[(&a, Some(&an))],
            None,
            &SmartEditOptions::default(),
        );
        assert_valid(&all, &[&a]);
        assert_eq!(all.tracks[0].clips.len(), 3);
        assert_eq!(all.duration_ms(), 3 * (4000 + 2 * PADDING_MS));

        let short = plan_smart_edit(
            ProjectKind::Horizontal,
            &[(&a, Some(&an))],
            None,
            &SmartEditOptions {
                target_ms: 6000,
                ..Default::default()
            },
        );
        assert_eq!(short.duration_ms(), 6000);
        let sources: Vec<Ms> = short.tracks[0]
            .clips
            .iter()
            .map(|c| c.media().unwrap().source_in_ms)
            .collect();
        assert!(sources.contains(&(10_000 - PADDING_MS)), "{sources:?}");
        assert!(sources.is_sorted());
    }

    #[test]
    fn cuts_land_on_the_beat_of_the_music() {
        let (a, music) = (asset("a", 20_000), asset("m", 60_000));
        let mut an = sound(20, &[(0, 20, -20.0)]);
        an.scenes = vec![3300, 7100, 12_250];
        let beat = Analysis {
            beats: (0..100).map(|i| 250 + i * 500).collect(),
            ..Default::default()
        };
        let seq = plan_smart_edit(
            ProjectKind::Vertical,
            &[(&a, Some(&an))],
            Some((&music, &beat)),
            &SmartEditOptions::default(),
        );
        assert_valid(&seq, &[&a, &music]);
        let clips = &seq.tracks[0].clips;
        assert!(clips.len() > 3);
        for c in clips {
            assert_eq!((c.end_ms() - 250) % 500, 0, "cut at {}", c.end_ms());
        }
        assert_eq!(seq.tracks[2].end_ms(), seq.tracks[0].end_ms());
    }

    #[test]
    fn a_known_transcript_only_becomes_captions_if_they_are_wanted() {
        let (a, music) = (asset("a", 10_000), asset("m", 60_000));
        let mut an = sound(10, &[(0, 10, -20.0)]);
        an.transcript = Some(vec![Segment {
            start_ms: 1000,
            end_ms: 4000,
            text: "Hello and welcome".into(),
        }]);
        let silent = Analysis::default();
        let edit = |captions| {
            let options = SmartEditOptions {
                captions,
                ..Default::default()
            };
            let music = Some((&music, &silent));
            plan_smart_edit(ProjectKind::Horizontal, &[(&a, Some(&an))], music, &options)
        };
        assert!(!edit(true).tracks[1].clips.is_empty());
        let without = edit(false);
        assert_eq!(without.tracks[1].clips, []);
        // The music still makes room for the voice.
        assert_eq!(without.tracks[2].clips[0].audio.volume, 0.2);
    }

    #[test]
    fn reels_prefer_the_energetic_part_and_do_not_overlap() {
        let a = asset("a", 180_000);
        let an = sound(180, &[(5, 40, -38.0), (60, 90, -12.0), (120, 150, -30.0)]);
        let picks = pick_reels(&a, &an, &ReelOptions::default());
        assert_eq!(picks.len(), 3);
        let best = picks[0].span;
        assert!(best.start >= 58_000 && best.end <= 92_000, "{best:?}");
        assert!(
            picks
                .windows(2)
                .all(|w| w[0].score.total >= w[1].score.total)
        );
        for (i, p) in picks.iter().enumerate() {
            assert!(picks[i + 1..].iter().all(|q| p.span.overlap(&q.span) == 0));
            assert!((12_000..=60_000).contains(&p.span.duration()));
        }
    }

    #[test]
    fn a_question_makes_a_stronger_hook() {
        let mut an = sound(60, &[(0, 60, -20.0)]);
        let span = Span {
            start: 10_000,
            end: 30_000,
        };
        let plain = Listener::new(&an, 60_000).virality(span);
        an.transcript = Some(vec![Segment {
            start_ms: 10_000,
            end_ms: 13_000,
            text: "Why does nobody talk about this?".into(),
        }]);
        let question = Listener::new(&an, 60_000).virality(span);
        assert!(question.hook > plain.hook && question.total > plain.total);
        let late = Listener::new(&an, 60_000).virality(Span {
            start: 12_500,
            end: 32_500,
        });
        assert!(
            late.reasons
                .iter()
                .all(|r| r != "Strong words in the first seconds")
        );
    }

    #[test]
    fn captions_hear_recorded_voices_and_music_only_if_nobody_else_speaks() {
        let sound = |id: &str, name: &str| Asset {
            name: name.into(),
            kind: AssetKind::Audio,
            ..asset(id, 5000)
        };
        let mut project = Project::new("Test", ProjectKind::Horizontal);
        project.assets = vec![
            asset("film", 5000),
            sound("voice", "Voice 1.webm"),
            sound("song", "Song.mp3"),
        ];
        let whole = Span {
            start: 0,
            end: 5000,
        };
        for a in &project.assets {
            let mut track = Track::new(&a.name, TrackKind::Visual);
            track.clips.push(media_clip(a, 0, whole, Fit::Cover));
            project.sequences[0].tracks.push(track);
        }
        let heard = |silent: &[&str], chosen: &[&str]| {
            let chosen: Vec<String> = chosen.iter().map(|c| c.to_string()).collect();
            let said = speech(&project, &project.sequences[0], &chosen, 5, |a| {
                let segment = Segment {
                    start_ms: 0,
                    end_ms: 1000,
                    text: a.id.clone(),
                };
                let speaks = !silent.contains(&a.id.as_str());
                Ok(speaks.then_some(segment).into_iter().collect())
            });
            let texts = said.unwrap().into_iter().map(|s| s.text);
            texts.collect::<Vec<_>>()
        };
        assert_eq!(heard(&[], &[]), ["film", "voice"]);
        assert_eq!(heard(&["film"], &[]), ["voice"]);
        assert_eq!(heard(&["film", "voice"], &[]), ["song"]);
        assert_eq!(heard(&[], &["song"]), ["song"]);
    }

    #[test]
    fn captions_follow_trimming_and_speed() {
        let said = [Segment {
            start_ms: 1000,
            end_ms: 5000,
            text: "aaa bbb ccc ddd".into(),
        }];
        let a = asset("a", 10_000);
        // Shows 2.0 to 6.0 s of the source at double speed, starting at 10 s.
        let mut clip = media_clip(
            &a,
            10_000,
            Span {
                start: 2000,
                end: 4000,
            },
            Fit::Cover,
        );
        let ClipContent::Media(m) = &mut clip.content else {
            unreachable!()
        };
        m.speed = 2.0;
        let mut track = Track::new("t", TrackKind::Visual);
        place_captions(
            &mut track,
            spoken_during(&clip, &said, 1),
            &CaptionStyle::default_for(ProjectKind::Vertical),
        );
        let got: Vec<_> = track
            .clips
            .iter()
            .map(|c| (c.start_ms, c.end_ms()))
            .collect();
        assert_eq!(got, [(10_000, 10_500), (10_500, 11_000), (11_000, 11_500)]);
        // The first word is not in the clip.
        let line = &spoken_during(&clip, &said, 4)[0];
        assert_eq!((line.start_ms, line.text.as_str()), (10_000, "bbb ccc ddd"));
    }
}
