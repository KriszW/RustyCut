//! Finds out from the sound how recordings of the same event belong together, for example those of
//! two cameras or of a camera and a separate microphone.
//!
//! The recordings can sound very different. So first only the moments are compared in which each
//! range of pitches gets louder. In music with an even beat they fit at many positions, therefore
//! the best ones are checked with the waves themselves.

use crate::media::{self, Cancel, Result};
use std::f64::consts::TAU;
use std::path::Path;

const RATE: usize = 8000;
const WINDOW: usize = 512;
/// 10 ms.
const HOP: usize = 80;
const BANDS: usize = 14;
/// Recordings have to share at least this many steps.
const SHORTEST: usize = 200;
/// How far a position has to stand out from all others to be right without the check, in standard
/// deviations. By chance they reach about 5.
const CERTAIN: f64 = 9.0;
/// How many positions are checked, long and short overlaps each, how much sound is compared for that, and how far it may be off.
const CANDIDATES: usize = 40;
const PIECE: usize = 16_384;
const PIECES: usize = 8;
const REACH: i64 = 320;
/// The clocks of two devices differ a little, so pieces that are far apart would not agree.
const CHECKED: i64 = 60 * RATE as i64;
/// How well a piece has to fit, in standard deviations. Real matches reach 30 and more, and half of
/// the pieces of a wrong one never more than 7.
const SAME: f64 = 9.0;
/// The least for all pieces together.
const EVIDENCE: f64 = 30.0;

pub struct Sound {
    samples: Vec<i16>,
    /// When each range of pitches gets louder.
    pub(crate) bands: Vec<Vec<f32>>,
}

#[derive(Clone, Copy, Default)]
struct Complex {
    re: f64,
    im: f64,
}

/// The fast Fourier transform for one length, which has to be a power of two.
struct Transform {
    turns: Vec<Complex>,
}

impl Transform {
    fn new(n: usize) -> Transform {
        let turn = |i: usize| {
            let (im, re) = (-TAU * i as f64 / n as f64).sin_cos();
            Complex { re, im }
        };
        Transform {
            turns: (0..n / 2).map(turn).collect(),
        }
    }

    fn run(&self, v: &mut [Complex]) {
        let n = v.len();
        assert_eq!(n, self.turns.len() * 2);
        let shift = usize::BITS - n.trailing_zeros();
        for i in 0..n {
            let j = i.reverse_bits() >> shift;
            if i < j {
                v.swap(i, j);
            }
        }
        let mut half = 1;
        while half < n {
            let step = n / (2 * half);
            for block in v.chunks_exact_mut(2 * half) {
                let (low, high) = block.split_at_mut(half);
                let turns = self.turns.iter().step_by(step);
                for ((a, b), t) in low.iter_mut().zip(high).zip(turns) {
                    let re = b.re * t.re - b.im * t.im;
                    let im = b.re * t.im + b.im * t.re;
                    *b = Complex {
                        re: a.re - re,
                        im: a.im - im,
                    };
                    *a = Complex {
                        re: a.re + re,
                        im: a.im + im,
                    };
                }
            }
            half *= 2;
        }
    }
}

/// The transforms of two real signals that were transformed as one complex signal.
fn both(v: &[Complex], k: usize) -> (Complex, Complex) {
    let (p, q) = (v[k], v[(v.len() - k) % v.len()]);
    (
        Complex {
            re: (p.re + q.re) / 2.0,
            im: (p.im - q.im) / 2.0,
        },
        Complex {
            re: (p.im + q.im) / 2.0,
            im: (q.re - p.re) / 2.0,
        },
    )
}

/// The first number of the transform that belongs to each range, from 150 to 3800 Hz.
fn edges() -> [usize; BANDS + 1] {
    std::array::from_fn(|i| {
        let hertz = 150.0 * (3800.0f64 / 150.0).powf(i as f64 / BANDS as f64);
        (hertz * WINDOW as f64 / RATE as f64).round() as usize
    })
}

impl Sound {
    /// Samples at 8000 Hz.
    pub(crate) fn of(samples: Vec<i16>) -> Sound {
        let window: Vec<f64> = (0..WINDOW)
            .map(|i| (0.5 - 0.5 * (TAU * i as f64 / WINDOW as f64).cos()) / 32768.0)
            .collect();
        let edges = edges();
        let transform = Transform::new(WINDOW);
        let mut bands = vec![Vec::new(); BANDS];
        let mut v = vec![Complex::default(); WINDOW];
        let mut from = 0;
        // Two steps at a time, because one transform is enough for both.
        while from + WINDOW + HOP <= samples.len() {
            for (i, c) in v.iter_mut().enumerate() {
                c.re = samples[from + i] as f64 * window[i];
                c.im = samples[from + HOP + i] as f64 * window[i];
            }
            transform.run(&mut v);
            for (band, range) in bands.iter_mut().zip(edges.windows(2)) {
                let (mut first, mut second) = (0.0, 0.0);
                for k in range[0]..range[1] {
                    let (a, b) = both(&v, k);
                    first += a.re * a.re + a.im * a.im;
                    second += b.re * b.re + b.im * b.im;
                }
                band.extend([first as f32, second as f32]);
            }
            from += 2 * HOP;
        }
        bands.iter_mut().for_each(onsets);
        Sound { samples, bands }
    }

    fn len(&self) -> usize {
        self.bands[0].len()
    }
}

/// Turns the strength of a range of pitches into how much it grows, with an average of 0 and a
/// deviation of 1.
fn onsets(band: &mut Vec<f32>) {
    const BACK: usize = 3;
    let n = band.len().max(1) as f64;
    let mean = band.iter().map(|v| *v as f64).sum::<f64>() / n;
    // What is much quieter than the rest is only noise.
    let floor = (mean * 0.01).max(1e-12);
    let loudness: Vec<f64> = band.iter().map(|v| (*v as f64 + floor).ln()).collect();
    let grows = |i: usize| (loudness[i] - loudness[i.saturating_sub(BACK)]).max(0.0);
    let grown: Vec<f64> = (0..loudness.len()).map(grows).collect();
    let mean = grown.iter().sum::<f64>() / n;
    let deviation = (grown.iter().map(|g| (g - mean).powi(2)).sum::<f64>() / n).sqrt();
    let k = if deviation > 1e-6 {
        1.0 / deviation
    } else {
        0.0
    };
    // One bang must not outweigh everything else.
    *band = grown
        .iter()
        .map(|g| ((g - mean) * k).min(5.0) as f32)
        .collect();
}

/// Reads the sound of a file.
pub fn listen(source: &Path, cancel: &Cancel) -> Result<Sound> {
    let mut c = media::ffmpeg();
    c.args(media::input(source))
        .args(["-vn", "-ac", "1", "-ar", &RATE.to_string()])
        .args(["-f", "s16le", "pipe:1"]);
    let mut samples = Vec::new();
    let mut odd: Option<u8> = None;
    media::stream(&mut c, cancel, |bytes| {
        for &b in bytes {
            match odd.take() {
                Some(low) => samples.push(i16::from_le_bytes([low, b])),
                None => odd = Some(b),
            }
        }
        Ok(())
    })?;
    Ok(Sound::of(samples))
}

/// How well two recordings fit if `b` begins about `lag` samples after `a`, and where exactly.
/// Mostly the phases are compared, because every microphone changes the loudness of each pitch.
fn check(transform: &Transform, a: &[i16], b: &[i16], lag: i64) -> Option<(f64, f64)> {
    const LENGTH: i64 = PIECE as i64;
    let (from, to) = (lag.max(0), (a.len() as i64).min(lag + b.len() as i64));
    let extra = (to - from - CHECKED).max(0) / 2;
    let part = |v: &[i16], at: i64| -> Vec<f64> {
        let part = &v[at as usize..][..PIECE];
        part.iter().map(|s| *s as f64).collect()
    };
    let loudness = |v: Vec<f64>| v.iter().map(|s| s * s).sum::<f64>();
    let count = (to - from - 2 * extra) / LENGTH;
    let mut pieces: Vec<(f64, i64)> = (0..count)
        .map(|n| from + extra + n * LENGTH)
        .map(|at| {
            let quieter = loudness(part(a, at)).min(loudness(part(b, at - lag)));
            (quieter, at)
        })
        .filter(|(loud, _)| *loud > 0.0)
        .collect();
    pieces.sort_by(|x, y| y.0.total_cmp(&x.0));
    pieces.truncate(PIECES);
    let range = 150 * PIECE / RATE..3800 * PIECE / RATE;
    let mut fits: Vec<(f64, i64)> = Vec::new();
    for (_, at) in &pieces {
        let mut v: Vec<Complex> = part(a, *at)
            .into_iter()
            .zip(part(b, at - lag))
            .map(|(re, im)| Complex { re, im })
            .collect();
        transform.run(&mut v);
        let average = |pick: fn((Complex, Complex)) -> Complex| {
            let sizes = range.clone().map(|k| pick(both(&v, k)));
            sizes.map(|c| c.re.hypot(c.im)).sum::<f64>() / range.len() as f64
        };
        let (mean_a, mean_b) = (average(|p| p.0), average(|p| p.1));
        let mut phases = vec![Complex::default(); PIECE];
        let mut weights = 0.0;
        for k in range.clone() {
            let (x, y) = both(&v, k);
            // What is quieter than the rest is mostly noise and counts less.
            let size = (x.re.hypot(x.im) + mean_a) * (y.re.hypot(y.im) + mean_b);
            // Conjugated, so that another forward transform is the inverse.
            phases[k] = Complex {
                re: (x.re * y.re + x.im * y.im) / size,
                im: (x.re * y.im - x.im * y.re) / size,
            };
            weights += phases[k].re.powi(2) + phases[k].im.powi(2);
        }
        transform.run(&mut phases);
        let deviation = (weights / 2.0).sqrt();
        let fit = |t: i64| phases[t.rem_euclid(LENGTH) as usize].re / deviation;
        let best = (-REACH..=REACH).max_by(|x, y| fit(*x).total_cmp(&fit(*y)))?;
        fits.push((fit(best), best));
        // The loudest pieces come first. If they do not fit, the others will not either.
        if fits.len() == 2 && fits.iter().all(|f| f.0 < SAME) {
            return None;
        }
    }
    fits.sort_by(|x, y| y.0.total_cmp(&x.0));
    let best = fits.first()?.1;
    fits.retain(|(fit, t)| *fit >= SAME && (t - best).abs() <= 24);
    // Two single clicks always look the same. Several pieces are only right together.
    let sum: f64 = fits.iter().map(|f| f.0).sum();
    if sum < EVIDENCE || fits.len() < 2 || fits.len() * 2 < pieces.len() {
        return None;
    }
    let at = fits.iter().map(|(f, t)| f * *t as f64).sum::<f64>() / sum;
    Some((sum, lag as f64 + at))
}

/// Where in `a` the recording `b` begins, in milliseconds. It is negative if `b` began earlier.
/// Nothing if they do not seem to be recordings of the same event.
pub fn offset(a: &Sound, b: &Sound) -> Option<f64> {
    let (na, nb) = (a.len(), b.len());
    // Short recordings may lie completely within the other one, but they must not only touch.
    let shared = SHORTEST.min(na * 3 / 4).min(nb * 3 / 4).max(50);
    if na < shared || nb < shared {
        return None;
    }
    let n = (na + nb).next_power_of_two();
    let transform = Transform::new(n);
    let mut sum = vec![Complex::default(); n];
    let mut v = vec![Complex::default(); n];
    for (x, y) in a.bands.iter().zip(&b.bands) {
        v.fill(Complex::default());
        for (c, x) in v.iter_mut().zip(x) {
            c.re = *x as f64;
        }
        for (c, y) in v.iter_mut().zip(y) {
            c.im = *y as f64;
        }
        transform.run(&mut v);
        for (k, s) in sum.iter_mut().enumerate() {
            let (x, y) = both(&v, k);
            // Conjugated, so that another forward transform is the inverse.
            s.re += x.re * y.re + x.im * y.im;
            s.im -= x.im * y.re - x.re * y.im;
        }
    }
    transform.run(&mut sum);

    // How well they fit when `b` begins `lag` steps after `a`. A long overlap is worth more.
    let lags = -(nb as i64 - shared as i64)..=(na as i64 - shared as i64);
    let overlap = |lag: i64| (na as i64).min(lag + nb as i64) - lag.max(0);
    let fit = |lag: i64| {
        let at = lag.rem_euclid(n as i64) as usize;
        sum[at].re / n as f64 / (overlap(lag).max(1) as f64 * BANDS as f64).sqrt()
    };
    let mut tops: Vec<(f64, i64)> = lags
        .clone()
        .map(|l| (fit(l), l))
        .filter(|(f, l)| *f >= fit(l - 1) && *f > fit(l + 1))
        .collect();
    tops.sort_by(|x, y| y.0.total_cmp(&x.0));
    // In music with an even beat, a short overlap fits worse than many wrong ones that are longer.
    let mut short = tops.clone();
    short
        .iter_mut()
        .for_each(|(f, l)| *f /= (overlap(*l) as f64).sqrt());
    short.sort_by(|x, y| y.0.total_cmp(&x.0));
    let mut candidates: Vec<i64> = [&tops, &short]
        .iter()
        .flat_map(|list| list.iter().take(CANDIDATES))
        .map(|(_, l)| *l)
        .collect();
    candidates.sort();
    candidates.dedup();
    // An echo can fit as well as the sound itself, but not in both ways.
    let transform = Transform::new(PIECE);
    let checked = candidates.into_iter().filter_map(|l| {
        let (waves, at) = check(&transform, &a.samples, &b.samples, l * HOP as i64)?;
        Some((waves * fit(l), at))
    });
    if let Some((_, at)) = checked.max_by(|x, y| x.0.total_cmp(&y.0)) {
        return Some(at * 1000.0 / RATE as f64);
    }
    // The microphones may have been too far apart for that.
    let (peak, best) = *tops.first()?;
    let count = lags.clone().count() as f64;
    let spread = (lags.map(|l| fit(l).powi(2)).sum::<f64>() / count).sqrt();
    (peak >= CERTAIN * spread.max(1.0)).then_some(best as f64 * HOP as f64 * 1000.0 / RATE as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn random(seed: u64) -> impl FnMut() -> f32 {
        let mut s = seed;
        move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 40) as f32 / (1u64 << 23) as f32 - 1.0
        }
    }

    /// Somebody "speaks": noises of different pitch, length and loudness.
    fn event(seconds: usize, seed: u64) -> Vec<f32> {
        let mut r = random(seed);
        let mut out = Vec::new();
        while out.len() < seconds * RATE {
            let length = 400 + (r().abs() * 2000.0) as usize;
            let (pitch, loud) = (200.0 + r().abs() * 2500.0, r().abs().powi(2));
            for i in 0..length {
                let fade = (1.0 - i as f32 / length as f32).powi(2);
                let tone = (i as f32 * pitch * TAU as f32 / RATE as f32).sin();
                out.push((tone * 0.7 + r() * 0.3) * fade * loud);
            }
        }
        out
    }

    /// Tones and drums on an even beat.
    fn music(seconds: usize, seed: u64, beat: usize) -> Vec<f32> {
        let mut r = random(seed);
        let mut out = Vec::new();
        while out.len() < seconds * RATE {
            let pitch = 150.0 * 2f32.powf((r().abs() * 24.0).floor() / 8.0);
            let loud = 0.6 * f32::from(r() > -0.4);
            let drum = 0.6 * f32::from((out.len() / beat).is_multiple_of(2));
            for i in 0..beat {
                let fade = (1.0 - i as f32 / beat as f32).powi(2);
                let tone = (i as f32 * pitch * TAU as f32 / RATE as f32).sin();
                out.push((tone * loud + r() * drum * fade * fade) * fade);
            }
        }
        out
    }

    /// What a microphone with noise and an echo makes of it.
    fn recorded(event: &[f32], from_ms: usize, to_ms: usize, noise: f32, echo: usize) -> Sound {
        // Noise is never the same twice.
        let own = event.iter().map(|s| s.abs() as f64).sum::<f64>().to_bits();
        let mut r = random(own ^ (from_ms + 77 * to_ms) as u64);
        let range = from_ms * RATE / 1000..to_ms * RATE / 1000;
        let samples = range.map(|i| {
            let back = |n: usize| i.checked_sub(n).map_or(0.0, |i| event[i]);
            // Without the high pitches, as from far away.
            let dull = if echo > 0 {
                (event[i] + back(1) + back(2)) / 3.0
            } else {
                event[i]
            };
            let heard = dull * 0.3 + back(echo) * 0.15 * f32::from(echo > 0) + r() * noise;
            (heard * 32767.0) as i16
        });
        Sound::of(samples.collect())
    }

    #[test]
    fn recordings_of_the_same_event_are_matched() {
        for event in [event(40, 5), music(40, 1, 1600)] {
            let near = recorded(&event, 0, 30_000, 0.002, 0);
            for (from, to) in [(12_345, 38_000), (3_000, 9_000), (22_010, 40_000)] {
                let far = recorded(&event, from, to, 0.02, 900);
                let found = offset(&near, &far).unwrap();
                assert!((found - from as f64).abs() < 1.0, "{from}: {found}");
                let back = offset(&far, &near).unwrap();
                assert!((back + from as f64).abs() < 1.0, "{from}: {back}");
            }
        }
    }

    #[test]
    fn other_recordings_are_not_matched() {
        let speech = recorded(&event(30, 5), 0, 30_000, 0.002, 0);
        let song = recorded(&music(30, 5, 2000), 0, 30_000, 0.002, 0);
        for seed in 6..8 {
            let other = recorded(&event(20, seed), 0, 20_000, 0.002, 0);
            assert_eq!(offset(&speech, &other), None, "{seed}");
            let other = recorded(&music(20, seed, 2000), 0, 20_000, 0.002, 0);
            assert_eq!(offset(&song, &other), None, "{seed}");
        }
        let silence = recorded(&vec![0.0; 20 * RATE], 0, 20_000, 0.0, 0);
        assert_eq!(offset(&speech, &silence), None);
        assert_eq!(offset(&silence, &silence), None);
    }
}
