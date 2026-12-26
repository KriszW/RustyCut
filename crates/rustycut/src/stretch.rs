//! Plays sound faster and slower without changing its pitch, also if the speed changes all the time.
//! FFmpeg can only do this for a constant speed: with every change it gets a little out of step.
//!
//! The sound is cut into short pieces that overlap. Each is taken from where the sound should be at
//! that moment, or a few milliseconds beside it, where it continues the previous piece best.

use std::io::{BufWriter, Read, Result, Write};

/// Samples per second.
pub const RATE: u32 = 48_000;
/// Half the length of a piece, in samples.
const HALF: usize = 960;
/// How far beside its place a piece may be taken from.
const REACH: i64 = 600;

type Sample = [f32; 2];

/// The part of the sound that is needed at the moment.
struct Window<R> {
    from: R,
    /// Position of the first sample in the buffer.
    start: i64,
    samples: Vec<Sample>,
    ended: bool,
}

impl<R: Read> Window<R> {
    /// Makes sure that everything between two positions is there, if the sound is so long.
    fn move_to(&mut self, start: i64, end: i64) -> Result<()> {
        let mut bytes = [0u8; 8 * 1024];
        while !self.ended && self.start + (self.samples.len() as i64) < end {
            let mut filled = 0;
            while filled < bytes.len() {
                match self.from.read(&mut bytes[filled..])? {
                    0 => break,
                    n => filled += n,
                }
            }
            self.ended = filled < bytes.len();
            let samples = bytes[..filled].as_chunks::<8>().0.iter().map(|b| {
                [
                    f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                    f32::from_le_bytes([b[4], b[5], b[6], b[7]]),
                ]
            });
            self.samples.extend(samples);
        }
        // What is over is thrown away now and then.
        let old = (start - self.start).clamp(0, self.samples.len() as i64) as usize;
        if old > 1 << 16 {
            self.samples.drain(..old);
            self.start += old as i64;
        }
        Ok(())
    }

    /// Silence outside of the sound.
    fn at(&self, position: i64) -> Sample {
        usize::try_from(position - self.start)
            .ok()
            .and_then(|i| self.samples.get(i).copied())
            .unwrap_or_default()
    }

    fn mono(&self, position: i64) -> f32 {
        let [left, right] = self.at(position);
        left + right
    }

    /// How well a piece from `position` continues the sound at `natural`.
    fn likeness(&self, natural: &[f32], position: i64, step: usize) -> f32 {
        let (mut product, mut energy) = (0.0f32, 1e-6f32);
        for i in (0..HALF).step_by(step) {
            let v = self.mono(position + i as i64);
            product += natural[i] * v;
            energy += v * v;
        }
        product / energy.sqrt()
    }
}

/// Reads stereo samples as 32-bit numbers and writes `length` of them. `source_at` says which moment of
/// the incoming sound belongs to a moment of the result, both in seconds. It may never go back.
pub fn stretch(
    from: impl Read,
    length: usize,
    source_at: impl Fn(f64) -> f64,
    to: impl Write,
) -> Result<()> {
    let mut to = BufWriter::new(to);
    let mut sound = Window {
        from,
        start: 0,
        samples: Vec::new(),
        ended: false,
    };
    let fade: Vec<f32> = (0..HALF)
        .map(|i| {
            let x = (i as f32 + 0.5) / HALF as f32;
            (x * std::f32::consts::FRAC_PI_2).sin().powi(2)
        })
        .collect();
    // The second half of the previous piece.
    let mut previous = vec![[0.0f32; 2]; HALF];
    let mut natural_at = None::<i64>;
    let mut written = 0;
    let mut n = 0;
    while written < length {
        // Every piece is centred on its moment.
        let place = source_at((n * HALF) as f64 / RATE as f64) * RATE as f64;
        let place = place.round() as i64 - HALF as i64;
        let natural = natural_at.unwrap_or(place);
        let first = place.min(natural) - REACH;
        let last = place.max(natural) + REACH + 2 * HALF as i64;
        sound.move_to(first, last)?;
        let start = if natural == place {
            place
        } else {
            let wanted: Vec<f32> = (0..HALF as i64).map(|i| sound.mono(natural + i)).collect();
            let best = |offsets: &mut dyn Iterator<Item = i64>, step: usize| {
                let like = |o: &i64| sound.likeness(&wanted, place + o, step);
                let rated = offsets.map(|o| (like(&o), o));
                rated.max_by(|a, b| a.0.total_cmp(&b.0)).map_or(0, |b| b.1)
            };
            let about = best(&mut (-REACH..=REACH).step_by(6), 6);
            let around = (about - 5).max(-REACH)..=(about + 5).min(REACH);
            place + best(&mut { around }, 2)
        };
        if n > 0 {
            for i in 0..HALF.min(length - written) {
                let new = sound.at(start + i as i64);
                for (old, new) in previous[i].iter().zip(new) {
                    let mixed = old * (1.0 - fade[i]) + new * fade[i];
                    to.write_all(&mixed.to_le_bytes())?;
                }
            }
            written += HALF.min(length - written);
        }
        for (i, sample) in previous.iter_mut().enumerate() {
            *sample = sound.at(start + (HALF + i) as i64);
        }
        natural_at = Some(start + HALF as i64);
        n += 1;
    }
    to.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stretched(sound: &[f32], length: usize, source_at: impl Fn(f64) -> f64) -> Vec<f32> {
        let bytes: Vec<u8> = sound
            .iter()
            .flat_map(|v| [v.to_le_bytes(), v.to_le_bytes()].concat())
            .collect();
        let mut out = Vec::new();
        stretch(&bytes[..], length, source_at, &mut out).unwrap();
        let samples = out.as_chunks::<8>().0.iter();
        samples
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect()
    }

    fn tone(seconds: f64) -> Vec<f32> {
        let at = |i: usize| (i as f64 / RATE as f64 * 440.0 * std::f64::consts::TAU).sin() as f32;
        (0..(seconds * RATE as f64) as usize).map(at).collect()
    }

    #[test]
    fn normal_speed_changes_nothing() {
        let sound = tone(1.0);
        let same = stretched(&sound, sound.len(), |t| t);
        let off = same.iter().zip(&sound).map(|(a, b)| (a - b).abs());
        assert!(off.fold(0.0, f32::max) < 1e-4);
    }

    /// The pitch is how often the sound crosses zero, and the loudness must not flutter.
    #[test]
    fn the_pitch_stays_while_the_speed_changes() {
        let sound = tone(4.0);
        // From half to twice the speed.
        let result = stretched(&sound, 2 * RATE as usize, |t| 0.5 * t + 0.375 * t * t);
        for part in result[4800..].as_chunks::<9600>().0 {
            let crossings = part.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0);
            let pitch = crossings.count() as f64 / 0.2;
            assert!((pitch - 440.0).abs() < 12.0, "{pitch}");
            let loud = part.iter().map(|v| v * v).sum::<f32>() / part.len() as f32;
            assert!((loud.sqrt() - 0.707).abs() < 0.04, "{loud}");
        }
    }
}
