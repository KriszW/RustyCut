//! Draws text and shapes as SVG. The preview shows the markup directly and the exporter rasterises
//! the same markup.

use crate::model::*;
use std::fmt::Write;

pub struct Drawing {
    pub markup: String,
    pub width: f64,
    pub height: f64,
}

// As statics, because the files would otherwise be in the program once for every place that uses them.
static POPPINS: &[u8] = include_bytes!("../fonts/Poppins-SemiBold.ttf");
static ANTON: &[u8] = include_bytes!("../fonts/Anton-Regular.ttf");
static BEBAS_NEUE: &[u8] = include_bytes!("../fonts/BebasNeue-Regular.ttf");
static PACIFICO: &[u8] = include_bytes!("../fonts/Pacifico-Regular.ttf");
static BANGERS: &[u8] = include_bytes!("../fonts/Bangers-Regular.ttf");
static ARCHIVO_BLACK: &[u8] = include_bytes!("../fonts/ArchivoBlack-Regular.ttf");
static DM_SERIF_DISPLAY: &[u8] = include_bytes!("../fonts/DMSerifDisplay-Regular.ttf");
static SPACE_MONO: &[u8] = include_bytes!("../fonts/SpaceMono-Bold.ttf");

impl Font {
    pub const ALL: [Font; 8] = [
        Font::Poppins,
        Font::Anton,
        Font::BebasNeue,
        Font::Pacifico,
        Font::Bangers,
        Font::ArchivoBlack,
        Font::DmSerifDisplay,
        Font::SpaceMono,
    ];

    pub fn family(self) -> &'static str {
        match self {
            Font::Poppins => "Poppins",
            Font::Anton => "Anton",
            Font::BebasNeue => "Bebas Neue",
            Font::Pacifico => "Pacifico",
            Font::Bangers => "Bangers",
            Font::ArchivoBlack => "Archivo Black",
            Font::DmSerifDisplay => "DM Serif Display",
            Font::SpaceMono => "Space Mono",
        }
    }

    pub fn weight(self) -> u32 {
        match self {
            Font::Poppins => 600,
            Font::SpaceMono => 700,
            _ => 400,
        }
    }

    pub fn data(self) -> &'static [u8] {
        match self {
            Font::Poppins => POPPINS,
            Font::Anton => ANTON,
            Font::BebasNeue => BEBAS_NEUE,
            Font::Pacifico => PACIFICO,
            Font::Bangers => BANGERS,
            Font::ArchivoBlack => ARCHIVO_BLACK,
            Font::DmSerifDisplay => DM_SERIF_DISPLAY,
            Font::SpaceMono => SPACE_MONO,
        }
    }
}

struct Metrics {
    ascent: f64,
    descent: f64,
    widths: Vec<f64>,
}

fn measure(t: &TextProps, lines: &[&str]) -> Metrics {
    let size = t.size;
    let face = ttf_parser::Face::parse(t.font.data(), 0).expect("bundled fonts are valid");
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
                .map(|w| w + t.letter_spacing)
                .sum()
        })
        .collect();
    Metrics {
        ascent: face.ascender() as f64 * k,
        descent: -face.descender() as f64 * k,
        widths,
    }
}

/// The same text in lines that are not wider than `room`, if its words allow it.
fn wrapped(t: &TextProps, room: f64) -> String {
    let width = |line: &str| match t.uppercase {
        true => measure(t, &[&line.to_uppercase()]).widths[0],
        false => measure(t, &[line]).widths[0],
    };
    let fill = |line: &str, room: f64| {
        let mut lines: Vec<String> = Vec::new();
        for word in line.split_whitespace() {
            let joined = lines.last().map(|last| format!("{last} {word}"));
            match (joined.filter(|j| width(j) <= room), lines.last_mut()) {
                (Some(joined), Some(last)) => *last = joined,
                _ => lines.push(word.into()),
            }
        }
        lines
    };
    let lines = t.text.split('\n').flat_map(|line| {
        if width(line) <= room {
            return vec![line.to_string()];
        }
        // Lines of a similar length look better than a single word in the last one.
        let mut best = fill(line, room);
        for percent in (50..100).rev().step_by(5) {
            let closer = fill(line, room * percent as f64 / 100.0);
            if closer.len() > best.len() {
                break;
            }
            best = closer;
        }
        best
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Gives a text more lines if it is wider than `room`.
pub fn wrap(t: &mut TextProps, room: f64) {
    if text(t).width > room {
        t.text = wrapped(t, room - margin(t) * 2.0);
    }
}

/// Wraps a text and makes it smaller until it is not wider than `room`.
pub fn fit(t: &mut TextProps, room: f64) {
    wrap(t, room);
    let width = text(t).width;
    if width > room {
        let k = room / width;
        t.size *= k;
        t.stroke_width *= k;
        t.letter_spacing *= k;
    }
}

/// What is free around the letters.
fn margin(t: &TextProps) -> f64 {
    t.stroke_width + t.size * if t.background.is_empty() { 0.12 } else { 0.3 }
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

/// A piece of a line whose letters all look the same.
#[derive(Clone, Debug, PartialEq)]
struct Run {
    text: String,
    opacity: f64,
    /// Distance below the final place.
    drop: f64,
    highlighted: bool,
}

/// When each word is spoken, estimated from the length of the words.
fn spoken_at(words: &[&str], duration: Ms) -> Vec<f64> {
    let length = |w: &&str| w.chars().count() as f64 + 1.0;
    let total: f64 = words.iter().map(length).sum();
    let mut done = 0.0;
    words
        .iter()
        .map(|w| {
            let at = duration as f64 * done / total;
            done += length(w);
            at
        })
        .collect()
}

/// The lines of a text as they look `at` ms after the start of the clip.
fn runs(t: &TextProps, lines: &[&str], at: f64, duration: Ms) -> Vec<Vec<Run>> {
    let words: Vec<&str> = lines.iter().flat_map(|l| l.split_whitespace()).collect();
    let spoken = spoken_at(&words, duration);
    let current = spoken.iter().rposition(|start| *start <= at);
    let progress = (at / t.animation_ms as f64).clamp(0.0, 1.0);
    let letters: usize = words.iter().map(|w| w.chars().count()).sum();
    let typed = (progress * letters as f64 + 1e-6) as usize;
    let (mut word, mut letter) = (0, 0);
    let mut out = Vec::new();
    for line in lines {
        let mut runs: Vec<Run> = Vec::new();
        let mut add = |text: &str, opacity: f64, drop: f64, highlighted: bool| {
            if text.is_empty() {
                return;
            }
            let run = Run {
                text: text.into(),
                opacity: (opacity * 100.0).round() / 100.0,
                drop: (drop * 100.0).round() / 100.0,
                highlighted,
            };
            match runs.last_mut() {
                Some(last)
                    if (last.opacity, last.drop, last.highlighted)
                        == (run.opacity, run.drop, run.highlighted) =>
                {
                    last.text += text;
                }
                _ => runs.push(run),
            }
        };
        for part in line.split_inclusive(char::is_whitespace) {
            let bare = part.trim_end();
            let space = &part[bare.len()..];
            if bare.is_empty() {
                add(space, 1.0, 0.0, false);
                continue;
            }
            let lit = !t.highlight_color.is_empty() && current == Some(word);
            // Every word needs 40 % of the time and they start one after the other.
            let first = 0.6 * word as f64 / (words.len() - 1).max(1) as f64;
            let shown = ((progress - first) / 0.4).clamp(0.0, 1.0);
            match t.animation {
                TextAnimation::None => add(bare, 1.0, 0.0, lit),
                TextAnimation::Typewriter => {
                    let visible = typed.saturating_sub(letter);
                    let cut = bare.char_indices().nth(visible).map_or(bare.len(), |c| c.0);
                    add(&bare[..cut], 1.0, 0.0, lit);
                    add(&bare[cut..], 0.0, 0.0, lit);
                }
                TextAnimation::Fade => add(bare, shown, 0.0, lit),
                TextAnimation::Rise => {
                    add(
                        bare,
                        shown,
                        t.size * 0.5 * (1.0 - Easing::EaseOut.at(shown)),
                        lit,
                    );
                }
                TextAnimation::Spoken => {
                    let visible = current.is_some_and(|c| c >= word);
                    add(bare, f64::from(u8::from(visible)), 0.0, lit);
                }
            }
            add(space, 1.0, 0.0, false);
            word += 1;
            letter += bare.chars().count();
        }
        out.push(runs);
    }
    out
}

impl TextProps {
    /// Whether the text changes while it is on the screen.
    pub fn is_animated(&self) -> bool {
        self.animation != TextAnimation::None || !self.highlight_color.is_empty()
    }
}

/// The text in its final state.
pub fn text(t: &TextProps) -> Drawing {
    let still = TextProps {
        animation: TextAnimation::None,
        highlight_color: String::new(),
        ..t.clone()
    };
    text_at(&still, 0, 1)
}

/// The text `at_ms` after the start of a clip that lasts `duration_ms`.
pub fn text_at(t: &TextProps, at_ms: Ms, duration_ms: Ms) -> Drawing {
    let words = if t.uppercase {
        t.text.to_uppercase()
    } else {
        t.text.clone()
    };
    let lines: Vec<&str> = words.split('\n').collect();
    let runs = runs(t, &lines, at_ms as f64, duration_ms);
    let m = measure(t, &lines);
    let line = t.size * t.line_height;
    let pad = margin(t);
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
    let font = if t.letter_spacing == 0.0 {
        font
    } else {
        format!(r#"{font} letter-spacing="{:.2}""#, t.letter_spacing)
    };
    let first = pad + (line - (m.ascent + m.descent)) / 2.0 + m.ascent;
    // `opacity` has no effect on parts of a text, but the opacity of its paint does.
    let mut draw = |dx: f64, style: &str, paint: &str, full: f64, lit: Option<&str>| {
        for (i, runs) in runs.iter().enumerate() {
            let y = first + line * i as f64 + dx;
            let _ = write!(svg, r#"<text x="{:.2}" y="{y:.2}" {font} {style}>"#, x + dx);
            let mut drop = 0.0;
            for run in runs {
                let mut attributes = String::new();
                if run.opacity < 1.0 {
                    let _ = write!(
                        attributes,
                        r#" {paint}-opacity="{:.3}""#,
                        run.opacity * full
                    );
                }
                if run.drop != drop {
                    let _ = write!(attributes, r#" dy="{:.2}""#, run.drop - drop);
                    drop = run.drop;
                }
                if let Some(color) = lit.filter(|_| run.highlighted) {
                    let _ = write!(attributes, r#" fill="{color}""#);
                }
                let content = escape(&run.text);
                let _ = if attributes.is_empty() {
                    write!(svg, "{content}")
                } else {
                    write!(svg, "<tspan{attributes}>{content}</tspan>")
                };
            }
            svg.push_str("</text>");
        }
    };
    if t.shadow {
        draw(
            t.size * 0.05,
            r##"fill="#000000" fill-opacity="0.55""##,
            "fill",
            0.55,
            None,
        );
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
            "stroke",
            1.0,
            None,
        );
    }
    draw(
        0.0,
        &format!(r#"fill="{}""#, t.color),
        "fill",
        1.0,
        Some(&t.highlight_color),
    );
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

#[cfg(test)]
mod tests {
    use super::*;

    fn look(animation: TextAnimation, at: f64) -> Vec<(String, f64, bool)> {
        let t = TextProps {
            animation,
            animation_ms: 1000,
            highlight_color: "#ffe000".into(),
            ..Default::default()
        };
        // Words of 3, 4 and 2 letters take 4, 5 and 3 twelfths of the clip.
        let lines = runs(&t, &["one four", "ab"], at, 1200);
        let runs = lines.into_iter().flatten();
        runs.map(|r| (r.text, r.opacity, r.highlighted)).collect()
    }

    #[test]
    fn words_light_up_and_appear_when_they_are_spoken() {
        let run = |t: &str, opacity: f64, lit: bool| (t.to_string(), opacity, lit);
        assert_eq!(
            look(TextAnimation::None, 500.0),
            [
                run("one ", 1.0, false),
                run("four", 1.0, true),
                run("ab", 1.0, false)
            ]
        );
        assert_eq!(
            look(TextAnimation::Spoken, 450.0),
            [
                run("one ", 1.0, false),
                run("four", 1.0, true),
                run("ab", 0.0, false)
            ]
        );
        let last = look(TextAnimation::Spoken, 899.0).pop();
        assert_eq!(last, Some(run("ab", 0.0, false)));
        let last = look(TextAnimation::Spoken, 901.0).pop();
        assert_eq!(last, Some(run("ab", 1.0, true)));
    }

    #[test]
    fn typing_shows_one_letter_after_the_other() {
        let visible = |at: f64| -> String {
            let runs = look(TextAnimation::Typewriter, at).into_iter();
            runs.filter(|r| r.1 > 0.0).map(|r| r.0).collect()
        };
        assert_eq!(visible(0.0).trim(), "");
        assert_eq!(visible(555.6), "one fo");
        assert_eq!(visible(1000.0), "one fourab");
    }
}
