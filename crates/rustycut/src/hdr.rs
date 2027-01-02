//! Makes HDR video look right on normal screens. Phones record it by default, and without this it
//! looks grey and flat.
//!
//! The conversion is a table that FFmpeg applies to every picture. That works with every build of
//! FFmpeg and is the same for the preview and both renderers.

use crate::media::{Error, Result, io_err};
use crate::model::Asset;
use crate::transcribe::data_dir;
use std::fmt::Write;
use std::path::PathBuf;
use std::sync::Mutex;

/// Brightness of white paper in HDR video, in candela per square metre. It becomes nearly the white
/// of a normal video, and only what shines brighter is compressed.
const WHITE: f64 = 203.0;
/// Brightness up to which there is a difference to be seen in the result.
const PEAK: f64 = 1000.0;
/// Below this part of white, nothing is compressed.
const KNEE: f64 = 0.6;
/// Steps of the table for each colour.
const STEPS: usize = 33;
/// Part of the file name, so that a better table replaces an old one.
const EDITION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hdr {
    /// Used by phones and television.
    Hlg,
    /// Used for HDR10 and films.
    Pq,
}

impl Hdr {
    pub fn of(asset: &Asset) -> Option<Hdr> {
        match asset.transfer.as_str() {
            "arib-std-b67" => Some(Hdr::Hlg),
            "smpte2084" => Some(Hdr::Pq),
            _ => None,
        }
    }

    /// Filters that turn a video into red, green and blue for normal screens. `scale` can contain
    /// further settings for the first one, which changes the size.
    pub fn filters(self, scale: &str) -> Result<String> {
        let table = escaped(&self.table()?);
        let separator = if scale.is_empty() { "" } else { ":" };
        Ok(format!(
            "scale={scale}{separator}in_color_matrix=bt2020,format=gbrp10le,lut3d=file={table}:interp=tetrahedral,\
             setparams=color_primaries=bt709:color_trc=bt709"
        ))
    }

    /// The file with the table. It is written when it is needed for the first time.
    fn table(self) -> Result<PathBuf> {
        static WRITING: Mutex<()> = Mutex::new(());
        let _one_at_a_time = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        let name = match self {
            Hdr::Hlg => "hlg",
            Hdr::Pq => "pq",
        };
        let dir = data_dir();
        let file = dir.join(format!("{name}-{EDITION}.cube"));
        if file.is_file() {
            return Ok(file);
        }
        std::fs::create_dir_all(&dir).map_err(io_err(dir.display()))?;
        let text = self.text();
        // Another program can do the same right now, and nobody may read half of it.
        let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(io_err(dir.display()))?;
        std::io::Write::write_all(&mut temp, text.as_bytes()).map_err(io_err(file.display()))?;
        temp.persist(&file)
            .map_err(|e| Error::Io(file.display().to_string(), e.error))?;
        Ok(file)
    }

    /// The table as the content of a file.
    pub(crate) fn text(self) -> String {
        let mut text = format!("LUT_3D_SIZE {STEPS}\n");
        let value = |i: usize| i as f64 / (STEPS - 1) as f64;
        // Red changes the fastest.
        for i in 0..STEPS * STEPS * STEPS {
            let [r, g, b] = [i % STEPS, i / STEPS % STEPS, i / STEPS / STEPS].map(value);
            let [r, g, b] = self.convert([r, g, b]);
            let _ = writeln!(text, "{r:.5} {g:.5} {b:.5}");
        }
        text
    }

    /// One colour of the video, from 0 to 1, as it should be on a normal screen.
    fn convert(self, encoded: [f64; 3]) -> [f64; 3] {
        // Light, where 1 is white paper.
        let light = match self {
            Hdr::Hlg => {
                let scene = encoded.map(hlg_light);
                let brightness = 0.2627 * scene[0] + 0.678 * scene[1] + 0.0593 * scene[2];
                // Screens show dark parts darker than they were, which is part of the format.
                let gain = if brightness > 0.0 {
                    brightness.powf(0.2)
                } else {
                    0.0
                };
                scene.map(|v| v * gain * PEAK / WHITE)
            }
            Hdr::Pq => encoded.map(|v| pq_light(v) / WHITE),
        };
        let [r, g, b] = light;
        // From the colours of BT.2020 to those of BT.709.
        let mut rgb = [
            1.6605 * r - 0.5876 * g - 0.0728 * b,
            -0.1246 * r + 1.1329 * g - 0.0083 * b,
            -0.0182 * r - 0.1006 * g + 1.1187 * b,
        ];
        // What a normal screen cannot show gets less colourful, instead of changing its hue.
        let grey = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
        let lowest = rgb.iter().copied().fold(f64::MAX, f64::min);
        if lowest < 0.0 && grey > 0.0 {
            let keep = grey / (grey - lowest);
            rgb = rgb.map(|v| grey + (v - grey) * keep);
        }
        // Compressing all channels alike keeps the hue, and each on its own lets very bright colours
        // become white, like in a photo. Something in between looks natural.
        let highest = rgb.iter().copied().fold(0.0, f64::max);
        let alike = if highest > 0.0 {
            compress(highest) / highest
        } else {
            0.0
        };
        rgb.map(|v| {
            let v = v.max(0.0);
            let out = 0.6 * v * alike + 0.4 * compress(v);
            out.clamp(0.0, 1.0).powf(1.0 / 2.4)
        })
    }
}

fn hlg_light(v: f64) -> f64 {
    const A: f64 = 0.17883277;
    const B: f64 = 0.28466892;
    const C: f64 = 0.55991073;
    if v <= 0.5 {
        v * v / 3.0
    } else {
        (((v - C) / A).exp() + B) / 12.0
    }
}

/// In candela per square metre.
fn pq_light(v: f64) -> f64 {
    const M1: f64 = 2610.0 / 16384.0;
    const M2: f64 = 2523.0 / 32.0;
    const C1: f64 = 3424.0 / 4096.0;
    const C2: f64 = 2413.0 / 128.0;
    const C3: f64 = 2392.0 / 128.0;
    let p = v.max(0.0).powf(1.0 / M2);
    10_000.0 * ((p - C1).max(0.0) / (C2 - C3 * p)).powf(1.0 / M1)
}

/// Leaves dark and middle tones alone and fits everything up to the peak into what is left.
fn compress(light: f64) -> f64 {
    if light <= KNEE {
        return light;
    }
    let room = 1.0 - KNEE;
    let curve = |v: f64| 1.0 - (-(v - KNEE) / room).exp();
    KNEE + room * (curve(light.min(PEAK / WHITE)) / curve(PEAK / WHITE))
}

/// Paths contain characters that mean something in a description of filters.
pub(crate) fn escaped(path: &std::path::Path) -> String {
    let mut text = path.to_string_lossy().replace('\\', "/");
    // Once for the settings of the filter and once for the list of filters.
    for special in [&[':', '\''][..], &['\\', '\'', '[', ']', ',', ';']] {
        text = text
            .chars()
            .flat_map(|c| special.contains(&c).then_some('\\').into_iter().chain([c]))
            .collect();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_paper_stays_white_and_grey_stays_grey() {
        // The usual levels for white paper and an 18 % grey card in both formats.
        for (hdr, white, grey) in [(Hdr::Hlg, 0.75, 0.38), (Hdr::Pq, 0.581, 0.38)] {
            let [r, g, b] = hdr.convert([white; 3]);
            assert!((0.9..0.98).contains(&r), "{hdr:?} {r}");
            assert!((r - g).abs() < 0.002 && (g - b).abs() < 0.002);
            // A normal video has this grey at 41 %.
            let [r, ..] = hdr.convert([grey; 3]);
            assert!((0.38..0.46).contains(&r), "{hdr:?} {r}");
            assert!(hdr.convert([0.0; 3])[0] < 1e-6);
            assert!(hdr.convert([1.0; 3])[0] > 0.999);
        }
    }

    #[test]
    fn brighter_never_becomes_darker() {
        for hdr in [Hdr::Hlg, Hdr::Pq] {
            let ramp: Vec<f64> = (0..=200)
                .map(|i| hdr.convert([i as f64 / 200.0; 3])[1])
                .collect();
            assert!(ramp.windows(2).all(|w| w[1] >= w[0] - 1e-9), "{hdr:?}");
        }
        let [r, g, b] = Hdr::Hlg.convert([0.9, 0.2, 0.2]);
        assert!(r > 0.9 && g < 0.6 && b < 0.6, "red stays red: {r} {g} {b}");
    }

    #[test]
    fn paths_are_escaped_twice() {
        let path = std::path::Path::new("C:\\it's [me], ok\\a.cube");
        let expected = r"C\\:/it\\\'s \[me\]\, ok/a.cube";
        assert_eq!(escaped(path), expected);
    }
}
