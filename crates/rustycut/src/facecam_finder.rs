//! Finds the small camera picture inside a recording of a game or a screen.
//!
//! A facecam is a small face that is in the same place again and again. Its edges are lines that
//! stay where they are while the picture on at least one side of them changes.

use crate::analysis::Span;
use crate::media::{self, Cancel, Result};
use crate::model::*;
use crate::speaker::{faces_with, median};
use libfacedetection_rs::Detector;
use std::ops::Range;
use std::panic::resume_unwind;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

/// How many pictures are looked at, spread over the whole video.
const PICTURES: usize = 48;
/// How far they are apart to find out which parts of a video show the camera, in short parts and in
/// longer ones. Each of them takes a while.
const EVERY: (Ms, Ms) = (1000, 3000);
/// How many there are at least, how many are close to each other, and how many there are at most.
const PICTURES_OF_PART: (Ms, Ms, Ms) = (3, 8, 120);
/// A change is close enough to be found by comparing all pictures.
const CLOSE: Ms = 2000;
/// How many more are taken to get closer to a change.
const CLOSER: usize = 8;
/// So many pictures have to speak for a change, and for a video that does not begin with the camera,
/// because faces that are small are not always recognised.
const CHANGE: f64 = 1.5;
const HARD_TO_SEE: f64 = 1.0;
const MOST_THREADS: usize = 6;
/// Longer side of the pictures.
const LONGEST: f64 = 1280.0;
/// Seeing the same face several times makes up for a low score.
const MIN_SCORE: f32 = 0.5;
/// Larger faces, as a part of the width, belong to somebody who is filmed and not to a facecam.
const LARGEST_FACE: f64 = 0.125;
/// The face has to be seen in this part of the pictures, and in some at least.
const SEEN: (f64, usize) = (0.12, 3);
/// The same if nothing but the face says that there is a camera.
const SEEN_ALONE: f64 = 0.25;
/// Somebody else belongs to the same camera up to this distance, in widths and heights of a face.
const TOGETHER: (f64, f64) = (4.5, 1.2);

/// Colours that differ by this much make an edge.
const STEP: i32 = 12;
/// How many lines are tried for each side.
const LINES: usize = 20;
/// Largest camera, as a part of the width and of the area.
const WIDEST: f64 = 0.6;
const LARGEST: f64 = 0.35;
/// Smallest camera, compared with the face.
const ROOM: f64 = 1.25;
/// Part of a side that has to be an edge, on average and for the worst of them.
const CLEAR: (f64, f64) = (0.65, 0.4);
/// The same for the worst side if hardly anything moves next to the camera, as on a screen that is
/// recorded. Rooms are full of windows and pictures, but people stand in front of their edges.
const CLEAR_WHEN_STILL: f64 = 0.8;
/// Sides at the edge of the video count this much.
const AT_THE_EDGE: f64 = 0.7;
/// Usual shapes of cameras.
const SHAPES: [f64; 4] = [16.0 / 9.0, 4.0 / 3.0, 1.0, 9.0 / 16.0];
/// How much of a round camera has to be an edge, on average compared with what is next to it, and
/// for the worst eighth.
const ROUND: (f64, f64) = (0.4, 0.5);
/// The largest box with a usual shape inside a circle, as parts of its diameter.
const IN_CIRCLE: (f64, f64) = (0.8, 0.6);
/// How much the picture has to change next to a camera that is only a guess.
const LIVELY: f64 = 12.0;
/// The box ends a little inside of the edges, which are never perfectly sharp.
const INSET: f64 = 0.002;

/// One picture of a video.
struct Sample {
    at: Ms,
    /// Three bytes for each pixel, if they are needed.
    picture: Vec<u8>,
    /// Left, upper, right and lower edge as shares of the picture.
    faces: Vec<[f64; 4]>,
}

/// Looks through a whole video. Nothing is returned if there is no facecam, for example because
/// somebody fills the whole picture.
pub(crate) fn find(
    source: &Path,
    asset: &Asset,
    cancel: &Cancel,
    progress: &(dyn Fn(f64) + Sync),
) -> Result<Option<Facecam>> {
    let whole = Span {
        start: 0,
        end: asset.duration_ms,
    };
    let (size, samples) = look(source, asset, whole, (PICTURES, true), cancel, progress)?;
    Ok(in_samples(&samples, size))
}

/// Divides a part of a video where it changes between the facecam and somebody who fills the whole
/// picture, and says which of the pieces show the facecam.
pub(crate) fn pieces(
    source: &Path,
    asset: &Asset,
    span: Span,
    facecam: &Facecam,
    cancel: &Cancel,
) -> Result<Vec<(Span, bool)>> {
    let votes = |span: Span, count: usize| -> Result<Vec<(Ms, f64)>> {
        let (_, samples) = look(source, asset, span, (count, false), cancel, &|_| ())?;
        Ok(samples.iter().map(|s| (s.at, vote(s, facecam))).collect())
    };
    let (least, close, most) = PICTURES_OF_PART;
    let count = (span.duration() / EVERY.0).clamp(least, close);
    let count = (span.duration() / EVERY.1).clamp(count, most);
    let seen = votes(span, count as usize)?;
    // Somebody marked it, although nobody can be recognised there.
    if facecam.found_by == FoundBy::Hand && seen.iter().all(|(_, v)| *v <= 0.0) {
        return Ok(vec![(span, true)]);
    }
    let shown = smooth(&seen);
    let mut pieces = Vec::new();
    let mut start = span.start;
    for i in (1..shown.len()).filter(|i| shown[*i] != shown[i - 1]) {
        let mut gap = around_change(&seen, i, shown[i], span);
        while gap.duration() > CLOSE {
            let closer = votes(gap, CLOSER)?;
            let new = around_change(&closer, change(&closer, shown[i]), shown[i], gap);
            // Nobody is seen for longer.
            if new.duration() * 4 > gap.duration() * 3 {
                break;
            }
            gap = new;
        }
        let at = media::largest_change(source, gap, cancel)?;
        let at = at.unwrap_or((gap.start + gap.end) / 2);
        pieces.push((Span { start, end: at }, shown[i - 1]));
        start = at;
    }
    let end = span.end;
    pieces.push((Span { start, end }, shown.last().is_none_or(|s| *s)));
    Ok(pieces)
}

/// Whether a picture shows the facecam, which is above zero, or somebody somewhere else.
fn vote(sample: &Sample, facecam: &Facecam) -> f64 {
    let [left, top, right, bottom] = facecam.edges();
    let (width, height) = (right - left, bottom - top);
    let size = |f: &[f64; 4]| (f[2] - f[0], f[3] - f[1]);
    let inside = |f: &[f64; 4]| {
        let (x, y) = ((f[0] + f[2]) / 2.0, (f[1] + f[3]) / 2.0);
        let fits = size(f).0 < width && size(f).1 < height;
        fits && (left..right).contains(&x) && (top..bottom).contains(&y)
    };
    let large = |f: &[f64; 4]| size(f).0 > width / 2.0 || size(f).1 > height / 2.0;
    if sample.faces.iter().any(inside) {
        1.0
    } else if sample.faces.iter().any(large) {
        -1.0
    } else if sample.faces.is_empty() {
        0.0
    } else {
        // Games have faces, too.
        -0.5
    }
}

/// Whether the facecam is there at each of the pictures, with as few changes as possible.
fn smooth(votes: &[(Ms, f64)]) -> Vec<bool> {
    // What it costs if the facecam is not there or if it is.
    let mut costs = [HARD_TO_SEE, 0.0];
    let mut changed = Vec::new();
    for (_, vote) in votes {
        let by_change = [costs[1] + CHANGE, costs[0] + CHANGE];
        changed.push([by_change[0] < costs[0], by_change[1] < costs[1]]);
        costs = [
            costs[0].min(by_change[0]) + vote.max(0.0),
            costs[1].min(by_change[1]) + (-vote).max(0.0),
        ];
    }
    let mut state = costs[1] <= costs[0];
    let mut shown: Vec<bool> = (changed.iter().rev())
        .map(|changed| {
            let now = state;
            state ^= changed[usize::from(now)];
            now
        })
        .collect();
    shown.reverse();
    shown
}

/// The best place for the only change. After it, the facecam is there or not.
fn change(votes: &[(Ms, f64)], after: bool) -> usize {
    let wrong = |votes: &[(Ms, f64)], shown: bool| -> f64 {
        let against = votes.iter().filter(|(_, v)| (*v > 0.0) != shown);
        against.map(|(_, v)| v.abs()).sum()
    };
    let total = |i: &usize| wrong(&votes[..*i], !after) + wrong(&votes[*i..], after);
    let places = 0..=votes.len();
    places
        .min_by(|a, b| total(a).total_cmp(&total(b)))
        .unwrap_or(0)
}

/// From the last picture that certainly belongs to what was before a change to the first one that
/// belongs to what comes after it.
fn around_change(votes: &[(Ms, f64)], i: usize, after: bool, whole: Span) -> Span {
    let sure = |shown: bool| move |(_, v): &&(Ms, f64)| *v != 0.0 && (*v > 0.0) == shown;
    let before = votes[..i].iter().rev().find(sure(!after));
    let next = votes[i..].iter().find(sure(after));
    Span {
        start: before.map_or(whole.start, |(at, _)| *at),
        end: next.map_or(whole.end, |(at, _)| *at),
    }
}

/// Takes pictures out of a part of a video.
fn look(
    source: &Path,
    asset: &Asset,
    span: Span,
    (count, keep): (usize, bool),
    cancel: &Cancel,
    progress: &(dyn Fn(f64) + Sync),
) -> Result<((usize, usize), Vec<Sample>)> {
    let (w, h) = (asset.width.max(1) as f64, asset.height.max(1) as f64);
    let k = (LONGEST / w.max(h)).min(1.0);
    let even = |v: f64| ((v * k / 2.0).round() as usize * 2).max(16);
    let (width, height) = (even(w), even(h));
    let step = span.duration() as f64 / count as f64;
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let work = || -> Result<Vec<(usize, Sample)>> {
        let mut detector = Detector::new();
        let mut samples = Vec::new();
        loop {
            let n = next.fetch_add(1, Ordering::Relaxed);
            if n >= count {
                return Ok(samples);
            }
            let at = span.start + ((n as f64 + 0.5) * step) as Ms;
            let mut c = media::ffmpeg();
            c.args(["-ss", &media::seconds(at)])
                .args(media::input(source))
                .args(["-an", "-frames:v", "1", "-vf"])
                .arg(format!("scale={width}:{height}:flags=area,format=rgb24"))
                .args(["-f", "rawvideo", "pipe:1"]);
            let picture = media::output_unless(&mut c, cancel)?;
            // There is no picture after the last one, although the sound may go on.
            if picture.len() == width * height * 3 {
                let faces = faces_with(&mut detector, &picture, width, height, MIN_SCORE);
                let picture = if keep { picture } else { Vec::new() };
                samples.push((n, Sample { at, picture, faces }));
            }
            progress((done.fetch_add(1, Ordering::Relaxed) + 1) as f64 / count as f64);
        }
    };
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get());
    let mut samples = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads.clamp(1, MOST_THREADS))
            .map(|_| scope.spawn(work))
            .collect();
        let mut all = Vec::new();
        for worker in workers {
            all.extend(worker.join().unwrap_or_else(|e| resume_unwind(e))?);
        }
        Ok::<_, media::Error>(all)
    })?;
    samples.sort_by_key(|(n, _)| *n);
    Ok((
        (width, height),
        samples.into_iter().map(|(_, s)| s).collect(),
    ))
}

fn in_samples(samples: &[Sample], size: (usize, usize)) -> Option<Facecam> {
    let people = steady_faces(samples);
    let (face, seen) = people.first()?;
    let maps = Maps::new(seen, size);
    let (w, h) = (size.0 as f64, size.1 as f64);
    let in_pixels = |f: &[f64; 4]| [f[0] * w, f[1] * h, f[2] * w, f[3] * h];
    let face = in_pixels(face);
    let rectangle = maps.rectangle(face);
    let (across, down) = (INSET, INSET * w / h);
    let round = maps.circle(face);
    if let Some((x, y, radius, clear)) = round
        && rectangle.is_none_or(|(_, straight)| clear > straight)
    {
        let half = (radius * IN_CIRCLE.0 / w, radius * IN_CIRCLE.1 / h);
        let (x, y) = (x / w, y / h);
        let edges = [
            x - half.0 + across,
            y - half.1 + down,
            x + half.0 - across,
            y + half.1 - down,
        ];
        return Some(Facecam::new(edges, FoundBy::Edges));
    }
    if let Some((rect, _)) = rectangle {
        let [l, t, r, b] = maps.inner(rect);
        let inset = |v: usize, size: usize, by: f64| match v {
            0 => 0.0,
            v if v == size => 1.0,
            v => v as f64 / size as f64 + by,
        };
        let edges = [
            inset(l, size.0, across),
            inset(t, size.1, down),
            inset(r, size.0, -across),
            inset(b, size.1, -down),
        ];
        return Some(Facecam::new(edges, FoundBy::Edges));
    }
    // Somebody who is cut out, with the game right behind them.
    if (seen.len() as f64) < samples.len() as f64 * SEEN_ALONE {
        return None;
    }
    let boxes = people.iter().map(|(f, _)| around(in_pixels(f), size));
    let all = boxes.reduce(|a, b| {
        [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ]
    })?;
    // Somebody who sits in a room is no facecam.
    (maps.change_outside(all) > LIVELY).then(|| Facecam::new(all, FoundBy::Face))
}

/// The face that is most often in the same place, and others next to it that also stay there, each
/// with the pictures that show it. The places contain almost all of their movements.
fn steady_faces(samples: &[Sample]) -> Vec<([f64; 4], Vec<&Sample>)> {
    let width = |f: &[f64; 4]| f[2] - f[0];
    let middle = |f: &[f64; 4]| ((f[0] + f[2]) / 2.0, (f[1] + f[3]) / 2.0);
    // How far away another face is, in widths and heights of this one.
    let away = |f: &[f64; 4], from: &[f64; 4]| {
        let (a, b) = (middle(f), middle(from));
        ((a.0 - b.0) / width(from), (a.1 - b.1) / (from[3] - from[1]))
    };
    let similar = |f: &[f64; 4], to: &[f64; 4]| (0.6..1.7).contains(&(width(f) / width(to)));
    let small = |f: &&[f64; 4]| width(f) < LARGEST_FACE;
    // The one in a picture that could be the same as another one.
    let same = |sample: &Sample, as_: &[f64; 4]| -> Option<[f64; 4]> {
        let distance = |f: &[f64; 4]| {
            let (across, down) = away(f, as_);
            across.hypot(down)
        };
        let near = sample.faces.iter().filter(small);
        let near = near.filter(|f| similar(f, as_) && distance(f) < 1.2);
        near.copied()
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
    };
    let group = |of: &[f64; 4]| -> Vec<(usize, [f64; 4])> {
        let faces = samples.iter().enumerate();
        faces.filter_map(|(n, s)| Some((n, same(s, of)?))).collect()
    };
    let side = |group: &[(usize, [f64; 4])], i: usize| -> Vec<f64> {
        group.iter().map(|(_, f)| f[i]).collect()
    };
    let least = SEEN.1.max((samples.len() as f64 * SEEN.0) as usize);
    // The group that most faces for which `wanted` is true belong to.
    let steady = |wanted: &dyn Fn(&[f64; 4]) -> bool| {
        let all = samples.iter().flat_map(|s| &s.faces);
        let all = all.filter(|f| small(f) && wanted(f));
        let best = all.max_by(|a, b| {
            let count = group(a).len().cmp(&group(b).len());
            count.then(width(a).total_cmp(&width(b)))
        })?;
        let first = group(best);
        let group = group(&[0, 1, 2, 3].map(|i| median(side(&first, i))));
        if group.len() < least {
            return None;
        }
        let part = |i: usize, share: f64| {
            let mut values = side(&group, i);
            values.sort_by(f64::total_cmp);
            values[((values.len() - 1) as f64 * share).round() as usize]
        };
        let extent = [part(0, 0.1), part(1, 0.1), part(2, 0.9), part(3, 0.9)];
        let seen: Vec<&Sample> = group.iter().map(|(n, _)| &samples[*n]).collect();
        Some((extent, seen))
    };
    let mut people: Vec<([f64; 4], Vec<&Sample>)> = Vec::new();
    while let Some(next) = steady(&|f| {
        let apart = people.iter().all(|(p, _)| away(f, p).0.abs() > 1.2);
        let beside = people.iter().any(|(p, _)| {
            let (across, down) = away(f, p);
            similar(f, p) && across.abs() < TOGETHER.0 && down.abs() < TOGETHER.1
        });
        people.is_empty() || apart && beside
    }) {
        // Somebody who only comes by for a moment does not belong there.
        let seldom = |(_, seen): &(_, Vec<&Sample>)| next.1.len() * 2 < seen.len();
        if people.first().is_some_and(seldom) || people.len() == 4 {
            break;
        }
        people.push(next);
    }
    people
}

/// A box around a face when nothing shows where the camera ends.
fn around(face: [f64; 4], (width, height): (usize, usize)) -> [f64; 4] {
    let (w, h) = (width as f64, height as f64);
    let size = (face[2] - face[0], face[3] - face[1]);
    let near = |v: f64, room: f64| if v < room { 0.0 } else { v };
    [
        near(face[0] - size.0, size.0 * 0.4) / w,
        near(face[1] - size.1 * 0.6, size.1 * 0.4) / h,
        1.0 - near(w - face[2] - size.0, size.0 * 0.4) / w,
        // Nobody floats in the air, so there is more of them down to the edge of the video.
        1.0 - near(h - face[3] - size.1 * 0.8, size.1 * 1.2) / h,
    ]
}

/// What several pictures have in common.
struct Maps {
    width: usize,
    height: usize,
    /// For every place, in how many pictures there is an edge to the pixel on the left. Added up
    /// from the top to the bottom.
    upright: Vec<f32>,
    /// The same for the pixel above, added up from the left to the right.
    level: Vec<f32>,
    /// How much every pixel changes between the pictures, added up in both directions.
    change: Vec<f64>,
}

/// Left, upper, right and lower edge. The first two are the first pixels inside, the others the
/// first ones outside.
type Rect = [usize; 4];

impl Maps {
    fn new(samples: &[&Sample], (width, height): (usize, usize)) -> Maps {
        let mut upright = vec![0f32; width * (height + 1)];
        let mut level = vec![0f32; (width + 1) * height];
        let mut change = vec![0f64; (width + 1) * (height + 1)];
        let one = 1.0 / samples.len().max(1) as f32;
        let differ = |p: &[u8], a: usize, b: usize| {
            let part = |c: usize| (p[a * 3 + c] as i32 - p[b * 3 + c] as i32).abs();
            part(0).max(part(1)).max(part(2))
        };
        for sample in samples {
            let p = &sample.picture;
            // Two pixels on both sides, because edges are never perfectly sharp.
            let edge = |at: usize, step: usize| {
                differ(p, at, at - step) + differ(p, at + step, at - 2 * step) >= STEP * 2
            };
            for y in 0..height {
                for x in 2..width - 1 {
                    if edge(y * width + x, 1) {
                        upright[(y + 1) * width + x] += one;
                    }
                }
            }
            for y in 2..height - 1 {
                for x in 0..width {
                    if edge(y * width + x, width) {
                        level[y * (width + 1) + x + 1] += one;
                    }
                }
            }
        }
        for pair in samples.windows(2) {
            let (a, b) = (&pair[0].picture, &pair[1].picture);
            for y in 0..height {
                for x in 0..width {
                    let i = (y * width + x) * 3;
                    let differ = (0..3).map(|c| (a[i + c] as i32 - b[i + c] as i32).abs());
                    let differ = differ.sum::<i32>() as f64 / 3.0;
                    change[(y + 1) * (width + 1) + x + 1] += differ / (samples.len() - 1) as f64;
                }
            }
        }
        for i in width..upright.len() {
            upright[i] += upright[i - width];
        }
        for row in level.chunks_mut(width + 1) {
            for x in 1..row.len() {
                row[x] += row[x - 1];
            }
        }
        for y in 1..=height {
            let mut row = 0.0;
            for x in 1..=width {
                let i = y * (width + 1) + x;
                row += change[i];
                change[i] = row + change[i - width - 1];
            }
        }
        Maps {
            width,
            height,
            upright,
            level,
            change,
        }
    }

    /// How much of a line from top to bottom is an edge.
    fn upright(&self, x: usize, y: Range<usize>) -> f64 {
        if x < 2 || x + 1 >= self.width || y.is_empty() {
            return 0.0;
        }
        let at = |y: usize| self.upright[y * self.width + x] as f64;
        (at(y.end) - at(y.start)) / y.len() as f64
    }

    /// How much of a line from left to right is an edge.
    fn level(&self, y: usize, x: Range<usize>) -> f64 {
        if y < 2 || y + 1 >= self.height || x.is_empty() {
            return 0.0;
        }
        let at = |x: usize| self.level[y * (self.width + 1) + x] as f64;
        (at(x.end) - at(x.start)) / x.len() as f64
    }

    fn change(&self, x: Range<usize>, y: Range<usize>) -> f64 {
        if x.is_empty() || y.is_empty() {
            return 0.0;
        }
        let at = |x: usize, y: usize| self.change[y * (self.width + 1) + x];
        let sum = at(x.end, y.end) + at(x.start, y.start) - at(x.start, y.end) - at(x.end, y.start);
        sum / (x.len() * y.len()) as f64
    }

    /// The four sides as shares that are an edge. Those at the edge of the video have none.
    fn sides(&self, [l, t, r, b]: Rect) -> [Option<f64>; 4] {
        [
            (l > 0).then(|| self.upright(l, t..b)),
            (t > 0).then(|| self.level(t, l..r)),
            (r < self.width).then(|| self.upright(r, t..b)),
            (b < self.height).then(|| self.level(b, l..r)),
        ]
    }

    /// How much more the picture changes outside of each side than inside, from 0 to 1.
    fn livelier(&self, [l, t, r, b]: Rect) -> [Option<f64>; 4] {
        const MUCH: f64 = 16.0;
        const APART: usize = 2;
        let strip = self.width / 80;
        let (x, y) = (l..r, t..b);
        let before = |v: usize| v.saturating_sub(APART + strip)..v.saturating_sub(APART);
        let after = |v: usize, end: usize| (v + APART).min(end)..(v + APART + strip).min(end);
        let more = |out: f64, inside: f64| ((out - inside) / MUCH).clamp(0.0, 1.0);
        [
            (l > 0).then(|| {
                let out = self.change(before(l), y.clone());
                more(out, self.change(after(l, self.width), y.clone()))
            }),
            (t > 0).then(|| {
                let out = self.change(x.clone(), before(t));
                more(out, self.change(x.clone(), after(t, self.height)))
            }),
            (r < self.width).then(|| {
                let out = self.change(after(r, self.width), y.clone());
                more(out, self.change(before(r), y.clone()))
            }),
            (b < self.height).then(|| {
                let out = self.change(x.clone(), after(b, self.height));
                more(out, self.change(x.clone(), before(b)))
            }),
        ]
    }

    /// How much the sides go on beyond the corners. Those of a camera do not.
    fn beyond(&self, [l, t, r, b]: Rect) -> f64 {
        let length = self.width / 32;
        let before = |v: usize| v.saturating_sub(length + 3)..v.saturating_sub(3);
        let after = |v: usize, end: usize| (v + 3).min(end)..(v + 3 + length).min(end);
        let upright =
            [l, r].map(|x| self.upright(x, before(t)) + self.upright(x, after(b, self.height)));
        let level = [t, b].map(|y| self.level(y, before(l)) + self.level(y, after(r, self.width)));
        (upright.iter().sum::<f64>() + level.iter().sum::<f64>()) / 8.0
    }

    fn score(&self, rect: Rect) -> f64 {
        let part = |sides: [Option<f64>; 4], otherwise: f64| {
            sides.map(|s| s.unwrap_or(otherwise)).iter().sum::<f64>() / 4.0
        };
        let [l, t, r, b] = rect;
        let shape = (r - l) as f64 / (b - t) as f64;
        let usual = SHAPES.iter().any(|s| (shape / s - 1.0).abs() < 0.03);
        // A line that is missing somewhere belongs to something else.
        let worst = self.sides(rect).into_iter().flatten().fold(1.0, f64::min);
        part(self.sides(rect), AT_THE_EDGE) + 0.3 * worst + 0.5 * part(self.livelier(rect), 0.5)
            - 0.25 * self.beyond(rect)
            + if usual { 0.04 } else { 0.0 }
    }

    /// The camera around a face, if its edges can be seen, and how clear they are.
    fn rectangle(&self, face: [f64; 4]) -> Option<(Rect, f64)> {
        let (width, height) = (self.width as f64, self.height as f64);
        let size = (face[2] - face[0], face[3] - face[1]);
        // Faces are not measured exactly and may be cut off a little.
        let slack = (size.0 * 0.1, size.1 * 0.15);
        let pixel = |v: f64, most: usize| (v.max(0.0) as usize).min(most);
        let across = pixel(face[0], self.width)..pixel(face[2], self.width);
        let down = pixel(face[1], self.height)..pixel(face[3], self.height);
        let widest = width * WIDEST;
        let lines = |range: Range<usize>, edge: usize, clear: &dyn Fn(usize) -> f64| {
            let mut all: Vec<(f64, usize)> = range.map(|v| (clear(v), v)).collect();
            all.sort_by(|a, b| b.0.total_cmp(&a.0));
            let mut best = vec![edge];
            for (_, v) in all {
                if best.len() > LINES {
                    break;
                }
                if best.iter().all(|o| o.abs_diff(v) > 2) {
                    best.push(v);
                }
            }
            best
        };
        let upright = |x: usize| self.upright(x, down.clone());
        let level = |y: usize| self.level(y, across.clone());
        let left = lines(
            pixel(face[2] - widest, self.width)..pixel(face[0] + slack.0, self.width),
            0,
            &upright,
        );
        let right = lines(
            pixel(face[2] - slack.0, self.width)..pixel(face[0] + widest, self.width),
            self.width,
            &upright,
        );
        let top = lines(0..pixel(face[1] + slack.1, self.height), 0, &level);
        let bottom = lines(
            pixel(face[3] - slack.1, self.height)..self.height,
            self.height,
            &level,
        );
        let mut best = None::<(f64, Rect)>;
        for &l in &left {
            for &r in right.iter().filter(|r| **r > l) {
                let w = (r - l) as f64;
                if w > widest || w < size.0 * ROOM {
                    continue;
                }
                for &t in &top {
                    for &b in bottom.iter().filter(|b| **b > t) {
                        let h = (b - t) as f64;
                        if h < size.1 * ROOM || w * h > width * height * LARGEST {
                            continue;
                        }
                        let score = self.score([l, t, r, b]);
                        if best.is_none_or(|(s, _)| score > s) {
                            best = Some((score, [l, t, r, b]));
                        }
                    }
                }
            }
        }
        let (_, rect) = best?;
        let sides: Vec<f64> = self.sides(rect).into_iter().flatten().collect();
        let mean = sides.iter().sum::<f64>() / sides.len().max(1) as f64;
        let worst = sides.iter().copied().fold(1.0, f64::min);
        let [l, t, r, b] = rect;
        let shares = [
            l as f64 / width,
            t as f64 / height,
            r as f64 / width,
            b as f64 / height,
        ];
        let lively = self.change_outside(shares) > LIVELY;
        let across = (l > 0) as u8 + (r < self.width) as u8;
        let down = (t > 0) as u8 + (b < self.height) as u8;
        // In the middle or in a corner.
        let usual = across == down && across > 0;
        let clear =
            mean >= CLEAR.0 && worst >= CLEAR.1 && (lively || usual && worst >= CLEAR_WHEN_STILL);
        clear.then_some((rect, mean))
    }

    /// Whether there is an edge in any direction at a pixel.
    fn edge(&self, x: usize, y: usize) -> f32 {
        let upright = self.upright[(y + 1) * self.width + x] - self.upright[y * self.width + x];
        let row = y * (self.width + 1) + x;
        upright.max(self.level[row + 1] - self.level[row])
    }

    /// Centre and radius of a round camera around a face, and how clear its edge is.
    fn circle(&self, face: [f64; 4]) -> Option<(f64, f64, f64, f64)> {
        const POINTS: usize = 64;
        const COARSE: f64 = 4.0;
        let size = (face[2] - face[0], face[3] - face[1]);
        let middle = ((face[0] + face[2]) / 2.0, (face[1] + face[3]) / 2.0);
        let directions: Vec<(f64, f64)> = (0..POINTS)
            .map(|i| (i as f64 * std::f64::consts::TAU / POINTS as f64).sin_cos())
            .collect();
        let edge = |(x, y, radius): (f64, f64, f64), i: usize| {
            let (down, across) = directions[i];
            let at = (
                (x + across * radius).round() as usize,
                (y + down * radius).round() as usize,
            );
            self.edge(at.0.min(self.width - 1), at.1.min(self.height - 1)) as f64
        };
        let ring = |c| (0..POINTS).map(|i| edge(c, i)).sum::<f64>() / POINTS as f64;
        // Patterns, such as a checked shirt, are full of edges.
        let clear = |(x, y, radius): (f64, f64, f64)| {
            ring((x, y, radius))
                - ring((x, y, radius - 6.0)) / 2.0
                - ring((x, y, radius + 6.0)) / 2.0
        };
        let inside = |(x, y, radius): (f64, f64, f64)| {
            let room = x
                .min(y)
                .min(self.width as f64 - x)
                .min(self.height as f64 - y);
            // The face has to be in the box that is made of the circle.
            let (across, down) = ((middle.0 - x).abs(), (middle.1 - y).abs());
            radius < room && across < radius * IN_CIRCLE.0 && down < radius * IN_CIRCLE.1
        };
        let steps = |from: f64, to: f64, step: f64| {
            let count = ((to - from) / step).max(0.0) as usize;
            (0..=count).map(move |i| from + i as f64 * step)
        };
        let mut best = (0.0, (0.0, 0.0, 0.0));
        let mut attempt = |circle: (f64, f64, f64)| {
            if inside(circle) {
                let clear = clear(circle);
                if clear > best.0 {
                    best = (clear, circle);
                }
            }
            best.1
        };
        for x in steps(middle.0 - size.0, middle.0 + size.0, COARSE) {
            for y in steps(middle.1 - size.1 * 0.5, middle.1 + size.1, COARSE) {
                for radius in steps(size.1 * 0.7, size.1 * 2.5, COARSE / 2.0) {
                    attempt((x, y, radius));
                }
            }
        }
        let around = attempt((0.0, 0.0, 0.0));
        for x in steps(around.0 - COARSE, around.0 + COARSE, 1.0) {
            for y in steps(around.1 - COARSE, around.1 + COARSE, 1.0) {
                for radius in steps(around.2 - COARSE, around.2 + COARSE, 1.0) {
                    attempt((x, y, radius));
                }
            }
        }
        let (clear, circle) = best;
        let eighths = (0..8).map(|n| {
            let points = (0..POINTS / 8).map(|i| edge(circle, n * POINTS / 8 + i));
            points.sum::<f64>() * 8.0 / POINTS as f64
        });
        let worst = eighths.fold(1.0, f64::min);
        (clear >= ROUND.0 && worst >= ROUND.1).then_some((circle.0, circle.1, circle.2, clear))
    }

    /// Without the frame that some cameras have. It ends with a second line close to the first one.
    fn inner(&self, rect: Rect) -> Rect {
        let most = self.width / 60;
        let mut inner = rect;
        let sides = self.sides(rect);
        for (i, side) in sides.into_iter().enumerate() {
            let enough = side.map_or(0.8, |s| (s * 0.9).max(0.6));
            let moved = |by: usize| {
                let mut rect = rect;
                rect[i] = if i < 2 { rect[i] + by } else { rect[i] - by };
                rect
            };
            // The line itself is up to three pixels wide.
            let line = (3..=most).rev().find(|by| {
                let side = |by: usize| self.sides(moved(by))[i].unwrap_or(0.0);
                side(*by) >= enough && side(*by) > side(by + 3) + 0.2
            });
            if let Some(by) = line {
                inner[i] = moved(by)[i];
            }
        }
        inner
    }

    /// How much the picture changes apart from a box.
    fn change_outside(&self, [l, t, r, b]: [f64; 4]) -> f64 {
        let x = (l * self.width as f64) as usize..(r * self.width as f64) as usize;
        let y = (t * self.height as f64) as usize..(b * self.height as f64) as usize;
        let area = |x: &Range<usize>, y: &Range<usize>| (x.len() * y.len()) as f64;
        let all = (0..self.width, 0..self.height);
        let inside = self.change(x.clone(), y.clone()) * area(&x, &y);
        let whole = self.change(all.0.clone(), all.1.clone()) * area(&all.0, &all.1);
        (whole - inside) / (area(&all.0, &all.1) - area(&x, &y)).max(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (usize, usize) = (640, 360);

    /// Pictures of a game that changes all the time, or of a room that does not, with a camera
    /// where `camera` says so.
    fn samples(
        lively: bool,
        faces: &[[f64; 4]],
        camera: impl Fn(usize, usize) -> bool,
    ) -> Vec<Sample> {
        let picture = |n: usize| {
            let pixel = |i: usize| {
                let (x, y) = (i % SIZE.0, i / SIZE.0);
                if camera(x, y) {
                    return [90, 80 + (y / 8) as u8, 70];
                }
                let n = if lively { n } else { 0 };
                let (x, y) = ((x + n * 13) / 40, (y + n * 17) / 40);
                let mixed = (x * 7919 + y * 104_729 + n * 1_299_709) as u32;
                let mixed = (mixed ^ (mixed >> 7)).wrapping_mul(2_654_435_761);
                [(mixed >> 24) as u8, (mixed >> 16) as u8, (mixed >> 8) as u8]
            };
            (0..SIZE.0 * SIZE.1).flat_map(pixel).collect()
        };
        let sample = |n| Sample {
            at: 0,
            picture: picture(n),
            faces: faces.to_vec(),
        };
        (0..8).map(sample).collect()
    }

    fn assert_close(found: &Facecam, expected: [f64; 4], by: f64) {
        for (a, b) in found.edges().into_iter().zip(expected) {
            assert!((a - b).abs() <= by, "{:?} {expected:?}", found.edges());
        }
    }

    #[test]
    fn the_edges_of_a_camera_are_found() {
        let camera = |x, y| (400..560).contains(&x) && (40..130).contains(&y);
        let found = in_samples(&samples(true, &[[0.7, 0.18, 0.76, 0.3]], camera), SIZE).unwrap();
        assert_eq!(found.found_by, FoundBy::Edges);
        let expected = [400.0 / 640.0, 40.0 / 360.0, 560.0 / 640.0, 130.0 / 360.0];
        assert_close(&found, expected, 0.01);
        // Nothing of the game may be seen at the edges.
        let [l, t, r, b] = found.edges();
        assert!(l > expected[0] && t > expected[1] && r < expected[2] && b < expected[3]);
    }

    #[test]
    fn a_camera_on_a_screen_where_little_happens_is_found() {
        let faces = [[0.83, 0.78, 0.89, 0.9]];
        let frame = |x: usize, y: usize, right: usize, bottom: usize| {
            (480..right).contains(&x) && (264..bottom).contains(&y)
        };
        let mut screen = samples(false, &faces, |x, y| frame(x, y, 610, 350));
        for sample in &mut screen {
            for (i, pixel) in sample.picture.chunks_mut(3).enumerate() {
                if !frame(i % SIZE.0, i / SIZE.0, 610, 350) {
                    pixel.fill(235);
                }
            }
        }
        let found = in_samples(&screen, SIZE).unwrap();
        assert_eq!(found.found_by, FoundBy::Edges);
        assert_close(
            &found,
            [480.0 / 640.0, 264.0 / 360.0, 610.0 / 640.0, 350.0 / 360.0],
            0.01,
        );
        // Somebody in front of a door is no facecam.
        for sample in &mut screen {
            for (i, pixel) in sample.picture.chunks_mut(3).enumerate() {
                let door = frame(i % SIZE.0, i / SIZE.0, 610, 360);
                pixel.copy_from_slice(if door { &[90, 80, 70] } else { &[235; 3] });
            }
        }
        assert_eq!(in_samples(&screen, SIZE), None);
    }

    #[test]
    fn a_camera_in_a_corner_goes_to_the_edges_of_the_video() {
        let camera = |x, y| x < 160 && y >= 270;
        let found = in_samples(&samples(true, &[[0.1, 0.8, 0.16, 0.92]], camera), SIZE).unwrap();
        assert_eq!(found.found_by, FoundBy::Edges);
        assert_close(&found, [0.0, 0.75, 0.25, 1.0], 0.01);
        assert_eq!((found.edges()[0], found.edges()[3]), (0.0, 1.0));
    }

    #[test]
    fn the_box_stays_inside_a_round_camera() {
        let from_centre = |x: f64, y: f64| (x - 540.0).hypot(y - 270.0);
        let camera = |x, y| from_centre(x as f64, y as f64) < 60.0;
        let found = in_samples(&samples(true, &[[0.81, 0.66, 0.87, 0.8]], camera), SIZE).unwrap();
        assert_eq!(found.found_by, FoundBy::Edges);
        let [l, t, r, b] = found.edges();
        for (x, y) in [(l, t), (r, t), (l, b), (r, b)] {
            let away = from_centre(x * 640.0, y * 360.0);
            assert!((50.0..62.0).contains(&away), "{away} {:?}", found.edges());
        }
    }

    #[test]
    fn people_without_a_background_are_a_guess() {
        // Two of them next to each other, near the lower left corner.
        let faces = [[0.05, 0.75, 0.1, 0.86], [0.2, 0.74, 0.25, 0.85]];
        let found = in_samples(&samples(true, &faces, |_, _| false), SIZE).unwrap();
        assert_eq!(found.found_by, FoundBy::Face);
        let [l, t, r, b] = found.edges();
        assert_eq!((l, b), (0.0, 1.0));
        assert!((0.6..0.74).contains(&t) && (0.27..0.35).contains(&r));
    }

    #[test]
    fn a_change_needs_more_than_a_picture_or_two() {
        let shown = |votes: &[f64]| {
            let votes: Vec<_> = votes.iter().map(|v| (0, *v)).collect();
            smooth(&votes)
                .iter()
                .map(|s| u8::from(*s))
                .collect::<Vec<_>>()
        };
        // A face that is hard to see, and one in the game.
        assert_eq!(shown(&[1.0, 0.0, 0.0, -1.0, 1.0, -0.5, -0.5]), [1; 7]);
        assert_eq!(shown(&[0.0; 3]), [1; 3]);
        assert_eq!(shown(&[-1.0; 3]), [0; 3]);
        let both = [-1.0, -1.0, -1.0, 1.0, 0.0, 1.0, 1.0, 1.0, -1.0, -1.0];
        assert_eq!(shown(&both), [0, 0, 0, 1, 1, 1, 1, 1, 0, 0]);

        let votes: Vec<_> = (0..).step_by(100).zip(both).collect();
        let whole = Span {
            start: 0,
            end: 1000,
        };
        assert_eq!(change(&votes[..8], true), 3);
        let around = |i, after| {
            let span = around_change(&votes, i, after, whole);
            (span.start, span.end)
        };
        assert_eq!(around(3, true), (200, 300));
        assert_eq!(around(8, false), (700, 800));
    }

    #[test]
    fn a_video_of_a_person_has_no_facecam() {
        let small = [[0.45, 0.3, 0.52, 0.45]];
        let none = |_: usize, _: usize| false;
        assert_eq!(in_samples(&samples(false, &small, none), SIZE), None);
        let large = [[0.4, 0.2, 0.6, 0.6]];
        assert_eq!(in_samples(&samples(true, &large, none), SIZE), None);
        // A face that is somewhere else each time is in the game.
        let mut moving = samples(true, &[], none);
        for (n, sample) in moving.iter_mut().enumerate() {
            let x = 0.1 + n as f64 * 0.1;
            sample.faces = vec![[x, 0.3, x + 0.05, 0.4]];
        }
        assert_eq!(in_samples(&moving, SIZE), None);
        assert_eq!(in_samples(&[], SIZE), None);
    }
}
