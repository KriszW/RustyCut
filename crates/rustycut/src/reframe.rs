//! Makes a vertical version of a finished edit.

use crate::arrange;
use crate::command::Command;
use crate::evaluate::{animated, natural_size};
use crate::facecam::{self, FacecamPlace};
use crate::folder::Folder;
use crate::media::{Cancel, Result, other};
use crate::model::*;
use crate::{facecam_tools, smart, speaker, svg};
use std::collections::HashMap;

/// Texts and other things keep this part of the width free, on both sides together.
const MARGIN: f64 = 0.08;

/// How much of the work it is to find the facecam.
const FACECAM: f64 = 0.4;

/// A copy of a sequence that fills a vertical canvas. The picture follows whoever speaks. Where
/// nobody is seen, or if `whole` is set, everything stays visible in front of a blurred copy.
/// Where a facecam can be seen, the picture is divided instead, if that has a place. The edits
/// remember the facecams that were found for that.
pub fn vertical(
    folder: &Folder,
    project: &Project,
    seq: &Sequence,
    (whole, place): (bool, FacecamPlace),
    cancel: &Cancel,
    progress: &mut dyn FnMut(f64),
) -> Result<(Sequence, Vec<Command>)> {
    if seq.height > seq.width {
        return other("this sequence is vertical already");
    }
    let taken = |name: &String| project.sequences.iter().any(|s| s.name == *name);
    let names = (2..).map(|n| format!("{} (vertical {n})", seq.name));
    let mut names = [format!("{} (vertical)", seq.name)]
        .into_iter()
        .chain(names);
    let name = names.find(|name| !taken(name)).unwrap_or_default();
    let mut new = arrange::duplicate_sequence(seq, name);
    (new.width, new.height) = ProjectKind::Vertical.canvas();
    new.reel = None;

    // Clips that are the picture itself and not something in front of it.
    let mut main: Vec<String> = Vec::new();
    for (track, old) in new.tracks.iter_mut().zip(&seq.tracks) {
        if track.kind != TrackKind::Visual {
            continue;
        }
        let captions = track.name == smart::CAPTION_TRACK;
        for (clip, old) in track.clips.iter_mut().zip(&old.clips) {
            let (width, height) = shown(project, seq, old);
            let fills = width >= seq.width as f64 * 0.9 || height >= seq.height as f64 * 0.9;
            match &mut clip.content {
                ClipContent::Media(media) if fills => {
                    media.fit = Fit::Cover;
                    main.push(clip.id.clone());
                }
                ClipContent::Text(text) => {
                    let room = (new.width as f64 * (1.0 - MARGIN)) / clip.transform.scale;
                    svg::fit(text, room);
                    if captions {
                        // The lower part is covered by the buttons of most apps.
                        clip.transform.y = clip.transform.y.min(facecam::CAPTION_Y);
                    }
                }
                _ => {}
            }
        }
    }
    let id = new.id.clone();
    let mut work = project.clone();
    work.sequences.push(new);
    keep_inside(&mut work, seq, &main);

    let mut found = Vec::new();
    let mut before = 0.0;
    if place != FacecamPlace::None {
        let mut report = |p| progress(FACECAM * p);
        let known = facecam_tools::prepare(folder, &work, &id, cancel, &mut report)?;
        found = known.found;
        for command in &found {
            work.apply(command)?;
        }
        main.extend(known.cuts.iter().filter_map(|cut| match cut {
            Command::SplitClip { new_clip_id, .. } => Some(new_clip_id.clone()),
            _ => None,
        }));
        unlocked(&mut work, &id, |work| {
            for cut in &known.cuts {
                work.apply(cut)?;
            }
            let layout = facecam::arrange(work, &id, place, &known.skip)?;
            Ok(work.apply(&layout).map(|_| ())?)
        })?;
        before = FACECAM;
    }
    let progress = &mut |p| progress(before + (1.0 - before) * p);

    let Some(new) = work.sequence(&id) else {
        return other("sequence not found");
    };
    // Parts of a hidden track are only shown elsewhere, such as the cameras of an event.
    let visible = new.tracks.iter().filter(|t| !t.hidden);
    let wide: Vec<Clip> = visible
        .flat_map(|t| &t.clips)
        .filter(|c| main.contains(&c.id) && shown(&work, new, c).0 > new.width as f64 * 1.02)
        .filter(|c| !facecam::is_divided(new, c))
        .cloned()
        .collect();
    let canvas = new.width as f64;
    let total: Ms = wide.iter().map(|c| c.duration_ms).sum();
    let mut paths: Vec<Option<Vec<Keyframe>>> = vec![None; wide.len()];
    let mut done = 0;
    for (clip, path) in wide.iter().zip(&mut paths) {
        cancel.check()?;
        let asset = clip.media().and_then(|m| work.asset(&m.asset_id));
        let video = asset.filter(|a| a.kind == AssetKind::Video && !a.missing && !whole);
        if let Some(asset) = video {
            *path = speaker::follow(
                &folder.asset_path(asset)?,
                asset,
                &folder.analysis(asset, None)?,
                clip,
                (canvas, natural_size(&work, new, clip).0),
                cancel,
                |p| progress((done as f64 + p * clip.duration_ms as f64) / total.max(1) as f64),
            )?;
        }
        done += clip.duration_ms;
        progress(done as f64 / total.max(1) as f64);
    }

    let mut last: HashMap<&str, f64> = HashMap::new();
    let file = |clip: &Clip| clip.media().map(|m| m.asset_id.clone()).unwrap_or_default();
    let files: Vec<String> = wide.iter().map(file).collect();
    // Somebody who turns away for one short clip is still the one to show.
    for (file, path) in files.iter().zip(&paths).rev() {
        if let Some(first) = path.as_ref().and_then(|p| p.first()) {
            last.insert(file, first.value);
        }
    }
    for ((clip, file), path) in wide.iter().zip(&files).zip(paths) {
        let path = path.or_else(|| {
            let value = *last.get(file.as_str())?;
            Some(vec![Keyframe {
                property: KeyframeProperty::X,
                at_ms: 0,
                value,
                easing: Easing::Hold,
            }])
        });
        let Some(path) = path else {
            let command = arrange::blurred_background(&work, &clip.id)?;
            unlocked(&mut work, &id, |work| {
                Ok(work.apply(&command).map(|_| ())?)
            })?;
            continue;
        };
        if let Some(end) = path.last() {
            last.insert(file, end.value);
        }
        let clips = work.sequences.iter_mut().filter(|s| s.id == id);
        let clips = clips.flat_map(|s| &mut s.tracks).flat_map(|t| &mut t.clips);
        for c in clips.filter(|c| c.id == clip.id) {
            c.keyframes.retain(|k| k.property != KeyframeProperty::X);
            c.keyframes.extend(path.iter().cloned());
        }
    }
    match work.sequences.pop() {
        Some(new) => Ok((new, found)),
        None => other("sequence not found"),
    }
}

/// Runs an edit although tracks are locked. That protects the original and not its copy.
fn unlocked(
    project: &mut Project,
    sequence_id: &str,
    edit: impl FnOnce(&mut Project) -> Result<()>,
) -> Result<()> {
    let mut locked = Vec::new();
    let tracks = |p: &mut Project, change: &mut dyn FnMut(&mut Track)| {
        let of = p.sequences.iter_mut().filter(|s| s.id == sequence_id);
        of.flat_map(|s| &mut s.tracks).for_each(change);
    };
    tracks(project, &mut |t| {
        if std::mem::take(&mut t.locked) {
            locked.push(t.id.clone());
        }
    });
    let result = edit(project);
    tracks(project, &mut |t| t.locked = locked.contains(&t.id));
    result
}

/// Size on the canvas in its pixels.
fn shown(project: &Project, seq: &Sequence, clip: &Clip) -> (f64, f64) {
    let (width, height) = natural_size(project, seq, clip);
    let scale = animated(clip, KeyframeProperty::Scale, 0.0);
    (width * scale, height * scale)
}

/// Moves and shrinks what was completely visible until it is again. The new sequence is the last one.
fn keep_inside(project: &mut Project, old: &Sequence, main: &[String]) {
    let Some(new) = project.sequences.last() else {
        return;
    };
    let mut changes = HashMap::new();
    for (track, was) in new.tracks.iter().zip(&old.tracks) {
        for (clip, was) in track.clips.iter().zip(&was.clips) {
            let still = clip.transform.rotation == 0.0
                && !clip.keyframes.iter().any(|k| {
                    use KeyframeProperty::{Rotation, Scale, X, Y};
                    matches!(k.property, X | Y | Scale | Rotation)
                });
            if track.kind != TrackKind::Visual || !still || main.contains(&clip.id) {
                continue;
            }
            let half = |seq: &Sequence, clip: &Clip| {
                let (width, height) = shown(project, seq, clip);
                let (across, down) = (seq.width.max(1) as f64, seq.height.max(1) as f64);
                (width / across / 2.0, height / down / 2.0)
            };
            let (before, now) = (half(old, was), half(new, clip));
            let mut to = clip.transform.clone();
            let mut shrink = 1.0;
            // Bars and backgrounds go over the edge on purpose.
            if before.0 < 0.49 && was.transform.x.abs() + before.0 <= 0.505 {
                let most = (1.0 - MARGIN) / 2.0;
                shrink = (most / now.0).min(1.0);
                let room = (most - now.0 * shrink).max(0.0);
                to.x = to.x.clamp(-room, room);
                to.scale *= shrink;
            }
            // Texts can have more lines than before.
            if before.1 < 0.49 && was.transform.y.abs() + before.1 <= 0.505 {
                let margin = MARGIN / 2.0 * new.width as f64 / new.height.max(1) as f64;
                let room = (0.5 - margin - now.1 * shrink).max(0.0);
                to.y = to.y.clamp(-room, room);
            }
            changes.insert(clip.id.clone(), to);
        }
    }
    let new = project.sequences.last_mut().into_iter();
    for clip in new.flat_map(|s| &mut s.tracks).flat_map(|t| &mut t.clips) {
        if let Some(transform) = changes.remove(&clip.id) {
            clip.transform = transform;
        }
    }
}
