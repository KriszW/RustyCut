//! Exact values for the selected clip, or for the sequence if nothing is selected. Everything that
//! can be dragged elsewhere can also be typed here.

use super::actions::{Needs, TOOLS};
use super::follow::FollowButton;
use super::grade::GradeFields;
use super::hide::HideFields;
use super::ramp::{RampField, has_ramp};
use super::stage::set_text;
use crate::session::Session;
use crate::ui::*;
use leptos::prelude::*;
use rustycut::arrange::{self, Motion};
use rustycut::evaluate::{animated, natural_size, place, restyle, set_keyframe};
use rustycut::*;

/// A number that can be edited with a slider or by typing.
#[derive(Clone, Copy)]
pub struct Number {
    label: &'static str,
    min: f64,
    max: f64,
    step: f64,
    unit: &'static str,
    get: fn(&Clip, Ms) -> f64,
    set: fn(&Clip, Ms, f64) -> Command,
    /// Properties that can change over time get a keyframe button.
    animate: Option<KeyframeProperty>,
}

fn transform(clip: &Clip, at: Ms, patch: TransformPatch) -> Command {
    place(clip, at, &patch)
}

pub fn effects(clip: &Clip, patch: EffectsPatch) -> Command {
    Command::SetEffects {
        clip_id: clip.id.clone(),
        patch,
    }
}

fn audio(clip: &Clip, patch: AudioPatch) -> Command {
    Command::SetAudio {
        clip_id: clip.id.clone(),
        patch,
    }
}

fn text(clip: &Clip, patch: TextPatch) -> Command {
    Command::SetText {
        clip_id: clip.id.clone(),
        patch,
    }
}

fn shape(clip: &Clip, patch: ShapePatch) -> Command {
    Command::SetShape {
        clip_id: clip.id.clone(),
        patch,
    }
}

fn set_key(clip: &Clip, change: impl FnOnce(&mut ChromaKey)) -> Command {
    let mut key = clip.key.clone().unwrap_or_default();
    change(&mut key);
    Command::SetKey {
        clip_id: clip.id.clone(),
        key: Some(key),
    }
}

fn set_mask(clip: &Clip, change: impl FnOnce(&mut Mask)) -> Command {
    let mut mask = clip.mask.clone().unwrap_or_default();
    change(&mut mask);
    Command::SetMask {
        clip_id: clip.id.clone(),
        mask: Some(mask),
    }
}

fn key_of(clip: &Clip) -> ChromaKey {
    clip.key.clone().unwrap_or_default()
}

fn mask_of(clip: &Clip) -> Mask {
    clip.mask.clone().unwrap_or_default()
}

fn set_area(clip: &Clip, change: impl FnOnce(&mut Mask)) -> Command {
    let mut area = area_of(clip);
    change(&mut area);
    Command::SetLookArea {
        clip_id: clip.id.clone(),
        area: Some(area),
    }
}

/// At first it is in the middle, so that the difference can be seen.
fn area_of(clip: &Clip) -> Mask {
    clip.look_area.clone().unwrap_or(Mask {
        width: 0.5,
        height: 0.5,
        feather: 0.3,
        ..Default::default()
    })
}

fn text_of(clip: &Clip) -> TextProps {
    match &clip.content {
        ClipContent::Text(t) => t.clone(),
        _ => TextProps::default(),
    }
}

fn shape_of(clip: &Clip) -> ShapeProps {
    match &clip.content {
        ClipContent::Shape(s) => s.clone(),
        _ => ShapeProps::default(),
    }
}

macro_rules! number {
    ($label:literal, $range:expr, $step:literal, $unit:literal, $get:expr, $set:expr) => {
        number!($label, $range, $step, $unit, $get, $set, None)
    };
    ($label:literal, $range:expr, $step:literal, $unit:literal, $get:expr, $set:expr, $animate:expr) => {
        Number {
            label: $label,
            min: $range.0,
            max: $range.1,
            step: $step,
            unit: $unit,
            get: $get,
            set: $set,
            animate: $animate,
        }
    };
}

macro_rules! patch {
    ($patch:ident { $field:ident: $value:expr }) => {
        $patch {
            $field: Some($value),
            ..Default::default()
        }
    };
}

const POSITION: [Number; 5] = [
    number!(
        "X",
        (-100.0, 100.0),
        0.1,
        "%",
        |c, t| animated(c, KeyframeProperty::X, t as f64) * 100.0,
        |c, t, v| transform(c, t, patch!(TransformPatch { x: v / 100.0 })),
        Some(KeyframeProperty::X)
    ),
    number!(
        "Y",
        (-100.0, 100.0),
        0.1,
        "%",
        |c, t| animated(c, KeyframeProperty::Y, t as f64) * 100.0,
        |c, t, v| transform(c, t, patch!(TransformPatch { y: v / 100.0 })),
        Some(KeyframeProperty::Y)
    ),
    number!(
        "Scale",
        (1.0, 400.0),
        1.0,
        "%",
        |c, t| animated(c, KeyframeProperty::Scale, t as f64) * 100.0,
        |c, t, v| transform(c, t, patch!(TransformPatch { scale: v / 100.0 })),
        Some(KeyframeProperty::Scale)
    ),
    number!(
        "Rotation",
        (-180.0, 180.0),
        1.0,
        "°",
        |c, t| animated(c, KeyframeProperty::Rotation, t as f64),
        |c, t, v| transform(c, t, patch!(TransformPatch { rotation: v })),
        Some(KeyframeProperty::Rotation)
    ),
    number!(
        "Opacity",
        (0.0, 100.0),
        1.0,
        "%",
        |c, t| animated(c, KeyframeProperty::Opacity, t as f64) * 100.0,
        |c, t, v| transform(c, t, patch!(TransformPatch { opacity: v / 100.0 })),
        Some(KeyframeProperty::Opacity)
    ),
];

const CROP: [Number; 4] = [
    number!(
        "Left",
        (0.0, 90.0),
        1.0,
        "%",
        |c, _| c.transform.crop_left * 100.0,
        |c, t, v| transform(
            c,
            t,
            patch!(TransformPatch {
                crop_left: v / 100.0
            })
        )
    ),
    number!(
        "Right",
        (0.0, 90.0),
        1.0,
        "%",
        |c, _| c.transform.crop_right * 100.0,
        |c, t, v| transform(
            c,
            t,
            patch!(TransformPatch {
                crop_right: v / 100.0
            })
        )
    ),
    number!(
        "Top",
        (0.0, 90.0),
        1.0,
        "%",
        |c, _| c.transform.crop_top * 100.0,
        |c, t, v| transform(
            c,
            t,
            patch!(TransformPatch {
                crop_top: v / 100.0
            })
        )
    ),
    number!(
        "Bottom",
        (0.0, 90.0),
        1.0,
        "%",
        |c, _| c.transform.crop_bottom * 100.0,
        |c, t, v| transform(
            c,
            t,
            patch!(TransformPatch {
                crop_bottom: v / 100.0
            })
        )
    ),
];

/// A colour setting. `unit` is how many of what is shown make 1.
macro_rules! colour {
    ($label:literal, $range:expr, $step:literal, $unit:literal, $size:literal, $property:ident) => {
        number!(
            $label,
            $range,
            $step,
            $unit,
            |c, t| animated(c, KeyframeProperty::$property, t as f64) * $size,
            |c, t, v| restyle(c, t, KeyframeProperty::$property, v / $size),
            Some(KeyframeProperty::$property)
        )
    };
}

#[rustfmt::skip]
const LOOK: [Number; 11] = [
    colour!("Brightness", (0.0, 200.0), 1.0, "%", 100.0, Brightness),
    colour!("Contrast", (0.0, 200.0), 1.0, "%", 100.0, Contrast),
    colour!("Saturation", (0.0, 200.0), 1.0, "%", 100.0, Saturation),
    colour!("Hue", (-180.0, 180.0), 1.0, "°", 1.0, Hue),
    colour!("Blur", (0.0, 100.0), 1.0, "px", 1.0, Blur),
    colour!("Warmth", (-100.0, 100.0), 1.0, "%", 100.0, Temperature),
    colour!("Tint", (-100.0, 100.0), 1.0, "%", 100.0, Tint),
    colour!("Shadows", (-100.0, 100.0), 1.0, "%", 100.0, Shadows),
    colour!("Highlights", (-100.0, 100.0), 1.0, "%", 100.0, Highlights),
    colour!("Fade", (0.0, 100.0), 1.0, "%", 100.0, Fade),
    SHARPNESS,
];

const SHARPNESS: Number = number!(
    "Sharpness",
    (0.0, 100.0),
    1.0,
    "%",
    |c, _| c.effects.sharpen * 100.0,
    |c, _, v| effects(c, patch!(EffectsPatch { sharpen: v / 100.0 }))
);

const VIGNETTE: [Number; 1] = [number!(
    "Vignette",
    (0.0, 100.0),
    1.0,
    "%",
    |c, _| c.effects.vignette * 100.0,
    |c, _, v| effects(
        c,
        patch!(EffectsPatch {
            vignette: v / 100.0
        })
    )
)];

pub const LUT_STRENGTH: [Number; 1] = [colour!(
    "LUT strength",
    (0.0, 100.0),
    1.0,
    "%",
    100.0,
    LutStrength
)];

const KEY: [Number; 3] = [
    number!(
        "Range",
        (0.0, 100.0),
        1.0,
        "%",
        |c, _| key_of(c).tolerance * 100.0,
        |c, _, v| set_key(c, |k| k.tolerance = v / 100.0)
    ),
    number!(
        "Soft edge",
        (0.0, 100.0),
        1.0,
        "%",
        |c, _| key_of(c).softness * 100.0,
        |c, _, v| set_key(c, |k| k.softness = v / 100.0)
    ),
    number!(
        "Colour spill",
        (0.0, 100.0),
        1.0,
        "%",
        |c, _| key_of(c).spill * 100.0,
        |c, _, v| set_key(c, |k| k.spill = v / 100.0)
    ),
];

macro_rules! area {
    ($get:ident, $set:ident) => {
        [
            number!(
                "X",
                (-100.0, 100.0),
                1.0,
                "%",
                |c, _| $get(c).x * 100.0,
                |c, _, v| $set(c, |m| m.x = v / 100.0)
            ),
            number!(
                "Y",
                (-100.0, 100.0),
                1.0,
                "%",
                |c, _| $get(c).y * 100.0,
                |c, _, v| $set(c, |m| m.y = v / 100.0)
            ),
            number!(
                "Width",
                (1.0, 200.0),
                1.0,
                "%",
                |c, _| $get(c).width * 100.0,
                |c, _, v| $set(c, |m| m.width = v / 100.0)
            ),
            number!(
                "Height",
                (1.0, 200.0),
                1.0,
                "%",
                |c, _| $get(c).height * 100.0,
                |c, _, v| $set(c, |m| m.height = v / 100.0)
            ),
            number!(
                "Rotation",
                (-180.0, 180.0),
                1.0,
                "°",
                |c, _| $get(c).rotation,
                |c, _, v| $set(c, |m| m.rotation = v)
            ),
            number!(
                "Corners",
                (0.0, 100.0),
                1.0,
                "%",
                |c, _| $get(c).corner_radius * 100.0,
                |c, _, v| $set(c, |m| m.corner_radius = v / 100.0)
            ),
            number!(
                "Soft edge",
                (0.0, 100.0),
                1.0,
                "%",
                |c, _| $get(c).feather * 100.0,
                |c, _, v| $set(c, |m| m.feather = v / 100.0)
            ),
        ]
    };
}

const MASK: [Number; 7] = area!(mask_of, set_mask);
const LOOK_AREA: [Number; 7] = area!(area_of, set_area);

/// A shape that limits something.
struct AreaKind {
    title: &'static str,
    hint: &'static str,
    get: fn(&Clip) -> Option<&Mask>,
    /// The mask that is changed, or used at first.
    start: fn(&Clip) -> Mask,
    set: fn(&Clip, Option<Mask>) -> Command,
    numbers: &'static [Number],
    invert_label: &'static str,
    inverted: fn(&Clip) -> bool,
    invert: fn(&Clip, bool) -> Command,
}

static MASK_OF_CLIP: AreaKind = AreaKind {
    title: "Mask",
    hint: "",
    get: |c| c.mask.as_ref(),
    start: mask_of,
    set: |c, mask| Command::SetMask {
        clip_id: c.id.clone(),
        mask,
    },
    numbers: &MASK,
    invert_label: "Hide the inside",
    inverted: |c| mask_of(c).invert,
    invert: |c, on| set_mask(c, |m| m.invert = on),
};

static AREA_OF_LOOK: AreaKind = AreaKind {
    title: "Look only in one area",
    hint: "Colours, blur and sharpness change only inside a shape.",
    get: |c| c.look_area.as_ref(),
    start: area_of,
    set: |c, area| Command::SetLookArea {
        clip_id: c.id.clone(),
        area,
    },
    numbers: &LOOK_AREA,
    invert_label: "Change the outside instead",
    inverted: |c| area_of(c).invert,
    invert: |c, on| set_area(c, |m| m.invert = on),
};

/// Changes the keyframe at this moment if the volume is animated.
fn set_volume(clip: &Clip, at: Ms, v: f64) -> Command {
    let mut keyframes = clip.keyframes.clone();
    let is_volume = |k: &Keyframe| k.property == KeyframeProperty::Volume;
    if !keyframes.iter().any(is_volume) {
        return audio(clip, patch!(AudioPatch { volume: v / 100.0 }));
    }
    set_keyframe(&mut keyframes, KeyframeProperty::Volume, at, v / 100.0);
    Command::SetKeyframes {
        clip_id: clip.id.clone(),
        keyframes,
    }
}

const SOUND: [Number; 3] = [
    number!(
        "Volume",
        (0.0, 200.0),
        1.0,
        "%",
        |c, t| animated(c, KeyframeProperty::Volume, t as f64) * 100.0,
        set_volume,
        Some(KeyframeProperty::Volume)
    ),
    number!(
        "Fade in",
        (0.0, 10.0),
        0.1,
        "s",
        |c, _| c.audio.fade_in_ms as f64 / 1000.0,
        |c, _, v| audio(
            c,
            patch!(AudioPatch {
                fade_in_ms: (v * 1000.0) as Ms
            })
        )
    ),
    number!(
        "Fade out",
        (0.0, 10.0),
        0.1,
        "s",
        |c, _| c.audio.fade_out_ms as f64 / 1000.0,
        |c, _, v| audio(
            c,
            patch!(AudioPatch {
                fade_out_ms: (v * 1000.0) as Ms
            })
        )
    ),
];

const FADES: [Number; 2] = [
    number!(
        "Fade in",
        (0.0, 5.0),
        0.1,
        "s",
        |c, _| c.fade_in_ms as f64 / 1000.0,
        |c, _, v| Command::SetFades {
            clip_id: c.id.clone(),
            fade_in_ms: (v * 1000.0) as Ms,
            fade_out_ms: c.fade_out_ms,
        }
    ),
    number!(
        "Fade out",
        (0.0, 5.0),
        0.1,
        "s",
        |c, _| c.fade_out_ms as f64 / 1000.0,
        |c, _, v| Command::SetFades {
            clip_id: c.id.clone(),
            fade_in_ms: c.fade_in_ms,
            fade_out_ms: (v * 1000.0) as Ms,
        }
    ),
];

const TEXT: [Number; 4] = [
    number!(
        "Size",
        (8.0, 400.0),
        1.0,
        "px",
        |c, _| text_of(c).size,
        |c, _, v| text(c, patch!(TextPatch { size: v }))
    ),
    number!(
        "Outline",
        (0.0, 40.0),
        0.5,
        "px",
        |c, _| text_of(c).stroke_width,
        |c, _, v| text(c, patch!(TextPatch { stroke_width: v }))
    ),
    number!(
        "Line height",
        (60.0, 250.0),
        1.0,
        "%",
        |c, _| text_of(c).line_height * 100.0,
        |c, _, v| text(
            c,
            patch!(TextPatch {
                line_height: v / 100.0
            })
        )
    ),
    number!(
        "Spacing",
        (-20.0, 60.0),
        0.5,
        "px",
        |c, _| text_of(c).letter_spacing,
        |c, _, v| text(c, patch!(TextPatch { letter_spacing: v }))
    ),
];

const TEXT_TIME: Number = number!(
    "Time",
    (0.1, 5.0),
    0.1,
    "s",
    |c, _| text_of(c).animation_ms as f64 / 1000.0,
    |c, _, v| text(
        c,
        patch!(TextPatch {
            animation_ms: ((v * 1000.0) as Ms).max(1)
        })
    )
);

const SHAPE: [Number; 4] = [
    number!(
        "Width",
        (1.0, 4000.0),
        1.0,
        "px",
        |c, _| shape_of(c).width,
        |c, _, v| shape(c, patch!(ShapePatch { width: v }))
    ),
    number!(
        "Height",
        (1.0, 4000.0),
        1.0,
        "px",
        |c, _| shape_of(c).height,
        |c, _, v| shape(c, patch!(ShapePatch { height: v }))
    ),
    number!(
        "Corners",
        (0.0, 500.0),
        1.0,
        "px",
        |c, _| shape_of(c).corner_radius,
        |c, _, v| shape(c, patch!(ShapePatch { corner_radius: v }))
    ),
    number!(
        "Outline",
        (0.0, 100.0),
        1.0,
        "px",
        |c, _| shape_of(c).stroke_width,
        |c, _, v| shape(c, patch!(ShapePatch { stroke_width: v }))
    ),
];

/// Quick looks: brightness, contrast, saturation, hue, temperature, tint, shadows, highlights, fade
/// and vignette.
type Look = [f64; 10];
#[rustfmt::skip]
const PRESETS: [(&str, Look); 12] = [
    ("None",          [1.00, 1.00, 1.00, 0.0, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00]),
    ("Cinematic",     [0.98, 1.10, 0.90, 0.0, 0.12, -0.08, -0.25, -0.10, 0.12, 0.35]),
    ("Vivid",         [1.02, 1.08, 1.35, 0.0, 0.05, 0.00, 0.10, 0.00, 0.00, 0.00]),
    ("Warm",          [1.02, 1.03, 1.08, 0.0, 0.40, 0.05, 0.05, 0.00, 0.00, 0.00]),
    ("Cold",          [1.00, 1.06, 0.92, 0.0, -0.40, 0.00, 0.00, 0.05, 0.00, 0.00]),
    ("Golden hour",   [1.05, 1.00, 1.15, -4.0, 0.60, 0.10, 0.25, -0.15, 0.10, 0.15]),
    ("Vintage",       [1.04, 0.92, 0.72, 0.0, 0.30, 0.10, 0.20, -0.30, 0.55, 0.30]),
    ("Film",          [1.00, 1.04, 0.88, 0.0, 0.08, -0.12, 0.15, -0.35, 0.35, 0.15]),
    ("Moody",         [0.88, 1.12, 0.70, 0.0, -0.15, -0.10, -0.30, -0.20, 0.15, 0.50]),
    ("Dreamy",        [1.08, 0.88, 1.05, 0.0, 0.12, 0.20, 0.40, 0.10, 0.40, 0.00]),
    ("Black & white", [1.00, 1.15, 0.00, 0.0, 0.00, 0.00, 0.00, 0.00, 0.00, 0.00]),
    ("Noir",          [0.92, 1.40, 0.00, 0.0, 0.00, 0.00, -0.40, 0.10, 0.00, 0.70]),
];

#[component]
pub fn Inspector() -> impl IntoView {
    let session = expect_context::<Session>();
    // Only rebuild the fields when something of another type is selected.
    let kind = Memo::new(move |_| {
        let project = session.project.get();
        let sequence = session.sequence.get();
        session.clip.with(|c| {
            let c = c.as_ref()?;
            let on_audio_track = sequence
                .tracks
                .iter()
                .any(|t| t.kind == TrackKind::Audio && t.clips.iter().any(|x| x.id == c.id));
            let asset = c.media().and_then(|m| project.asset(&m.asset_id));
            Some(match &c.content {
                ClipContent::Text(_) => Kind::Text,
                ClipContent::Shape(_) => Kind::Shape,
                ClipContent::Adjustment => Kind::Adjustment,
                ClipContent::Media(_) if on_audio_track => Kind::Audio,
                ClipContent::Media(_) => Kind::Picture {
                    sound: asset.is_some_and(|a| a.has_audio),
                    moving: asset.is_some_and(|a| a.kind == AssetKind::Video),
                },
            })
        })
    });
    view! {
        <fieldset class="inspector-fields" disabled=move || !session.can_edit.get()>
            {move || match kind.get() {
                None => view! { <SequenceFields /> }.into_any(),
                Some(kind) => view! { <ClipFields kind /> }.into_any(),
            }}
        </fieldset>
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Shape,
    Adjustment,
    Audio,
    Picture { sound: bool, moving: bool },
}

#[component]
pub fn Section(
    title: &'static str,
    #[prop(default = true)] open: bool,
    children: Children,
) -> impl IntoView {
    view! {
        <details class="section" open=open>
            <summary>{title}</summary>
            <div class="section-body">{children()}</div>
        </details>
    }
}

#[component]
fn ClipFields(kind: Kind) -> impl IntoView {
    let session = expect_context::<Session>();
    let visual = kind != Kind::Audio;
    let title = move || {
        let project = session.project.get();
        session
            .clip
            .with(|c| c.as_ref().map(|c| c.label(&project)).unwrap_or_default())
    };
    let sound = matches!(kind, Kind::Audio | Kind::Picture { sound: true, .. });
    let has_speed = matches!(kind, Kind::Audio | Kind::Picture { moving: true, .. });
    let several = move || session.selection.with(Vec::len);
    let many = Memo::new(move |_| several() > 1);
    view! {
        <h2 class="inspector-title">{title}</h2>
        <Show when=move || many.get()>
            <p class="muted inspector-note">
                {move || format!("{} clips are selected. Changes apply to all of the same type.", several())}
            </p>
            <Show when=move || session.can_match_sound()>
                <Section title="Recorded together">
                    <div class="tools">
                        <button
                            type="button"
                            class="tool"
                            title="Moves the clips to where they sound the same"
                            disabled=move || session.tool.is_running()
                            on:click=move |_| session.match_sound()
                        >
                            "Match by sound"
                        </button>
                        <Show when=move || session.can_make_multicam()>
                            <button
                                type="button"
                                class="tool"
                                title="Matches them and lets you switch between them"
                                disabled=move || session.tool.is_running()
                                on:click=move |_| session.make_multicam()
                            >
                                "Multi-camera"
                            </button>
                        </Show>
                    </div>
                </Section>
            </Show>
        </Show>
        {(kind == Kind::Text).then(|| view! { <TextFields /> })}
        {(kind == Kind::Shape).then(|| view! { <ShapeFields /> })}
        {visual
            .then(|| {
                view! {
                    <Section title="Position">
                        {numbers(&POSITION)} <EasingField />
                        <PositionButtons media=matches!(kind, Kind::Picture { .. }) />
                        <FollowButton />
                    </Section>
                }
            })}
        <Section title="Time">
            <Timing has_speed />
        </Section>
        {has_speed.then(|| view! { <Tools /> })}
        {matches!(kind, Kind::Picture { .. }).then(|| view! { <HideFields /> })}
        {sound
            .then(|| {
                view! {
                    <Section title="Sound">
                        {numbers(&SOUND)}
                        <Switch
                            label="Mute"
                            get=|c| c.audio.muted
                            set=|c, on| audio(c, patch!(AudioPatch { muted: on }))
                        />
                    </Section>
                }
            })}
        {visual
            .then(|| {
                view! {
                    <Section title="Look">
                        <Presets />
                        {numbers(&LOOK)}
                        {numbers(&VIGNETTE)} <GradeFields />
                        <Choice
                            label="Mix with below"
                            options=BLEND_MODES
                            get=|c| name_of(&c.effects.blend)
                            set=|c, v| Some(effects(c, patch!(EffectsPatch { blend: from_name(v)? })))
                        />
                    </Section>
                    <Section title="Animation">
                        <TransitionField />
                        {numbers(&FADES)}
                        <Motions />
                    </Section>
                    {matches!(kind, Kind::Picture { .. }).then(|| view! { <KeyFields /> })}
                    {(kind != Kind::Adjustment).then(|| view! { <MaskFields area=&AREA_OF_LOOK /> })}
                    <MaskFields area=&MASK_OF_CLIP />
                    <Section title="Crop" open=false>
                        {numbers(&CROP)}
                    </Section>
                }
            })}
    }
}

pub fn numbers(list: &'static [Number]) -> impl IntoView {
    list.iter()
        .map(|n| view! { <NumberField number=*n /> })
        .collect_view()
}

/// Rounds to what is worth showing.
fn shown(v: f64) -> String {
    let v = (v * 100.0).round() / 100.0;
    format!("{v}")
}

#[component]
fn NumberField(number: Number) -> impl IntoView {
    let session = expect_context::<Session>();
    let local = move || {
        let at = session.playhead.get();
        session.clip.with(|c| {
            c.as_ref()
                .map_or(0, |c| (at - c.start_ms).clamp(0, c.duration_ms))
        })
    };
    let value = Memo::new(move |_| {
        // Only animated clips depend on the playhead.
        let still = number.animate.is_none()
            || session
                .clip
                .with(|c| c.as_ref().is_none_or(|c| c.keyframes.is_empty()));
        let at = if still { 0 } else { local() };
        session
            .clip
            .with(|c| c.as_ref().map_or(0.0, |c| (number.get)(c, at)))
    });
    let command = move |text: String| {
        let v: f64 = text.replace(',', ".").trim().parse().ok()?;
        let at = session.playhead.get_untracked();
        session.for_selected(|c| {
            let local = (at - c.start_ms).clamp(0, c.duration_ms);
            (number.set)(c, local, v)
        })
    };
    let preview = move |ev| {
        if let Some(c) = command(event_target_value(&ev)) {
            session.preview(c);
        }
    };
    let store = move |ev| {
        if let Some(c) = command(event_target_value(&ev)) {
            session.apply(c);
        }
    };
    let keyframe = number.animate.map(|property| {
        let here = Memo::new(move |_| {
            let at = local();
            session.clip.with(|c| {
                c.as_ref().is_some_and(|c| {
                    let mut keys = c.keyframes.iter();
                    keys.any(|k| k.property == property && k.at_ms == at)
                })
            })
        });
        let label = Signal::derive(move || {
            let verb = if here.get() { "Remove" } else { "Add" };
            format!("{verb} keyframe for {}", number.label)
        });
        let toggle = move |()| {
            let Some(clip) = session.clip.get_untracked() else {
                return;
            };
            let at = untrack(local);
            let mut keyframes = clip.keyframes.clone();
            if here.get_untracked() {
                keyframes.retain(|k| k.property != property || k.at_ms != at);
            } else {
                let now = animated(&clip, property, at as f64);
                set_keyframe(&mut keyframes, property, at, now);
            }
            session.apply(Command::SetKeyframes {
                clip_id: clip.id,
                keyframes,
            });
        };
        view! {
            <IconButton icon=Icon::Diamond label pressed=here on_press=toggle class="keyframe" />
        }
    });
    let spoken = format!("{} in {}", number.label, number.unit);
    view! {
        <div class="number">
            <label>
                <span>{number.label}</span>
                <input
                    type="range"
                    min=number.min
                    max=number.max
                    step=number.step
                    prop:value=move || value.get().to_string()
                    on:input=preview
                    on:change=store
                />
            </label>
            <input
                type="text"
                inputmode="decimal"
                aria-label=spoken
                prop:value=move || shown(value.get())
                on:change=store
            />
            <span class="unit" aria-hidden="true">
                {number.unit}
            </span>
            {keyframe}
        </div>
    }
}

#[component]
fn Switch(
    label: &'static str,
    get: fn(&Clip) -> bool,
    set: fn(&Clip, bool) -> Command,
) -> impl IntoView {
    let session = expect_context::<Session>();
    view! {
        <label class="check">
            <input
                type="checkbox"
                prop:checked=move || session.clip.with(|c| c.as_ref().is_some_and(get))
                on:change=move |ev| {
                    let on = event_target_checked(&ev);
                    if let Some(command) = session.for_selected(|c| set(c, on)) {
                        session.apply(command);
                    }
                }
            />
            {label}
        </label>
    }
}

/// A drop-down for one property. The options are pairs of value and label.
#[component]
fn Choice(
    label: &'static str,
    options: &'static [(&'static str, &'static str)],
    get: fn(&Clip) -> String,
    set: fn(&Clip, &str) -> Option<Command>,
) -> impl IntoView {
    let session = expect_context::<Session>();
    let value = Memo::new(move |_| {
        session
            .clip
            .with(|c| c.as_ref().map(get).unwrap_or_default())
    });
    view! {
        <label class="row-field">
            <span>{label}</span>
            <select on:change=move |ev| {
                let value = event_target_value(&ev);
                let main = session.clip.get_untracked();
                let Some(known) = main.and_then(|c| set(&c, &value)) else {
                    return;
                };
                let change = session.for_selected(|c| set(c, &value).unwrap_or(known.clone()));
                if let Some(command) = change {
                    session.apply(command);
                }
            }>
                {options
                    .iter()
                    .map(|(v, text)| {
                        view! {
                            <option value=*v selected=move || value.get() == *v>
                                {*text}
                            </option>
                        }
                    })
                    .collect_view()}
            </select>
        </label>
    }
}

#[component]
fn ColorField(
    label: &'static str,
    /// Whether the colour can be switched off.
    #[prop(default = false)]
    optional: bool,
    /// The first colour after it was switched on.
    #[prop(default = "#000000")]
    switched_on: &'static str,
    get: fn(&Clip) -> String,
    set: fn(&Clip, String) -> Command,
) -> impl IntoView {
    let session = expect_context::<Session>();
    let value = Memo::new(move |_| {
        session
            .clip
            .with(|c| c.as_ref().map(get).unwrap_or_default())
    });
    // The colour picker does not know transparency.
    let solid = move || {
        value.with(|v| match v.get(..7) {
            Some(rgb) => rgb.to_string(),
            None => "#000000".to_string(),
        })
    };
    let change = move |color: String, store: bool| {
        if let Some(command) = session.for_selected(|c| set(c, color.clone())) {
            if store {
                session.apply(command);
            } else {
                session.preview(command);
            }
        }
    };
    view! {
        <div class="row-field">
            {if optional {
                view! {
                    <label class="check">
                        <input
                            type="checkbox"
                            prop:checked=move || value.with(|v| !v.is_empty())
                            on:change=move |ev| {
                                let on = event_target_checked(&ev);
                                change(if on { switched_on.into() } else { String::new() }, true);
                            }
                        />
                        {label}
                    </label>
                }
                    .into_any()
            } else {
                view! { <span>{label}</span> }.into_any()
            }}
            <input
                type="color"
                aria-label=label
                prop:value=solid
                disabled=move || value.with(String::is_empty)
                on:input=move |ev| change(event_target_value(&ev), false)
                on:change=move |ev| change(event_target_value(&ev), true)
            />
        </div>
    }
}

const BLEND_MODES: &[(&str, &str)] = &[
    ("normal", "Normal"),
    ("multiply", "Multiply (darker)"),
    ("screen", "Screen (lighter)"),
    ("overlay", "Overlay"),
    ("hard_light", "Hard light"),
    ("darken", "Darken"),
    ("lighten", "Lighten"),
    ("add", "Add light"),
    ("difference", "Difference"),
];

const EASINGS: &[(&str, &str)] = &[
    ("ease_in_out", "Smooth"),
    ("linear", "Even"),
    ("ease_in", "Slow start"),
    ("ease_out", "Slow end"),
    ("back", "Overshoot"),
    ("hold", "Jump"),
];

/// How the clip moves between its keyframes.
#[component]
fn EasingField() -> impl IntoView {
    let session = expect_context::<Session>();
    let has_keyframes = Memo::new(move |_| {
        let some = |c: &Clip| !c.keyframes.is_empty();
        session.clip.with(|c| c.as_ref().is_some_and(some))
    });
    view! {
        <Show when=move || has_keyframes.get()>
            <Choice
                label="Keyframe movement"
                options=EASINGS
                get=|c| c.keyframes.first().map(|k| name_of(&k.easing)).unwrap_or_default()
                set=|c, v| {
                    let easing = from_name(v)?;
                    let mut keyframes = c.keyframes.clone();
                    keyframes.iter_mut().for_each(|k| k.easing = easing);
                    Some(Command::SetKeyframes {
                        clip_id: c.id.clone(),
                        keyframes,
                    })
                }
            />
        </Show>
    }
}

const MOTIONS: [(&str, Option<Motion>); 7] = [
    ("No movement", None),
    ("Zoom in", Some(Motion::ZoomIn)),
    ("Zoom out", Some(Motion::ZoomOut)),
    ("Pan left", Some(Motion::PanLeft)),
    ("Pan right", Some(Motion::PanRight)),
    ("Pulse", Some(Motion::Pulse)),
    ("Shake", Some(Motion::Shake)),
];

/// Ready-made movements. They replace the keyframes of the picture.
#[component]
fn Motions() -> impl IntoView {
    let session = expect_context::<Session>();
    let apply = move |motion: Option<Motion>| {
        if let Some(command) =
            session.for_selected(|c| arrange::set_motion(c, motion, 0..c.duration_ms))
        {
            session.apply(command);
        }
    };
    view! {
        <p class="field-title">"Movement"</p>
        <div class="chips" role="group" aria-label="Movement">
            {MOTIONS
                .map(|(name, motion)| {
                    view! {
                        <button type="button" class="chip" on:click=move |_| apply(motion)>
                            {name}
                        </button>
                    }
                })
                .collect_view()}
        </div>
    }
}

#[component]
fn KeyFields() -> impl IntoView {
    let session = expect_context::<Session>();
    let on = Memo::new(move |_| {
        let has_key = |c: &Clip| c.key.is_some();
        session.clip.with(|c| c.as_ref().is_some_and(has_key))
    });
    let pick = move |_| {
        leptos::task::spawn_local(async move {
            let Some(color) = pick_color().await else {
                return;
            };
            if let Some(c) = session.for_selected(|c| set_key(c, |k| k.color = color.clone())) {
                session.apply(c);
            }
        });
    };
    view! {
        <Section title="Green screen" open=false>
            <Switch
                label="Make a colour transparent"
                get=|c| c.key.is_some()
                set=|c, on| Command::SetKey {
                    clip_id: c.id.clone(),
                    key: on.then(ChromaKey::default),
                }
            />
            <Show when=move || on.get()>
                <ColorField
                    label="Colour"
                    get=|c| key_of(c).color
                    set=|c, v| set_key(c, |k| k.color = v)
                />
                {can_pick_color()
                    .then(|| {
                        view! {
                            <button type="button" class="button quiet small" on:click=pick>
                                <IconView icon=Icon::Picker />
                                "Pick from the picture"
                            </button>
                        }
                    })}
                {numbers(&KEY)}
            </Show>
        </Section>
    }
}

const MASKS: &[(&str, &str)] = &[
    ("", "None"),
    ("rectangle", "Rectangle"),
    ("ellipse", "Ellipse"),
    ("circle", "Circle"),
    ("triangle", "Triangle"),
    ("diamond", "Diamond"),
    ("hexagon", "Hexagon"),
    ("star", "Star"),
    ("heart", "Heart"),
    ("arrow", "Arrow"),
    ("speech_bubble", "Speech bubble"),
];

#[component]
fn MaskFields(area: &'static AreaKind) -> impl IntoView {
    let session = expect_context::<Session>();
    let on = Memo::new(move |_| {
        let has_mask = |c: &Clip| (area.get)(c).is_some();
        session.clip.with(|c| c.as_ref().is_some_and(has_mask))
    });
    let choose = move |ev| {
        let name: String = event_target_value(&ev);
        let project = session.project.get_untracked();
        let sequence = session.sequence.get_untracked();
        let command = session.for_selected(|c| {
            let mask = (!name.is_empty()).then(|| {
                let mut mask = (area.start)(c);
                // Everything but the plain shapes looks odd when it is stretched.
                if name != "rectangle" && name != "ellipse" {
                    let (w, h) = natural_size(&project, &sequence, c);
                    let w = w * (1.0 - c.transform.crop_left - c.transform.crop_right);
                    let h = h * (1.0 - c.transform.crop_top - c.transform.crop_bottom);
                    let side = w.min(h);
                    (mask.width, mask.height) = (side / w, side / h);
                }
                mask.shape = match name.as_str() {
                    "circle" => ShapeKind::Ellipse,
                    other => from_name(other).unwrap_or(ShapeKind::Rectangle),
                };
                mask
            });
            (area.set)(c, mask)
        });
        if let Some(command) = command {
            session.apply(command);
        }
    };
    let shape = Memo::new(move |_| {
        let shape = |c: &Clip| (area.get)(c).map(|m| name_of(&m.shape));
        let name = session.clip.with(|c| c.as_ref().and_then(shape));
        name.unwrap_or_default()
    });
    view! {
        <Section title=area.title open=false>
            {(!area.hint.is_empty()).then(|| view! { <p class="muted">{area.hint}</p> })}
            <label class="row-field">
                <span>"Shape"</span>
                <select on:change=choose>
                    {MASKS
                        .iter()
                        .map(|(v, text)| {
                            view! {
                                <option value=*v selected=move || shape.get() == *v>
                                    {*text}
                                </option>
                            }
                        })
                        .collect_view()}
                </select>
            </label>
            <Show when=move || on.get()>
                {numbers(area.numbers)}
                <Switch label=area.invert_label get=area.inverted set=area.invert />
            </Show>
        </Section>
    }
}

/// Tools that calculate something. They run in the background.
#[component]
fn Tools() -> impl IntoView {
    let session = expect_context::<Session>();
    let usable = move |needs: Needs| session.can_use(needs);
    let busy = move || session.tool.is_running();
    view! {
        <Section title="Tools">
            <div class="tools">
                <Show when=move || usable(Needs::Picture) && usable(Needs::Sound)>
                    <button
                        type="button"
                        class="tool"
                        title="Moves the sound to its own track"
                        on:click=move |_| session.detach_audio()
                    >
                        "Detach audio"
                    </button>
                </Show>
                <Show when=move || usable(Needs::Picture)>
                    <button
                        type="button"
                        class="tool"
                        title="Shows the whole picture in front of a blurred copy"
                        on:click=move |_| session.blur_background()
                    >
                        "Blurred background"
                    </button>
                </Show>
                {TOOLS
                    .map(|t| {
                        view! {
                            <Show when=move || usable(t.needs)>
                                <button
                                    type="button"
                                    class="tool"
                                    title=t.hint
                                    disabled=busy
                                    on:click=move |_| session.use_tool(t)
                                >
                                    {t.label}
                                </button>
                            </Show>
                        }
                    })
                    .collect_view()}
            </div>
        </Section>
    }
}

const FONTS: &[(&str, &str)] = &[
    ("poppins", "Poppins"),
    ("anton", "Anton"),
    ("bebas_neue", "Bebas Neue"),
    ("pacifico", "Pacifico"),
    ("bangers", "Bangers"),
    ("archivo_black", "Archivo Black"),
    ("dm_serif_display", "DM Serif Display"),
    ("space_mono", "Space Mono"),
];
const TEXT_ANIMATIONS: &[(&str, &str)] = &[
    ("none", "At once"),
    ("typewriter", "Typed"),
    ("fade", "Word by word"),
    ("rise", "Rising words"),
    ("spoken", "As they are spoken"),
];
const ALIGNMENTS: &[(&str, &str)] = &[("left", "Left"), ("center", "Centre"), ("right", "Right")];

/// Names used in the project file, such as `slide_left`.
fn name_of<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default()
}

fn from_name<T: serde::de::DeserializeOwned>(name: &str) -> Option<T> {
    serde_json::from_value(name.into()).ok()
}

#[component]
fn TextFields() -> impl IntoView {
    let session = expect_context::<Session>();
    let words = Memo::new(move |_| {
        session
            .clip
            .with(|c| c.as_ref().map(|c| text_of(c).text).unwrap_or_default())
    });
    let timed = Memo::new(move |_| {
        let animation = |c: &Clip| {
            let animation = text_of(c).animation;
            animation != TextAnimation::None && animation != TextAnimation::Spoken
        };
        session.clip.with(|c| c.as_ref().is_some_and(animation))
    });
    let edit = move |ev, store: bool| {
        if let Some(clip) = session.clip.get_untracked() {
            let command = set_text(&clip, event_target_value(&ev));
            if store {
                session.apply(command);
            } else {
                session.preview(command);
            }
        }
    };
    view! {
        <Section title="Text">
            <textarea
                rows="3"
                aria-label="Text"
                prop:value=words
                on:input=move |ev| edit(ev, false)
                on:change=move |ev| edit(ev, true)
            ></textarea>
            <Choice
                label="Font"
                options=FONTS
                get=|c| name_of(&text_of(c).font)
                set=|c, v| Some(text(c, patch!(TextPatch { font: from_name(v)? })))
            />
            <Choice
                label="Align"
                options=ALIGNMENTS
                get=|c| name_of(&text_of(c).align)
                set=|c, v| Some(text(c, patch!(TextPatch { align: from_name(v)? })))
            />
            {numbers(&TEXT)}
            <ColorField
                label="Colour"
                get=|c| text_of(c).color
                set=|c, v| text(c, patch!(TextPatch { color: v }))
            />
            <ColorField
                label="Outline colour"
                get=|c| text_of(c).stroke_color
                set=|c, v| text(c, patch!(TextPatch { stroke_color: v }))
            />
            <ColorField
                label="Background"
                optional=true
                get=|c| text_of(c).background
                set=|c, v| text(c, patch!(TextPatch { background: v }))
            />
            <Switch
                label="Shadow"
                get=|c| text_of(c).shadow
                set=|c, on| text(c, patch!(TextPatch { shadow: on }))
            />
            <Switch
                label="Capital letters"
                get=|c| text_of(c).uppercase
                set=|c, on| text(c, patch!(TextPatch { uppercase: on }))
            />
            <Choice
                label="Words appear"
                options=TEXT_ANIMATIONS
                get=|c| name_of(&text_of(c).animation)
                set=|c, v| Some(text(c, patch!(TextPatch { animation: from_name(v)? })))
            />
            <Show when=move || timed.get()>
                <NumberField number=TEXT_TIME />
            </Show>
            <ColorField
                label="Highlight spoken word"
                optional=true
                switched_on="#ffe000"
                get=|c| text_of(c).highlight_color
                set=|c, v| text(c, patch!(TextPatch { highlight_color: v }))
            />
        </Section>
    }
}

#[component]
fn ShapeFields() -> impl IntoView {
    view! {
        <Section title="Shape">
            {numbers(&SHAPE)}
            <ColorField
                label="Fill"
                optional=true
                get=|c| shape_of(c).fill
                set=|c, v| shape(c, patch!(ShapePatch { fill: v }))
            />
            <ColorField
                label="Outline"
                optional=true
                get=|c| shape_of(c).stroke_color
                set=|c, v| shape(c, patch!(ShapePatch { stroke_color: v }))
            />
        </Section>
    }
}

#[component]
fn PositionButtons(media: bool) -> impl IntoView {
    let session = expect_context::<Session>();
    let change = move |edit: fn(&Clip) -> Command| {
        move |()| {
            if let Some(clip) = session.clip.get_untracked() {
                session.apply(edit(&clip));
            }
        }
    };
    // -1 is the left or top edge of the canvas, 0 the middle and 1 the right or bottom edge.
    let align = move |x: Option<f64>, y: Option<f64>| {
        let project = session.project.get_untracked();
        let sequence = session.sequence.get_untracked();
        let at = session.playhead.get_untracked();
        let command = session.for_selected(|c| {
            let local = (at - c.start_ms).clamp(0, c.duration_ms);
            let now = |p| animated(c, p, local as f64);
            let t = &c.transform;
            let (w, h) = natural_size(&project, &sequence, c);
            let w = w * (1.0 - t.crop_left - t.crop_right) * now(KeyframeProperty::Scale);
            let h = h * (1.0 - t.crop_top - t.crop_bottom) * now(KeyframeProperty::Scale);
            // Size of the box around the rotated clip.
            let (sin, cos) = now(KeyframeProperty::Rotation).to_radians().sin_cos();
            let (sin, cos) = (sin.abs(), cos.abs());
            let free_x = 0.5 - (w * cos + h * sin) / sequence.width as f64 / 2.0;
            let free_y = 0.5 - (w * sin + h * cos) / sequence.height as f64 / 2.0;
            transform(
                c,
                local,
                TransformPatch {
                    x: x.map(|x| x * free_x),
                    y: y.map(|y| y * free_y),
                    ..Default::default()
                },
            )
        });
        if let Some(command) = command {
            session.apply(command);
        }
    };
    let flag = move |get: fn(&Clip) -> bool| {
        Signal::derive(move || session.clip.with(|c| c.as_ref().is_some_and(get)))
    };
    let reset = change(|c| {
        let clip_id = c.id.clone();
        let t = Transform::default();
        Command::batch(
            "Reset position",
            vec![
                Command::SetTransform {
                    clip_id: clip_id.clone(),
                    patch: TransformPatch {
                        x: Some(t.x),
                        y: Some(t.y),
                        scale: Some(t.scale),
                        rotation: Some(t.rotation),
                        opacity: Some(t.opacity),
                        flip_h: Some(false),
                        flip_v: Some(false),
                        ..Default::default()
                    },
                },
                Command::SetKeyframes {
                    clip_id,
                    keyframes: Vec::new(),
                },
            ],
        )
    });
    view! {
        <div class="button-row">
            <IconButton
                icon=Icon::FlipH
                label="Mirror horizontally"
                pressed=flag(|c| c.transform.flip_h)
                on_press=change(|c| {
                    transform(c, 0, patch!(TransformPatch { flip_h: !c.transform.flip_h }))
                })
            />
            <IconButton
                icon=Icon::FlipV
                label="Mirror vertically"
                pressed=flag(|c| c.transform.flip_v)
                on_press=change(|c| {
                    transform(c, 0, patch!(TransformPatch { flip_v: !c.transform.flip_v }))
                })
            />
            <button type="button" class="button quiet small" on:click=move |_| reset(())>
                "Reset"
            </button>
        </div>
        <div class="button-row" role="group" aria-label="Align">
            {[
                (Icon::AlignLeft, "Align left", Some(-1.0), None),
                (Icon::AlignCenterH, "Centre horizontally", Some(0.0), None),
                (Icon::AlignRight, "Align right", Some(1.0), None),
                (Icon::AlignTop, "Align to the top", None, Some(-1.0)),
                (Icon::AlignCenterV, "Centre vertically", None, Some(0.0)),
                (Icon::AlignBottom, "Align to the bottom", None, Some(1.0)),
            ]
                .map(|(icon, label, x, y)| {
                    view! { <IconButton icon label on_press=move |()| align(x, y) /> }
                })
                .collect_view()}
        </div>
        {media
            .then(|| {
                view! {
                    <Choice
                        label="Fit"
                        options=&[("contain", "Show all"), ("cover", "Fill")]
                        get=|c| c.media().map(|m| name_of(&m.fit)).unwrap_or_default()
                        set=|c, v| Some(Command::SetMedia {
                            clip_id: c.id.clone(),
                            patch: patch!(MediaPatch { fit: from_name(v)? }),
                        })
                    />
                }
            })}
    }
}

#[component]
fn Presets() -> impl IntoView {
    let session = expect_context::<Session>();
    let is_active = move |v: Look| {
        session.clip.with(|c| {
            c.as_ref().is_some_and(|c| {
                let e = &c.effects;
                let now = [
                    e.brightness,
                    e.contrast,
                    e.saturation,
                    e.hue,
                    e.temperature,
                    e.tint,
                    e.shadows,
                    e.highlights,
                    e.fade,
                    e.vignette,
                ];
                now == v
            })
        })
    };
    let choose = move |v: Look| {
        let patch = EffectsPatch {
            brightness: Some(v[0]),
            contrast: Some(v[1]),
            saturation: Some(v[2]),
            hue: Some(v[3]),
            temperature: Some(v[4]),
            tint: Some(v[5]),
            shadows: Some(v[6]),
            highlights: Some(v[7]),
            fade: Some(v[8]),
            vignette: Some(v[9]),
            ..Default::default()
        };
        if let Some(command) = session.for_selected(|c| effects(c, patch.clone())) {
            session.apply(command);
        }
    };
    view! {
        <div class="chips" role="group" aria-label="Quick looks">
            {PRESETS
                .map(|(name, v)| {
                    view! {
                        <button
                            type="button"
                            class="chip"
                            aria-pressed=move || is_active(v).to_string()
                            on:click=move |_| choose(v)
                        >
                            {name}
                        </button>
                    }
                })
                .collect_view()}
        </div>
    }
}

/// Start, length and speed. These can fail, for example when the next clip is in the way, so they
/// are not previewed.
#[component]
fn Timing(has_speed: bool) -> impl IntoView {
    let session = expect_context::<Session>();
    let field = move |label: &'static str,
                      unit: &'static str,
                      get: fn(&Clip) -> f64,
                      set: fn(&Clip, f64) -> Command| {
        let value = move || {
            session
                .clip
                .with(|c| c.as_ref().map(|c| shown(get(c))).unwrap_or_default())
        };
        view! {
            <label class="row-field">
                <span>{label}</span>
                <span class="with-unit">
                    <input
                        type="text"
                        inputmode="decimal"
                        prop:value=value
                        on:change=move |ev| {
                            let text = event_target_value(&ev).replace(',', ".");
                            let clip = session.clip.get_untracked();
                            let edited = match (clip, text.trim().parse::<f64>()) {
                                (Some(clip), Ok(v)) => session.apply(set(&clip, v)),
                                _ => false,
                            };
                            if !edited {
                                let input: web_sys::HtmlInputElement = event_target(&ev);
                                input.set_value(&untrack(value));
                            }
                        }
                    />
                    <span aria-hidden="true">{unit}</span>
                </span>
            </label>
        }
    };
    view! {
        {field(
            "Start",
            "s",
            |c| c.start_ms as f64 / 1000.0,
            |c, v| Command::MoveClip {
                clip_id: c.id.clone(),
                start_ms: (v * 1000.0).round() as Ms,
                track_id: None,
            },
        )}
        {field(
            "Length",
            "s",
            |c| c.duration_ms as f64 / 1000.0,
            |c, v| Command::TrimClip {
                clip_id: c.id.clone(),
                start_ms: c.start_ms,
                duration_ms: (v * 1000.0).round() as Ms,
            },
        )}
        <Show when=move || has_speed && !session.clip.with(|c| c.as_ref().is_some_and(has_ramp))>
            {field(
                "Speed",
                "×",
                |c| c.media().map_or(1.0, |m| m.speed),
                |c, v| Command::SetSpeed {
                    clip_id: c.id.clone(),
                    speed: v,
                    duration_ms: None,
                },
            )}
        </Show>
        <TrackButtons />
        {has_speed.then(|| view! { <RampField /> })}
    }
}

/// Moves a clip to a neighbouring track, as an alternative to dragging.
#[component]
fn TrackButtons() -> impl IntoView {
    let session = expect_context::<Session>();
    let target = move |up: bool| {
        let sequence = session.sequence.get();
        let clip = session.clip.get()?;
        let row = sequence
            .tracks
            .iter()
            .position(|t| t.clips.iter().any(|c| c.id == clip.id))?;
        let kind = sequence.tracks[row].kind;
        let next = |i: usize| {
            if up {
                i.checked_add(1)
            } else {
                i.checked_sub(1)
            }
        };
        let mut i = next(row);
        while let Some(track) = i.and_then(|i| sequence.tracks.get(i)) {
            if track.kind == kind && !track.locked {
                return Some(Command::MoveClip {
                    start_ms: track.free_start(clip.start_ms, clip.duration_ms, None),
                    clip_id: clip.id,
                    track_id: Some(track.id.clone()),
                });
            }
            i = i.and_then(next);
        }
        None
    };
    let button = move |up: bool, icon: Icon, label: &'static str| {
        view! {
            <button
                type="button"
                class="button quiet small"
                disabled=move || target(up).is_none()
                on:click=move |_| {
                    if let Some(command) = untrack(|| target(up)) {
                        session.apply(command);
                    }
                }
            >
                <IconView icon />
                {label}
            </button>
        }
    };
    view! {
        <div class="button-row">
            {button(true, Icon::Up, "Track up")} {button(false, Icon::Down, "Track down")}
        </div>
    }
}

const TRANSITIONS: &[(&str, &str)] = &[
    ("", "None"),
    ("fade", "Fade"),
    ("slide_left", "Slide left"),
    ("slide_right", "Slide right"),
    ("slide_up", "Slide up"),
    ("slide_down", "Slide down"),
    ("zoom", "Zoom"),
    ("wipe_left", "Wipe left"),
    ("wipe_right", "Wipe right"),
    ("wipe_up", "Wipe up"),
    ("wipe_down", "Wipe down"),
    ("circle", "Circle"),
    ("spin", "Spin"),
    ("pop", "Pop"),
];

const EXIT_LENGTH: Number = number!(
    "Length",
    (0.1, 3.0),
    0.1,
    "s",
    |c, _| c
        .exit
        .as_ref()
        .map_or(0.0, |t| t.duration_ms as f64 / 1000.0),
    |c, _, v| Command::SetExit {
        clip_id: c.id.clone(),
        exit: c.exit.clone().map(|t| Transition {
            duration_ms: ((v * 1000.0) as Ms).max(1),
            ..t
        }),
    }
);

const TRANSITION_LENGTH: Number = number!(
    "Length",
    (0.1, 3.0),
    0.1,
    "s",
    |c, _| c
        .transition
        .as_ref()
        .map_or(0.0, |t| t.duration_ms as f64 / 1000.0),
    |c, _, v| Command::SetTransition {
        clip_id: c.id.clone(),
        transition: c.transition.clone().map(|t| Transition {
            duration_ms: ((v * 1000.0) as Ms).max(1),
            ..t
        }),
    }
);

#[component]
fn TransitionField() -> impl IntoView {
    let session = expect_context::<Session>();
    let has_transition = Memo::new(move |_| {
        session
            .clip
            .with(|c| c.as_ref().is_some_and(|c| c.transition.is_some()))
    });
    let has_exit = Memo::new(move |_| {
        session
            .clip
            .with(|c| c.as_ref().is_some_and(|c| c.exit.is_some()))
    });
    view! {
        <Choice
            label="Enter with"
            options=TRANSITIONS
            get=|c| c.transition.as_ref().map(|t| name_of(&t.kind)).unwrap_or_default()
            set=|c, v| Some(Command::SetTransition {
                clip_id: c.id.clone(),
                transition: from_name(v).map(|kind| Transition {
                    kind,
                    duration_ms: c.transition.as_ref().map_or(500, |t| t.duration_ms),
                }),
            })
        />
        <Show when=move || has_transition.get()>
            <NumberField number=TRANSITION_LENGTH />
        </Show>
        <Choice
            label="Leave with"
            options=TRANSITIONS
            get=|c| c.exit.as_ref().map(|t| name_of(&t.kind)).unwrap_or_default()
            set=|c, v| Some(Command::SetExit {
                clip_id: c.id.clone(),
                exit: from_name(v).map(|kind| Transition {
                    kind,
                    duration_ms: c.exit.as_ref().map_or(500, |t| t.duration_ms),
                }),
            })
        />
        <Show when=move || has_exit.get()>
            <NumberField number=EXIT_LENGTH />
        </Show>
    }
}

#[component]
fn SequenceFields() -> impl IntoView {
    let session = expect_context::<Session>();
    #[derive(Default)]
    struct Change {
        name: Option<String>,
        size: Option<(u32, u32)>,
        fps: Option<u32>,
        background: Option<String>,
    }
    let command = move |change: Change| Command::UpdateSequence {
        sequence_id: session.sequence.with_untracked(|s| s.id.clone()),
        name: change.name,
        width: change.size.map(|s| s.0),
        height: change.size.map(|s| s.1),
        fps: change.fps,
        background: change.background,
    };
    let size = move || {
        session
            .sequence
            .with(|s| format!("{}x{}", s.width, s.height))
    };
    let add_sequence = move |copy: bool| {
        let now = session.sequence.get_untracked();
        let count = session.project.with_untracked(|p| p.sequences.len());
        let sequence = if copy {
            arrange::duplicate_sequence(&now, format!("{} copy", now.name))
        } else {
            let mut new = Sequence::new(format!("Sequence {}", count + 1), ProjectKind::Vertical);
            (new.width, new.height, new.fps) = (now.width, now.height, now.fps);
            new
        };
        let id = sequence.id.clone();
        if session.apply(Command::AddSequence {
            sequence,
            index: None,
        }) {
            session.select_sequence(&id);
        }
    };
    let sizes = [
        ("1080x1920", "Vertical 9:16"),
        ("1920x1080", "Horizontal 16:9"),
        ("1080x1080", "Square 1:1"),
        ("1080x1350", "Portrait 4:5"),
        ("3840x2160", "Horizontal 4K"),
        ("2160x3840", "Vertical 4K"),
    ];
    view! {
        <h2 class="inspector-title">"Sequence"</h2>
        <div class="section-body">
            <label class="row-field">
                <span>"Name"</span>
                <input
                    type="text"
                    prop:value=move || session.sequence.with(|s| s.name.clone())
                    on:change=move |ev| {
                        session
                            .apply(
                                command(Change {
                                    name: Some(event_target_value(&ev)),
                                    ..Default::default()
                                }),
                            );
                    }
                />
            </label>
            <label class="row-field">
                <span>"Size"</span>
                <select on:change=move |ev| {
                    let value = event_target_value(&ev);
                    if let Some((w, h)) = value.split_once('x') {
                        let size = w.parse().ok().zip(h.parse().ok());
                        session.apply(command(Change { size, ..Default::default() }));
                    }
                }>
                    {sizes
                        .map(|(value, label)| {
                            view! {
                                <option value=value selected=move || size() == value>
                                    {label}
                                </option>
                            }
                        })
                        .collect_view()}
                    <Show when=move || sizes.iter().all(|s| s.0 != size())>
                        <option selected>{size}</option>
                    </Show>
                </select>
            </label>
            <label class="row-field">
                <span>"Frames per second"</span>
                <select on:change=move |ev| {
                    let fps = event_target_value(&ev).parse().ok();
                    session.apply(command(Change { fps, ..Default::default() }));
                }>
                    {[24u32, 25, 30, 50, 60]
                        .map(|fps| {
                            view! {
                                <option
                                    value=fps
                                    selected=move || session.sequence.with(|s| s.fps == fps)
                                >
                                    {fps}
                                </option>
                            }
                        })
                        .collect_view()}
                </select>
            </label>
            <label class="row-field">
                <span>"Background"</span>
                <input
                    type="color"
                    prop:value=move || session.sequence.with(|s| s.background.clone())
                    on:change=move |ev| {
                        let background = Some(event_target_value(&ev));
                        session.apply(command(Change { background, ..Default::default() }));
                    }
                />
            </label>
            <div class="button-row">
                <button type="button" class="button quiet small" on:click=move |_| add_sequence(false)>
                    "New sequence"
                </button>
                <button type="button" class="button quiet small" on:click=move |_| add_sequence(true)>
                    "Duplicate sequence"
                </button>
            </div>
            <p class="muted">"Select something in the picture or on the timeline to change it."</p>
        </div>
    }
}
