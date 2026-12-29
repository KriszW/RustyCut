//! The project document. Everything here is plain data that serialises to JSON and compiles to
//! WebAssembly, so the desktop app, the web app, the server and headless agents share it.

use crate::skills::Skill;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Milliseconds. Timeline positions are integers so every replica agrees on them exactly.
pub type Ms = i64;

pub const SCHEMA_VERSION: u32 = 1;

pub fn new_id(prefix: &str) -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    format!("{prefix}_{}", &id[..12])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKind {
    /// 9:16 video for Shorts, Reels and TikTok.
    Vertical,
    /// 16:9 video.
    Horizontal,
}

impl ProjectKind {
    pub fn canvas(self) -> (u32, u32) {
        match self {
            ProjectKind::Vertical => (1080, 1920),
            ProjectKind::Horizontal => (1920, 1080),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Project {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub kind: ProjectKind,
    #[serde(default)]
    pub assets: Vec<Asset>,
    /// The first sequence is the main video. Smart edits and reels are added as extra sequences.
    pub sequences: Vec<Sequence>,
    /// Instructions for the assistant that belong to this project, sorted by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<Skill>,
}

impl Project {
    pub fn new(name: impl Into<String>, kind: ProjectKind) -> Self {
        Project {
            schema_version: SCHEMA_VERSION,
            id: new_id("prj"),
            name: name.into(),
            kind,
            assets: Vec::new(),
            sequences: vec![Sequence::new("Main", kind)],
            skills: Vec::new(),
        }
    }

    pub fn asset(&self, id: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.id == id)
    }

    pub fn sequence(&self, id: &str) -> Option<&Sequence> {
        self.sequences.iter().find(|s| s.id == id)
    }

    /// Finds a clip together with the sequence and track that contain it.
    pub fn find_clip(&self, clip_id: &str) -> Option<(&Sequence, &Track, &Clip)> {
        self.sequences.iter().find_map(|s| {
            s.tracks
                .iter()
                .find_map(|t| t.clips.iter().find(|c| c.id == clip_id).map(|c| (s, t, c)))
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    Video,
    Audio,
    Image,
    /// A .cube file with a finished look for other clips.
    Lut,
}

impl AssetKind {
    /// Whether the preview uses a smaller copy.
    pub fn is_converted(self) -> bool {
        matches!(self, AssetKind::Video | AssetKind::Audio)
    }

    pub fn is_visible(self) -> bool {
        matches!(self, AssetKind::Video | AssetKind::Image)
    }
}

/// A media file inside the project folder.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Asset {
    #[serde(default)]
    pub id: String,
    pub name: String,
    /// Path relative to the project folder, always with forward slashes.
    pub path: String,
    pub kind: AssetKind,
    /// Zero for images.
    #[serde(default)]
    pub duration_ms: Ms,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub has_audio: bool,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub color_space: String,
    /// How brightness is stored. Tells HDR video from normal video.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub transfer: String,
    #[serde(default)]
    pub missing: bool,
    /// Faces and other things that nobody may recognise, wherever this file is used.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_areas: Vec<HiddenArea>,
    /// Where the camera of the person is, in a recording of a game or a screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facecam: Option<Facecam>,
}

/// The place of a small camera picture inside a video, in ten-thousandths of the whole picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Facecam {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub found_by: FoundBy,
}

/// How sure it is that a facecam is there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FoundBy {
    /// Its edges can be seen.
    #[default]
    Edges,
    /// The box is a guess around the face.
    Face,
    /// Somebody marked or corrected it.
    Hand,
}

impl Facecam {
    /// The smallest one that somebody can mark, in ten-thousandths of the picture.
    pub const SMALLEST: u32 = 200;

    /// Left, top, right and bottom as shares of the whole picture.
    pub fn edges(&self) -> [f64; 4] {
        let share = |v: u32| v as f64 / 10_000.0;
        let (right, bottom) = (self.left + self.width, self.top + self.height);
        [self.left, self.top, right, bottom].map(share)
    }

    /// The place with these edges, moved and shrunk so that it is inside the picture.
    pub fn new([left, top, right, bottom]: [f64; 4], found_by: FoundBy) -> Facecam {
        let side = |from: f64, to: f64| {
            let whole = |v: f64| (v.clamp(0.0, 1.0) * 10_000.0).round() as u32;
            let from = whole(from).min(10_000 - Self::SMALLEST);
            (from, whole(to).max(from + Self::SMALLEST) - from)
        };
        let ((left, width), (top, height)) = (side(left, right), side(top, bottom));
        Facecam {
            left,
            top,
            width,
            height,
            found_by,
        }
    }
}

/// An ellipse that is blurred in every picture of a file. It belongs to the file and not to a clip,
/// so it stays in place when a clip is cut, zoomed or played at another speed.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct HiddenArea {
    /// Leave empty when adding an area; an id is assigned.
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Where it is, sorted by time: milliseconds in the file, centre x, centre y, width and height.
    /// Positions and sizes are in ten-thousandths of the whole picture. It moves in straight lines
    /// and is only there from the first to the last moment. A single point stays for the whole file.
    pub path: Vec<[Ms; 5]>,
}

impl HiddenArea {
    /// Centre and size at a moment of the file, as shares of the whole picture.
    pub fn at(&self, ms: f64) -> Option<[f64; 4]> {
        let share = |p: &[Ms; 5], i: usize| p[i + 1] as f64 / 10_000.0;
        if let [always] = self.path.as_slice() {
            return Some(std::array::from_fn(|i| share(always, i)));
        }
        let next = self.path.partition_point(|p| p[0] as f64 <= ms);
        let from = &self.path[next.checked_sub(1)?];
        let Some(to) = self.path.get(next) else {
            return (from[0] as f64 >= ms).then(|| std::array::from_fn(|i| share(from, i)));
        };
        let part = (ms - from[0] as f64) / (to[0] - from[0]) as f64;
        Some(std::array::from_fn(|i| {
            share(from, i) + (share(to, i) - share(from, i)) * part
        }))
    }

    /// The same place in a new file that shows the part between two moments, or nothing if it is not
    /// there then. `time` turns moments of this file into moments of the new one.
    pub fn moved(&self, from: Ms, to: Ms, time: impl Fn(Ms) -> Ms) -> Option<HiddenArea> {
        let Some((first, last)) = self.span() else {
            return Some(self.clone());
        };
        let (from, to) = (from.max(first), to.min(last));
        if from > to {
            return None;
        }
        let point = |ms: Ms| {
            let [x, y, w, h] = self
                .at(ms as f64)?
                .map(|share| (share * 10_000.0).round() as Ms);
            Some([time(ms), x, y, w, h])
        };
        let between = self.path.iter().map(|p| p[0]);
        let between = between.filter(|ms| from < *ms && *ms < to);
        let moments = [from].into_iter().chain(between).chain([to]);
        let mut path: Vec<[Ms; 5]> = moments.filter_map(point).collect();
        path.sort_unstable_by_key(|p| p[0]);
        path.dedup_by_key(|p| p[0]);
        if let [only] = path[..] {
            // A single point would be there all the time.
            path.push([only[0] + 1, only[1], only[2], only[3], only[4]]);
        }
        Some(HiddenArea {
            path,
            ..self.clone()
        })
    }

    /// The first and last moment in the file, or nothing if it is always there.
    pub fn span(&self) -> Option<(Ms, Ms)> {
        match self.path.as_slice() {
            [first, .., last] => Some((first[0], last[0])),
            _ => None,
        }
    }
}

/// How the names of voices begin that were recorded in the editor.
pub const RECORDING: &str = "Voice ";

impl Asset {
    /// Sound that is certainly somebody who speaks, and not music.
    pub fn is_recording(&self) -> bool {
        self.kind == AssetKind::Audio && self.name.starts_with(RECORDING)
    }

    /// The hidden areas at a moment of the file. Before the beginning and after the end, the first
    /// or last picture is shown.
    pub fn hidden_at(&self, ms: f64) -> impl Iterator<Item = [f64; 4]> {
        let ms = ms.clamp(0.0, self.duration_ms.max(0) as f64);
        self.hidden_areas.iter().filter_map(move |a| a.at(ms))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Sequence {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    #[serde(default = "black")]
    pub background: String,
    /// Bottom to top: later tracks are drawn over earlier ones.
    #[serde(default)]
    pub tracks: Vec<Track>,
    /// Notes on the timeline, sorted by time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<Marker>,
    /// Present when the sequence was generated as a reel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reel: Option<ReelInfo>,
}

fn black() -> String {
    "#000000".into()
}

impl Sequence {
    pub fn new(name: impl Into<String>, kind: ProjectKind) -> Self {
        let (width, height) = kind.canvas();
        Sequence {
            id: new_id("seq"),
            name: name.into(),
            width,
            height,
            fps: 30,
            background: black(),
            tracks: vec![
                Track::new("Video", TrackKind::Visual),
                Track::new("Overlay", TrackKind::Visual),
                Track::new("Audio", TrackKind::Audio),
            ],
            markers: Vec::new(),
            reel: None,
        }
    }

    pub fn duration_ms(&self) -> Ms {
        self.tracks
            .iter()
            .flat_map(|t| &t.clips)
            .map(Clip::end_ms)
            .max()
            .unwrap_or(0)
    }

    pub fn track(&self, id: &str) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }
}

/// A named position on the timeline. Clips snap to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Marker {
    /// Leave empty when adding a marker; an id is assigned.
    #[serde(default)]
    pub id: String,
    pub at_ms: Ms,
    #[serde(default)]
    pub label: String,
    #[serde(default = "marker_color")]
    pub color: String,
}

fn marker_color() -> String {
    "#38bdf8".into()
}

impl Marker {
    pub fn new(at_ms: Ms, label: impl Into<String>) -> Self {
        Marker {
            id: new_id("mrk"),
            at_ms,
            label: label.into(),
            color: marker_color(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    /// Holds video, image, text and shape clips.
    Visual,
    Audio,
}

/// What a track is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackRole {
    #[default]
    Normal,
    /// One of several cameras. Hidden, because the cut shows it.
    Camera,
    /// Shows one camera at a time.
    Cut,
}

impl TrackRole {
    fn is_normal(&self) -> bool {
        *self == TrackRole::Normal
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Track {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub kind: TrackKind,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub locked: bool,
    #[serde(default, skip_serializing_if = "TrackRole::is_normal")]
    #[schemars(skip)]
    pub role: TrackRole,
    /// Sorted by start time. Clips on one track never overlap.
    #[serde(default)]
    pub clips: Vec<Clip>,
}

impl Track {
    pub fn new(name: impl Into<String>, kind: TrackKind) -> Self {
        Track {
            id: new_id("trk"),
            name: name.into(),
            kind,
            muted: false,
            hidden: false,
            locked: false,
            role: TrackRole::Normal,
            clips: Vec::new(),
        }
    }

    /// Whether something of this kind can be put here without being asked. On the hidden track of a
    /// camera it would disappear.
    pub fn accepts(&self, kind: TrackKind) -> bool {
        self.kind == kind && !self.locked && self.role != TrackRole::Camera
    }

    /// Whether the number in the name of a new track counts this one.
    pub fn is_counted(&self, kind: TrackKind) -> bool {
        self.kind == kind && self.role == TrackRole::Normal
    }

    /// The start closest to `wanted` where a clip of `duration` fits without overlapping.
    pub fn free_start(&self, wanted: Ms, duration: Ms, ignore: Option<&str>) -> Ms {
        let wanted = wanted.max(0);
        let others = self
            .clips
            .iter()
            .filter(|c| Some(c.id.as_str()) != ignore)
            .map(|c| (c.start_ms, c.end_ms()));
        let mut gap_start = 0;
        let mut best = Ms::MAX;
        for (start, end) in others.chain([(Ms::MAX, Ms::MAX)]) {
            if start - gap_start >= duration {
                let nearest = wanted.clamp(gap_start, start - duration);
                if nearest.abs_diff(wanted) < best.abs_diff(wanted) {
                    best = nearest;
                }
            }
            gap_start = end;
        }
        best
    }

    /// The clips that are at least partly inside a time range.
    pub fn between(&self, from: Ms, to: Ms) -> &[Clip] {
        let first = self.clips.partition_point(|c| c.end_ms() <= from);
        let end = self.clips.partition_point(|c| c.start_ms < to);
        &self.clips[first..end.max(first)]
    }

    pub fn end_ms(&self) -> Ms {
        self.clips.last().map(Clip::end_ms).unwrap_or(0)
    }
}

/// Declares a settings struct plus a patch struct where every field is optional. Applying a patch
/// returns the patch that undoes it.
macro_rules! patchable {
    ($(#[$meta:meta])* $target:ident, $patch:ident {
        $($(#[$fmeta:meta])* $field:ident : $ty:ty = $default:expr),* $(,)?
    }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(default)]
        pub struct $target { $($(#[$fmeta])* pub $field: $ty),* }

        impl Default for $target {
            fn default() -> Self { $target { $($field: $default),* } }
        }

        /// Only the fields that are present are changed.
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(default, deny_unknown_fields)]
        pub struct $patch {
            $($(#[$fmeta])* #[serde(skip_serializing_if = "Option::is_none")] pub $field: Option<$ty>),*
        }

        impl $patch {
            pub fn apply(&self, target: &mut $target) -> $patch {
                $patch {
                    $($field: self.$field.as_ref()
                        .map(|v| std::mem::replace(&mut target.$field, v.clone()))),*
                }
            }
        }
    };
}

patchable! {
    /// Placement of a clip on the canvas.
    Transform, TransformPatch {
        /// Horizontal centre offset as a fraction of canvas width. 0 is centred, -0.5 is the left edge.
        x: f64 = 0.0,
        /// Vertical centre offset as a fraction of canvas height. 0 is centred, -0.5 is the top edge, -0.4 is
        /// good for a title at the top.
        y: f64 = 0.0,
        /// 1 is the natural size.
        scale: f64 = 1.0,
        /// Clockwise degrees.
        rotation: f64 = 0.0,
        /// 0 to 1.
        opacity: f64 = 1.0,
        flip_h: bool = false,
        flip_v: bool = false,
        /// Fraction cut from the left, 0 to 0.95.
        crop_left: f64 = 0.0,
        crop_right: f64 = 0.0,
        crop_top: f64 = 0.0,
        crop_bottom: f64 = 0.0,
    }
}

patchable! {
    /// Colour, blur and blending. Brightness, contrast, saturation, hue and blur match the CSS
    /// filters of the same name.
    Effects, EffectsPatch {
        /// 0 to 2, 1 is unchanged.
        brightness: f64 = 1.0,
        /// 0 to 2, 1 is unchanged.
        contrast: f64 = 1.0,
        /// Strength of the colours. 0 is black and white, 1 is unchanged, 2 is the most.
        saturation: f64 = 1.0,
        /// Hue shift in degrees, -180 to 180.
        hue: f64 = 0.0,
        /// Blur radius in canvas pixels, 0 to 100.
        blur: f64 = 0.0,
        /// -1 (cold, blue) to 1 (warm, orange), 0 is unchanged.
        temperature: f64 = 0.0,
        /// -1 (green) to 1 (magenta), 0 is unchanged.
        tint: f64 = 0.0,
        /// -1 to 1. Darkens or brightens the dark parts only.
        shadows: f64 = 0.0,
        /// -1 to 1. Darkens or brightens the bright parts only.
        highlights: f64 = 0.0,
        /// 0 to 1. Turns black into grey for a faded, matte look.
        fade: f64 = 0.0,
        /// 0 to 1.
        sharpen: f64 = 0.0,
        /// 0 to 1. Darkens the corners.
        vignette: f64 = 0.0,
        /// Exact brightness curves. They are applied after everything above.
        curves: Curves = Curves::default(),
        /// Gives dark, middle and bright parts a colour of their own.
        wheels: Wheels = Wheels::default(),
        /// Id of a .cube file in the project with a finished look (LUT). Empty for none.
        lut: String = String::new(),
        /// 0 to 1. How much of the look of that file is used.
        lut_strength: f64 = 1.0,
        /// How the clip mixes with what is underneath it.
        blend: BlendMode = BlendMode::Normal,
    }
}

/// Points of brightness curves as [before, after], both from 0 to 1 and sorted. Without points a
/// curve changes nothing. Before its first and after its last point it is flat, so it usually needs
/// points at 0 and 1. For more contrast: [[0, 0], [0.25, 0.18], [0.75, 0.82], [1, 1]].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Curves {
    /// Used for all three colours, before their own curves.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub master: Vec<[f64; 2]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub red: Vec<[f64; 2]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub green: Vec<[f64; 2]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blue: Vec<[f64; 2]>,
}

/// Change of red, green and blue, each -1 to 1. The same value for all three only changes the
/// brightness. Warm light is [0.2, 0.05, -0.2].
pub type Wheel = [f64; 3];

/// The three colour wheels of colourists. Teal shadows and warm highlights are lift
/// [-0.1, 0.02, 0.1] and gain [0.1, 0.02, -0.1].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Wheels {
    /// The dark parts.
    pub lift: Wheel,
    /// The middle.
    pub gamma: Wheel,
    /// The bright parts.
    pub gain: Wheel,
}

patchable! {
    AudioProps, AudioPatch {
        /// 0 to 2, 1 is unchanged.
        volume: f64 = 1.0,
        muted: bool = false,
        fade_in_ms: Ms = 0,
        fade_out_ms: Ms = 0,
    }
}

patchable! {
    /// Text on screen. Colours are `#rrggbb` or `#rrggbbaa`; an empty colour means none.
    TextProps, TextPatch {
        text: String = "Text".into(),
        font: Font = Font::Poppins,
        /// Font size in canvas pixels.
        size: f64 = 96.0,
        color: String = "#ffffff".into(),
        /// Box behind the text. Empty for none.
        background: String = String::new(),
        stroke_color: String = "#000000".into(),
        stroke_width: f64 = 0.0,
        shadow: bool = false,
        align: Align = Align::Center,
        line_height: f64 = 1.2,
        /// Extra space between letters in canvas pixels, -50 to 200.
        letter_spacing: f64 = 0.0,
        /// Show everything in capital letters.
        uppercase: bool = false,
        /// How the words appear.
        animation: TextAnimation = TextAnimation::None,
        /// Time until all of the text is visible. Not used by `spoken`.
        animation_ms: Ms = 800,
        /// Colour of the word that is being spoken, for captions. Empty for none.
        highlight_color: String = String::new(),
    }
}

patchable! {
    ShapeProps, ShapePatch {
        shape: ShapeKind = ShapeKind::Rectangle,
        /// Width in canvas pixels.
        width: f64 = 480.0,
        /// Height in canvas pixels.
        height: f64 = 270.0,
        fill: String = "#ec4899".into(),
        stroke_color: String = String::new(),
        stroke_width: f64 = 0.0,
        corner_radius: f64 = 0.0,
    }
}

patchable! {
    /// How a media clip reads its source file.
    MediaProps, MediaPatch {
        asset_id: String = String::new(),
        /// Where in the source file the clip begins.
        source_in_ms: Ms = 0,
        /// 0.1 to 10.
        speed: f64 = 1.0,
        fit: Fit = Fit::Contain,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Font {
    Poppins,
    Anton,
    BebasNeue,
    Pacifico,
    Bangers,
    ArchivoBlack,
    DmSerifDisplay,
    SpaceMono,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextAnimation {
    None,
    /// Letter by letter, as if it was typed.
    Typewriter,
    /// Word by word.
    Fade,
    /// Word by word, moving up into place.
    Rise,
    /// Each word appears when it is spoken. The times are estimated from the length of the words,
    /// so the clip has to last as long as the sentence.
    Spoken,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKind {
    Rectangle,
    Ellipse,
    Triangle,
    Diamond,
    Hexagon,
    Star,
    Heart,
    /// Points to the right.
    Arrow,
    SpeechBubble,
}

impl ShapeKind {
    pub const ALL: [ShapeKind; 9] = [
        ShapeKind::Rectangle,
        ShapeKind::Ellipse,
        ShapeKind::Triangle,
        ShapeKind::Diamond,
        ShapeKind::Hexagon,
        ShapeKind::Star,
        ShapeKind::Heart,
        ShapeKind::Arrow,
        ShapeKind::SpeechBubble,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ShapeKind::Rectangle => "Rectangle",
            ShapeKind::Ellipse => "Ellipse",
            ShapeKind::Triangle => "Triangle",
            ShapeKind::Diamond => "Diamond",
            ShapeKind::Hexagon => "Hexagon",
            ShapeKind::Star => "Star",
            ShapeKind::Heart => "Heart",
            ShapeKind::Arrow => "Arrow",
            ShapeKind::SpeechBubble => "Speech bubble",
        }
    }
}

/// The names have the same meaning as in CSS and in photo editors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BlendMode {
    Normal,
    Multiply,
    Screen,
    Overlay,
    HardLight,
    Darken,
    Lighten,
    /// Adds the light of both. Good for fire, sparks and light leaks on black.
    Add,
    Difference,
}

/// Makes one colour of a video or image transparent, for footage in front of a green screen.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ChromaKey {
    /// `#rrggbb`. It has to be a real colour, not grey.
    pub color: String,
    /// 0 to 1. Higher values remove more shades of the colour.
    pub tolerance: f64,
    /// 0 to 1. Width of the soft edge.
    pub softness: f64,
    /// 0 to 1. Removes light of the key colour that falls on the subject.
    pub spill: f64,
}

impl Default for ChromaKey {
    fn default() -> Self {
        ChromaKey {
            color: "#00b140".into(),
            tolerance: 0.5,
            softness: 0.2,
            spill: 0.8,
        }
    }
}

/// Shows only the part of a clip that lies inside a shape.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Mask {
    pub shape: ShapeKind,
    /// Centre of the shape as an offset from the centre of the clip. 0.5 is its right edge.
    pub x: f64,
    pub y: f64,
    /// Size as a fraction of the clip, 0.01 to 3.
    pub width: f64,
    pub height: f64,
    /// Clockwise degrees.
    pub rotation: f64,
    /// 0 to 1. Only for rectangles; 1 gives fully round ends.
    pub corner_radius: f64,
    /// 0 to 1. Softness of the edge.
    pub feather: f64,
    /// Hide the inside instead of the outside.
    pub invert: bool,
}

impl Default for Mask {
    fn default() -> Self {
        Mask {
            shape: ShapeKind::Rectangle,
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            rotation: 0.0,
            corner_radius: 0.0,
            feather: 0.0,
            invert: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    /// The whole picture is visible, with bars if the shape differs.
    Contain,
    /// The picture fills the canvas and its edges may be cut off.
    Cover,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClipContent {
    Media(MediaProps),
    Text(TextProps),
    Shape(ShapeProps),
    /// Has no picture. Its colours, blur and sharpness change everything underneath it while it is
    /// visible. Its position, mask, opacity and transitions say where and how strongly.
    Adjustment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    Fade,
    SlideLeft,
    SlideRight,
    SlideUp,
    SlideDown,
    Zoom,
    /// The edge of the picture moves to the left and uncovers it.
    WipeLeft,
    WipeRight,
    WipeUp,
    WipeDown,
    /// A growing circle uncovers the picture.
    Circle,
    Spin,
    /// Grows a little too large and settles. Good for text, stickers and shapes.
    Pop,
}

/// How a clip enters or leaves. If a clip enters where another one ends exactly, the last frame of that
/// one is held underneath for the length of the transition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Transition {
    pub kind: TransitionKind,
    pub duration_ms: Ms,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeyframeProperty {
    X,
    Y,
    Scale,
    Rotation,
    /// 0 to 1.
    Opacity,
    /// 0 to 2. Loudness of a clip with sound.
    Volume,
    // Colours and blur, with the same values as in the effects.
    Brightness,
    Contrast,
    Saturation,
    Hue,
    Blur,
    Temperature,
    Tint,
    Shadows,
    Highlights,
    Fade,
    LutStrength,
    /// 0.1 to 10. How fast a video or sound plays at that moment.
    Speed,
}

impl KeyframeProperty {
    /// The setting of the effects that it changes.
    pub fn effect(self, e: &mut Effects) -> Option<&mut f64> {
        Some(match self {
            KeyframeProperty::Brightness => &mut e.brightness,
            KeyframeProperty::Contrast => &mut e.contrast,
            KeyframeProperty::Saturation => &mut e.saturation,
            KeyframeProperty::Hue => &mut e.hue,
            KeyframeProperty::Blur => &mut e.blur,
            KeyframeProperty::Temperature => &mut e.temperature,
            KeyframeProperty::Tint => &mut e.tint,
            KeyframeProperty::Shadows => &mut e.shadows,
            KeyframeProperty::Highlights => &mut e.highlights,
            KeyframeProperty::Fade => &mut e.fade,
            KeyframeProperty::LutStrength => &mut e.lut_strength,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Easing {
    Linear,
    #[default]
    EaseInOut,
    /// Starts slowly.
    EaseIn,
    /// Ends slowly.
    EaseOut,
    /// Goes a little too far and comes back.
    Back,
    /// Jump to the next value without moving in between.
    Hold,
}

/// Animates one property. Keyframes replace the static value of that property.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Keyframe {
    pub property: KeyframeProperty,
    /// Relative to the start of the clip. May lie outside the clip after trimming or splitting.
    pub at_ms: Ms,
    pub value: f64,
    /// Movement from this keyframe to the next one.
    #[serde(default)]
    pub easing: Easing,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Clip {
    /// Leave empty when adding a clip; an id is assigned.
    #[serde(default)]
    pub id: String,
    pub start_ms: Ms,
    pub duration_ms: Ms,
    pub content: ClipContent,
    #[serde(default)]
    pub transform: Transform,
    #[serde(default)]
    pub effects: Effects,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<ChromaKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<Mask>,
    /// Limits colours, blur and sharpness to a part of the picture. The rest stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look_area: Option<Mask>,
    #[serde(default)]
    pub audio: AudioProps,
    #[serde(default)]
    pub fade_in_ms: Ms,
    #[serde(default)]
    pub fade_out_ms: Ms,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<Transition>,
    /// How the clip leaves. The transition above is how it enters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Transition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keyframes: Vec<Keyframe>,
}

impl Clip {
    pub fn new(start_ms: Ms, duration_ms: Ms, content: ClipContent) -> Self {
        Clip {
            id: new_id("clip"),
            start_ms,
            duration_ms,
            content,
            transform: Transform::default(),
            effects: Effects::default(),
            key: None,
            mask: None,
            look_area: None,
            audio: AudioProps::default(),
            fade_in_ms: 0,
            fade_out_ms: 0,
            transition: None,
            exit: None,
            keyframes: Vec::new(),
        }
    }

    pub fn end_ms(&self) -> Ms {
        self.start_ms + self.duration_ms
    }

    pub fn is_adjustment(&self) -> bool {
        matches!(self.content, ClipContent::Adjustment)
    }

    /// Whether the clip shows a file or gets its look from it.
    pub fn uses(&self, asset_id: &str) -> bool {
        self.effects.lut == asset_id || self.media().is_some_and(|m| m.asset_id == asset_id)
    }

    pub fn media(&self) -> Option<&MediaProps> {
        match &self.content {
            ClipContent::Media(m) => Some(m),
            _ => None,
        }
    }

    pub fn label(&self, project: &Project) -> String {
        match &self.content {
            ClipContent::Media(m) => project
                .asset(&m.asset_id)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| "Missing media".into()),
            ClipContent::Text(t) => t.text.lines().next().unwrap_or("Text").to_string(),
            ClipContent::Shape(s) => s.shape.label().into(),
            ClipContent::Adjustment => "Adjustment".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ReelInfo {
    pub source_asset_id: String,
    pub source_start_ms: Ms,
    pub source_end_ms: Ms,
    pub score: ViralityScore,
}

/// A heuristic from 0 to 100. It ranks moments within one video; it does not predict views.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ViralityScore {
    pub total: u32,
    /// What a language model thinks of the things that are said. Missing if none was asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<u32>,
    /// How strongly the first three seconds start.
    pub hook: u32,
    pub energy: u32,
    pub pace: u32,
    /// Whether it starts and ends at natural breaks.
    pub completeness: u32,
    pub length: u32,
    #[serde(default)]
    pub reasons: Vec<String>,
}
