//! Draws text and shapes as SVG. The preview shows the markup directly and the exporter rasterises
//! the same markup.

use crate::model::*;
use std::fmt::Write;

pub struct Drawing {
    pub markup: String,
    pub width: f64,
    pub height: f64,
}

impl Font {
    pub const ALL: [Font; 4] = [Font::Poppins, Font::Anton, Font::BebasNeue, Font::Pacifico];

    pub fn family(self) -> &'static str {
        match self {
            Font::Poppins => "Poppins",
            Font::Anton => "Anton",
            Font::BebasNeue => "Bebas Neue",
            Font::Pacifico => "Pacifico",
        }
    }

    pub fn weight(self) -> u32 {
        match self {
            Font::Poppins => 600,
            _ => 400,
        }
    }

    pub fn data(self) -> &'static [u8] {
        match self {
            Font::Poppins => include_bytes!("../fonts/Poppins-SemiBold.ttf"),
            Font::Anton => include_bytes!("../fonts/Anton-Regular.ttf"),
            Font::BebasNeue => include_bytes!("../fonts/BebasNeue-Regular.ttf"),
            Font::Pacifico => include_bytes!("../fonts/Pacifico-Regular.ttf"),
        }
    }
}

struct Metrics {
    ascent: f64,
    descent: f64,
    widths: Vec<f64>,
}

fn measure(font: Font, size: f64, lines: &[&str]) -> Metrics {
    let face = ttf_parser::Face::parse(font.data(), 0).expect("bundled fonts are valid");
    let k = size / face.units_per_em() as f64;
    let widths = lines
        .iter()
        .map(|line| {
            line.chars()
                .map(|c| match face.glyph_index(c) {
                    Some(g) => face.glyph_hor_advance(g).unwrap_or(0) as f64 * k,
                    // Drawn with a system font, so leave room for a full-width glyph.
                    None => size,
                })
                .sum()
        })
        .collect();
    Metrics {
        ascent: face.ascender() as f64 * k,
        descent: -face.descender() as f64 * k,
        widths,
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

fn open(width: f64, height: f64) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width:.2}" height="{height:.2}" viewBox="0 0 {width:.2} {height:.2}">"#
    )
}

pub fn text(t: &TextProps) -> Drawing {
    let lines: Vec<&str> = t.text.split('\n').collect();
    let m = measure(t.font, t.size, &lines);
    let line = t.size * t.line_height;
    let pad = t.stroke_width + t.size * if t.background.is_empty() { 0.12 } else { 0.3 };
    let widest = m.widths.iter().copied().fold(0.0, f64::max);
    let width = (widest + pad * 2.0).max(1.0);
    let height = line * lines.len() as f64 + pad * 2.0;

    let (anchor, x) = match t.align {
        Align::Left => ("start", pad),
        Align::Center => ("middle", width / 2.0),
        Align::Right => ("end", width - pad),
    };
    let mut svg = open(width, height);
    if !t.background.is_empty() {
        let _ = write!(
            svg,
            r#"<rect width="{width:.2}" height="{height:.2}" rx="{:.2}" fill="{}"/>"#,
            t.size * 0.18,
            t.background
        );
    }
    let font = format!(
        r#"font-family="{}" font-weight="{}" font-size="{:.2}" text-anchor="{anchor}" xml:space="preserve""#,
        t.font.family(),
        t.font.weight(),
        t.size
    );
    let first = pad + (line - (m.ascent + m.descent)) / 2.0 + m.ascent;
    let mut draw = |dx: f64, style: &str| {
        for (i, content) in lines.iter().enumerate() {
            let y = first + line * i as f64 + dx;
            let _ = write!(
                svg,
                r#"<text x="{:.2}" y="{y:.2}" {font} {style}>{}</text>"#,
                x + dx,
                escape(content)
            );
        }
    };
    if t.shadow {
        draw(t.size * 0.05, r##"fill="#000000" fill-opacity="0.55""##);
    }
    if t.stroke_width > 0.0 && !t.stroke_color.is_empty() {
        // Half of a stroke lies inside the glyph and is covered by the fill drawn on top.
        draw(
            0.0,
            &format!(
                r#"fill="none" stroke="{}" stroke-width="{:.2}" stroke-linejoin="round""#,
                t.stroke_color,
                t.stroke_width * 2.0
            ),
        );
    }
    draw(0.0, &format!(r#"fill="{}""#, t.color));
    svg.push_str("</svg>");
    Drawing {
        markup: svg,
        width,
        height,
    }
}

pub fn shape(s: &ShapeProps) -> Drawing {
    let stroke = if s.stroke_color.is_empty() {
        0.0
    } else {
        s.stroke_width
    };
    let (width, height) = (s.width + stroke, s.height + stroke);
    let fill = if s.fill.is_empty() { "none" } else { &s.fill };
    let line = if stroke > 0.0 {
        format!(r#" stroke="{}" stroke-width="{stroke:.2}""#, s.stroke_color)
    } else {
        String::new()
    };
    let mut svg = open(width, height);
    let at = stroke / 2.0;
    let form = outline(s.shape, at, at, s.width, s.height, s.corner_radius);
    let _ = write!(
        svg,
        r#"{form} fill="{fill}"{line} stroke-linejoin="round"/>"#
    );
    svg.push_str("</svg>");
    Drawing {
        markup: svg,
        width,
        height,
    }
}

/// The start of an SVG element with the given shape. Attributes and the end have to be added.
fn outline(kind: ShapeKind, x: f64, y: f64, w: f64, h: f64, radius: f64) -> String {
    // Corners as fractions of the size.
    let points: Vec<(f64, f64)> = match kind {
        ShapeKind::Rectangle => {
            return format!(
                r#"<rect x="{x:.2}" y="{y:.2}" width="{w:.2}" height="{h:.2}" rx="{radius:.2}""#
            );
        }
        ShapeKind::Ellipse => {
            let (rx, ry) = (w / 2.0, h / 2.0);
            return format!(
                r#"<ellipse cx="{:.2}" cy="{:.2}" rx="{rx:.2}" ry="{ry:.2}""#,
                x + rx,
                y + ry
            );
        }
        ShapeKind::Heart => {
            let p = |a: f64, b: f64| format!("{:.2} {:.2}", x + a * w, y + b * h);
            return format!(
                r#"<path d="M{} C{} {} {} C{} {} {} C{} {} {} C{} {} {} C{} {} {} C{} {} {}Z""#,
                p(0.5, 1.0),
                p(0.5, 1.0),
                p(0.0, 0.65),
                p(0.0, 0.3),
                p(0.0, 0.1),
                p(0.14, 0.0),
                p(0.27, 0.0),
                p(0.37, 0.0),
                p(0.46, 0.06),
                p(0.5, 0.16),
                p(0.54, 0.06),
                p(0.63, 0.0),
                p(0.73, 0.0),
                p(0.86, 0.0),
                p(1.0, 0.1),
                p(1.0, 0.3),
                p(1.0, 0.65),
                p(0.5, 1.0),
                p(0.5, 1.0)
            );
        }
        ShapeKind::SpeechBubble => {
            let body = h * 0.8;
            let r = w.min(body) * 0.2;
            return format!(
                r#"<path d="M{:.2} {y:.2}h{:.2}a{r:.2} {r:.2} 0 0 1 {r:.2} {r:.2}v{:.2}a{r:.2} {r:.2} 0 0 1 -{r:.2} {r:.2}H{:.2}L{:.2} {:.2}V{:.2}H{:.2}a{r:.2} {r:.2} 0 0 1 -{r:.2} -{r:.2}v-{:.2}a{r:.2} {r:.2} 0 0 1 {r:.2} -{r:.2}Z""#,
                x + r,
                w - 2.0 * r,
                body - 2.0 * r,
                x + w * 0.42,
                x + w * 0.24,
                y + h,
                y + body,
                x + r,
                body - 2.0 * r,
            );
        }
        ShapeKind::Triangle => vec![(0.5, 0.0), (1.0, 1.0), (0.0, 1.0)],
        ShapeKind::Diamond => vec![(0.5, 0.0), (1.0, 0.5), (0.5, 1.0), (0.0, 0.5)],
        ShapeKind::Hexagon => vec![
            (0.25, 0.0),
            (0.75, 0.0),
            (1.0, 0.5),
            (0.75, 1.0),
            (0.25, 1.0),
            (0.0, 0.5),
        ],
        ShapeKind::Arrow => vec![
            (0.0, 0.3),
            (0.6, 0.3),
            (0.6, 0.0),
            (1.0, 0.5),
            (0.6, 1.0),
            (0.6, 0.7),
            (0.0, 0.7),
        ],
        ShapeKind::Star => (0..10)
            .map(|i| {
                let (sin, cos) = (i as f64 * 36.0 - 90.0).to_radians().sin_cos();
                let r = if i % 2 == 0 { 1.0 } else { 0.42 };
                // A star is a little narrower and lower than the circle around it.
                let (half, top) = (18f64.to_radians().cos(), 54f64.to_radians().sin());
                (0.5 + r * cos / half / 2.0, (r * sin + 1.0) / (1.0 + top))
            })
            .collect(),
    };
    let list: Vec<String> = points
        .iter()
        .map(|(a, b)| format!("{:.2},{:.2}", x + a * w, y + b * h))
        .collect();
    format!(r#"<polygon points="{}""#, list.join(" "))
}

/// A mask for a picture of the given size: white where the picture is visible, transparent
/// elsewhere.
pub fn mask(m: &Mask, width: f64, height: f64) -> String {
    let (w, h) = (m.width * width, m.height * height);
    let (cx, cy) = (width * (0.5 + m.x), height * (0.5 + m.y));
    let radius = m.corner_radius * w.min(h) / 2.0;
    let form = outline(m.shape, cx - w / 2.0, cy - h / 2.0, w, h, radius);
    let color = if m.invert { "#000" } else { "#fff" };
    let mut inside = format!(
        r#"{form} transform="rotate({:.3} {cx:.2} {cy:.2})" fill="{color}"/>"#,
        m.rotation
    );
    let mut svg = open(width, height);
    if m.feather > 0.0 {
        let _ = write!(
            svg,
            r#"<filter id="f" x="-1" y="-1" width="3" height="3"><feGaussianBlur stdDeviation="{:.2}"/></filter>"#,
            m.feather * w.min(h) / 4.0
        );
        inside = format!(r#"<g filter="url(#f)">{inside}</g>"#);
    }
    if m.invert {
        let all = r##"<rect width="100%" height="100%" fill="#fff""##;
        let _ = write!(
            svg,
            r#"<mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="{width:.2}" height="{height:.2}">{all}/>{inside}</mask>{all} mask="url(#m)"/>"#
        );
    } else {
        svg.push_str(&inside);
    }
    svg.push_str("</svg>");
    svg
}

/// Darkens the corners of a picture of the given size.
pub fn vignette(strength: f64, width: f64, height: f64) -> String {
    format!(
        r##"{}<radialGradient id="g" r="0.75"><stop offset="0.4" stop-color="#000" stop-opacity="0"/><stop offset="1" stop-color="#000" stop-opacity="{:.3}"/></radialGradient><rect width="{width:.2}" height="{height:.2}" fill="url(#g)"/></svg>"##,
        open(width, height),
        strength * 0.9
    )
}

/// Markup as an address that can be used in CSS.
pub fn data_url(markup: &str) -> String {
    let mut out = String::from("data:image/svg+xml,");
    for c in markup.chars() {
        match c {
            '%' => out.push_str("%25"),
            '#' => out.push_str("%23"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '"' => out.push('\''),
            _ => out.push(c),
        }
    }
    out
}
