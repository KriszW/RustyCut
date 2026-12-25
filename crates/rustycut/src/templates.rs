//! Projects to start from. They only contain text and shapes, so they work without any files.

use crate::model::*;

pub struct Template {
    pub id: &'static str,
    pub name: &'static str,
    /// What it is good for.
    pub text: &'static str,
    pub kind: ProjectKind,
    fill: fn(&mut Sequence),
}

/// The project for somebody who has never used the editor. It explains itself.
pub const EXAMPLE: &str = "example";

pub const TEMPLATES: [Template; 6] = [
    Template {
        id: "hook",
        name: "Hook and ending",
        text: "A strong first line and a call to follow, around your own video",
        kind: ProjectKind::Vertical,
        fill: hook,
    },
    Template {
        id: "list",
        name: "Three things",
        text: "A title and three numbered points in changing colours",
        kind: ProjectKind::Vertical,
        fill: list,
    },
    Template {
        id: "quote",
        name: "Quote",
        text: "Words that appear one after the other, and who said them",
        kind: ProjectKind::Vertical,
        fill: quote,
    },
    Template {
        id: "titles",
        name: "Titles",
        text: "Opening title, name of the speaker and ending, around your own video",
        kind: ProjectKind::Horizontal,
        fill: titles,
    },
    Template {
        id: "chapters",
        name: "Chapters",
        text: "Cards that divide a longer video into parts",
        kind: ProjectKind::Horizontal,
        fill: chapters,
    },
    Template {
        id: EXAMPLE,
        name: "Example",
        text: "Shows how the editor works",
        kind: ProjectKind::Vertical,
        fill: example,
    },
];

pub fn find(id: &str) -> Option<&'static Template> {
    TEMPLATES.iter().find(|t| t.id == id)
}

impl Template {
    pub fn project(&self, name: impl Into<String>) -> Project {
        let mut project = Project::new(name, self.kind);
        (self.fill)(&mut project.sequences[0]);
        project
    }
}

const VIDEO: usize = 0;
const OVERLAY: usize = 1;

const PINK: &str = "#ec4899";
const BLUE: &str = "#1d4ed8";
const NIGHT: &str = "#0f172a";
const YELLOW: &str = "#ffe000";

/// Adds a clip at a time and a height, where 0 is the middle and 0.5 the lower edge.
fn put(
    seq: &mut Sequence,
    track: usize,
    (from, to): (Ms, Ms),
    y: f64,
    content: ClipContent,
) -> &mut Clip {
    let mut clip = Clip::new(from, to - from, content);
    clip.transform.y = y;
    let clips = &mut seq.tracks[track].clips;
    clips.push(clip);
    clips.last_mut().expect("one was just added")
}

/// A track above everything else.
fn new_track(seq: &mut Sequence, name: &str) -> usize {
    // Sound stays at the end.
    let at = seq.tracks.len() - 1;
    seq.tracks.insert(at, Track::new(name, TrackKind::Visual));
    at
}

fn text(text: &str, font: Font, size: f64, color: &str) -> TextProps {
    TextProps {
        text: text.into(),
        font,
        size,
        color: color.into(),
        line_height: 1.1,
        ..Default::default()
    }
}

fn shape(kind: ShapeKind, width: f64, height: f64, fill: &str) -> ShapeProps {
    ShapeProps {
        shape: kind,
        width,
        height,
        fill: fill.into(),
        ..Default::default()
    }
}

fn enters(clip: &mut Clip, kind: TransitionKind, duration_ms: Ms) {
    clip.transition = Some(Transition { kind, duration_ms });
}

fn leaves(clip: &mut Clip, kind: TransitionKind, duration_ms: Ms) {
    clip.exit = Some(Transition { kind, duration_ms });
}

fn marker(seq: &mut Sequence, at_ms: Ms, label: &str) {
    seq.markers.push(Marker {
        id: new_id("mrk"),
        at_ms,
        label: label.into(),
        color: PINK.into(),
    });
}

/// A picture in one colour that fills the canvas.
fn card(seq: &mut Sequence, time: (Ms, Ms), fill: &str, transition: Option<TransitionKind>) {
    let (width, height) = (seq.width as f64, seq.height as f64);
    let content = ClipContent::Shape(shape(ShapeKind::Rectangle, width, height, fill));
    let clip = put(seq, VIDEO, time, 0.0, content);
    if let Some(kind) = transition {
        enters(clip, kind, 400);
    }
}

fn hook(seq: &mut Sequence) {
    let line = TextProps {
        uppercase: true,
        stroke_width: 12.0,
        shadow: true,
        ..text("Say something\nsurprising", Font::Anton, 150.0, YELLOW)
    };
    let clip = put(seq, OVERLAY, (0, 3000), -0.26, ClipContent::Text(line));
    leaves(clip, TransitionKind::Fade, 300);

    let button = ShapeProps {
        corner_radius: 70.0,
        ..shape(ShapeKind::Rectangle, 720.0, 140.0, PINK)
    };
    let clip = put(
        seq,
        OVERLAY,
        (12_000, 15_000),
        0.2,
        ClipContent::Shape(button),
    );
    enters(clip, TransitionKind::SlideUp, 400);
    let above = new_track(seq, "Text");
    let line = text("Follow for more", Font::ArchivoBlack, 64.0, "#000000");
    let clip = put(seq, above, (12_000, 15_000), 0.2, ClipContent::Text(line));
    enters(clip, TransitionKind::SlideUp, 400);
    marker(seq, 0, "Put your video on the Video track");
}

fn list(seq: &mut Sequence) {
    use TransitionKind::{Circle, SlideLeft};
    card(seq, (0, 2500), NIGHT, None);
    // The very first picture is what people see before they press play.
    let title = TextProps {
        uppercase: true,
        ..text(
            "3 things\nI wish I knew\nearlier",
            Font::Anton,
            170.0,
            "#ffffff",
        )
    };
    put(seq, OVERLAY, (0, 2500), 0.0, ClipContent::Text(title));
    let above = new_track(seq, "Numbers");
    let points = [
        ("1", "First\nthe basics", PINK, "#000000", Circle),
        ("2", "Then\nthe trick", BLUE, "#ffffff", SlideLeft),
        ("3", "And never\nforget this", YELLOW, "#000000", SlideLeft),
    ];
    for (i, (number, words, fill, color, transition)) in points.into_iter().enumerate() {
        let from = 2500 + i as Ms * 3000;
        let time = (from, from + 3000);
        card(seq, time, fill, Some(transition));
        let line = TextProps {
            animation: TextAnimation::Rise,
            ..text(words, Font::Poppins, 130.0, color)
        };
        put(seq, OVERLAY, time, 0.1, ClipContent::Text(line));
        let big = text(number, Font::BebasNeue, 460.0, color);
        let clip = put(seq, above, time, -0.2, ClipContent::Text(big));
        enters(clip, TransitionKind::Pop, 500);
    }
}

fn quote(seq: &mut Sequence) {
    card(seq, (0, 7000), NIGHT, None);
    let words = TextProps {
        animation: TextAnimation::Fade,
        animation_ms: 3500,
        line_height: 1.25,
        ..text(
            "The words that\nmade you stop\nand think\nbelong here.",
            Font::DmSerifDisplay,
            120.0,
            "#ffffff",
        )
    };
    put(seq, OVERLAY, (0, 7000), -0.02, ClipContent::Text(words));
    let above = new_track(seq, "Details");
    let mark = text("\u{201c}", Font::DmSerifDisplay, 420.0, PINK);
    put(seq, above, (0, 7000), -0.24, ClipContent::Text(mark));
    let details = new_track(seq, "Name");
    let name = text("Who said it", Font::Poppins, 56.0, "#cbd5e1");
    let clip = put(seq, details, (4000, 7000), 0.2, ClipContent::Text(name));
    enters(clip, TransitionKind::Fade, 600);
}

fn titles(seq: &mut Sequence) {
    let title = TextProps {
        shadow: true,
        animation: TextAnimation::Rise,
        ..text(
            "Title of your video",
            Font::DmSerifDisplay,
            150.0,
            "#ffffff",
        )
    };
    let clip = put(seq, OVERLAY, (500, 4000), 0.0, ClipContent::Text(title));
    leaves(clip, TransitionKind::Fade, 400);

    let bar = ShapeProps {
        corner_radius: 12.0,
        ..shape(ShapeKind::Rectangle, 640.0, 150.0, "#0f172ae6")
    };
    let clip = put(seq, OVERLAY, (6000, 10_000), 0.34, ClipContent::Shape(bar));
    clip.transform.x = -0.29;
    enters(clip, TransitionKind::SlideRight, 500);
    leaves(clip, TransitionKind::SlideLeft, 400);
    let above = new_track(seq, "Text");
    let name = TextProps {
        align: Align::Left,
        line_height: 1.25,
        ..text(
            "First and last name\nWhat they do",
            Font::Poppins,
            46.0,
            "#ffffff",
        )
    };
    let clip = put(seq, above, (6300, 10_000), 0.34, ClipContent::Text(name));
    clip.transform.x = -0.3;
    enters(clip, TransitionKind::Fade, 400);
    leaves(clip, TransitionKind::Fade, 300);

    let ending = TextProps {
        shadow: true,
        ..text(
            "Thank you for watching",
            Font::DmSerifDisplay,
            120.0,
            "#ffffff",
        )
    };
    let clip = put(
        seq,
        OVERLAY,
        (16_000, 20_000),
        0.0,
        ClipContent::Text(ending),
    );
    enters(clip, TransitionKind::Fade, 800);
    marker(seq, 0, "Put your video on the Video track");
}

fn chapters(seq: &mut Sequence) {
    let above = new_track(seq, "Names");
    for (i, name) in ["Where it begins", "What happens", "How it ends"]
        .into_iter()
        .enumerate()
    {
        let from = i as Ms * 10_000;
        let time = (from, from + 2500);
        card(seq, time, NIGHT, None);
        let number = TextProps {
            letter_spacing: 14.0,
            ..text(&format!("PART {}", i + 1), Font::BebasNeue, 90.0, "#f472b6")
        };
        let clip = put(seq, OVERLAY, time, -0.12, ClipContent::Text(number));
        enters(clip, TransitionKind::Fade, 400);
        let line = TextProps {
            animation: TextAnimation::Rise,
            ..text(name, Font::DmSerifDisplay, 150.0, "#ffffff")
        };
        put(seq, above, time, 0.04, ClipContent::Text(line));
        marker(seq, from, name);
    }
}

fn example(seq: &mut Sequence) {
    use TransitionKind::{Circle, SlideLeft};
    let above = new_track(seq, "Shapes");
    let pages = [
        (
            "Welcome to\nRustyCut",
            "Press the space bar to play",
            NIGHT,
            "#ffffff",
            None,
        ),
        (
            "Everything\nis a clip",
            "Click a text here and drag it",
            PINK,
            "#000000",
            Some(Circle),
        ),
        (
            "Cut and move\nthem below",
            "Drag the ends of a clip to trim it",
            BLUE,
            "#ffffff",
            Some(SlideLeft),
        ),
        (
            "Now add\nyour own video",
            "Media, then Add files",
            YELLOW,
            "#000000",
            Some(SlideLeft),
        ),
    ];
    let shapes = [
        (ShapeKind::Heart, PINK, 0.0),
        (ShapeKind::Star, YELLOW, 0.0),
        (ShapeKind::Arrow, "#ffffff", 90.0),
        (ShapeKind::SpeechBubble, PINK, 0.0),
    ];
    let hints = new_track(seq, "Hints");
    for (i, (title, hint, fill, color, transition)) in pages.into_iter().enumerate() {
        let from = i as Ms * 4000;
        let time = (from, from + 4000);
        card(seq, time, fill, transition);
        let line = TextProps {
            animation: match transition {
                Some(_) => TextAnimation::Rise,
                None => TextAnimation::None,
            },
            ..text(title, Font::ArchivoBlack, 118.0, color)
        };
        put(seq, OVERLAY, time, -0.02, ClipContent::Text(line));
        let (kind, fill, rotation) = shapes[i];
        let drawing = ClipContent::Shape(shape(kind, 260.0, 240.0, fill));
        let clip = put(seq, above, time, -0.22, drawing);
        clip.transform.rotation = rotation;
        if transition.is_some() {
            enters(clip, TransitionKind::Pop, 600);
        }
        let small = ClipContent::Text(text(hint, Font::Poppins, 50.0, color));
        put(seq, hints, time, 0.14, small);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evaluate::natural_size;

    #[test]
    fn templates_are_valid_and_fit_on_the_canvas() {
        for template in &TEMPLATES {
            let project = template.project("New");
            assert_eq!(project.kind, template.kind);
            let project = project
                .checked()
                .unwrap_or_else(|e| panic!("{}: {e}", template.id));
            let seq = &project.sequences[0];
            assert!(seq.duration_ms() >= 7000, "{}", template.id);
            for clip in seq.tracks.iter().flat_map(|t| &t.clips) {
                let ClipContent::Text(t) = &clip.content else {
                    continue;
                };
                let half = natural_size(&project, seq, clip).0 / seq.width as f64 / 2.0;
                let edge = clip.transform.x.abs() + half;
                assert!(edge < 0.49, "{}: {:?} reaches {edge}", template.id, t.text);
            }
        }
    }
}
