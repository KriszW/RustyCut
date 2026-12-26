//! Colour work that CSS has no filter for. The preview applies it as an SVG filter and the exporter
//! as FFmpeg filters, and both are made from the numbers in here.

use crate::model::*;
use std::fmt::Write;

/// Changes the brightness of one colour channel. Values go from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curve {
    pub gain: f64,
    pub shadows: f64,
    pub highlights: f64,
    /// What black turns into.
    pub floor: f64,
}

impl Curve {
    pub fn at(&self, value: f64) -> f64 {
        let x = (value * self.gain).clamp(0.0, 1.0);
        let y = x + self.shadows * x * (1.0 - x) * (1.0 - x) + self.highlights * x * x * (1.0 - x);
        self.floor + y * (1.0 - self.floor)
    }
}

/// Curves for red, green and blue, unless they would change nothing.
pub fn curves(e: &Effects) -> Option<[Curve; 3]> {
    let neutral = [e.temperature, e.tint, e.shadows, e.highlights, e.fade];
    if neutral.iter().all(|v| *v == 0.0) {
        return None;
    }
    let gains = [
        1.0 + 0.25 * e.temperature + 0.08 * e.tint,
        1.0 - 0.16 * e.tint,
        1.0 - 0.25 * e.temperature + 0.08 * e.tint,
    ];
    Some(gains.map(|gain| Curve {
        gain,
        shadows: e.shadows,
        highlights: e.highlights,
        floor: e.fade * 0.25,
    }))
}

/// Entries in the tables for curves and wheels. Every value of an 8-bit colour has its own.
pub const TABLE: usize = 256;

/// What the values of red, green and blue turn into because of the wheels and curves, unless those
/// change nothing.
pub fn tables(e: &Effects) -> Option<[Vec<f64>; 3]> {
    let (w, c) = (&e.wheels, &e.curves);
    if *w == Wheels::default() && *c == Curves::default() {
        return None;
    }
    let master = Smooth::new(&c.master);
    let own = [&c.red, &c.green, &c.blue].map(|points| Smooth::new(points));
    Some([0, 1, 2].map(|i| {
        let entry = |n: usize| {
            let x = n as f64 / (TABLE - 1) as f64;
            let x = (x * (1.0 + 0.5 * w.gain[i])).clamp(0.0, 1.0);
            let x = (x + 0.3 * w.lift[i] * (1.0 - x)).clamp(0.0, 1.0);
            let x = x.powf((-w.gamma[i]).exp2());
            own[i].at(master.at(x)).clamp(0.0, 1.0)
        };
        (0..TABLE).map(entry).collect()
    }))
}

/// A smooth line through points that never goes higher or lower than the points themselves.
pub struct Smooth {
    points: Vec<[f64; 2]>,
    /// The direction in every point.
    slopes: Vec<f64>,
}

impl Smooth {
    pub fn new(points: &[[f64; 2]]) -> Smooth {
        let steps: Vec<(f64, f64)> = points
            .windows(2)
            .map(|p| (p[1][0] - p[0][0], p[1][1] - p[0][1]))
            .map(|(width, height)| (width, height / width))
            .collect();
        let between = |a: (f64, f64), b: (f64, f64)| {
            if a.1 * b.1 <= 0.0 {
                return 0.0;
            }
            // The harmonic mean keeps the line between the points, see Fritsch and Butland.
            let (first, second) = (2.0 * b.0 + a.0, b.0 + 2.0 * a.0);
            (first + second) / (first / a.1 + second / b.1)
        };
        let slopes = (0..points.len()).map(|i| {
            match (i.checked_sub(1).and_then(|i| steps.get(i)), steps.get(i)) {
                (Some(a), Some(b)) => between(*a, *b),
                (Some(only), None) | (None, Some(only)) => only.1,
                (None, None) => 0.0,
            }
        });
        Smooth {
            slopes: slopes.collect(),
            points: points.to_vec(),
        }
    }

    pub fn at(&self, x: f64) -> f64 {
        let (Some(first), Some(last)) = (self.points.first(), self.points.last()) else {
            return x;
        };
        if x <= first[0] {
            return first[1];
        }
        if x >= last[0] {
            return last[1];
        }
        let i = self.points.partition_point(|p| p[0] <= x) - 1;
        let ([x0, y0], [x1, y1]) = (self.points[i], self.points[i + 1]);
        let width = x1 - x0;
        let t = (x - x0) / width;
        let (t2, t3) = (t * t, t * t * t);
        y0 * (2.0 * t3 - 3.0 * t2 + 1.0)
            + width * self.slopes[i] * (t3 - 2.0 * t2 + t)
            + y1 * (3.0 * t2 - 2.0 * t3)
            + width * self.slopes[i + 1] * (t3 - t2)
    }
}

/// Everything that changes colours, in the order in which the preview and both renderers do it.
pub struct Grade {
    curves: Option<[Curve; 3]>,
    brightness: f64,
    contrast: f64,
    saturation: [[f64; 3]; 3],
    hue: [[f64; 3]; 3],
    tables: Option<[Vec<f64>; 3]>,
}

impl Grade {
    pub fn new(e: &Effects) -> Grade {
        Grade {
            curves: curves(e),
            brightness: e.brightness,
            contrast: e.contrast,
            saturation: saturation(e.saturation),
            hue: hue(e.hue),
            tables: tables(e),
        }
    }

    /// Without the look of a file, which comes last.
    pub fn at(&self, color: [f64; 3]) -> [f64; 3] {
        let limit = |c: [f64; 3]| c.map(|v| v.clamp(0.0, 1.0));
        let turn = |c: [f64; 3], m: &[[f64; 3]; 3]| {
            limit(m.map(|row| row[0] * c[0] + row[1] * c[1] + row[2] * c[2]))
        };
        let mut c = color;
        if let Some(curves) = &self.curves {
            c = limit([0, 1, 2].map(|i| curves[i].at(c[i])));
        }
        c = limit(c.map(|v| v * self.brightness));
        c = limit(c.map(|v| (v - 0.5) * self.contrast + 0.5));
        c = turn(turn(c, &self.saturation), &self.hue);
        if let Some(tables) = &self.tables {
            c = [0, 1, 2].map(|i| {
                let x = c[i] * (TABLE - 1) as f64;
                let low = (x as usize).min(TABLE - 2);
                let (a, b) = (tables[i][low], tables[i][low + 1]);
                a + (b - a) * (x - low as f64)
            });
        }
        c
    }
}

/// Centre and sides of a 3×3 sharpening matrix.
pub fn sharpen_kernel(amount: f64) -> (f64, f64) {
    let side = amount * 0.6;
    (1.0 + 4.0 * side, -side)
}

/// Rows of the matrix for the CSS filter `saturate`.
pub fn saturation(s: f64) -> [[f64; 3]; 3] {
    [
        [0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s],
        [0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s],
        [0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s],
    ]
}

/// Rows of the matrix for the CSS filter `hue-rotate`.
pub fn hue(degrees: f64) -> [[f64; 3]; 3] {
    let (s, c) = degrees.to_radians().sin_cos();
    [
        [
            0.213 + c * 0.787 - s * 0.213,
            0.715 - c * 0.715 - s * 0.715,
            0.072 - c * 0.072 + s * 0.928,
        ],
        [
            0.213 - c * 0.213 + s * 0.143,
            0.715 + c * 0.285 + s * 0.140,
            0.072 - c * 0.072 - s * 0.283,
        ],
        [
            0.213 - c * 0.213 - s * 0.787,
            0.715 - c * 0.715 + s * 0.715,
            0.072 + c * 0.928 + s * 0.072,
        ],
    ]
}

/// How a colour is turned into transparency.
///
/// The difference of a pixel to grey is measured in the direction of the key colour. Grey gives 0
/// and the key colour gives 1, so skin and hair stay opaque even if the light changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyPlan {
    /// Weights of red, green and blue. They add up to 0.
    pub weights: [f64; 3],
    /// Results from here on are fully transparent.
    pub clear: f64,
    /// Width of the range below it that is partly transparent.
    pub soft: f64,
    /// Index of the colour channel that spills onto the edges.
    pub dominant: usize,
    pub spill: f64,
}

impl KeyPlan {
    /// Returns nothing for colours that are too close to grey to be told apart.
    pub fn new(key: &ChromaKey) -> Option<KeyPlan> {
        let c = rgb(&key.color)?;
        let mean = c.iter().sum::<f64>() / 3.0;
        let v = c.map(|x| x - mean);
        let square: f64 = v.iter().map(|x| x * x).sum();
        if square.sqrt() < 0.15 {
            return None;
        }
        let dominant = (0..3).max_by(|a, b| c[*a].total_cmp(&c[*b]))?;
        Some(KeyPlan {
            weights: v.map(|x| x / square),
            clear: 1.0 - key.tolerance,
            soft: key.softness.max(0.01),
            dominant,
            spill: key.spill,
        })
    }

    pub fn alpha(&self, c: [f64; 3]) -> f64 {
        let d: f64 = c.iter().zip(self.weights).map(|(c, w)| c * w).sum();
        ((self.clear - d) / self.soft).clamp(0.0, 1.0)
    }

    /// The dominant channel may be at most this mix of all channels.
    pub fn limit(&self) -> [f64; 3] {
        let mut mix = [self.spill / 2.0; 3];
        mix[self.dominant] = 1.0 - self.spill;
        mix
    }
}

/// Reads `#rrggbb` as values from 0 to 1.
pub fn rgb(color: &str) -> Option<[f64; 3]> {
    let hex = color.strip_prefix('#')?;
    let part = |i: usize| {
        let v = u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()?;
        Some(v as f64 / 255.0)
    };
    Some([part(0)?, part(2)?, part(4)?])
}

/// Content of an SVG `<filter>` for the preview. Empty if CSS filters are enough.
pub fn svg_filter(e: &Effects, key: Option<&ChromaKey>) -> String {
    let mut out = String::new();
    if let Some(plan) = key.and_then(KeyPlan::new) {
        let limit = plan.limit();
        let mut rows = String::new();
        for channel in 0..3 {
            let _ = if channel == plan.dominant {
                write!(rows, "{} {} {} 0 0 ", limit[0], limit[1], limit[2])
            } else {
                write!(rows, "0 0 0 0 1 ")
            };
        }
        let w = plan.weights.map(|w| -w / plan.soft);
        let _ = write!(
            out,
            r#"<feColorMatrix in="SourceGraphic" values="{rows}0 0 0 0 1" result="limit"/><feBlend in="SourceGraphic" in2="limit" mode="darken" result="clean"/><feColorMatrix in="SourceGraphic" values="0 0 0 0 1 0 0 0 0 1 0 0 0 0 1 {} {} {} 0 {}" result="matte"/><feComposite in="clean" in2="matte" operator="in"/><feComposite in2="SourceGraphic" operator="in"/>"#,
            w[0],
            w[1],
            w[2],
            plan.clear / plan.soft
        );
    }
    if e.sharpen > 0.0 {
        let (middle, side) = sharpen_kernel(e.sharpen);
        let _ = write!(
            out,
            r#"<feConvolveMatrix order="3" preserveAlpha="true" edgeMode="duplicate" divisor="1" kernelMatrix="0 {side} 0 {side} {middle} {side} 0 {side} 0"/>"#
        );
    }
    if let Some(curves) = curves(e) {
        out += &transfer(curves.map(|c| (0..=64).map(|i| c.at(i as f64 / 64.0)).collect()));
    }
    out
}

/// The same for what comes after the CSS filters.
pub fn svg_tables(e: &Effects) -> String {
    tables(e).map(transfer).unwrap_or_default()
}

fn transfer(tables: [Vec<f64>; 3]) -> String {
    let mut out = String::from("<feComponentTransfer>");
    for (values, name) in tables.iter().zip(["R", "G", "B"]) {
        let _ = write!(out, r#"<feFunc{name} type="table" tableValues=""#);
        for value in values {
            let _ = write!(out, "{value:.4} ");
        }
        out.push_str(r#""/>"#);
    }
    out + "</feComponentTransfer>"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_removes_its_colour_and_keeps_everything_else() {
        let plan = |color: &str| {
            KeyPlan::new(&ChromaKey {
                color: color.into(),
                ..Default::default()
            })
        };
        let green = plan("#20b040").unwrap();
        let alpha = |c: &str| green.alpha(rgb(c).unwrap());
        for removed in ["#20b040", "#28c048", "#1c9c38"] {
            assert_eq!(alpha(removed), 0.0, "{removed}");
        }
        for kept in [
            "#e0ac90", "#ffffff", "#000000", "#808080", "#2040c0", "#c02020",
        ] {
            assert_eq!(alpha(kept), 1.0, "{kept}");
        }
        assert!(plan("#808080").is_none(), "grey cannot be told apart");
    }

    #[test]
    fn a_smooth_line_goes_through_its_points_and_never_past_them() {
        let points = [[0.0, 0.1], [0.3, 0.1], [0.4, 0.8], [0.7, 0.8], [1.0, 0.2]];
        let line = Smooth::new(&points);
        for [x, y] in points {
            assert!((line.at(x) - y).abs() < 1e-9);
        }
        for i in 0..=1000 {
            let x = i as f64 / 1000.0;
            let y = line.at(x);
            let after = points.iter().position(|p| p[0] >= x).unwrap().max(1);
            let (a, b) = (points[after - 1][1], points[after][1]);
            assert!(y >= a.min(b) - 1e-9 && y <= a.max(b) + 1e-9, "{x}: {y}");
        }
        assert_eq!(Smooth::new(&[]).at(0.3), 0.3);
        assert_eq!(Smooth::new(&[[0.5, 0.2]]).at(0.9), 0.2);
    }

    #[test]
    fn wheels_change_their_own_part_of_the_brightness_most() {
        let table = |wheels: Wheels| {
            let e = Effects {
                wheels,
                ..Default::default()
            };
            let red = tables(&e).unwrap()[0].clone();
            [25, 128, 230].map(|i| red[i] - i as f64 / 255.0)
        };
        let red = [0.4, 0.0, 0.0];
        let lift = table(Wheels {
            lift: red,
            ..Default::default()
        });
        let gamma = table(Wheels {
            gamma: red,
            ..Default::default()
        });
        let gain = table(Wheels {
            gain: red,
            ..Default::default()
        });
        assert!(
            lift[0] > lift[1] && lift[1] > lift[2] && lift[2] > 0.0,
            "{lift:?}"
        );
        assert!(gamma[1] > gamma[0] && gamma[1] > gamma[2], "{gamma:?}");
        assert!(gain[2] > gain[0] && gain[0] > 0.0, "{gain:?}");
    }

    #[test]
    fn curves_keep_their_order_at_the_extremes() {
        for (shadows, highlights) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)] {
            let e = Effects {
                shadows,
                highlights,
                ..Default::default()
            };
            let curve = curves(&e).unwrap()[0];
            let values: Vec<f64> = (0..=100).map(|i| curve.at(i as f64 / 100.0)).collect();
            assert!(values.windows(2).all(|w| w[1] >= w[0] - 1e-9));
            assert_eq!((values[0], values[100]), (0.0, 1.0));
        }
    }
}
