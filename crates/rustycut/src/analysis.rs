//! Measurements that smart editing and reels are based on.

use crate::media::{self, Cancel, Result};
use crate::model::*;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const WINDOW_MS: Ms = 50;
const BEAT_WINDOW_MS: Ms = 10;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Analysis {
    /// Loudness in decibels for every 50 ms. Empty without sound.
    pub loudness: Vec<f32>,
    /// Abrupt picture changes.
    pub scenes: Vec<Ms>,
    /// Estimated beats of the music.
    pub beats: Vec<Ms>,
    /// Missing until a speech model has been run.
    pub transcript: Option<Vec<Segment>>,
    /// File name of that model, so that a better one can do it again.
    #[serde(default)]
    pub transcript_by: String,
}

/// Something that was said.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub start_ms: Ms,
    pub end_ms: Ms,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: Ms,
    pub end: Ms,
}

impl Span {
    pub fn duration(&self) -> Ms {
        self.end - self.start
    }
    pub fn overlap(&self, other: &Span) -> Ms {
        (self.end.min(other.end) - self.start.max(other.start)).max(0)
    }
}

impl Analysis {
    pub fn measure(source: &Path, asset: &Asset, cancel: &Cancel) -> Result<Analysis> {
        let mut a = Analysis::default();
        if asset.has_audio {
            a.loudness = media::rms_windows(source, WINDOW_MS as u32, None, cancel)?
                .into_iter()
                .map(decibels)
                .collect();
            let (window, filter) = (BEAT_WINDOW_MS as u32, Some("lowpass=f=160"));
            let bass = media::rms_windows(source, window, filter, cancel)?;
            a.beats = beats(&bass);
        }
        if asset.kind == AssetKind::Video {
            a.scenes = media::scene_cuts(source, cancel)?;
        }
        Ok(a)
    }

    pub fn mean_loudness(&self, span: Span) -> f64 {
        let from = (span.start / WINDOW_MS).max(0) as usize;
        let to = ((span.end + WINDOW_MS - 1) / WINDOW_MS) as usize;
        let window = self.loudness.get(from..to.min(self.loudness.len()));
        match window {
            Some(w) if !w.is_empty() => w.iter().map(|&v| v as f64).sum::<f64>() / w.len() as f64,
            _ => -90.0,
        }
    }

    /// What is said, split where sentences end. The times are moved into the pauses, because speech
    /// recognition is often half a second off and cuts would hit a word.
    pub fn sentences(&self) -> Vec<Segment> {
        let said = self.transcript.iter().flatten();
        let mut out: Vec<Segment> = said
            .flat_map(|s| {
                divided(s, |words| {
                    words.split_inclusive(|w| ends_sentence(w)).collect()
                })
            })
            .collect();
        let mut earliest = 0;
        for s in &mut out {
            let start = self.pause_near(s.start_ms).max(earliest);
            let end = self.pause_near(s.end_ms);
            if start < end {
                (s.start_ms, s.end_ms) = (start, end);
            }
            earliest = s.end_ms;
        }
        out
    }

    /// The quietest moment close to another one. The further away, the quieter it has to be.
    fn pause_near(&self, at: Ms) -> Ms {
        const REACH: Ms = 600;
        /// In decibels for each window. Silence is not better than a quiet room.
        const DISTANCE: f64 = 1.0;
        const QUIET: f32 = -50.0;
        let last = self.loudness.len();
        let from = ((at - REACH) / WINDOW_MS).max(0) as usize;
        let to = ((at + REACH) / WINDOW_MS).max(0) as usize;
        let middle = |i: usize| i as Ms * WINDOW_MS + WINDOW_MS / 2;
        let cost = |i: usize| {
            let around = &self.loudness[i.saturating_sub(1)..(i + 2).min(last)];
            let sum: f32 = around.iter().map(|db| db.max(QUIET)).sum();
            let away = (middle(i) - at).abs() as f64 / WINDOW_MS as f64;
            sum as f64 / around.len() as f64 + away * DISTANCE
        };
        let best = (from..to.min(last)).min_by(|a, b| cost(*a).total_cmp(&cost(*b)));
        let best = best.map_or(at, middle);
        if (best - at).abs() <= WINDOW_MS {
            at
        } else {
            best
        }
    }

    /// Average loudness of the audible parts of a span. Silence is left out because it would
    /// make everything else look loud.
    pub fn audible_loudness(&self, sounding: &[Span], within: Span) -> Option<f64> {
        let (mut sum, mut total) = (0.0, 0);
        for s in sounding {
            let part = Span {
                start: s.start.max(within.start),
                end: s.end.min(within.end),
            };
            if part.duration() > 0 {
                sum += self.mean_loudness(part) * part.duration() as f64;
                total += part.duration();
            }
        }
        (total > 0).then(|| sum / total as f64)
    }

    fn percentile(&self, p: f64) -> f32 {
        if self.loudness.is_empty() {
            return -90.0;
        }
        let mut sorted = self.loudness.clone();
        sorted.sort_by(f32::total_cmp);
        sorted[((sorted.len() - 1) as f64 * p) as usize]
    }

    /// Parts that contain sound, with a little room left around them.
    pub fn sounding(&self, duration: Ms, min_silence: Ms, padding: Ms) -> Vec<Span> {
        // Measured against the loud parts so that quiet recordings work too.
        let (loud, quiet) = (self.percentile(0.95), self.percentile(0.05));
        let mut threshold = (loud - 26.0).clamp(-60.0, -28.0);
        // In a noisy room not even the pauses are that quiet. Music has no pauses, but what is quiet
        // in it is much closer to what is loud.
        if quiet > threshold - 3.0 && loud - quiet > 15.0 {
            threshold = quiet + (loud - quiet) * 0.25;
        }
        let mut spans: Vec<Span> = Vec::new();
        for (i, &db) in self.loudness.iter().enumerate() {
            if db < threshold {
                continue;
            }
            let start = i as Ms * WINDOW_MS;
            let end = start + WINDOW_MS;
            match spans.last_mut() {
                Some(last) if start - last.end < min_silence => last.end = end,
                _ => spans.push(Span { start, end }),
            }
        }
        // A single click is not worth keeping.
        spans.retain(|s| s.duration() >= 150);
        for s in &mut spans {
            s.start = (s.start - padding).max(0);
            s.end = (s.end + padding).min(duration);
        }
        spans.retain(|s| s.duration() > 0);
        spans
    }

    /// Fraction of a span, from 0 to 1, that contains sound.
    pub fn activity(&self, sounding: &[Span], span: Span) -> f64 {
        let covered: Ms = sounding.iter().map(|s| s.overlap(&span)).sum();
        covered as f64 / span.duration().max(1) as f64
    }
}

fn decibels(rms: f32) -> f32 {
    (20.0 * rms.max(1e-5).log10()).max(-90.0)
}

/// Finds a steady beat by matching a pulse train against rises in bass energy.
pub fn beats(bass: &[f32]) -> Vec<Ms> {
    let onsets: Vec<f32> = bass
        .windows(2)
        .map(|w| (decibels(w[1]) - decibels(w[0])).max(0.0) * w[1])
        .collect();
    let total: f32 = onsets.iter().sum();
    if onsets.len() < 300 || total <= 0.0 {
        return Vec::new();
    }
    // 70 to 180 beats per minute.
    let (shortest, longest) = (
        (60_000 / 180 / BEAT_WINDOW_MS) as usize,
        (60_000 / 70 / BEAT_WINDOW_MS) as usize,
    );
    let correlation =
        |lag: usize| -> f32 { onsets.iter().zip(&onsets[lag..]).map(|(a, b)| a * b).sum() };
    let smooth = |lag: usize| correlation(lag - 1) + 2.0 * correlation(lag) + correlation(lag + 1);
    let Some(period) = (shortest..=longest).max_by(|&a, &b| smooth(a).total_cmp(&smooth(b))) else {
        return Vec::new();
    };
    let zero: f32 = onsets.iter().map(|v| v * v).sum();
    if smooth(period) < zero * 0.15 {
        return Vec::new();
    }

    let peak_near = |at: usize, reach: usize| -> usize {
        let from = at.saturating_sub(reach);
        let to = (at + reach + 1).min(onsets.len());
        (from..to)
            .max_by(|&a, &b| {
                // Prefer the expected position when nothing stands out.
                let weight = |i: usize| onsets[i] - 1e-6 * at.abs_diff(i) as f32;
                weight(a).total_cmp(&weight(b))
            })
            .unwrap_or(at)
    };
    let phase = (0..period)
        .max_by(|&a, &b| {
            let sum = |p: usize| onsets[p..].iter().step_by(period).sum::<f32>();
            sum(a).total_cmp(&sum(b))
        })
        .unwrap_or(0);
    let mut out = Vec::new();
    let mut at = peak_near(phase, 3);
    while at < onsets.len() {
        out.push((at as Ms + 1) * BEAT_WINDOW_MS);
        // Following the peaks keeps up with music that is not perfectly steady.
        at = peak_near(at + period, 3).max(at + 1);
    }
    out
}

/// Splits what was said into short captions of about the same length, so that no word is left over
/// at the end.
pub fn captions(transcript: &[Segment], most_words: usize) -> Vec<Segment> {
    let split = |s| {
        divided(s, |words| {
            let mut groups = Vec::new();
            let mut rest = words;
            for left in (1..=words.len().div_ceil(most_words)).rev() {
                let (group, later) = rest.split_at(rest.len().div_ceil(left));
                rest = later;
                groups.push(group);
            }
            groups
        })
    };
    transcript.iter().flat_map(split).collect()
}

/// Splits a segment into groups of words. Their times are estimated from the length of the words.
fn divided(
    s: &Segment,
    split: impl for<'a> Fn(&'a [&'a str]) -> Vec<&'a [&'a str]>,
) -> Vec<Segment> {
    let length = |words: &[&str]| -> usize { words.iter().map(|w| w.chars().count() + 1).sum() };
    let words: Vec<&str> = s.text.split_whitespace().collect();
    let total = length(&words) as f64;
    let time =
        |done: usize| s.start_ms + ((s.end_ms - s.start_ms) as f64 * done as f64 / total) as Ms;
    let mut done = 0;
    let segment = |group: &[&str]| {
        let start_ms = time(done);
        done += length(group);
        Segment {
            start_ms,
            end_ms: time(done),
            text: group.join(" "),
        }
    };
    split(&words).into_iter().map(segment).collect()
}

pub(crate) fn ends_sentence(text: &str) -> bool {
    text.trim_end_matches(['"', '”', '’', '»', ')'])
        .ends_with(['.', '?', '!', '…', '。', '？', '！'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_sound_between_silences() {
        let mut a = Analysis {
            loudness: vec![-80.0; 100],
            ..Default::default()
        };
        a.loudness[20..40].fill(-20.0);
        a.loudness[44..50].fill(-22.0);
        a.loudness[80..90].fill(-18.0);
        let spans = a.sounding(5000, 500, 100);
        assert_eq!(
            spans,
            vec![
                Span {
                    start: 900,
                    end: 2600
                },
                Span {
                    start: 3900,
                    end: 4600
                }
            ]
        );
    }

    #[test]
    fn finds_pauses_in_a_noisy_room_but_not_in_music() {
        let recording = |pause: f32| {
            let mut a = Analysis {
                loudness: vec![-16.0; 100],
                ..Default::default()
            };
            a.loudness[40..60].fill(pause);
            a.sounding(5000, 500, 0).len()
        };
        assert_eq!(recording(-37.0), 2);
        assert_eq!(recording(-28.0), 1);
    }

    #[test]
    fn finds_a_120_bpm_beat() {
        let mut bass = vec![0.001f32; 2000];
        for beat in (30..2000).step_by(50) {
            for (i, v) in [0.8, 0.6, 0.4, 0.2].into_iter().enumerate() {
                if let Some(slot) = bass.get_mut(beat + i) {
                    *slot = v;
                }
            }
        }
        let found = beats(&bass);
        assert_eq!(found[0], 300);
        assert!(found.windows(2).all(|w| w[1] - w[0] == 500), "{found:?}");
        assert!(beats(&vec![0.1; 2000]).is_empty());
    }

    #[test]
    fn captions_cover_the_whole_segment_in_order() {
        let c = captions(
            &[Segment {
                start_ms: 1000,
                end_ms: 3000,
                text: "one two three four five".into(),
            }],
            2,
        );
        assert_eq!(c.len(), 3);
        assert_eq!((c[0].start_ms, c[2].end_ms), (1000, 3000));
        assert!(c.windows(2).all(|w| w[0].end_ms == w[1].start_ms));
    }

    #[test]
    fn captions_leave_no_word_alone_at_the_end() {
        let said = [Segment {
            start_ms: 0,
            end_ms: 2000,
            text: "and at night the whole Earth lights up".into(),
        }];
        let texts: Vec<_> = captions(&said, 7).into_iter().map(|c| c.text).collect();
        assert_eq!(texts, ["and at night the", "whole Earth lights up"]);
    }

    #[test]
    fn sentences_end_in_the_pauses() {
        let mut a = Analysis {
            loudness: vec![-20.0; 120],
            transcript: Some(vec![Segment {
                start_ms: 0,
                end_ms: 6000,
                text: "This is one. Here is two, which “goes on.” End".into(),
            }]),
            ..Default::default()
        };
        // Speech recognition would have cut at 1659 ms.
        a.loudness[40..46].fill(-45.0);
        let sentences = a.sentences();
        let times: Vec<_> = sentences.iter().map(|s| (s.start_ms, s.end_ms)).collect();
        assert_eq!(times, [(0, 2075), (2075, 5489), (5489, 6000)]);
        assert_eq!(sentences[1].text, "Here is two, which “goes on.”");
    }
}
