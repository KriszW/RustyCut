//! Divides a vertical picture between a recording of a game or a screen and the small camera picture
//! inside it.
//!
//! The camera becomes a second clip of the same video on a track of its own, so both parts can be
//! moved, resized and coloured like everything else.

use crate::arrange::BACKGROUND;
use crate::command::{Command, EditError, Result};
use crate::evaluate::natural_size;
use crate::model::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Where the facecam goes in a vertical video.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FacecamPlace {
    #[default]
    None,
    Top,
    Bottom,
}

/// The name of the tracks with the camera.
pub const TRACK: &str = "Facecam";

/// How much of the height the camera gets at least and at most. In between, its shape decides.
const CAMERA_HEIGHT: (f64, f64) = (0.28, 0.42);
/// The game goes on under the camera for some pixels, and both are a little too large. Otherwise
/// the background could shine through at the edges.
const OVERLAP: f64 = 4.0;
const OVERSIZE: f64 = 1.003;
/// If a camera has to become less tall, this part of what is lost is cut off at its top. Faces are
/// usually above the middle.
const CUT_ABOVE: f64 = 0.35;
/// A clip cannot be cropped to less than this.
const LEAST_KEPT: f64 = 0.051;
/// How far the middle of the game may move away from the middle of the picture, as a part of the
/// visible width.
const SLIDE: f64 = 0.25;
/// The game keeps this distance to a camera, as a part of the width of the video, because boxes are
/// usually a little inside of the real edge.
const BESIDE: f64 = 0.01;
/// Texts keep this distance to the camera, as a part of the height.
const GAP: f64 = 0.015;
/// Texts that are larger than this are not a caption or a title.
const TALLEST_TEXT: f64 = 0.4;
/// For less time than this without the camera, texts do not go back, so that captions do not jump.
const SHORT_BREAK: Ms = 3000;
/// Where captions are in a vertical video that is not divided.
pub(crate) const CAPTION_Y: f64 = 0.22;

/// A canvas in its own pixels that is divided into two parts.
#[derive(Clone, Copy)]
struct Panels {
    height: f64,
    /// Height of the camera.
    camera: f64,
    top: bool,
}

impl Panels {
    /// `shape` is the width of the camera divided by its height.
    fn new(seq: &Sequence, shape: f64, top: bool) -> Panels {
        let height = seq.height as f64;
        let (least, most) = (height * CAMERA_HEIGHT.0, height * CAMERA_HEIGHT.1);
        Panels {
            height,
            camera: (seq.width as f64 / shape).clamp(least, most).round(),
            top,
        }
    }

    /// The offset of something in the upper or the lower part.
    fn offset(&self, share: f64, top: bool) -> f64 {
        (1.0 - share) / 2.0 * if top { -1.0 } else { 1.0 }
    }

    fn camera_y(&self) -> f64 {
        self.offset(self.camera / self.height, self.top)
    }

    /// Which part of the height the game gets, and its offset.
    fn game(&self) -> (f64, f64) {
        let share = (self.height - self.camera + OVERLAP) / self.height;
        (share, self.offset(share, !self.top))
    }

    /// How far something between two offsets has to move so that it is not in front of the camera.
    fn move_away(&self, from: f64, to: f64) -> f64 {
        let seam = 0.5 - self.camera / self.height;
        if self.top {
            (GAP - seam - from).max(0.0)
        } else {
            (seam - GAP - to).min(0.0)
        }
    }
}

/// How a sequence is divided now.
pub fn place(seq: &Sequence) -> FacecamPlace {
    let cameras = seq.tracks.iter().filter(|t| is_camera(t));
    match cameras.flat_map(|t| &t.clips).next() {
        None => FacecamPlace::None,
        Some(clip) if clip.transform.y < 0.0 => FacecamPlace::Top,
        Some(_) => FacecamPlace::Bottom,
    }
}

pub(crate) fn is_camera(track: &Track) -> bool {
    track.kind == TrackKind::Visual && track.name == TRACK
}

/// Whether the picture of a sequence can be divided at all.
pub fn check(project: &Project, seq: &Sequence) -> Result<()> {
    if seq.height <= seq.width {
        return Err(EditError::Invalid(
            "only a vertical video can be divided; make a vertical version first".into(),
        ));
    }
    let video = |clip: &Clip| {
        main_asset(project, seq, clip).is_some_and(|asset| asset.kind == AssetKind::Video)
    };
    let mut tracks = seq.tracks.iter().filter(|t| t.locked && holds_main(t));
    match tracks.find(|t| t.clips.iter().any(video)) {
        Some(track) => Err(EditError::Locked(track.name.clone())),
        None => Ok(()),
    }
}

/// Whether the facecam of a clip has a part of its own.
pub fn is_divided(seq: &Sequence, clip: &Clip) -> bool {
    belonging(&old_cameras(seq), clip).is_some()
}

/// Moves captions that are about to be added away from a camera.
pub fn make_room(project: &Project, seq: &Sequence, captions: &mut Track) {
    let cameras = old_cameras(seq);
    let panels = cameras.iter().filter_map(|camera| {
        let asset = project.asset(&camera.media()?.asset_id)?;
        let (shape, top) = (shape(asset, &camera.transform), camera.transform.y < 0.0);
        Some(Panels::new(seq, shape, top))
    });
    let Some(panels) = panels.max_by(|a, b| a.camera.total_cmp(&b.camera)) else {
        return;
    };
    let alone = Sequence {
        tracks: vec![captions.clone()],
        ..seq.clone()
    };
    for command in move_texts(project, &alone, None, Some((panels, spans(&cameras)))) {
        let Command::SetTransform { clip_id, patch } = command else {
            continue;
        };
        let clips = captions.clips.iter_mut();
        for clip in clips.filter(|c| c.id == clip_id) {
            patch.apply(&mut clip.transform);
        }
    }
}

/// Clips of videos that are the picture itself and not something in front of it.
pub fn main_clips<'a>(
    project: &'a Project,
    seq: &'a Sequence,
) -> impl Iterator<Item = (&'a Clip, &'a Asset)> {
    let tracks = seq.tracks.iter().filter(|t| holds_main(t));
    let clips = tracks.flat_map(|t| &t.clips);
    clips.filter_map(|clip| Some((clip, main_asset(project, seq, clip)?)))
}

pub(crate) fn holds_main(track: &Track) -> bool {
    track.kind == TrackKind::Visual
        && !track.hidden
        && !is_camera(track)
        && track.name != BACKGROUND
}

fn main_asset<'a>(project: &'a Project, seq: &Sequence, clip: &Clip) -> Option<&'a Asset> {
    let asset = project.asset(&clip.media()?.asset_id)?;
    let (width, height) = natural_size(project, seq, clip);
    let scale = clip.transform.scale;
    let fills =
        width * scale >= seq.width as f64 * 0.9 || height * scale >= seq.height as f64 * 0.9;
    (fills && asset.kind.is_visible() && asset.width > 0 && asset.height > 0).then_some(asset)
}

/// Shows the facecam above or below the rest of the picture, or makes it one picture again. Clips
/// from videos without a known facecam and those in `skip` stay as they are.
pub fn arrange(
    project: &Project,
    sequence_id: &str,
    place: FacecamPlace,
    skip: &[String],
) -> Result<Command> {
    let commands = plan(project, sequence_id, place, skip, true)?;
    let label = match place {
        FacecamPlace::None => "One picture",
        FacecamPlace::Top => "Facecam on top",
        FacecamPlace::Bottom => "Facecam at the bottom",
    };
    Ok(Command::batch(label, commands))
}

/// Remembers where the facecam is in a video, or that there is none, and adjusts everything that is
/// divided already.
pub fn correct(project: &Project, asset_id: &str, facecam: Option<Facecam>) -> Result<Command> {
    let set = Command::SetFacecam {
        asset_id: asset_id.into(),
        facecam,
    };
    let mut new = project.clone();
    new.apply(&set)?;
    let mut commands = vec![set];
    for seq in divided(project, asset_id) {
        let old = old_cameras(seq);
        let undivided = main_clips(&new, seq).filter(|(c, _)| belonging(&old, c).is_none());
        let skip: Vec<String> = undivided.map(|(c, _)| c.id.clone()).collect();
        let rest = main_clips(&new, seq).any(|(c, a)| a.facecam.is_some() && !skip.contains(&c.id));
        let place = match rest {
            true => place(seq),
            false => FacecamPlace::None,
        };
        commands.extend(plan(&new, &seq.id, place, &skip, false)?);
    }
    Ok(Command::batch("Change the facecam", commands))
}

/// Sequences that show the facecam of a video in a part of their own.
pub fn divided<'a>(project: &'a Project, asset_id: &str) -> impl Iterator<Item = &'a Sequence> {
    let shows = move |clip: &Clip| clip.media().is_some_and(|m| m.asset_id == asset_id);
    let sequences = project.sequences.iter();
    sequences.filter(move |s| old_cameras(s).iter().any(|c| shows(c)))
}

fn old_cameras(seq: &Sequence) -> Vec<&Clip> {
    let tracks = seq.tracks.iter().filter(|t| is_camera(t));
    tracks.flat_map(|t| &t.clips).collect()
}

/// The camera that was made for a clip. Both may have been cut since then.
fn belonging<'a>(cameras: &[&'a Clip], clip: &Clip) -> Option<&'a Clip> {
    let asset = &clip.media()?.asset_id;
    let common = |c: &Clip| c.end_ms().min(clip.end_ms()) - c.start_ms.max(clip.start_ms);
    let same = cameras.iter().copied();
    same.filter(|c| c.media().is_some_and(|m| m.asset_id == *asset) && common(c) > 0)
        .max_by_key(|c| common(c))
}

fn plan(
    project: &Project,
    sequence_id: &str,
    place: FacecamPlace,
    skip: &[String],
    keep_x: bool,
) -> Result<Vec<Command>> {
    let seq = project
        .sequence(sequence_id)
        .ok_or_else(|| EditError::NotFound("sequence", sequence_id.into()))?;
    let invalid = |text: &str| Err(EditError::Invalid(text.into()));
    check(project, seq)?;
    let old = old_cameras(seq);
    let mut commands = Vec::new();
    // What is left of the tracks, from the bottom to the top.
    let mut order: Vec<&str> = seq.tracks.iter().map(|t| t.id.as_str()).collect();
    for track in seq.tracks.iter().filter(|t| is_camera(t)) {
        order.retain(|id| *id != track.id);
        commands.push(Command::RemoveTrack {
            track_id: track.id.clone(),
        });
    }

    let (mut before, mut after) = (None, None::<Panels>);
    let mut covered: Vec<&Clip> = Vec::new();
    let mut new_tracks = Vec::new();
    for track in seq.tracks.iter().filter(|t| holds_main(t)) {
        let mut cameras = Track::new(TRACK, TrackKind::Visual);
        for clip in &track.clips {
            let Some(asset) = main_asset(project, seq, clip) else {
                continue;
            };
            let camera = belonging(&old, clip);
            let facecam = asset
                .facecam
                .filter(|_| place != FacecamPlace::None && !skip.contains(&clip.id));
            if camera.is_none() && facecam.is_none() {
                continue;
            }
            if track.locked {
                // A picture on a track that has no videos.
                return Err(EditError::Locked(track.name.clone()));
            }
            let mut new = clip.clone();
            if let Some(camera) = camera {
                let was = Panels::new(
                    seq,
                    shape(asset, &camera.transform),
                    camera.transform.y < 0.0,
                );
                before = before.or(Some(was));
                make_whole(&mut new, &was);
            }
            if let Some(facecam) = facecam {
                let kept = crop(asset, &facecam, seq);
                let top = place == FacecamPlace::Top;
                let panels = Panels::new(seq, shape(asset, &kept), top);
                let keep_x = keep_x && camera.is_some();
                divide(
                    project,
                    seq,
                    &mut new,
                    &panels,
                    (!keep_x).then_some(&facecam),
                );
                cameras
                    .clips
                    .push(camera_clip(project, seq, &new, camera, &panels, kept));
                if after.is_none_or(|a| a.camera < panels.camera) {
                    after = Some(panels);
                }
                covered.push(clip);
            } else {
                new.transform.x = 0.0;
            }
            commands.extend(changes(clip, &new));
        }
        if !cameras.clips.is_empty() {
            new_tracks.push((track.id.as_str(), cameras));
        }
    }
    if after.is_none() && place != FacecamPlace::None {
        return invalid(
            "no facecam is known in the videos of this sequence; mark it first or do not divide \
             the picture",
        );
    }
    if commands.is_empty() {
        return invalid("the picture is not divided");
    }

    for track in seq
        .tracks
        .iter()
        .filter(|t| t.name == BACKGROUND && !t.locked)
    {
        let needless = |c: &&Clip| covered.iter().any(|main| is_copy(c, main));
        let gone: Vec<&Clip> = track.clips.iter().filter(needless).collect();
        if gone.is_empty() {
            continue;
        }
        if gone.len() == track.clips.len() {
            order.retain(|id| *id != track.id);
            commands.push(Command::RemoveTrack {
                track_id: track.id.clone(),
            });
            continue;
        }
        commands.extend(gone.iter().map(|c| Command::RemoveClip {
            clip_id: c.id.clone(),
            ripple: false,
        }));
    }
    for (below, track) in &new_tracks {
        let row = order.iter().position(|id| id == below).unwrap_or(0) + 1;
        order.insert(row, &track.id);
        commands.push(Command::AddTrack {
            sequence_id: seq.id.clone(),
            track: track.clone(),
            index: Some(row),
        });
    }
    let after = after.map(|panels| (panels, spans(&covered)));
    commands.extend(move_texts(project, seq, before, after));
    Ok(commands)
}

/// Whether a clip is the blurred copy behind another one.
fn is_copy(clip: &Clip, of: &Clip) -> bool {
    let file = |c: &Clip| c.media().map(|m| m.asset_id.clone());
    file(clip) == file(of) && clip.start_ms >= of.start_ms && clip.end_ms() <= of.end_ms()
}

/// Width divided by height of what is left of a picture.
fn shape(asset: &Asset, t: &Transform) -> f64 {
    let (width, height) = (asset.width as f64, asset.height as f64);
    width * (1.0 - t.crop_left - t.crop_right) / (height * (1.0 - t.crop_top - t.crop_bottom))
}

/// The part of a video with its facecam, in a shape that fits into the canvas.
fn crop(asset: &Asset, facecam: &Facecam, seq: &Sequence) -> Transform {
    let [mut left, mut top, mut right, mut bottom] = facecam.edges();
    let (width, height) = (asset.width as f64, asset.height as f64);
    let own = (right - left) * width / ((bottom - top) * height);
    let wanted = seq.width as f64 / Panels::new(seq, own, true).camera;
    if own > wanted {
        let spare = (right - left) * (1.0 - wanted / own) / 2.0;
        (left, right) = (left + spare, right - spare);
    } else {
        let spare = (bottom - top) * (1.0 - own / wanted);
        top += spare * CUT_ABOVE;
        bottom -= spare * (1.0 - CUT_ABOVE);
    }
    for (from, to) in [(&mut left, &mut right), (&mut top, &mut bottom)] {
        if *to - *from < LEAST_KEPT {
            *from = ((*from + *to - LEAST_KEPT) / 2.0).clamp(0.0, 1.0 - LEAST_KEPT);
            *to = *from + LEAST_KEPT;
        }
    }
    Transform {
        crop_left: left,
        crop_right: (1.0 - right).max(0.0),
        crop_top: top,
        crop_bottom: (1.0 - bottom).max(0.0),
        ..Default::default()
    }
}

fn keys(clip: &mut Clip, property: KeyframeProperty, change: impl Fn(f64) -> f64) {
    let keys = clip.keyframes.iter_mut();
    for key in keys.filter(|k| k.property == property) {
        key.value = change(key.value);
    }
}

/// Moves the game from the whole canvas into its part. With a facecam, it also slides away from
/// that, so that nobody is seen twice.
fn divide(
    project: &Project,
    seq: &Sequence,
    clip: &mut Clip,
    panels: &Panels,
    facecam: Option<&Facecam>,
) {
    let moving = |clip: &Clip| {
        let mut keys = clip.keyframes.iter();
        keys.any(|k| k.property == KeyframeProperty::Scale)
    };
    if let ClipContent::Media(media) = &mut clip.content
        && media.fit == Fit::Contain
    {
        media.fit = Fit::Cover;
        if !moving(clip) {
            (clip.transform.scale, clip.transform.y) = (1.0, 0.0);
        }
    }
    let (share, offset) = panels.game();
    let (width, height) = natural_size(project, seq, clip);
    let t = &mut clip.transform;
    let kept = (
        1.0 - t.crop_left - t.crop_right,
        1.0 - t.crop_top - t.crop_bottom,
    );
    let across = seq.width as f64;
    let needed = (share * panels.height / (height * kept.1)).max(across / (width * kept.0));
    let grown = share.max(needed * OVERSIZE / t.scale);
    t.scale *= grown;
    t.y = offset + t.y * share;
    if let Some(facecam) = facecam {
        let whole = width * t.scale / across;
        t.x = slide(t, facecam, 1.0 / whole) * whole;
    }
    keys(clip, KeyframeProperty::Scale, |v| v * grown);
    keys(clip, KeyframeProperty::Y, |v| offset + v * share);
    if facecam.is_some() {
        clip.keyframes.retain(|k| k.property != KeyframeProperty::X);
    }
}

/// How far a picture has to move so that its facecam is not visible, as a part of its width.
/// `visible` is the part of it that fits on the canvas.
fn slide(t: &Transform, facecam: &Facecam, visible: f64) -> f64 {
    let [left, _, right, _] = facecam.edges();
    let (left, right) = (left - BESIDE, right + BESIDE);
    let (from, to) = (t.crop_left, 1.0 - t.crop_right);
    let middle = (from + to) / 2.0;
    let seen = |at: f64| {
        let (start, end) = (at - visible / 2.0, at + visible / 2.0);
        (right.min(end) - left.max(start)).max(0.0)
    };
    let room = (to - from - visible) / 2.0;
    let most = (visible * SLIDE).min(room).max(0.0);
    let beside = [right + visible / 2.0, left - visible / 2.0];
    let away = beside.map(|at| at.clamp(middle - most, middle + most));
    let [a, b] = away;
    let better = match seen(a).total_cmp(&seen(b)) {
        std::cmp::Ordering::Less => a,
        std::cmp::Ordering::Greater => b,
        // As little as possible.
        std::cmp::Ordering::Equal if (a - middle).abs() <= (b - middle).abs() => a,
        std::cmp::Ordering::Equal => b,
    };
    // A camera in the middle stays visible anyway.
    if seen(middle) == 0.0 || seen(better) > seen(middle) / 2.0 {
        return 0.0;
    }
    (middle - better) * if t.flip_h { -1.0 } else { 1.0 }
}

/// The reverse of [`divide`], apart from the position from left to right.
fn make_whole(clip: &mut Clip, panels: &Panels) {
    let (share, offset) = panels.game();
    let whole = |v: f64| {
        let v = v / share;
        // The game was made a little too large.
        if (v - 1.0).abs() < 0.01 { 1.0 } else { v }
    };
    let up = |v: f64| {
        let v = (v - offset) / share;
        if v.abs() < 0.001 { 0.0 } else { v }
    };
    clip.transform.scale = whole(clip.transform.scale);
    clip.transform.y = up(clip.transform.y);
    keys(clip, KeyframeProperty::Scale, whole);
    keys(clip, KeyframeProperty::Y, up);
}

/// The clip with the camera. Colours that somebody gave to the old one stay.
fn camera_clip(
    project: &Project,
    seq: &Sequence,
    game: &Clip,
    old: Option<&Clip>,
    panels: &Panels,
    crop: Transform,
) -> Clip {
    let look = old.unwrap_or(game);
    let width = natural_size(project, seq, game).0 * (1.0 - crop.crop_left - crop.crop_right);
    let mut clip = game.clone();
    clip.id = new_id("clip");
    clip.transform = Transform {
        y: panels.camera_y(),
        scale: (seq.width as f64 * OVERSIZE / width).min(20.0),
        opacity: look.transform.opacity,
        flip_h: game.transform.flip_h,
        flip_v: game.transform.flip_v,
        ..crop
    };
    clip.effects = look.effects.clone();
    clip.look_area = old.and_then(|o| o.look_area.clone());
    (clip.key, clip.mask) = (None, None);
    clip.audio = AudioProps {
        muted: true,
        ..Default::default()
    };
    let speed = |k: &&Keyframe| k.property == KeyframeProperty::Speed;
    let coloured = |k: &&Keyframe| {
        let opacity = k.property == KeyframeProperty::Opacity;
        opacity || k.property.effect(&mut Effects::default()).is_some()
    };
    let same_start = old.is_none_or(|o| o.start_ms == game.start_ms);
    let look = look.keyframes.iter().filter(|_| same_start);
    let speed = game.keyframes.iter().filter(speed);
    clip.keyframes = speed.chain(look.filter(coloured)).cloned().collect();
    clip
}

/// The edits that turn a clip into another version of it.
fn changes(old: &Clip, new: &Clip) -> Vec<Command> {
    let mut commands = Vec::new();
    let fit = |c: &Clip| c.media().map(|m| m.fit);
    if fit(old) != fit(new) {
        commands.push(Command::SetMedia {
            clip_id: old.id.clone(),
            patch: MediaPatch {
                fit: fit(new),
                ..Default::default()
            },
        });
    }
    let changed = |old: f64, new: f64| (old != new).then_some(new);
    let (a, b) = (&old.transform, &new.transform);
    let patch = TransformPatch {
        x: changed(a.x, b.x),
        y: changed(a.y, b.y),
        scale: changed(a.scale, b.scale),
        ..Default::default()
    };
    if patch != TransformPatch::default() {
        commands.push(Command::SetTransform {
            clip_id: old.id.clone(),
            patch,
        });
    }
    if old.keyframes != new.keyframes {
        commands.push(Command::SetKeyframes {
            clip_id: old.id.clone(),
            keyframes: new.keyframes.clone(),
        });
    }
    commands
}

/// When one of the clips is visible, without short breaks.
fn spans(clips: &[&Clip]) -> Vec<(Ms, Ms)> {
    let mut all: Vec<(Ms, Ms)> = clips.iter().map(|c| (c.start_ms, c.end_ms())).collect();
    all.sort_unstable();
    let mut joined: Vec<(Ms, Ms)> = Vec::new();
    for (start, end) in all {
        match joined.last_mut() {
            Some(last) if start - last.1 < SHORT_BREAK => last.1 = last.1.max(end),
            _ => joined.push((start, end)),
        }
    }
    joined
}

/// A text or a shape with its upper and lower edge as offsets.
type Placed<'a> = (&'a Clip, f64, f64);

/// Texts at the same height, together with the shapes behind them.
struct Block<'a> {
    y: f64,
    clips: Vec<Placed<'a>>,
    /// Whether it is one after another in the same place, like captions.
    series: bool,
}

fn edges_of(clips: &[Placed]) -> (f64, f64) {
    let whole = (f64::INFINITY, f64::NEG_INFINITY);
    let edges = clips.iter();
    edges.fold(whole, |(from, to), c| (from.min(c.1), to.max(c.2)))
}

/// Moves texts away from the camera while it is visible, together with the shapes behind them.
fn move_texts(
    project: &Project,
    seq: &Sequence,
    before: Option<Panels>,
    after: Option<(Panels, Vec<(Ms, Ms)>)>,
) -> Vec<Command> {
    const SERIES: usize = 3;
    let half = |clip: &Clip| {
        natural_size(project, seq, clip).1 * clip.transform.scale / seq.height as f64 / 2.0
    };
    let same = |a: f64, b: f64| (a - b).abs() < 0.0005;
    let together = |a: &Clip, b: &Clip| a.start_ms < b.end_ms() && b.start_ms < a.end_ms();
    let mut blocks: Vec<Block> = Vec::new();
    let mut shapes: Vec<Placed> = Vec::new();
    let tracks = seq.tracks.iter();
    for track in tracks.filter(|t| t.kind == TrackKind::Visual && !t.hidden && !t.locked) {
        let first = blocks.len();
        for clip in track.clips.iter().filter(|c| is_still(c)) {
            let (y, half) = (clip.transform.y, half(clip));
            if half * 2.0 > TALLEST_TEXT {
                continue;
            }
            let placed = (clip, y - half, y + half);
            match clip.content {
                ClipContent::Shape(_) => shapes.push(placed),
                ClipContent::Text(_) => match blocks[first..].iter_mut().find(|b| same(b.y, y)) {
                    Some(block) => block.clips.push(placed),
                    None => blocks.push(Block {
                        y,
                        clips: vec![placed],
                        series: false,
                    }),
                },
                _ => {}
            }
        }
        // Some captions may have made room, and others not.
        let usual = blocks[first..].iter().find(|b| same(b.y, CAPTION_Y));
        let usual = usual.map_or(0, |b| b.clips.len());
        for block in &mut blocks[first..] {
            let others = if same(block.y, CAPTION_Y) { 0 } else { usual };
            block.series = block.clips.len() + others >= SERIES;
        }
    }
    for block in &mut blocks {
        let (mut from, mut to) = edges_of(&block.clips);
        let texts = block.clips.clone();
        shapes.retain(|shape| {
            let behind = shape.1 < to
                && shape.2 > from
                && texts.iter().any(|text| together(text.0, shape.0));
            if behind {
                block.clips.push(*shape);
                (from, to) = (from.min(shape.1), to.max(shape.2));
            }
            !behind
        });
    }

    let mut commands = Vec::new();
    for block in blocks {
        let away = |panels: Option<Panels>, clips: &[Placed], by: f64| {
            let (from, to) = edges_of(clips);
            panels.map_or(0.0, |p| p.move_away(from + by, to + by))
        };
        // Captions go back to where they were before they had to make room.
        let usual = CAPTION_Y - block.y;
        let made = away(before, &block.clips, usual);
        let back = if block.series && made != 0.0 && (usual + made).abs() < 0.002 {
            usual
        } else {
            0.0
        };
        let covered = |clip: &Clip| {
            let mut spans = after.iter().flat_map(|(_, spans)| spans);
            spans.any(|(start, end)| clip.start_ms < *end && *start < clip.end_ms())
        };
        let (mut front, mut rest): (Vec<Placed>, Vec<Placed>) =
            block.clips.into_iter().partition(|c| covered(c.0));
        // A shape that is behind several texts keeps them together.
        let linked = |rest: &[Placed], front: &[Placed]| {
            let mut rest = rest.iter();
            rest.position(|r| front.iter().any(|f| together(r.0, f.0)))
        };
        while let Some(i) = linked(&rest, &front) {
            front.push(rest.remove(i));
        }
        let by = back + away(after.as_ref().map(|a| a.0), &front, back);
        for (clips, by) in [(front, by), (rest, back)] {
            if by.abs() < 0.0005 {
                continue;
            }
            commands.extend(clips.iter().map(|(clip, ..)| Command::SetTransform {
                clip_id: clip.id.clone(),
                patch: TransformPatch {
                    y: Some(clip.transform.y + by),
                    ..Default::default()
                },
            }));
        }
    }
    commands
}

fn is_still(clip: &Clip) -> bool {
    use KeyframeProperty::{Scale, X, Y};
    let mut keys = clip.keyframes.iter();
    !keys.any(|k| matches!(k.property, X | Y | Scale))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::arrange::blurred_background;
    use crate::evaluate::Mapping;

    pub(crate) const CORNER: [f64; 4] = [0.02, 0.7, 0.24, 0.97];

    /// A vertical sequence with two parts of a recording, a picture and captions.
    pub(crate) fn project(facecam: [f64; 4]) -> Project {
        let mut p = Project::new("Test", ProjectKind::Vertical);
        for (id, kind) in [("game", AssetKind::Video), ("photo", AssetKind::Image)] {
            p.assets.push(Asset {
                id: id.into(),
                kind,
                duration_ms: 60_000,
                width: 1920,
                height: 1080,
                has_audio: true,
                facecam: (id == "game").then(|| Facecam::new(facecam, FoundBy::Edges)),
                ..serde_json::from_value(serde_json::json!({
                    "id": id, "name": id, "path": id, "kind": kind
                }))
                .unwrap()
            });
        }
        let media = |id: &str, asset: &str, start, duration| {
            let mut clip = Clip::new(
                start,
                duration,
                ClipContent::Media(MediaProps {
                    asset_id: asset.into(),
                    fit: Fit::Cover,
                    ..Default::default()
                }),
            );
            clip.id = id.into();
            clip
        };
        let mut main = Track::new("Video", TrackKind::Visual);
        main.clips = vec![
            media("a", "game", 0, 2000),
            media("b", "game", 2000, 3000),
            media("c", "photo", 5000, 1000),
        ];
        let mut captions = Track::new("Captions", TrackKind::Visual);
        for n in 0..4 {
            let mut text = Clip::new(
                n * 1000,
                900,
                ClipContent::Text(TextProps {
                    text: "some words".into(),
                    size: 84.0,
                    ..Default::default()
                }),
            );
            text.id = format!("t{n}");
            text.transform.y = CAPTION_Y;
            captions.clips.push(text);
        }
        p.sequences[0].tracks = vec![main, captions];
        p
    }

    pub(crate) fn arranged(p: &mut Project, place: FacecamPlace) -> Command {
        let id = p.sequences[0].id.clone();
        let command = arrange(p, &id, place, &[]).unwrap();
        p.apply(&command).unwrap()
    }

    /// Left, top, right and bottom edge as offsets, from -0.5 to 0.5 on the canvas.
    fn edges(p: &Project, clip: &Clip) -> [f64; 4] {
        let seq = &p.sequences[0];
        let (width, height) = natural_size(p, seq, clip);
        let t = &clip.transform;
        let w = width * t.scale * (1.0 - t.crop_left - t.crop_right) / seq.width as f64 / 2.0;
        let h = height * t.scale * (1.0 - t.crop_top - t.crop_bottom) / seq.height as f64 / 2.0;
        [t.x - w, t.y - h, t.x + w, t.y + h]
    }

    fn camera(p: &Project) -> &Clip {
        let track = p.sequences[0].tracks.iter().find(|t| t.name == TRACK);
        &track.unwrap().clips[0]
    }

    fn clip<'a>(p: &'a Project, id: &str) -> &'a Clip {
        p.find_clip(id).unwrap().2
    }

    #[test]
    fn camera_and_game_fill_the_canvas_together() {
        let boxes = [
            CORNER,
            // Wide, tall, at the edge and in the middle.
            [0.1, 0.0, 0.7, 0.2],
            [0.85, 0.1, 1.0, 0.95],
            [0.7, 0.0, 1.0, 0.3],
            [0.4, 0.7, 0.6, 1.0],
        ];
        for facecam in boxes {
            for place in [FacecamPlace::Top, FacecamPlace::Bottom] {
                let mut p = project(facecam);
                arranged(&mut p, place);
                assert_eq!(super::place(&p.sequences[0]), place);
                let camera = camera(&p);
                assert!(camera.audio.muted && !clip(&p, "a").audio.muted);
                let (face, game) = (edges(&p, camera), edges(&p, clip(&p, "a")));
                for part in [face, game] {
                    assert!(part[0] <= -0.5 && part[2] >= 0.5, "{facecam:?} {part:?}");
                }
                let (upper, lower) = match place {
                    FacecamPlace::Top => (face, game),
                    _ => (game, face),
                };
                assert!(upper[1] <= -0.5 && lower[3] >= 0.5);
                assert!(upper[3] >= lower[1], "no gap: {upper:?} {lower:?}");
                let height = face[3] - face[1];
                assert!((0.27..0.43).contains(&height), "{height}");

                // The camera shows nothing but what is inside the box.
                let shown = Mapping::new(&p, &p.sequences[0], camera, 0.0);
                for (x, y) in [(-0.5, camera.transform.y), (0.5, camera.transform.y)] {
                    let (x, y) = shown.in_picture(x, y);
                    assert!((facecam[0] - 1e-3..=facecam[2] + 1e-3).contains(&x));
                    assert!((facecam[1]..=facecam[3]).contains(&y));
                }
            }
        }
    }

    #[test]
    fn the_game_slides_away_from_the_camera() {
        let seen = |facecam: [f64; 4]| {
            let mut p = project(facecam);
            arranged(&mut p, FacecamPlace::Top);
            let game = clip(&p, "a");
            let shown = Mapping::new(&p, &p.sequences[0], game, 0.0);
            let (from, to) = (shown.in_picture(-0.5, 0.2).0, shown.in_picture(0.5, 0.2).0);
            (to.min(facecam[2]) - from.max(facecam[0]), game.transform.x)
        };
        assert_eq!(
            seen([0.0, 0.7, 0.2, 1.0]).1,
            0.0,
            "it is not visible anyway"
        );
        let (common, x) = seen([0.25, 0.7, 0.35, 0.9]);
        assert!(common < -0.009 && x < 0.0, "{common} {x}");
        let (common, x) = seen([0.65, 0.7, 0.75, 0.9]);
        assert!(common < -0.009 && x > 0.0, "{common} {x}");
        assert_eq!(seen([0.4, 0.7, 0.6, 0.95]).1, 0.0, "too much would be lost");
    }

    #[test]
    fn everything_can_be_switched_and_put_back() {
        let mut p = project(CORNER);
        p.sequences[0].tracks[0].clips[1].transform.y = 0.05;
        p.apply(&blurred_background(&p, "a").unwrap()).unwrap();
        p.apply(&blurred_background(&p, "c").unwrap()).unwrap();
        let before = p.clone();
        arranged(&mut p, FacecamPlace::Bottom);
        let names = |p: &Project| -> Vec<String> {
            let tracks = p.sequences[0].tracks.iter();
            tracks.map(|t| t.name.clone()).collect()
        };
        assert_eq!(names(&p), ["Background", "Video", "Facecam", "Captions"]);
        let background = &p.sequences[0].tracks[0].clips;
        assert_eq!(background.len(), 1, "the photo still needs its background");
        let photo = &before.sequences[0].tracks[1].clips[2];
        assert_eq!(clip(&p, "c"), photo, "the photo stays as it is");
        let face = edges(&p, camera(&p));
        let texts = |p: &Project| -> Vec<f64> {
            let ids = ["t0", "t1", "t2", "t3"];
            ids.map(|id| clip(p, id).transform.y).to_vec()
        };
        assert!(texts(&p).iter().all(|y| *y == texts(&p)[0]));
        assert!(edges(&p, clip(&p, "t0"))[3] < face[1], "above the camera");

        // Colours of the camera are kept.
        let id = camera(&p).id.clone();
        p.apply(&Command::SetEffects {
            clip_id: id,
            patch: EffectsPatch {
                brightness: Some(1.3),
                ..Default::default()
            },
        })
        .unwrap();
        arranged(&mut p, FacecamPlace::Top);
        assert_eq!(names(&p), ["Background", "Video", "Facecam", "Captions"]);
        assert_eq!(camera(&p).effects.brightness, 1.3);
        assert!((texts(&p)[0] - CAPTION_Y).abs() < 1e-9, "{:?}", texts(&p));

        arranged(&mut p, FacecamPlace::None);
        assert_eq!(names(&p), ["Background", "Video", "Captions"]);
        for (id, y) in [("a", 0.0), ("b", 0.05)] {
            let t = &clip(&p, id).transform;
            assert!((t.y - y).abs() < 1e-6 && t.x == 0.0, "{t:?}");
            assert!((t.scale - 1.0).abs() < 0.01, "{t:?}");
        }

        let mut p = before.clone();
        let undo = arranged(&mut p, FacecamPlace::Bottom);
        p.apply(&undo).unwrap();
        assert_eq!(p, before);
    }

    #[test]
    fn texts_only_move_if_they_are_in_the_way() {
        let mut p = project(CORNER);
        let mut title = Clip::new(
            0,
            1500,
            ClipContent::Text(TextProps {
                text: "Title".into(),
                ..Default::default()
            }),
        );
        title.id = "title".into();
        title.transform.y = -0.4;
        let mut bar = Clip::new(0, 1500, ClipContent::Shape(ShapeProps::default()));
        bar.id = "bar".into();
        bar.transform.y = -0.41;
        bar.transform.scale = 0.3;
        let titles = [("Bars", bar), ("Titles", title)].map(|(name, clip)| Track {
            clips: vec![clip],
            ..Track::new(name, TrackKind::Visual)
        });
        p.sequences[0].tracks.extend(titles);
        let y = |p: &Project, id: &str| clip(p, id).transform.y;
        // Somebody moved the captions on purpose.
        for clip in &mut p.sequences[0].tracks[1].clips {
            clip.transform.y = 0.05;
        }
        let mut below = p.clone();
        arranged(&mut below, FacecamPlace::Bottom);
        assert_eq!((y(&below, "title"), y(&below, "t0")), (-0.4, 0.05));
        arranged(&mut p, FacecamPlace::Top);
        let face = edges(&p, camera(&p));
        assert!(edges(&p, clip(&p, "title"))[1] > face[3]);
        assert!(edges(&p, clip(&p, "bar"))[1] > face[3]);
        assert!((y(&p, "title") - y(&p, "bar") - 0.01).abs() < 1e-9);
        assert_eq!(y(&p, "t0"), 0.05);
    }

    #[test]
    fn captions_only_make_room_while_the_camera_is_visible() {
        let mut p = project(CORNER);
        let id = p.sequences[0].id.clone();
        let heights = |p: &mut Project, place, skip: &[&str]| {
            let skip: Vec<String> = skip.iter().map(|id| id.to_string()).collect();
            p.apply(&arrange(p, &id, place, &skip).unwrap()).unwrap();
            ["t0", "t1", "t2", "t3"].map(|id| clip(p, id).transform.y)
        };
        let usual = |y: f64| (y - CAPTION_Y).abs() < 1e-9;
        let whole = heights(&mut p, FacecamPlace::Bottom, &["b"]);
        assert_eq!(whole.map(usual), [false, false, true, true], "{whole:?}");
        let both = heights(&mut p, FacecamPlace::Bottom, &[]);
        assert!(both.iter().all(|y| (y - whole[0]).abs() < 1e-9), "{both:?}");
        heights(&mut p, FacecamPlace::Bottom, &["b"]);
        let top = heights(&mut p, FacecamPlace::Top, &["b"]);
        assert_eq!(top.map(usual), [true; 4], "{top:?}");

        // Shown again after a short break.
        let mut short = project(CORNER);
        let clips = &mut short.sequences[0].tracks[0].clips;
        clips[1].duration_ms = 1000;
        let mut again = clips[0].clone();
        (again.id, again.start_ms) = ("again".into(), 3000);
        clips.insert(2, again);
        let id = short.sequences[0].id.clone();
        let command = arrange(&short, &id, FacecamPlace::Bottom, &["b".into()]).unwrap();
        short.apply(&command).unwrap();
        for id in ["t0", "t1", "t2", "t3"] {
            assert!(!usual(clip(&short, id).transform.y), "{id}");
        }
    }

    #[test]
    fn a_corrected_box_changes_what_is_divided() {
        let mut p = project(CORNER);
        let whole = arrange_copy(&mut p);
        arranged(&mut p, FacecamPlace::Bottom);
        let place = Facecam::new([0.7, 0.05, 0.95, 0.35], FoundBy::Hand);
        let command = correct(&p, "game", Some(place)).unwrap();
        p.apply(&command).unwrap();
        assert_eq!(p.asset("game").unwrap().facecam, Some(place));
        assert_eq!(super::place(&p.sequences[0]), FacecamPlace::Bottom);
        assert!((camera(&p).transform.crop_left - 0.7).abs() < 0.03);
        assert_eq!(p.sequences[1], whole, "this one is not divided");

        p.apply(&correct(&p, "game", None).unwrap()).unwrap();
        assert_eq!(super::place(&p.sequences[0]), FacecamPlace::None);
        assert!((clip(&p, "a").transform.scale - 1.0).abs() < 0.01);
    }

    fn arrange_copy(p: &mut Project) -> Sequence {
        let copy = crate::arrange::duplicate_sequence(&p.sequences[0], "Copy");
        p.sequences.push(copy.clone());
        copy
    }

    #[test]
    fn it_says_why_it_is_not_possible() {
        let p = project(CORNER);
        let id = p.sequences[0].id.clone();
        let refused = |p: &Project, place| {
            let result = arrange(p, &id, place, &[]);
            result.unwrap_err().to_string()
        };
        assert!(refused(&p, FacecamPlace::None).contains("not divided"));
        let mut unknown = p.clone();
        unknown.assets[0].facecam = None;
        assert!(refused(&unknown, FacecamPlace::Top).contains("no facecam"));
        let mut locked = p.clone();
        locked.sequences[0].tracks[0].locked = true;
        assert!(refused(&locked, FacecamPlace::Top).contains("locked"));
        let mut wide = p.clone();
        (wide.sequences[0].width, wide.sequences[0].height) = (1920, 1080);
        assert!(refused(&wide, FacecamPlace::Top).contains("vertical"));
    }
}
