//! Finds out how something in a video moves, so that other clips can follow it.
//!
//! A small picture of the object is searched in every frame near the place where it was before. It
//! slowly adapts, because objects turn and the light changes. If the object is hidden, the search
//! gets wider until it comes back.

use crate::media::{Cancel, Result, other};

/// The object is compared at so many places in each direction, whatever its size.
const GRID: usize = 20;
/// Below this likeness the object is not where it was expected. 1 would be the same picture.
const LOST: f64 = 0.55;
/// From this likeness on, the picture of the object adapts to how it looks now.
const SURE: f64 = 0.8;

/// Small pictures of a video with red, green and blue bytes.
pub struct Frames {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl Frames {
    /// A picture at the end that is not complete is left out.
    pub fn new(width: usize, height: usize, mut pixels: Vec<u8>) -> Frames {
        let size = width * height * 3;
        pixels.truncate(pixels.len() / size * size);
        Frames {
            width,
            height,
            pixels,
        }
    }

    fn size(&self) -> usize {
        self.width * self.height * 3
    }

    pub fn count(&self) -> usize {
        self.pixels.len() / self.size().max(1)
    }

    fn frame(&self, n: usize) -> &[u8] {
        &self.pixels[n * self.size()..][..self.size()]
    }
}

/// Where the object is in a frame, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    /// Size compared with the first frame.
    pub scale: f64,
}

/// The object as brightness of three colours at the places of the grid, without its average.
type Look = Vec<f32>;

struct Search<'a> {
    frames: &'a Frames,
    /// Size of the object in the first frame.
    size: (f64, f64),
}

impl Search<'_> {
    fn look(&self, frame: &[u8], place: Place) -> Look {
        let (w, h) = (self.frames.width, self.frames.height);
        let mut look = Vec::with_capacity(GRID * GRID * 3);
        let offset = |i: usize| (i as f64 + 0.5) / GRID as f64 - 0.5;
        for row in 0..GRID {
            let y = place.y + offset(row) * self.size.1 * place.scale - 0.5;
            let y = y.clamp(0.0, (h - 1) as f64);
            let (y0, dy) = (y as usize, y.fract() as f32);
            let y1 = (y0 + 1).min(h - 1);
            for column in 0..GRID {
                let x = place.x + offset(column) * self.size.0 * place.scale - 0.5;
                let x = x.clamp(0.0, (w - 1) as f64);
                let (x0, dx) = (x as usize, x.fract() as f32);
                let x1 = (x0 + 1).min(w - 1);
                for c in 0..3 {
                    let at = |x: usize, y: usize| frame[(y * w + x) * 3 + c] as f32;
                    let top = at(x0, y0) * (1.0 - dx) + at(x1, y0) * dx;
                    let bottom = at(x0, y1) * (1.0 - dx) + at(x1, y1) * dx;
                    look.push(top * (1.0 - dy) + bottom * dy);
                }
            }
        }
        normal(look)
    }

    /// The best place within `reach` pixels of the expected one.
    fn find(&self, frame: &[u8], wanted: &Look, expected: Place, reach: f64) -> (f64, Place) {
        let like = |p: Place| likeness(wanted, &self.look(frame, p));
        let mut best = (f64::MIN, expected);
        let mut try_around = |center: Place, reach: f64, step: f64| {
            let steps = (reach / step).ceil() as i64;
            for j in -steps..=steps {
                for i in -steps..=steps {
                    let place = Place {
                        x: center.x + i as f64 * step,
                        y: center.y + j as f64 * step,
                        ..center
                    };
                    // Something close by is more likely than something similar far away.
                    let away = (place.x - expected.x).hypot(place.y - expected.y) / reach.max(8.0);
                    let rated = like(place) - 0.04 * away.min(2.0);
                    if rated > best.0 {
                        best = (rated, place);
                    }
                }
            }
            best.1
        };
        let coarse = (self.size.0.min(self.size.1) * expected.scale / 8.0).clamp(1.5, 5.0);
        let mut center = try_around(expected, reach, coarse);
        for step in [coarse / 2.0, coarse / 5.0, coarse / 12.0] {
            center = try_around(center, step * 2.0, step);
        }
        let mut found = (like(center), center);
        for factor in [0.94, 0.97, 1.03, 1.06] {
            let place = Place {
                scale: (center.scale * factor).clamp(0.2, 5.0),
                ..center
            };
            let rated = like(place);
            if rated > found.0 + 0.003 {
                found = (rated, place);
            }
        }
        found
    }
}

/// Without the average and with length 1, so that light and contrast do not matter.
fn normal(mut look: Look) -> Look {
    for c in 0..3 {
        let values = look.iter().skip(c).step_by(3);
        let mean = values.sum::<f32>() / (GRID * GRID) as f32;
        look.iter_mut().skip(c).step_by(3).for_each(|v| *v -= mean);
    }
    let length = look.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-3);
    look.iter_mut().for_each(|v| *v /= length);
    look
}

fn likeness(a: &Look, b: &Look) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>() as f64
}

/// Follows an object from frame `from` to the end and back to the beginning. Frames in which it was
/// not found are filled in.
pub fn follow(
    frames: &Frames,
    from: usize,
    (x, y): (f64, f64),
    size: (f64, f64),
    cancel: &Cancel,
    mut progress: impl FnMut(f64),
) -> Result<Vec<Place>> {
    let count = frames.count();
    if from >= count {
        return other("there is no picture at this moment");
    }
    let search = Search { frames, size };
    let start = Place { x, y, scale: 1.0 };
    let first = search.look(frames.frame(from), start);
    let contrast = {
        let raw = search.look(frames.frame(from), start);
        raw.iter().map(|v| v.abs()).sum::<f32>()
    };
    if contrast < 1.0 {
        return other("there is nothing to recognise in this area; choose one with more details");
    }
    let mut found = vec![None::<Place>; count];
    found[from] = Some(start);
    let mut done = 0;
    let forwards: Vec<usize> = (from + 1..count).collect();
    let backwards: Vec<usize> = (0..from).rev().collect();
    for order in [forwards, backwards] {
        let (mut last, mut speed) = (start, (0.0, 0.0));
        let (mut wanted, mut missed) = (first.clone(), 0);
        for n in order {
            cancel.check()?;
            let expected = Place {
                x: last.x + speed.0,
                y: last.y + speed.1,
                ..last
            };
            let widest = frames.width.max(frames.height) as f64 / 2.0;
            let object = size.0.max(size.1) * last.scale;
            let reach = (object * 0.35 + 6.0) * (1.0 + missed as f64 * 0.35);
            let reach = reach.clamp(8.0, widest.max(8.0));
            let frame = frames.frame(n);
            let (likely, place) = search.find(frame, &wanted, expected, reach);
            let inside = (0.0..=frames.width as f64).contains(&place.x)
                && (0.0..=frames.height as f64).contains(&place.y);
            if likely < LOST || !inside {
                missed += 1;
                speed = (speed.0 * 0.8, speed.1 * 0.8);
                if missed < 6 {
                    last = expected;
                }
            } else {
                if missed == 0 {
                    let new = (place.x - last.x, place.y - last.y);
                    speed = (speed.0 * 0.4 + new.0 * 0.6, speed.1 * 0.4 + new.1 * 0.6);
                } else {
                    speed = (0.0, 0.0);
                }
                missed = 0;
                last = place;
                found[n] = Some(place);
                if likely > SURE {
                    let now = search.look(frame, place);
                    // The first picture is never forgotten completely, or it would drift away.
                    let mixed = wanted.iter().zip(&now).zip(&first);
                    let mixed = mixed.map(|((w, n), f)| w * 0.88 + n * 0.1 + f * 0.02);
                    wanted = normal(mixed.collect());
                }
            }
            done += 1;
            progress(done as f64 / count as f64);
        }
    }
    let seen = found.iter().flatten().count();
    if count > 4 && seen < count / 10 {
        return other("the object was not found again; try a larger area or another moment");
    }
    Ok(smooth(&filled(&found)))
}

/// Straight lines between the frames in which the object was found.
fn filled(found: &[Option<Place>]) -> Vec<Place> {
    let known: Vec<(usize, Place)> = found
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((i, (*p)?)))
        .collect();
    (0..found.len())
        .map(|n| {
            let after = known.partition_point(|(i, _)| *i < n);
            let (Some(b), Some(a)) = (known.get(after), known.get(after.wrapping_sub(1))) else {
                return known[after.min(known.len() - 1)].1;
            };
            let part = (n - a.0) as f64 / (b.0 - a.0) as f64;
            let mix = |a: f64, b: f64| a + (b - a) * part;
            Place {
                x: mix(a.1.x, b.1.x),
                y: mix(a.1.y, b.1.y),
                scale: mix(a.1.scale, b.1.scale),
            }
        })
        .collect()
}

/// Takes out the trembling that comes from searching in small pictures.
fn smooth(places: &[Place]) -> Vec<Place> {
    const WEIGHTS: [f64; 3] = [0.4, 0.24, 0.06];
    let at = |n: i64| places[n.clamp(0, places.len() as i64 - 1) as usize];
    // The size changes slowly and is harder to measure.
    let size = |n: i64| (-6..=6).map(|i| at(n + i).scale).sum::<f64>() / 13.0;
    (0..places.len() as i64)
        .map(|n| {
            let sum = |get: fn(&Place) -> f64| {
                let sides =
                    (1..3).map(|i| WEIGHTS[i as usize] * (get(&at(n - i)) + get(&at(n + i))));
                WEIGHTS[0] * get(&at(n)) + sides.sum::<f64>()
            };
            Place {
                x: sum(|p| p.x),
                y: sum(|p| p.y),
                scale: size(n),
            }
        })
        .collect()
}

/// Leaves out moments that are on a straight line between others, see Ramer, Douglas and Peucker.
/// Returns the indices of those that are needed.
pub fn needed(values: &[f64], tolerance: f64) -> Vec<usize> {
    let mut keep = vec![false; values.len()];
    let mut open = vec![(0, values.len().saturating_sub(1))];
    while let Some((a, b)) = open.pop() {
        if let (Some(a), Some(b)) = (keep.get(a).map(|_| a), keep.get(b).map(|_| b)) {
            (keep[a], keep[b]) = (true, true);
            let line = |i: usize| {
                let part = (i - a) as f64 / (b - a).max(1) as f64;
                values[a] + (values[b] - values[a]) * part
            };
            let off = |i: &usize| (values[*i] - line(*i)).abs();
            let worst = (a + 1..b).max_by(|i, j| off(i).total_cmp(&off(j)));
            if let Some(worst) = worst.filter(|i| off(i) > tolerance) {
                open.extend([(a, worst), (worst, b)]);
            }
        }
    }
    (0..values.len()).filter(|i| keep[*i]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 240;
    const H: usize = 136;

    /// A pattern that looks different everywhere.
    fn pattern(x: f64, y: f64, seed: f64) -> [f64; 3] {
        let (x, y) = (x / 5.0 + 1000.0, y / 5.0 + 1000.0);
        [0.0, 1.0, 2.0].map(|color| {
            let random = |i: f64, j: f64| {
                let v = (i * 12.9898 + j * 78.233 + seed + color * 37.7).sin() * 43_758.545;
                v - v.floor()
            };
            let (i, j) = (x.floor(), y.floor());
            let (u, v) = (x - i, y - j);
            let top = random(i, j) * (1.0 - u) + random(i + 1.0, j) * u;
            let bottom = random(i, j + 1.0) * (1.0 - u) + random(i + 1.0, j + 1.0) * u;
            30.0 + 200.0 * (top * (1.0 - v) + bottom * v)
        })
    }

    /// An object moves in front of a background that moves as well. It gets darker and larger, and
    /// for some time it is hidden.
    fn video(
        path: impl Fn(usize) -> Place,
        hidden: std::ops::Range<usize>,
        count: usize,
    ) -> Frames {
        let mut pixels = Vec::new();
        for n in 0..count {
            let p = path(n);
            let light = 1.0 - 0.3 * n as f64 / count as f64;
            for y in 0..H {
                for x in 0..W {
                    let (dx, dy) = (x as f64 + 0.5 - p.x, y as f64 + 0.5 - p.y);
                    let on = dx.hypot(dy) < 14.0 * p.scale && !hidden.contains(&n);
                    let color = if on {
                        pattern(dx / p.scale, dy / p.scale, 40.0)
                    } else {
                        pattern(x as f64 + n as f64 * 0.7, y as f64, 0.0).map(|v| v * 0.8 + 20.0)
                    };
                    pixels.extend(color.map(|v| (v * light) as u8));
                }
            }
        }
        Frames {
            width: W,
            height: H,
            pixels,
        }
    }

    #[test]
    fn an_object_is_followed_although_it_changes_and_disappears() {
        let path = |n: usize| {
            let t = n as f64 / 60.0;
            Place {
                x: 50.0 + 130.0 * t,
                y: 68.0 + 35.0 * (t * 5.0).sin(),
                scale: 1.0 + 0.4 * t,
            }
        };
        let frames = video(path, 34..40, 60);
        for from in [0, 25] {
            let start = path(from);
            let size = 26.0 * start.scale;
            let cancel = Cancel::default();
            let found = follow(
                &frames,
                from,
                (start.x, start.y),
                (size, size),
                &cancel,
                |_| {},
            );
            for (n, got) in found.unwrap().iter().enumerate() {
                let want = path(n);
                let off = (got.x - want.x).hypot(got.y - want.y);
                // While it is hidden, a straight line has to do.
                let most = if (32..42).contains(&n) { 9.0 } else { 1.8 };
                assert!(off < most, "from {from}, frame {n}: {off:.1} pixels off");
                let size = got.scale * start.scale / want.scale;
                assert!(
                    (size - 1.0).abs() < 0.12,
                    "from {from}, frame {n}: {size:.2}"
                );
            }
        }
    }

    #[test]
    fn an_area_without_details_is_refused() {
        let frames = Frames {
            width: W,
            height: H,
            pixels: vec![90; W * H * 3 * 5],
        };
        let result = follow(
            &frames,
            0,
            (60.0, 60.0),
            (20.0, 20.0),
            &Cancel::default(),
            |_| {},
        );
        assert!(result.unwrap_err().to_string().contains("more details"));
    }

    #[test]
    fn only_moments_with_a_change_of_direction_are_needed() {
        let values: Vec<f64> = (0..=40).map(|i| (i as f64 - 20.0).abs()).collect();
        assert_eq!(needed(&values, 0.01), [0, 20, 40]);
        assert_eq!(needed(&[1.0], 0.01), [0]);
        assert_eq!(needed(&[], 0.01), [0usize; 0]);
    }
}
