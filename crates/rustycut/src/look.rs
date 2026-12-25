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
    if let Some(curves) = curves(e) {
        out.push_str("<feComponentTransfer>");
        for (curve, name) in curves.iter().zip(["R", "G", "B"]) {
            let _ = write!(out, r#"<feFunc{name} type="table" tableValues=""#);
            for i in 0..=64 {
                let _ = write!(out, "{:.4} ", curve.at(i as f64 / 64.0));
            }
            out.push_str(r#""/>"#);
        }
        out.push_str("</feComponentTransfer>");
    }
    if e.sharpen > 0.0 {
        let (middle, side) = sharpen_kernel(e.sharpen);
        let _ = write!(
            out,
            r#"<feConvolveMatrix order="3" preserveAlpha="true" edgeMode="duplicate" divisor="1" kernelMatrix="0 {side} 0 {side} {middle} {side} 0 {side} 0"/>"#
        );
    }
    out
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
