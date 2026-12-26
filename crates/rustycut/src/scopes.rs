//! Measures brightness and colours of a picture, the way colourists look at them.

/// Red, green, blue and alpha of every pixel, from top to bottom.
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Brightness from bottom to top, at the place where it is in the picture.
    Waveform,
    /// The same for red, green and blue next to each other.
    Parade,
    /// Colours as directions, and how strong they are as the distance from the centre.
    Vectorscope,
    /// How often each brightness of red, green and blue occurs.
    Histogram,
}

impl Scope {
    pub const ALL: [Scope; 4] = [
        Scope::Waveform,
        Scope::Parade,
        Scope::Vectorscope,
        Scope::Histogram,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Scope::Waveform => "Brightness",
            Scope::Parade => "Red, green and blue",
            Scope::Vectorscope => "Colours",
            Scope::Histogram => "Histogram",
        }
    }
}

const HEIGHT: usize = 128;
const COLUMNS: usize = 192;
/// Each stands for the same number of values, or some would get more than others.
const BARS: usize = 128;
/// How the measurements of red, green and blue are shown.
const INKS: [[f64; 3]; 3] = [[1.0, 0.35, 0.35], [0.35, 0.9, 0.45], [0.4, 0.6, 1.0]];

fn brightness(p: &[u8; 4]) -> f64 {
    (0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64) / 255.0
}

/// Counts, and turns them into light: a few pixels are already visible, many do not get too bright.
struct Paper {
    width: usize,
    height: usize,
    counts: Vec<[f64; 3]>,
}

impl Paper {
    fn new(width: usize, height: usize) -> Paper {
        Paper {
            width,
            height,
            counts: vec![[0.0; 3]; width * height],
        }
    }

    /// `x` goes from 0 to 1 and `y` from 0 at the bottom to 1.
    fn dot(&mut self, x: f64, y: f64, ink: [f64; 3]) {
        let column = ((x * self.width as f64) as usize).min(self.width - 1);
        let row = ((1.0 - y.clamp(0.0, 1.0)) * (self.height - 1) as f64).round() as usize;
        for (sum, v) in self.counts[row * self.width + column].iter_mut().zip(ink) {
            *sum += v;
        }
    }

    /// `usual` is a count that is already well visible.
    fn develop(self, usual: f64) -> Picture {
        let light = |v: f64| (255.0 * (1.0 - (-v / usual).exp())).round() as u8;
        let pixel = |c: &[f64; 3]| [light(c[0]), light(c[1]), light(c[2]), 255];
        Picture {
            width: self.width,
            height: self.height,
            pixels: self.counts.iter().flat_map(pixel).collect(),
        }
    }
}

pub fn draw(scope: Scope, picture: &Picture) -> Picture {
    let (pixels, _) = picture.pixels.as_chunks::<4>();
    let places = pixels.iter().enumerate().map(|(i, p)| {
        let x = (i % picture.width) as f64 / picture.width as f64;
        (x, p)
    });
    // An even picture would have so many pixels at every place.
    let average = |area: usize| pixels.len() as f64 / area as f64;
    match scope {
        Scope::Waveform => {
            let mut paper = Paper::new(COLUMNS, HEIGHT);
            for (x, p) in places {
                paper.dot(x, brightness(p), [0.9, 1.0, 0.95]);
            }
            paper.develop(average(COLUMNS * HEIGHT) * 2.0)
        }
        Scope::Parade => {
            let mut paper = Paper::new(COLUMNS, HEIGHT);
            for (x, p) in places {
                for c in 0..3 {
                    // A small gap keeps them apart.
                    let x = (c as f64 + 0.02 + x * 0.96) / 3.0;
                    paper.dot(x, p[c] as f64 / 255.0, INKS[c]);
                }
            }
            paper.develop(average(COLUMNS * HEIGHT) * 6.0)
        }
        Scope::Vectorscope => {
            let mut paper = Paper::new(HEIGHT, HEIGHT);
            for (_, p) in places {
                let y = brightness(p);
                let blue = (p[2] as f64 / 255.0 - y) / 1.8556;
                let red = (p[0] as f64 / 255.0 - y) / 1.5748;
                // Every dot has the colour it stands for.
                let ink = [
                    0.55 + 1.5748 * red,
                    0.55 - 0.1873 * blue - 0.4681 * red,
                    0.55 + 1.8556 * blue,
                ];
                paper.dot(0.5 + blue, 0.5 + red, ink.map(|v| v.clamp(0.15, 1.0)));
            }
            paper.develop(average(HEIGHT * HEIGHT) * 2.0)
        }
        Scope::Histogram => {
            let mut counts = [[0usize; BARS]; 3];
            for p in pixels {
                for c in 0..3 {
                    counts[c][p[c] as usize * BARS / 256] += 1;
                }
            }
            // Large even areas must not push everything else to the bottom.
            let mut all: Vec<usize> = counts.concat();
            all.sort_unstable();
            let most = all[all.len() * 98 / 100].max(1) as f64;
            let mut pixels = Vec::with_capacity(BARS * HEIGHT * 4);
            for row in 0..HEIGHT {
                let level = (HEIGHT - row) as f64 / HEIGHT as f64;
                for column in 0..BARS {
                    let mut color = [0.0f64; 3];
                    for (counts, ink) in counts.iter().zip(INKS) {
                        if counts[column] as f64 / most >= level {
                            for (sum, v) in color.iter_mut().zip(ink) {
                                *sum = (*sum + v * 0.75).min(1.0);
                            }
                        }
                    }
                    let [r, g, b] = color.map(|v| (v * 255.0) as u8);
                    pixels.extend([r, g, b, 255]);
                }
            }
            Picture {
                width: BARS,
                height: HEIGHT,
                pixels,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(colors: &[[u8; 3]]) -> Picture {
        let row = colors.iter().flat_map(|c| std::iter::repeat_n(*c, 64));
        let row: Vec<u8> = row.flat_map(|[r, g, b]| [r, g, b, 255]).collect();
        Picture {
            width: colors.len() * 64,
            height: 32,
            pixels: row.repeat(32),
        }
    }

    /// The brightest place, as fractions from the left and from the bottom.
    fn peak(p: &Picture, columns: std::ops::Range<f64>) -> (f64, f64) {
        let light = |i: &usize| {
            p.pixels[i * 4..i * 4 + 3]
                .iter()
                .map(|v| *v as u32)
                .sum::<u32>()
        };
        let x = |i: usize| (i % p.width) as f64 / p.width as f64;
        let within = (0..p.width * p.height).filter(|i| columns.contains(&x(*i)));
        let i = within.max_by_key(light).unwrap();
        (x(i), 1.0 - (i / p.width) as f64 / (p.height - 1) as f64)
    }

    #[test]
    fn brightness_is_shown_where_it_is() {
        let picture = picture(&[[0, 0, 0], [128, 128, 128], [255, 255, 255]]);
        let scope = draw(Scope::Waveform, &picture);
        for (i, level) in [0.0, 0.5, 1.0].into_iter().enumerate() {
            let part = i as f64 / 3.0..(i + 1) as f64 / 3.0;
            assert!((peak(&scope, part).1 - level).abs() < 0.02);
        }
        let scope = draw(Scope::Parade, &self::picture(&[[255, 128, 0]]));
        for (i, level) in [1.0, 0.5, 0.0].into_iter().enumerate() {
            let part = i as f64 / 3.0..(i + 1) as f64 / 3.0;
            assert!((peak(&scope, part).1 - level).abs() < 0.02);
        }
    }

    #[test]
    fn colours_point_in_their_direction_and_grey_is_in_the_centre() {
        let at = |color| peak(&draw(Scope::Vectorscope, &picture(&[color])), 0.0..1.0);
        let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1) < 0.02;
        assert!(near(at([90, 90, 90]), (0.5, 0.5)));
        let (red, blue, green) = (at([255, 0, 0]), at([0, 0, 255]), at([0, 255, 0]));
        assert!(red.1 > 0.95 && red.0 < 0.5, "{red:?}");
        assert!(blue.0 > 0.95 && blue.1 < 0.5, "{blue:?}");
        assert!(green.0 < 0.2 && green.1 < 0.2, "{green:?}");
        let weak = at([150, 110, 110]);
        assert!(weak.1 > 0.52 && weak.1 < red.1, "{weak:?}");
    }

    #[test]
    fn the_histogram_shows_which_values_occur() {
        let scope = draw(Scope::Histogram, &picture(&[[255, 0, 0]]));
        let bottom = |x: usize| {
            let i = ((scope.height - 1) * scope.width + x) * 4;
            [scope.pixels[i], scope.pixels[i + 1]]
        };
        let last = scope.width - 1;
        assert!(bottom(last)[0] > bottom(last)[1], "red is at the top end");
        assert!(bottom(0)[1] > 100, "green and blue are at the lower end");
        assert_eq!(bottom(last / 2), [0, 0]);
    }
}
