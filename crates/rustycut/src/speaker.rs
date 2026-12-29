//! Keeps the person who speaks inside a picture that is narrower than the video, for example when
//! a wide video becomes a vertical reel.
//!
//! Faces are found with a small neural network. Who speaks is told by how much the mouth moves
//! compared with the rest of the face. Everything runs on this computer.

use crate::analysis::{Analysis, Span};
use crate::evaluate::{local_at, played};
use crate::media::{self, Cancel, Result, io_err};
use crate::model::*;
use libfacedetection_rs::Detector;
use std::panic::resume_unwind;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError, mpsc};

/// Pictures per second that are looked at. Fewer would miss the movement of the mouth.
const RATE: usize = 10;
pub(crate) const STEP_MS: f64 = 1000.0 / RATE as f64;
/// From this score on, a face is surely one.
const MIN_SCORE: f32 = 0.6;
const MOST_THREADS: usize = 8;
/// A face that was gone for this many pictures is somebody new.
const LOST_AFTER: usize = RATE;
/// Shorter appearances are mistakes or passers-by.
const SHORTEST: usize = RATE;
/// Faces that are much smaller than the largest one belong to the background.
const BACKGROUND: f64 = 0.45;
/// Nobody wants to be thrown back and forth in a lively discussion.
const SHORTEST_TURN: usize = 25;
/// Whoever takes over has to be ahead for most of this time. A nod or a "yes" is shorter.
const PROOF: usize = 15;
/// How much livelier the mouth of somebody else has to be to go there.
const TURN_MARGIN: f64 = 1.6;
/// Movements below this part of the visible width are ignored.
const CALM: f64 = 0.22;
/// How exactly the path of somebody who walks is followed, as a part of the visible width.
const TOLERANCE: f64 = 0.04;
/// A little earlier than the cut itself, because its time is rounded.
const BEFORE_CUT_MS: f64 = 5.0;

/// Small grey pictures of the mouth and of the area around the eyes.
const PATCH: (usize, usize) = (16, 8);
type Patch = [f32; PATCH.0 * PATCH.1];

/// How exactly faces are searched.
pub(crate) struct Search {
    /// Width of the pictures.
    pub width: usize,
    /// Faces with a lower score are left out.
    pub score: f32,
}

/// Enough for the people that a video is about.
const FOLLOWING: Search = Search {
    width: 640,
    score: MIN_SCORE,
};

#[derive(Clone)]
pub(crate) struct Face {
    place: Sighting,
    mouth: Patch,
    eyes: Patch,
}

/// One face over time.
#[derive(Clone, Default)]
pub(crate) struct Track {
    pub first: usize,
    /// For every picture since the first. Missing while the face was not found.
    pub seen: Vec<Option<Sighting>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Sighting {
    /// The centre and the size as fractions of the width of the video, also those from top to bottom.
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub score: f32,
    /// How much the mouth moved since the last picture.
    pub talk: f64,
}

impl Track {
    fn at(&self, n: usize) -> Option<Sighting> {
        *self.seen.get(n.checked_sub(self.first)?)?
    }

    pub fn sightings(&self) -> impl Iterator<Item = Sighting> {
        self.seen.iter().flatten().copied()
    }

    pub fn size(&self) -> f64 {
        median(self.sightings().map(|s| s.width).collect())
    }

    /// Where the face is, also in pictures where it was not found.
    fn x_near(&self, n: usize) -> f64 {
        let known = self.seen.iter().enumerate().filter_map(|(i, s)| {
            let s = s.as_ref()?;
            Some(((self.first + i).abs_diff(n), s.x))
        });
        known.min_by_key(|(d, _)| *d).map_or(0.5, |(_, x)| x)
    }

    /// Average movement of the mouth around a moment.
    fn talk_near(&self, n: usize) -> f64 {
        const REACH: usize = RATE;
        let around = n.saturating_sub(REACH)..=n + REACH;
        let near: Vec<f64> = around.filter_map(|n| Some(self.at(n)?.talk)).collect();
        near.iter().sum::<f64>() / (2 * REACH + 1) as f64
    }
}

pub(crate) fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied().unwrap_or(0.0)
}

/// Keyframes for the horizontal position of a clip, or nothing if there is nobody to follow or
/// nothing to choose. `canvas` is the width of the sequence and `shown` the width of the clip on
/// it.
pub fn follow(
    source: &Path,
    asset: &Asset,
    analysis: &Analysis,
    clip: &Clip,
    (canvas, shown): (f64, f64),
    cancel: &Cancel,
    progress: impl FnMut(f64),
) -> Result<Option<Vec<Keyframe>>> {
    let Some(media) = clip.media() else {
        return Ok(None);
    };
    let visible = canvas / (shown * clip.transform.scale);
    if visible >= 0.98 || asset.kind != AssetKind::Video {
        return Ok(None);
    }
    let span = Span {
        start: media.source_in_ms,
        end: media.source_in_ms + played(clip, clip.duration_ms as f64).round() as Ms,
    };
    let pictures = watch(source, asset, span, &FOLLOWING, cancel, progress)?;
    let count = pictures.len();
    let picture_at = |ms: Ms| ((ms - span.start) as f64 / STEP_MS).ceil() as usize;
    let inside = |&&c: &&Ms| c > span.start && c < span.end;
    let cuts: Vec<Ms> = analysis.scenes.iter().filter(inside).copied().collect();
    let sounding = analysis.sounding(asset.duration_ms, 350, 80);
    let heard: Vec<bool> = (0..count)
        .map(|n| {
            let at = span.start + (n as f64 * STEP_MS) as Ms;
            sounding.is_empty() || sounding.iter().any(|s| s.start <= at && at < s.end)
        })
        .collect();

    let mut path = Vec::new();
    let mut found = false;
    let mut from = 0;
    let ends = cuts
        .iter()
        .map(|&c| picture_at(c).min(count))
        .chain([count]);
    let starts = [None].into_iter().chain(cuts.iter().map(|&c| Some(c)));
    for (cut, to) in starts.zip(ends) {
        if to > from {
            let tracks = tracks(&pictures[from..to]);
            found |= !tracks.is_empty();
            let mut shot = frame_shot(&tracks, &heard[from..to], visible);
            for point in &mut shot {
                point.at = (point.at + from as f64) * STEP_MS;
            }
            if let (Some(cut), Some(first)) = (cut, shot.first_mut()) {
                first.at = (cut - span.start) as f64 - BEFORE_CUT_MS;
            }
            path.extend(shot);
        }
        from = to;
    }
    if !found {
        return Ok(None);
    }
    let t = &clip.transform;
    let kept = 1.0 - t.crop_left - t.crop_right;
    let scale = shown * t.scale / canvas;
    let reach = ((scale * kept - 1.0) / 2.0).max(0.0);
    let keyframes = path.into_iter().map(|p| {
        let middle = t.crop_left + kept / 2.0;
        let offset = (p.x - middle) * if t.flip_h { -1.0 } else { 1.0 };
        Keyframe {
            property: KeyframeProperty::X,
            at_ms: local_at(clip, p.at).round().max(0.0) as Ms,
            // The picture never shows what is beyond the edge of the video.
            value: (-offset * scale).clamp(-reach, reach),
            easing: p.easing,
        }
    });
    let mut keyframes: Vec<Keyframe> = keyframes.collect();
    keyframes.dedup_by(|b, a| {
        let same = a.at_ms == b.at_ms;
        // The later one counts.
        if same {
            (a.value, a.easing) = (b.value, b.easing);
        }
        same || a.easing == Easing::Hold
            && b.easing == Easing::Hold
            && (a.value - b.value).abs() < 0.01
    });
    Ok(Some(keyframes))
}

/// Numbered pictures that nobody has looked at yet.
type Waiting = Arc<Mutex<mpsc::Receiver<(usize, Vec<u8>)>>>;

/// Finds the faces in a part of a video, [`STEP_MS`] apart, or in a picture.
pub(crate) fn watch(
    source: &Path,
    asset: &Asset,
    span: Span,
    search: &Search,
    cancel: &Cancel,
    mut progress: impl FnMut(f64),
) -> Result<Vec<Vec<Face>>> {
    let ratio = asset.height as f64 / asset.width.max(1) as f64;
    let width = search.width;
    let height = ((width as f64 * ratio / 2.0).round() as usize * 2).max(2);
    let total = (span.duration() as f64 / STEP_MS).ceil().max(1.0);
    let mut c = media::ffmpeg();
    if asset.kind == AssetKind::Video {
        c.args(["-ss", &media::seconds(span.start)])
            .args(["-t", &media::seconds(span.duration())]);
    }
    c.args(media::input(source))
        .args(["-an", "-vf"])
        .arg(format!(
            "fps={RATE}:start_time=0:round=up,scale={width}:{height}:flags=area,format=rgb24"
        ))
        .args(["-f", "rawvideo", "pipe:1"]);
    let size = width * height * 3;
    let threads =
        std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, MOST_THREADS));
    let (send, waiting) = mpsc::sync_channel::<(usize, Vec<u8>)>(threads * 2);
    let waiting = Arc::new(Mutex::new(waiting));
    let mut found = std::thread::scope(|scope| {
        let look = |waiting: Waiting| -> Result<Vec<(usize, Vec<Face>)>> {
            let mut detector = Detector::new();
            let mut found = Vec::new();
            loop {
                let next = waiting
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .recv();
                let Ok((n, picture)) = next else {
                    return Ok(found);
                };
                found.push((
                    n,
                    faces(&mut detector, &picture, (width, height), search.score)?,
                ));
            }
        };
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                let waiting = waiting.clone();
                scope.spawn(move || look(waiting))
            })
            .collect();
        // Sending fails when all threads have given up, instead of waiting for them.
        drop(waiting);
        let read = media::read_from(&mut c, |output| {
            for n in 0.. {
                cancel.check()?;
                let mut picture = vec![0u8; size];
                match output.read_exact(&mut picture) {
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
                    read => read.map_err(io_err("reading video"))?,
                }
                if send.send((n, picture)).is_err() {
                    return Ok(());
                }
                progress(((n + 1) as f64 / total).min(1.0));
            }
            Ok(())
        });
        // The others stop when nothing more can come.
        drop(send);
        let mut all = Vec::new();
        for worker in workers {
            all.extend(worker.join().unwrap_or_else(|e| resume_unwind(e))?);
        }
        read.map(|()| all)
    })?;
    found.sort_by_key(|(n, _)| *n);
    Ok(found.into_iter().map(|(_, faces)| faces).collect())
}

/// Finds faces in a single picture with three bytes for each pixel. Returns the left, upper, right
/// and lower edge as fractions of the picture.
pub fn faces_in(picture: &[u8], width: usize, height: usize) -> Vec<[f64; 4]> {
    faces_with(&mut Detector::new(), picture, width, height, MIN_SCORE)
}

pub(crate) fn faces_with(
    detector: &mut Detector,
    picture: &[u8],
    width: usize,
    height: usize,
    least: f32,
) -> Vec<[f64; 4]> {
    let Ok(found) = detector.detect_rgb(picture, width, height, width * 3) else {
        return Vec::new();
    };
    let faces = found.faces().iter().filter(|f| f.score >= least);
    faces
        .map(|f| {
            let (w, h) = (width as f64, height as f64);
            let (x, y) = (f.x as f64 / w, f.y as f64 / h);
            [x, y, x + f.width as f64 / w, y + f.height as f64 / h]
        })
        .collect()
}

fn faces(
    detector: &mut Detector,
    picture: &[u8],
    (width, height): (usize, usize),
    least: f32,
) -> Result<Vec<Face>> {
    let found = detector
        .detect_rgb(picture, width, height, width * 3)
        .map_err(|e| media::Error::Other(format!("cannot look for faces: {e}")))?;
    let faces = found.faces().iter().filter(|f| f.score >= least);
    let share = |v: f64| v / width as f64;
    Ok(faces
        .map(|f| {
            // Both eyes, the nose and the corners of the mouth, as x and y.
            let [.., mx1, my1, mx2, my2] = f.landmarks;
            let [ex1, ey1, ex2, ey2, ..] = f.landmarks;
            let size = f.width as f64;
            let middle = |a: f32, b: f32| (a + b) as f64 / 2.0;
            Face {
                place: Sighting {
                    x: share(f.x as f64 + size / 2.0),
                    y: share(f.y as f64 + f.height as f64 / 2.0),
                    width: share(size),
                    height: share(f.height as f64),
                    score: f.score,
                    talk: 0.0,
                },
                // The lower lip and the chin move the most.
                mouth: patch(
                    picture,
                    (width, height),
                    (middle(mx1, mx2), middle(my1, my2) + size * 0.06),
                    size,
                ),
                eyes: patch(
                    picture,
                    (width, height),
                    (middle(ex1, ex2), middle(ey1, ey2)),
                    size,
                ),
            }
        })
        .collect())
}

/// A grey copy of the area around a point of a face, always with the same number of pixels.
fn patch(picture: &[u8], (width, height): (usize, usize), center: (f64, f64), face: f64) -> Patch {
    let (columns, rows) = PATCH;
    let size = (face * 0.55, face * 0.32);
    let grey = |x: usize, y: usize| {
        let i = (y.min(height - 1) * width + x.min(width - 1)) * 3;
        let [r, g, b] = [picture[i], picture[i + 1], picture[i + 2]].map(f32::from);
        0.3 * r + 0.59 * g + 0.11 * b
    };
    let mut out = [0.0; PATCH.0 * PATCH.1];
    for (i, value) in out.iter_mut().enumerate() {
        let place = |n: usize, count: usize| (n as f64 + 0.5) / count as f64 - 0.5;
        let x = center.0 + size.0 * place(i % columns, columns) - 0.5;
        let y = center.1 + size.1 * place(i / columns, rows) - 0.5;
        let (x, y) = (x.max(0.0), y.max(0.0));
        let (px, py) = (x as usize, y as usize);
        let (fx, fy) = (x.fract() as f32, y.fract() as f32);
        let top = grey(px, py) * (1.0 - fx) + grey(px + 1, py) * fx;
        let bottom = grey(px, py + 1) * (1.0 - fx) + grey(px + 1, py + 1) * fx;
        *value = top * (1.0 - fy) + bottom * fy;
    }
    // The light can change while nobody moves.
    let mean = out.iter().sum::<f32>() / out.len() as f32;
    out.map(|v| v - mean)
}

fn difference(a: &Patch, b: &Patch) -> f64 {
    let sum: f32 = a.iter().zip(b).map(|(a, b)| (a - b).abs()).sum();
    sum as f64 / a.len() as f64
}

/// The people that one shot is about.
fn tracks(pictures: &[Vec<Face>]) -> Vec<Track> {
    let mut tracks = connect(pictures, LOST_AFTER);
    let needed = SHORTEST.min(pictures.len().div_ceil(2));
    tracks.retain(|t| t.sightings().count() >= needed);
    let largest = tracks.iter().map(Track::size).fold(0.0, f64::max);
    tracks.retain(|t| t.size() >= largest * BACKGROUND);
    tracks
}

/// Follows the faces of one shot from picture to picture. A face that was gone for more than
/// `lost_after` pictures is somebody new.
pub(crate) fn connect(pictures: &[Vec<Face>], lost_after: usize) -> Vec<Track> {
    struct Open {
        track: Track,
        last: Face,
        last_at: usize,
    }
    let mut all: Vec<Open> = Vec::new();
    for (n, faces) in pictures.iter().enumerate() {
        let mut pairs = Vec::new();
        for (i, face) in faces.iter().enumerate() {
            for (j, open) in all.iter().enumerate() {
                let (now, last) = (face.place, open.last.place);
                let size = now.width.max(last.width);
                let distance = (now.x - last.x).hypot(now.y - last.y) / size;
                let ratio = now.width / last.width;
                let gap = n - open.last_at;
                let reach = 0.8 + 0.05 * gap.saturating_sub(LOST_AFTER) as f64;
                if gap <= lost_after && distance < reach.min(1.5) && (0.5..2.0).contains(&ratio) {
                    pairs.push((distance, i, j));
                }
            }
        }
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut owner = vec![None; faces.len()];
        let mut taken = vec![false; all.len()];
        for (_, i, j) in pairs {
            if owner[i].is_none() && !taken[j] {
                owner[i] = Some(j);
                taken[j] = true;
            }
        }
        for (face, owner) in faces.iter().zip(owner) {
            let mut sighting = face.place;
            let Some(open) = owner.map(|j| &mut all[j]) else {
                all.push(Open {
                    track: Track {
                        first: n,
                        seen: vec![Some(sighting)],
                    },
                    last: face.clone(),
                    last_at: n,
                });
                continue;
            };
            if n - open.last_at == 1 {
                // When the whole head moves, the eyes change as much as the mouth.
                let mouth = difference(&face.mouth, &open.last.mouth);
                let rest = difference(&face.eyes, &open.last.eyes);
                sighting.talk = (mouth - 0.8 * rest).max(0.0);
            }
            open.track.seen.resize(n - open.track.first, None);
            open.track.seen.push(Some(sighting));
            open.last = face.clone();
            open.last_at = n;
        }
    }
    all.into_iter().map(|o| o.track).collect()
}

/// Where the middle of the picture should be. `at` counts pictures at first.
#[derive(Debug, PartialEq)]
struct Point {
    at: f64,
    x: f64,
    easing: Easing,
}

fn hold(at: usize, x: f64) -> Point {
    Point {
        at: at as f64,
        x,
        easing: Easing::Hold,
    }
}

/// Decides what to show during one shot. `visible` is the part of the width that fits.
fn frame_shot(tracks: &[Track], heard: &[bool], visible: f64) -> Vec<Point> {
    let count = heard.len();
    if tracks.is_empty() {
        return vec![hold(0, 0.5)];
    }
    // If everybody fits, nobody has to be left out.
    let edges = tracks.iter().flat_map(|t| {
        let half = t.size() / 2.0;
        t.sightings().flat_map(move |s| [s.x - half, s.x + half])
    });
    let (left, right) = edges.fold((1.0f64, 0.0f64), |(l, r), x| (l.min(x), r.max(x)));
    if right - left <= visible * 0.9 {
        return vec![hold(0, (left + right) / 2.0)];
    }
    let mut points = Vec::new();
    for (who, from, to) in turns(tracks, heard) {
        let track = &tracks[who];
        let end = to.min(count);
        points.extend(camera(track, from, end, visible));
    }
    points
}

/// Who is shown from when to when.
fn turns(tracks: &[Track], heard: &[bool]) -> Vec<(usize, usize, usize)> {
    let count = heard.len();
    // Larger faces are closer, and usually the more important ones.
    let score = |t: &Track, n: usize| {
        let present = (n.saturating_sub(LOST_AFTER)..=n + LOST_AFTER).any(|n| t.at(n).is_some());
        let talk = if heard[n] { t.talk_near(n) } else { 0.0 };
        if present {
            (0.3 + talk) * t.size().sqrt()
        } else {
            0.0
        }
    };
    let best = |n: usize| {
        let all = tracks.iter().enumerate().map(|(i, t)| (score(t, n), i));
        all.max_by(|a, b| a.0.total_cmp(&b.0)).unwrap_or((0.0, 0))
    };
    // Whoever is ahead for most of the beginning, so that a short glance does not decide.
    let opening = SHORTEST_TURN.min(count);
    let ahead_in = |from: usize, to: usize| {
        let mut votes = vec![0; tracks.len()];
        (from..to).for_each(|n| votes[best(n).1] += 1);
        let winner = (0..votes.len()).max_by_key(|&i| votes[i]).unwrap_or(0);
        (winner, votes[winner])
    };
    let mut current = ahead_in(0, opening).0;
    let mut turns = Vec::new();
    let mut from = 0;
    let mut n = opening;
    while n < count {
        let (ahead, who) = best(n);
        let own = score(&tracks[current], n);
        let stronger = who != current && ahead > own * TURN_MARGIN;
        let proof = n + PROOF;
        let enough = n - from >= SHORTEST_TURN && proof <= count;
        let lasts =
            || matches!(ahead_in(n, proof), (w, votes) if w == who && votes >= PROOF * 4 / 5);
        if stronger && enough && lasts() {
            turns.push((current, from, n));
            (current, from) = (who, n);
        }
        n += 1;
    }
    turns.push((current, from, count));
    turns
}

/// A calm movement that keeps one person in the picture.
fn camera(track: &Track, from: usize, to: usize, visible: f64) -> Vec<Point> {
    let raw: Vec<f64> = (from..to).map(|n| track.x_near(n)).collect();
    // Single wrong positions first, then the small movements of the head.
    let around = |i: usize, reach: usize| i.saturating_sub(reach)..(i + reach + 1).min(raw.len());
    let clean: Vec<f64> = (0..raw.len())
        .map(|i| median(raw[around(i, 2)].to_vec()))
        .collect();
    let smooth: Vec<f64> = (0..raw.len())
        .map(|i| {
            let near = around(i, RATE);
            let (mut sum, mut total) = (0.0, 0.0);
            for j in near {
                let weight = (-(i.abs_diff(j) as f64 / (0.5 * RATE as f64)).powi(2)).exp();
                sum += weight * clean[j];
                total += weight;
            }
            sum / total
        })
        .collect();
    let (low, high) = smooth
        .iter()
        .fold((1.0f64, 0.0f64), |(l, h), &x| (l.min(x), h.max(x)));
    if high - low <= visible * CALM {
        return vec![hold(from, median(clean))];
    }
    let mut kept = vec![0, smooth.len() - 1];
    simplify(&smooth, 0, smooth.len() - 1, visible * TOLERANCE, &mut kept);
    kept.sort_unstable();
    kept.dedup();
    let last = kept.len() - 1;
    kept.into_iter()
        .enumerate()
        .map(|(i, n)| Point {
            at: (from + n) as f64,
            x: smooth[n],
            easing: if i == last {
                Easing::Hold
            } else {
                Easing::Linear
            },
        })
        .collect()
}

/// Keeps only the points that are needed to stay close to the path.
fn simplify(path: &[f64], from: usize, to: usize, tolerance: f64, kept: &mut Vec<usize>) {
    let away = |n: usize| {
        let part = (n - from) as f64 / (to - from) as f64;
        (path[n] - (path[from] + (path[to] - path[from]) * part)).abs()
    };
    let farthest = (from + 1..to).max_by(|&a, &b| away(a).total_cmp(&away(b)));
    if let Some(n) = farthest.filter(|&n| away(n) > tolerance) {
        kept.push(n);
        simplify(path, from, n, tolerance, kept);
        simplify(path, n, to, tolerance, kept);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VISIBLE: f64 = 0.316;

    /// A face whose mouth moves during some pictures.
    fn track(count: usize, x: impl Fn(usize) -> f64, talks: std::ops::Range<usize>) -> Track {
        let sighting = |n| Sighting {
            x: x(n),
            width: 0.1,
            talk: if talks.contains(&n) { 6.0 } else { 0.4 },
            ..Default::default()
        };
        Track {
            first: 0,
            seen: (0..count).map(|n| Some(sighting(n))).collect(),
        }
    }

    #[test]
    fn the_picture_goes_to_whoever_speaks() {
        let two = [track(100, |_| 0.2, 0..50), track(100, |_| 0.8, 50..100)];
        let shot = frame_shot(&two, &[true; 100], VISIBLE);
        assert_eq!(shot.len(), 2, "{shot:?}");
        assert_eq!((shot[0].x, shot[1].x), (0.2, 0.8));
        assert!((45.0..=56.0).contains(&shot[1].at), "{shot:?}");
        assert!(shot.iter().all(|p| p.easing == Easing::Hold));
        // A short "yes" in between changes nothing.
        let two = [track(100, |_| 0.2, 0..100), track(100, |_| 0.8, 40..44)];
        assert_eq!(frame_shot(&two, &[true; 100], VISIBLE).len(), 1);
    }

    #[test]
    fn people_next_to_each_other_are_shown_together() {
        let two = [track(50, |_| 0.7, 0..25), track(50, |_| 0.83, 25..50)];
        let shot = frame_shot(&two, &[true; 50], VISIBLE);
        assert_eq!(shot.len(), 1);
        assert!((shot[0].x - 0.765).abs() < 1e-9);
    }

    #[test]
    fn small_movements_are_ignored_and_walking_is_followed() {
        let nodding = track(80, |n| 0.7 + 0.02 * (n as f64 / 4.0).sin(), 0..80);
        assert_eq!(frame_shot(&[nodding], &[true; 80], VISIBLE).len(), 1);

        let walk = |n: usize| 0.2 + 0.6 * (n.clamp(20, 60) - 20) as f64 / 40.0;
        let shot = frame_shot(&[track(80, walk, 0..80)], &[true; 80], VISIBLE);
        assert!((3..=9).contains(&shot.len()), "{shot:?}");
        for n in 0..80 {
            let next = shot
                .iter()
                .position(|p| p.at > n as f64)
                .unwrap_or(shot.len());
            let x = match shot.get(next) {
                Some(b) => {
                    let a = &shot[next - 1];
                    a.x + (b.x - a.x) * (n as f64 - a.at) / (b.at - a.at)
                }
                None => shot[next - 1].x,
            };
            // The face stays well inside the visible part.
            assert!((x - walk(n)).abs() < VISIBLE / 5.0, "picture {n}: {x}");
        }
    }

    #[test]
    fn faces_are_told_apart_and_noise_is_dropped() {
        let face = |x: f64, width: f64, mouth: f32| Face {
            place: Sighting {
                x,
                y: 0.3,
                width,
                ..Default::default()
            },
            mouth: std::array::from_fn(|i| if i % 2 == 0 { mouth } else { -mouth }),
            eyes: [0.0; 128],
        };
        let pictures: Vec<Vec<Face>> = (0..40)
            .map(|n| {
                let mut all = vec![face(0.8, 0.1, 0.0)];
                // One picture without this face, and the order is not always the same.
                if n != 20 {
                    let speaking = if n % 2 == 0 { 5.0 } else { -5.0 };
                    all.insert(n % 2, face(0.2 + n as f64 * 0.002, 0.12, speaking));
                }
                if n == 5 {
                    all.push(face(0.5, 0.1, 0.0));
                }
                all.push(face(0.4, 0.03, 9.0));
                all
            })
            .collect();
        let tracks = tracks(&pictures);
        assert_eq!(tracks.len(), 2);
        let speaker = tracks.iter().find(|t| t.x_near(0) < 0.5).unwrap();
        assert_eq!(speaker.seen.len(), 40);
        assert!(speaker.at(20).is_none() && speaker.at(10).unwrap().talk > 5.0);
    }
}
