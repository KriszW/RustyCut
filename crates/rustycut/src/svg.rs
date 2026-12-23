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
    let _ = match s.shape {
        ShapeKind::Rectangle => write!(
            svg,
            r#"<rect x="{0:.2}" y="{0:.2}" width="{1:.2}" height="{2:.2}" rx="{3:.2}" fill="{fill}"{line}/>"#,
            stroke / 2.0,
            s.width,
            s.height,
            s.corner_radius
        ),
        ShapeKind::Ellipse => write!(
            svg,
            r#"<ellipse cx="{:.2}" cy="{:.2}" rx="{:.2}" ry="{:.2}" fill="{fill}"{line}/>"#,
            width / 2.0,
            height / 2.0,
            s.width / 2.0,
            s.height / 2.0
        ),
    };
    svg.push_str("</svg>");
    Drawing {
        markup: svg,
        width,
        height,
    }
}
