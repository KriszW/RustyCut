//! Finds faces and other things in a file, so that nobody can recognise them wherever it is used.
//!
//! Missing a face is worse than hiding too much. So the whole file is searched and not only the part
//! that a clip shows, uncertain finds count, and areas last a little longer than what was seen.

use crate::analysis::Span;
use crate::clip_tools::{ClipTool, used};
use crate::command::Command;
use crate::evaluate::{Mapping, played};
use crate::folder::Folder;
use crate::media::{self, Cancel, Error, Result, other};
use crate::model::*;
use crate::speaker::{self, STEP_MS, Search};
use crate::track;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WhichFaces {
    #[default]
    All,
    Largest,
    Left,
    Middle,
    Right,
}

/// Larger pictures would show more of a crowd in the distance, but take much longer.
const SEARCH: Search = Search {
    width: 1280,
    score: 0.3,
};
/// How clear a face has to be at least once.
const SURE_SCORE: f32 = 0.5;
/// Somebody who looks away for so many pictures is still the same person.
const LOST_AFTER: usize = 30;
/// A face that is seen only once or twice in a video has to be this clear.
const CLEAR_SCORE: f32 = 0.75;
/// When one face is chosen, those that are much smaller than the largest one do not count.
const BACKGROUND: f64 = 0.4;
/// A face turns away slowly, so it can still be recognised when it is not found any more.
const HOLD_MS: f64 = 500.0;
/// Players do not agree exactly on which picture is the first one after a cut.
const AROUND_CUT_MS: f64 = 40.0;
/// Hair, ears and chin are outside of what is found as a face.
const FACE_SIZE: f64 = 1.55;
/// The corners of a rectangle have to be inside of the ellipse, and its edge is soft.
const OBJECT_SIZE: f64 = 1.66;
/// How exactly the path is stored, as a part of the size of the area.
const TOLERANCE: f64 = 0.04;
const MOST_POINTS: usize = 50_000;
/// Longer shots are only searched around the part that is used.
const LONGEST_SEARCH_MS: Ms = 100_000;

/// Centre and size, as shares of the whole picture.
type Place = [f64; 4];
/// When something is where. The time is in milliseconds of the file.
type Moment = (f64, Place);

/// How one thing moves.
struct Course {
    /// Before it was seen for the first time.
    before: Option<Moment>,
    seen: Vec<Moment>,
    after: Option<Moment>,
}

pub fn run(
    folder: &Folder,
    project: &Project,
    tool: &ClipTool,
    cancel: &Cancel,
    progress: &mut dyn FnMut(f64),
) -> Result<Command> {
    let id = tool.clip_id();
    let (seq, _, clip) = project
        .find_clip(id)
        .ok_or_else(|| Error::Other(format!("clip not found: {id}")))?;
    let media = clip.media();
    let asset = media.and_then(|m| project.asset(&m.asset_id));
    let (Some(media), Some(asset)) = (media, asset.filter(|a| a.kind.is_visible())) else {
        return other("this only works with videos and pictures");
    };
    let mut areas = asset.hidden_areas.clone();
    match tool {
        ClipTool::HideFaces { which, .. } => {
            // Left and right are meant as they are seen.
            let which = match which {
                WhichFaces::Left if clip.transform.flip_h => WhichFaces::Right,
                WhichFaces::Right if clip.transform.flip_h => WhichFaces::Left,
                which => *which,
            };
            let mut found = faces(folder, asset, which, cancel, progress)?;
            if found.is_empty() {
                return other(
                    "no faces were found. They can still be hidden one by one by their place",
                );
            }
            found.retain(|path| areas.iter().all(|a| a.path != *path));
            if found.is_empty() {
                return other("these faces are hidden already");
            }
            for path in found {
                areas.push(named("Face", &areas, path));
            }
        }
        ClipTool::HideObject {
            at_ms,
            x,
            y,
            width,
            height,
            ..
        } => {
            if !(0.005..=1.0).contains(width) || !(0.005..=1.0).contains(height) {
                return other("the area of the object must be between 0.005 and 1 of the canvas");
            }
            if !(clip.start_ms..clip.end_ms()).contains(at_ms) {
                return other("the clip is not visible at this moment");
            }
            let local = (*at_ms - clip.start_ms) as f64;
            let map = Mapping::new(project, seq, clip, local);
            let (u, v) = map.in_picture(*x, *y);
            if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
                return other("the clip is not at this place");
            }
            let (across, down) = map.scale();
            let place = [
                u,
                v,
                width * seq.width as f64 / across,
                height * seq.height as f64 / down,
            ];
            let at = media.source_in_ms + played(clip, local).round() as Ms;
            let part = used(clip, media);
            let path = object(folder, asset, (at, place), part, cancel, progress)?;
            areas.push(named("Object", &areas, path));
        }
        ClipTool::ShowHidden { area_ids, .. } => {
            let before = areas.len();
            if let Some(unknown) = area_ids
                .iter()
                .find(|id| areas.iter().all(|a| a.id != **id))
            {
                return other(format!("hidden area not found: {unknown}"));
            }
            areas.retain(|a| !area_ids.is_empty() && !area_ids.contains(&a.id));
            if areas.len() == before {
                return other("nothing is hidden in this file");
            }
        }
        _ => unreachable!("only called for the tools above"),
    }
    Ok(Command::SetHidden {
        asset_id: asset.id.clone(),
        areas,
    })
}

/// An area with a name that is not used yet, such as "Face 2".
fn named(kind: &str, areas: &[HiddenArea], path: Vec<[Ms; 5]>) -> HiddenArea {
    let mut name = kind.to_string();
    let mut n = areas.iter().filter(|a| a.name.starts_with(kind)).count();
    while areas.iter().any(|a| a.name == name) {
        n += 1;
        name = format!("{kind} {n}");
    }
    HiddenArea {
        id: new_id("hid"),
        name,
        path,
    }
}

/// The parts of a video between the cuts.
fn shots(folder: &Folder, asset: &Asset) -> Result<Vec<Span>> {
    if asset.kind == AssetKind::Image {
        return Ok(vec![Span { start: 0, end: 0 }]);
    }
    let end = asset.duration_ms;
    let mut cuts = folder.analysis(asset, None)?.scenes;
    cuts.retain(|cut| 0 < *cut && *cut < end);
    let starts = [0].into_iter().chain(cuts.iter().copied());
    let ends = cuts.iter().copied().chain([end]);
    Ok(starts
        .zip(ends)
        .map(|(start, end)| Span { start, end })
        .collect())
}

fn faces(
    folder: &Folder,
    asset: &Asset,
    which: WhichFaces,
    cancel: &Cancel,
    progress: &mut dyn FnMut(f64),
) -> Result<Vec<Vec<[Ms; 5]>>> {
    let shots = shots(folder, asset)?;
    let whole = Span {
        start: 0,
        end: asset.duration_ms,
    };
    let source = folder.asset_path(asset)?;
    let pictures = speaker::watch(&source, asset, whole, &SEARCH, cancel, progress)?;
    // From shares of the width to shares of the height.
    let ratio = asset.width.max(1) as f64 / asset.height.max(1) as f64;
    let mut found = Vec::new();
    for shot in shots {
        let picture = |ms: Ms| ((ms as f64 / STEP_MS).ceil() as usize).min(pictures.len());
        let (from, to) = match asset.kind {
            AssetKind::Image => (0, pictures.len()),
            _ if shot.end == whole.end => (picture(shot.start), pictures.len()),
            _ => (picture(shot.start), picture(shot.end)),
        };
        let mut tracks = speaker::connect(&pictures[from..to], LOST_AFTER);
        tracks.retain(|t| {
            let best = t.sightings().map(|s| s.score).fold(0.0, f32::max);
            let needed = match t.sightings().count() {
                1 | 2 if to - from > 2 => CLEAR_SCORE,
                _ => SURE_SCORE,
            };
            best >= needed
        });
        let seen: Vec<Seen> = tracks
            .iter()
            .map(|t| Seen::new(t, from + t.first, ratio))
            .collect();
        found.extend(
            chosen(&seen, which)
                .into_iter()
                .map(|face| face.path(shot, asset.kind)),
        );
    }
    let mut tolerance = TOLERANCE;
    loop {
        let paths: Vec<_> = found.iter().map(|path| path.stored(tolerance)).collect();
        if paths.iter().map(Vec::len).sum::<usize>() <= MOST_POINTS || tolerance > 0.2 {
            return Ok(paths);
        }
        tolerance *= 1.5;
    }
}

/// A face in one shot, also in the pictures between where it was not found.
struct Seen {
    first: usize,
    places: Vec<Place>,
}

impl Seen {
    fn new(track: &speaker::Track, first: usize, ratio: f64) -> Seen {
        let mut places: Vec<Place> = Vec::with_capacity(track.seen.len());
        for (n, found) in track.seen.iter().enumerate() {
            let Some(s) = found else { continue };
            let to = [s.x, s.y * ratio, s.width, s.height * ratio];
            if let Some(from) = places.last().copied() {
                let steps = n + 1 - places.len();
                for i in 1..steps {
                    let part = i as f64 / steps as f64;
                    places.push(std::array::from_fn(|k| from[k] + (to[k] - from[k]) * part));
                }
            }
            places.push(to);
        }
        Seen { first, places }
    }

    fn at(&self, picture: usize) -> Option<&Place> {
        self.places.get(picture.checked_sub(self.first)?)
    }

    fn size(&self) -> f64 {
        speaker::median(self.places.iter().map(|p| p[2]).collect())
    }

    fn path(&self, shot: Span, kind: AssetKind) -> Course {
        let count = self.places.len();
        // Whoever comes closer is larger in the next picture already.
        let around = |i: usize| i.saturating_sub(3)..(i + 4).min(count);
        let largest = |i: usize, side: usize| {
            let sizes = self.places[around(i)].iter().map(|p| p[side]);
            sizes.fold(0.0, f64::max) * FACE_SIZE
        };
        let place = |i: usize| -> Place {
            let [x, y, ..] = self.places[i];
            [x, y, largest(i, 2), largest(i, 3)]
        };
        let ms = |i: usize| (self.first + i) as f64 * STEP_MS;
        let seen: Vec<Moment> = (0..count).map(|i| (ms(i), place(i))).collect();
        if kind == AssetKind::Image {
            return Course {
                before: None,
                seen,
                after: None,
            };
        }
        let (start, end) = (shot.start as f64, shot.end as f64);
        let last = count - 1;
        // Up to the cut if it is close.
        let from = match ms(0) - start <= HOLD_MS + STEP_MS {
            true => (start - AROUND_CUT_MS).max(0.0),
            false => ms(0) - HOLD_MS,
        };
        let to = match end - ms(last) <= HOLD_MS + STEP_MS {
            true => end + AROUND_CUT_MS,
            false => ms(last) + HOLD_MS,
        };
        // Whoever moves may go on or stop, so the area covers both.
        let carried_on = |edge: usize, inner: usize, ms: f64| {
            let mut place = place(edge);
            let pictures = edge.abs_diff(inner).max(1) as f64;
            for side in 0..2 {
                let size = place[side + 2];
                let moved = self.places[edge][side] - self.places[inner][side];
                let on = (moved / pictures * ms / STEP_MS).clamp(-size, size);
                place[side] += on / 2.0;
                place[side + 2] += on.abs();
            }
            place
        };
        Course {
            before: (from < ms(0)).then(|| (from, carried_on(0, 3.min(last), ms(0) - from))),
            after: (to > ms(last))
                .then(|| (to, carried_on(last, last.saturating_sub(3), to - ms(last)))),
            seen,
        }
    }
}

/// The faces that are meant. Whoever is alone always is.
fn chosen(seen: &[Seen], which: WhichFaces) -> Vec<&Seen> {
    if which == WhichFaces::All {
        return seen.iter().collect();
    }
    let largest = seen.iter().map(Seen::size).fold(0.0, f64::max);
    let main: Vec<&Seen> = seen
        .iter()
        .filter(|s| s.size() >= largest * BACKGROUND)
        .collect();
    let meant = |face: &&Seen| {
        let is = |picture: usize| {
            let there: Vec<&Place> = main.iter().filter_map(|s| s.at(picture)).collect();
            let edge = |start: f64, pick: fn(f64, f64) -> f64| {
                there.iter().map(|p| p[0]).fold(start, pick)
            };
            let middle = (edge(f64::MAX, f64::min) + edge(f64::MIN, f64::max)) / 2.0;
            let rank = |p: &Place| match which {
                WhichFaces::All => 0.0,
                WhichFaces::Largest => -p[2],
                WhichFaces::Left => p[0],
                WhichFaces::Middle => (p[0] - middle).abs(),
                WhichFaces::Right => -p[0],
            };
            let own = face.at(picture).map_or(0.0, rank);
            there.iter().all(|p| rank(p) >= own)
        };
        let count = face.places.len();
        let votes = (0..count).filter(|i| is(face.first + i)).count();
        votes * 2 >= count
    };
    main.iter().copied().filter(|face| meant(face)).collect()
}

/// Follows what is at a place at one moment of the file through its shot.
fn object(
    folder: &Folder,
    asset: &Asset,
    (at, place): (Ms, Place),
    used: Span,
    cancel: &Cancel,
    progress: &mut dyn FnMut(f64),
) -> Result<Vec<[Ms; 5]>> {
    let larger = |[x, y, w, h]: Place, scale: f64| {
        let k = scale * OBJECT_SIZE;
        [x, y, w * k, h * k]
    };
    if asset.kind == AssetKind::Image {
        return Ok(vec![stored((0.0, larger(place, 1.0)))]);
    }
    let shots = shots(folder, asset)?;
    let shot = shots.into_iter().rfind(|s| s.start <= at);
    let Some(shot) = shot else {
        return other("there is no picture at this moment");
    };
    let mut part = shot;
    if shot.duration() > LONGEST_SEARCH_MS {
        let (from, to) = (used.start.max(shot.start), used.end.min(shot.end));
        let room = (LONGEST_SEARCH_MS - (to - from)).max(0);
        let start = (from - room / 2).max(shot.start);
        let end = (start + (to - from) + room).min(shot.end);
        part = Span { start, end };
    }
    let (frames, fps) = pictures(&folder.asset_path(asset)?, asset, part, cancel)?;
    progress(0.2);
    let (w, h) = (frames.width as f64, frames.height as f64);
    let first = ((at - part.start) as f64 / 1000.0 * fps).round() as usize;
    let places = track::follow(
        &frames,
        first.min(frames.count().saturating_sub(1)),
        (place[0] * w, place[1] * h),
        (place[2] * w, place[3] * h),
        cancel,
        |p| progress(0.2 + 0.8 * p),
    )?;
    let seen: Vec<Moment> = places
        .iter()
        .enumerate()
        .map(|(n, p)| {
            let ms = part.start as f64 + n as f64 * 1000.0 / fps;
            let place = [p.x / w, p.y / h, place[2], place[3]];
            (ms, larger(place, p.scale))
        })
        .collect();
    let (Some(first), Some(last)) = (seen.first(), seen.last()) else {
        return other("there is no picture at this moment");
    };
    let start = (shot.start as f64 - AROUND_CUT_MS).max(0.0);
    let path = Course {
        before: (start < first.0).then_some((start, first.1)),
        after: Some((shot.end as f64 + AROUND_CUT_MS, last.1)),
        seen,
    };
    Ok(path.stored(TOLERANCE))
}

/// Longer side of the pictures in which objects are searched.
const SEARCH_SIDE: f64 = 400.0;
/// They are all in memory at the same time.
const SEARCH_FRAMES: f64 = 1500.0;

/// How many small pictures are looked at in each second, and their size.
pub(crate) fn small(asset: &Asset, ms: Ms) -> (f64, usize, usize) {
    let fps = (SEARCH_FRAMES * 1000.0 / ms.max(1) as f64).clamp(1.0, 30.0);
    let k = SEARCH_SIDE / asset.width.max(asset.height).max(1) as f64;
    let side = |v: u32| ((v as f64 * k.min(1.0)).round() as usize).max(16);
    (fps, side(asset.width), side(asset.height))
}

/// Small pictures of a part of a video, and how many there are in a second. Each is the one that is
/// shown at its moment.
fn pictures(
    source: &Path,
    asset: &Asset,
    part: Span,
    cancel: &Cancel,
) -> Result<(track::Frames, f64)> {
    let (fps, width, height) = small(asset, part.duration());
    let mut c = media::ffmpeg();
    c.args(["-ss", &media::seconds(part.start)])
        .args(["-t", &media::seconds(part.duration())])
        .args(media::input(source))
        .args(["-map", "0:v:0", "-an", "-vf"])
        .arg(format!(
            "fps={fps:.4}:start_time=0:round=up,scale={width}:{height}:flags=area,format=rgb24"
        ))
        .args(["-f", "rawvideo", "pipe:1"]);
    let pixels = media::output_unless(&mut c, cancel)?;
    Ok((track::Frames::new(width, height, pixels), fps))
}

impl Course {
    /// Only the moments that are needed to stay close to the path.
    fn stored(&self, tolerance: f64) -> Vec<[Ms; 5]> {
        let mut keep = vec![false; self.seen.len()];
        for value in 0..4 {
            let size = |m: &Moment| m.1[value % 2 + 2];
            let sizes = self.seen.iter().map(size).collect();
            let values: Vec<f64> = self.seen.iter().map(|m| m.1[value]).collect();
            for i in track::needed(&values, tolerance * speaker::median(sizes)) {
                keep[i] = true;
            }
        }
        let seen = self.seen.iter().zip(keep);
        let seen = seen.filter_map(|(m, keep)| keep.then_some(*m));
        let all = self.before.into_iter().chain(seen).chain(self.after);
        let mut path: Vec<[Ms; 5]> = all.map(stored).collect();
        path.dedup_by_key(|p| p[0]);
        path
    }
}

fn stored((ms, [x, y, width, height]): Moment) -> [Ms; 5] {
    let share = |v: f64, low: Ms| ((v * 10_000.0).round() as Ms).clamp(low, 20_000);
    [
        ms.round() as Ms,
        share(x, -10_000),
        share(y, -10_000),
        share(width, 1),
        share(height, 1),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speaker::{Sighting, Track as Sightings};

    fn sightings(first: usize, xs: &[Option<f64>]) -> Sightings {
        let sighting = |x: f64| Sighting {
            x,
            y: 0.2,
            width: 0.1,
            height: 0.12,
            score: 0.9,
            ..Default::default()
        };
        Sightings {
            first,
            seen: xs.iter().map(|x| x.map(sighting)).collect(),
        }
    }

    fn at(path: &[[Ms; 5]], ms: Ms) -> Option<[f64; 4]> {
        let area = HiddenArea {
            id: String::new(),
            name: String::new(),
            path: path.to_vec(),
        };
        area.at(ms as f64)
    }

    #[test]
    fn a_face_is_covered_before_after_and_in_between() {
        // Goes to the right, is lost for a moment and leaves the picture.
        let xs: Vec<Option<f64>> = (0..30)
            .map(|n| (!(10..20).contains(&n)).then_some(0.3 + 0.02 * n as f64))
            .collect();
        let seen = Seen::new(&sightings(0, &xs), 20, 2.0);
        let shot = Span {
            start: 0,
            end: 10_000,
        };
        let path = seen.path(shot, AssetKind::Video).stored(TOLERANCE);
        assert!(path.len() < 12, "{path:?}");
        for n in 0..30 {
            let [x, y, w, h] = at(&path, 2000 + n * 100).unwrap();
            assert!((x - (0.3 + 0.02 * n as f64)).abs() < 0.01, "{n}: {x}");
            assert!((y - 0.4).abs() < 0.01 && w > 0.14 && h > 0.35, "{n}");
        }
        // It may have gone on to 0.98 or have stopped at 0.88.
        let [x, _, w, _] = at(&path, 5390).unwrap();
        assert!(x - w / 2.0 < 0.83 && x + w / 2.0 > 1.02, "{x} {w}");
        assert!(at(&path, 1400).is_none() && at(&path, 5500).is_none());

        // Close to cuts, nothing is left open.
        let shot = Span {
            start: 1600,
            end: 5400,
        };
        let path = seen.path(shot, AssetKind::Video).stored(TOLERANCE);
        assert_eq!((path[0][0], path[path.len() - 1][0]), (1560, 5440));
    }

    #[test]
    fn a_face_can_be_chosen_by_its_place() {
        let still = |x: f64| sightings(0, &[Some(x); 20]);
        let mut seen: Vec<Seen> = [0.8, 0.45, 0.2]
            .map(|x| Seen::new(&still(x), 0, 1.0))
            .into();
        // Somebody far away at the edge.
        let mut far = Seen::new(&still(0.02), 0, 1.0);
        far.places.iter_mut().for_each(|p| p[2] = 0.01);
        seen.push(far);
        seen[1].places.iter_mut().for_each(|p| p[2] = 0.2);
        let places = |which| -> Vec<f64> {
            let chosen = chosen(&seen, which).into_iter();
            chosen.map(|s| s.places[0][0]).collect()
        };
        assert_eq!(places(WhichFaces::All).len(), 4);
        assert_eq!(places(WhichFaces::Left), [0.2]);
        assert_eq!(places(WhichFaces::Middle), [0.45]);
        assert_eq!(places(WhichFaces::Right), [0.8]);
        assert_eq!(places(WhichFaces::Largest), [0.45]);
        // Whoever is alone is meant, because showing the wrong face is worse.
        let alone = [Seen::new(&still(0.9), 0, 1.0)];
        assert_eq!(chosen(&alone, WhichFaces::Left).len(), 1);
    }
}
