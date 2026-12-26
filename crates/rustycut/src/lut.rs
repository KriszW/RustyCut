//! Reads `.cube` files: tables that say what every colour turns into. Cameras and colourists use
//! them for finished looks.

use std::fmt::Write;

/// Tables with more steps than this are not used by anybody and would need a lot of memory.
const MOST: usize = 129;
/// One-dimensional tables are turned into ordinary ones with this many steps.
const FROM_CURVES: usize = 65;

#[derive(Clone, Debug, PartialEq)]
pub struct Lut {
    /// Steps per colour.
    pub size: usize,
    /// Red changes fastest, then green, then blue.
    pub colors: Vec<[f32; 3]>,
}

impl Lut {
    /// The error says what is wrong with the file.
    pub fn parse(text: &str) -> Result<Lut, String> {
        let (mut cube, mut curves) = (0, 0);
        let (mut from, mut to) = ([0.0f32; 3], [1.0f32; 3]);
        let mut colors: Vec<[f32; 3]> = Vec::new();
        for (n, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let wrong = || format!("line {} is not valid", n + 1);
            let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            let numbers = |text: &str| -> Option<[f32; 3]> {
                let values: Option<Vec<f32>> = text
                    .split_whitespace()
                    .map(|v| v.parse().ok().filter(|v: &f32| v.is_finite()))
                    .collect();
                values?.try_into().ok()
            };
            match word {
                "TITLE" => {}
                "LUT_3D_SIZE" => cube = rest.trim().parse().map_err(|_| wrong())?,
                "LUT_1D_SIZE" => curves = rest.trim().parse().map_err(|_| wrong())?,
                "DOMAIN_MIN" => from = numbers(rest).ok_or_else(wrong)?,
                "DOMAIN_MAX" => to = numbers(rest).ok_or_else(wrong)?,
                "LUT_3D_INPUT_RANGE" | "LUT_1D_INPUT_RANGE" => {
                    let range: Vec<f32> = rest
                        .split_whitespace()
                        .filter_map(|v| v.parse().ok())
                        .collect();
                    let [a, b] = range[..] else {
                        return Err(wrong());
                    };
                    (from, to) = ([a; 3], [b; 3]);
                }
                // Programs add settings of their own.
                _ if word.starts_with(|c: char| c.is_ascii_alphabetic()) => {}
                _ => colors.push(numbers(line).ok_or_else(wrong)?),
            }
        }
        let whole = from == [0.0; 3] && to == [1.0; 3];
        if from.iter().zip(to).any(|(a, b)| b - a < 1e-6) {
            return Err("the range of the table is empty".into());
        }
        // Where a value from 0 to 1 is in the table, also from 0 to 1.
        let place = |c: usize, v: f32| ((v - from[c]) / (to[c] - from[c])).clamp(0.0, 1.0);
        if (2..=65_536).contains(&curves) && cube == 0 {
            if colors.len() != curves {
                return Err(format!(
                    "{curves} lines were announced, not {}",
                    colors.len()
                ));
            }
            let at = |c: usize, v: f32| {
                let x = place(c, v) * (curves - 1) as f32;
                let i = (x as usize).min(curves - 2);
                colors[i][c] + (colors[i + 1][c] - colors[i][c]) * (x - i as f32)
            };
            return Ok(Lut::from_fn(FROM_CURVES, |rgb| {
                [at(0, rgb[0]), at(1, rgb[1]), at(2, rgb[2])]
            }));
        }
        if !(2..=MOST).contains(&cube) {
            return Err("this is not a colour table with 2 to 129 steps".into());
        }
        if colors.len() != cube.pow(3) {
            let expected = cube.pow(3);
            return Err(format!(
                "{expected} colours were announced, not {}",
                colors.len()
            ));
        }
        let lut = Lut { size: cube, colors };
        if whole {
            return Ok(lut);
        }
        Ok(Lut::from_fn(cube, |rgb| {
            lut.at([place(0, rgb[0]), place(1, rgb[1]), place(2, rgb[2])])
        }))
    }

    pub fn from_fn(size: usize, color: impl Fn([f32; 3]) -> [f32; 3]) -> Lut {
        let step = |i: usize| i as f32 / (size - 1) as f32;
        let mut colors = Vec::with_capacity(size.pow(3));
        for b in 0..size {
            for g in 0..size {
                for r in 0..size {
                    colors.push(color([step(r), step(g), step(b)]));
                }
            }
        }
        Lut { size, colors }
    }

    /// What a colour turns into, mixed from the eight closest entries.
    pub fn at(&self, rgb: [f32; 3]) -> [f32; 3] {
        let n = self.size;
        let x = rgb.map(|v| v.clamp(0.0, 1.0) * (n - 1) as f32);
        let low = x.map(|v| (v as usize).min(n - 2));
        let part = [0, 1, 2].map(|c| x[c] - low[c] as f32);
        let mut sum = [0.0; 3];
        for corner in 0..8 {
            let up = [corner & 1, corner >> 1 & 1, corner >> 2];
            let share = |c: usize| if up[c] == 1 { part[c] } else { 1.0 - part[c] };
            let weight = share(0) * share(1) * share(2);
            let i = low[0] + up[0] + n * (low[1] + up[1] + n * (low[2] + up[2]));
            for (sum, v) in sum.iter_mut().zip(self.colors[i]) {
                *sum += weight * v;
            }
        }
        sum
    }

    /// Only a part of the change, from 0 to 1.
    pub fn weaker(&self, strength: f64) -> Lut {
        let mut result = Lut::from_fn(self.size, |c| c);
        for (own, full) in result.colors.iter_mut().zip(&self.colors) {
            for (own, full) in own.iter_mut().zip(full) {
                *own += (full - *own) * strength as f32;
            }
        }
        result
    }

    /// The content of a `.cube` file.
    pub fn text(&self) -> String {
        let mut text = format!("LUT_3D_SIZE {}\n", self.size);
        for [r, g, b] in &self.colors {
            let _ = writeln!(text, "{r:.6} {g:.6} {b:.6}");
        }
        text
    }

    /// Slices with the same blue next to each other, in rows, for graphics cards. Returns the slices
    /// per row, and width, height and pixels of the picture.
    pub fn picture(&self) -> (usize, (u32, u32), Vec<[f32; 4]>) {
        let n = self.size;
        let columns = (n as f64).sqrt().ceil() as usize;
        let (width, height) = (columns * n, n.div_ceil(columns) * n);
        let mut pixels = vec![[0.0, 0.0, 0.0, 1.0]; width * height];
        for (i, [r, g, b]) in self.colors.iter().enumerate() {
            let (x, y, slice) = (i % n, i / n % n, i / (n * n));
            let at = (slice / columns * n + y) * width + slice % columns * n + x;
            pixels[at] = [*r, *g, *b, 1.0];
        }
        (columns, (width as u32, height as u32), pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_of_different_programs_are_understood() {
        let swap = "\u{feff}TITLE \"Swap\"\r\n# made by hand\r\nLUT_3D_SIZE 2\r\n\r\n0 0 0\n0 0 1\n0 1 0\n0 1 1\n1 0 0\n1 0 1\n1 1 0\n1 1 1\n";
        let lut = Lut::parse(swap).unwrap();
        assert_eq!(lut.at([1.0, 0.0, 0.25]), [0.25, 0.0, 1.0]);
        assert_eq!(Lut::parse(&lut.text()).unwrap(), lut);
        let half = lut.weaker(0.5).at([1.0, 0.0, 0.0]);
        assert_eq!(half, [0.5, 0.0, 0.5]);
        // Only the lower half of the values has entries of its own.
        let low = swap.replace("LUT_3D_SIZE 2", "LUT_3D_SIZE 2\nDOMAIN_MAX 2 2 2");
        assert_eq!(
            Lut::parse(&low).unwrap().at([1.0, 0.0, 0.0]),
            [0.0, 0.0, 0.5]
        );
        let negative = "LUT_1D_SIZE 3\nLUT_1D_INPUT_RANGE 0.0 1.0\n1 1 0\n0.5 0.5 0.5\n0 0 1\n";
        let color = Lut::parse(negative).unwrap().at([0.25, 1.0, 0.25]);
        assert!((color[0] - 0.75).abs() < 1e-5 && color[1] == 0.0);
        assert!((color[2] - 0.25).abs() < 1e-5);
    }

    #[test]
    fn broken_files_are_refused_with_a_reason() {
        for (text, reason) in [
            ("", "not a colour table"),
            ("LUT_3D_SIZE 2\n0 0 0\n", "8 colours were announced, not 1"),
            ("LUT_3D_SIZE 2\n0 0 zero\n", "line 2"),
            ("LUT_3D_SIZE 100000\n", "not a colour table"),
            ("LUT_1D_SIZE 2\n0 0 0\n", "2 lines were announced"),
            ("LUT_3D_SIZE 2\nDOMAIN_MAX 0 0 0\n", "range"),
        ] {
            let error = Lut::parse(text).unwrap_err();
            assert!(error.contains(reason), "{text:?}: {error}");
        }
    }

    #[test]
    fn the_picture_has_every_colour_at_its_place() {
        let lut = Lut::from_fn(5, |c| c);
        let (columns, (width, height), pixels) = lut.picture();
        assert_eq!((columns, width, height), (3, 15, 10));
        let at = |r: usize, g: usize, b: usize| {
            let (x, y) = (b % columns * 5 + r, b / columns * 5 + g);
            pixels[y * width as usize + x]
        };
        assert_eq!(at(4, 1, 3), [1.0, 0.25, 0.75, 1.0]);
    }
}
