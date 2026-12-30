//! Divides pictures between the facecam and the rest: looks for the facecam where nobody knows it yet
//! and leaves out the parts that do not show it.

use crate::clip_tools::{to_timeline, used};
use crate::command::Command;
use crate::evaluate::natural_size;
use crate::facecam::{self, FacecamPlace};
use crate::facecam_finder as finder;
use crate::folder::Folder;
use crate::media::{Cancel, Result, other};
use crate::model::*;
use crate::speaker;

/// How much of the work it is to look for facecams. The rest is looking at single clips.
const SEARCH: f64 = 0.7;

/// What has to be known before a picture can be divided.
pub(crate) struct Known {
    /// Edits that remember the facecams that were found just now.
    pub found: Vec<Command>,
    /// Cuts where a clip changes between the facecam and somebody who fills the picture.
    pub cuts: Vec<Command>,
    /// Clips that do not show the facecam of their video, after the cuts.
    pub skip: Vec<String>,
}

/// What a clip shows, as [`Known`].
#[derive(Default)]
pub(crate) struct Pieces {
    pub cuts: Vec<Command>,
    pub skip: Vec<String>,
    /// Whether the facecam can be seen at all.
    pub shown: bool,
}

/// The facecam of a video. Fails if there is none.
pub(crate) fn find(
    folder: &Folder,
    asset: &Asset,
    cancel: &Cancel,
    progress: &(dyn Fn(f64) + Sync),
) -> Result<Facecam> {
    match finder::find(&folder.asset_path(asset)?, asset, cancel, progress)? {
        Some(facecam) => Ok(facecam),
        None => other(format!(
            "no facecam was found in {}. {}",
            asset.name, ADVICE
        )),
    }
}

const ADVICE: &str = "Mark it by hand, or do not divide the picture.";

/// Looks at everything that fills the picture of a vertical sequence.
pub(crate) fn prepare(
    folder: &Folder,
    project: &Project,
    sequence_id: &str,
    cancel: &Cancel,
    progress: &mut dyn FnMut(f64),
) -> Result<Known> {
    let Some(seq) = project.sequence(sequence_id) else {
        return other("sequence not found");
    };
    let mut unknown: Vec<&Asset> = Vec::new();
    for (_, asset) in facecam::main_clips(project, seq) {
        let video = asset.kind == AssetKind::Video && !asset.missing;
        if video && asset.facecam.is_none() && !unknown.iter().any(|a| a.id == asset.id) {
            unknown.push(asset);
        }
    }
    let mut found = Vec::new();
    for (i, asset) in unknown.iter().enumerate() {
        let source = folder.asset_path(asset)?;
        if let Some(facecam) = finder::find(&source, asset, cancel, &|_| ())? {
            found.push(Command::SetFacecam {
                asset_id: asset.id.clone(),
                facecam: Some(facecam),
            });
        }
        progress(SEARCH * (i + 1) as f64 / unknown.len() as f64);
    }

    let mut known = project.clone();
    for command in &found {
        known.apply(command)?;
    }
    let clips: Vec<(&Clip, &Asset, Facecam)> = facecam::main_clips(&known, seq)
        .filter_map(|(clip, asset)| Some((clip, asset, asset.facecam?)))
        .collect();
    if clips.is_empty() {
        return other(format!(
            "no facecam was found in the videos of this sequence. {ADVICE}"
        ));
    }
    let (mut cuts, mut skip, mut shown) = (Vec::new(), Vec::new(), false);
    for (i, (clip, asset, facecam)) in clips.iter().enumerate() {
        if facecam::is_divided(seq, clip) || asset.missing {
            shown = true;
        } else {
            let pieces = pieces(folder, clip, asset, facecam, cancel)?;
            cuts.extend(pieces.cuts);
            skip.extend(pieces.skip);
            shown |= pieces.shown;
        }
        progress(SEARCH + (1.0 - SEARCH) * (i + 1) as f64 / clips.len() as f64);
    }
    if !shown {
        return other(format!(
            "the facecam cannot be seen in the parts that are used here. {ADVICE}"
        ));
    }
    Ok(Known { found, cuts, skip })
}

/// Finds out where a clip shows the facecam of its video in its usual place.
pub(crate) fn pieces(
    folder: &Folder,
    clip: &Clip,
    asset: &Asset,
    facecam: &Facecam,
    cancel: &Cancel,
) -> Result<Pieces> {
    let Some(media) = clip.media() else {
        return Ok(Pieces::default());
    };
    let source = folder.asset_path(asset)?;
    let mut cuts = Vec::new();
    let mut parts = vec![(clip.id.clone(), false)];
    for (span, shown) in finder::pieces(&source, asset, used(clip, media), facecam, cancel)? {
        let at_ms = to_timeline(clip, media, span.start);
        if at_ms >= clip.end_ms() {
            break;
        }
        if at_ms > clip.start_ms {
            let new_clip_id = new_id("clip");
            cuts.push(Command::SplitClip {
                clip_id: parts[parts.len() - 1].0.clone(),
                at_ms,
                new_clip_id: new_clip_id.clone(),
            });
            parts.push((new_clip_id, shown));
        } else {
            parts[0].1 = shown;
        }
    }
    let skip = parts.iter().filter(|(_, shown)| !shown);
    Ok(Pieces {
        cuts,
        skip: skip.map(|(id, _)| id.clone()).collect(),
        shown: parts.iter().any(|(_, shown)| *shown),
    })
}

/// Divides the picture of a vertical sequence, or makes it one picture again that follows whoever
/// speaks.
pub(crate) fn place(
    folder: &Folder,
    project: &Project,
    seq: &Sequence,
    place: FacecamPlace,
    cancel: &Cancel,
    progress: &mut dyn FnMut(f64),
) -> Result<Command> {
    // Otherwise this would only come up after the search.
    facecam::check(project, seq)?;
    let mut work = project.clone();
    if place != FacecamPlace::None {
        let known = prepare(folder, project, &seq.id, cancel, progress)?;
        let before = [known.found, known.cuts].concat();
        for command in &before {
            work.apply(command)?;
        }
        let layout = facecam::arrange(&work, &seq.id, place, &known.skip)?;
        return Ok(around(before, layout, Vec::new()));
    }

    let layout = facecam::arrange(project, &seq.id, place, &[])?;
    work.apply(&layout)?;
    let Some(whole) = work.sequence(&seq.id) else {
        return other("sequence not found");
    };
    let divided: Vec<(&Clip, &Asset)> = facecam::main_clips(&work, whole)
        .filter(|(clip, asset)| facecam::is_divided(seq, clip) && !asset.missing)
        .collect();
    let mut follow = Vec::new();
    for (i, (clip, asset)) in divided.iter().enumerate() {
        let path = speaker::follow(
            &folder.asset_path(asset)?,
            asset,
            &folder.analysis(asset, None)?,
            clip,
            (whole.width as f64, natural_size(&work, whole, clip).0),
            cancel,
            |p| progress((i as f64 + p) / divided.len() as f64),
        )?;
        // Without anybody to follow, the middle of the picture stays visible.
        if let Some(path) = path {
            let mut keyframes = clip.keyframes.clone();
            keyframes.retain(|k| k.property != KeyframeProperty::X);
            keyframes.extend(path);
            follow.push(Command::SetKeyframes {
                clip_id: clip.id.clone(),
                keyframes,
            });
        }
    }
    Ok(around(Vec::new(), layout, follow))
}

/// Puts more edits before and after another one, so that all are one step in the undo history.
fn around(before: Vec<Command>, edit: Command, after: Vec<Command>) -> Command {
    let (label, commands) = match edit {
        Command::Batch { label, commands } => (label, commands),
        one => (String::new(), vec![one]),
    };
    Command::batch(label, [before, commands, after].concat())
}

/// Corrects where the facecam of a video is. Without an area it is looked for again.
pub(crate) fn mark(
    folder: &Folder,
    project: &Project,
    asset_id: &str,
    area: Option<[f64; 4]>,
    cancel: &Cancel,
    progress: &(dyn Fn(f64) + Sync),
) -> Result<Command> {
    let asset = project.asset(asset_id);
    let Some(asset) = asset.filter(|a| a.kind == AssetKind::Video) else {
        return other("choose a video of the project");
    };
    let facecam = match area {
        Some(area) => {
            let [left, top, right, bottom] = area;
            if !area.iter().all(|v| (0.0..=1.0).contains(v)) || left >= right || top >= bottom {
                return other("an area needs its left, upper, right and lower edge from 0 to 1");
            }
            Facecam::new(area, FoundBy::Hand)
        }
        None => find(folder, asset, cancel, progress)?,
    };
    Ok(facecam::correct(project, asset_id, Some(facecam))?)
}
