//! Works out what is on the canvas at a given time. The live preview uses the numbers directly and
//! the exporter turns the same rules into FFmpeg expressions, so both show the same picture.

use crate::command::Command;
use crate::model::*;
use crate::svg;
use serde_json::json;

/// A clip as it should be drawn at one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub clip_id: String,
    pub track_id: String,
    /// Centre offset as a fraction of the canvas.
    pub x: f64,
    pub y: f64,
    pub scale: f64,
    pub rotation: f64,
    pub opacity: f64,
    /// Position in the source file for media clips.
    pub source_ms: Ms,
    /// Fractions of the clip that are covered from the top, right, bottom and left during a wipe.
    pub covered: [f64; 4],
    /// Radius of the visible circle, as a fraction of the distance from centre to corner.
    pub circle: Option<f64>,
}

/// What a transition does to a clip. The amounts are those at the start of the transition, or at
/// the end of the clip if it leaves.
#[derive(Clone, Copy, Debug)]
pub struct Movement {
    pub x: f64,
    pub y: f64,
    /// Degrees.
    pub rotation: f64,
    pub scale: f64,
    pub overshoot: bool,
    pub fade: bool,
    /// Side from which the clip is covered: top, right, bottom or left.
    pub cover: Option<usize>,
    pub circle: bool,
}

pub fn movement(kind: TransitionKind, leaving: bool) -> Movement {
    let none = Movement {
        x: 0.0,
        y: 0.0,
        rotation: 0.0,
        scale: 1.0,
        overshoot: false,
        fade: false,
        cover: None,
        circle: false,
    };
    // Something that enters to the left comes from the right, and leaves on the left.
    let side = if leaving { -1.0 } else { 1.0 };
    let cover = |entering: usize| {
        Some(if leaving {
            (entering + 2) % 4
        } else {
            entering
        })
    };
    match kind {
        TransitionKind::Fade => Movement { fade: true, ..none },
        TransitionKind::SlideLeft => Movement { x: side, ..none },
        TransitionKind::SlideRight => Movement { x: -side, ..none },
        TransitionKind::SlideUp => Movement { y: side, ..none },
        TransitionKind::SlideDown => Movement { y: -side, ..none },
        TransitionKind::Zoom => Movement {
            scale: 0.6,
            fade: true,
            ..none
        },
        TransitionKind::WipeLeft => Movement {
            cover: cover(3),
            ..none
        },
        TransitionKind::WipeRight => Movement {
            cover: cover(1),
            ..none
        },
        TransitionKind::WipeUp => Movement {
            cover: cover(0),
            ..none
        },
        TransitionKind::WipeDown => Movement {
            cover: cover(2),
            ..none
        },
        TransitionKind::Circle => Movement {
            circle: true,
            ..none
        },
        TransitionKind::Spin => Movement {
            rotation: -180.0 * side,
            scale: 0.3,
            fade: true,
            ..none
        },
        TransitionKind::Pop => Movement {
            scale: 0.0,
            overshoot: true,
            ..none
        },
    }
}

/// How long the last frame of clip `index` stays visible under the next clip's transition.
pub fn tail_ms(track: &Track, index: usize) -> Ms {
    let clip = &track.clips[index];
    match track.clips.get(index + 1) {
        Some(next) if next.start_ms == clip.end_ms() => next
            .transition
            .as_ref()
            .map_or(0, |t| t.duration_ms.min(next.duration_ms)),
        _ => 0,
    }
}

/// The transition of a clip, never longer than the clip itself.
pub fn effective_transition(clip: &Clip) -> Option<(TransitionKind, Ms)> {
    clip.transition
        .as_ref()
        .map(|t| (t.kind, t.duration_ms.min(clip.duration_ms)))
}

/// The exit of a clip, never longer than the clip itself.
pub fn effective_exit(clip: &Clip) -> Option<(TransitionKind, Ms)> {
    clip.exit
        .as_ref()
        .map(|t| (t.kind, t.duration_ms.min(clip.duration_ms)))
}

impl Easing {
    /// Progress after easing. Both go from 0 to 1.
    pub fn at(self, p: f64) -> f64 {
        let p = p.clamp(0.0, 1.0);
        match self {
            Easing::Linear => p,
            Easing::EaseInOut => p * p * (3.0 - 2.0 * p),
            Easing::EaseIn => p * p,
            Easing::EaseOut => p * (2.0 - p),
            Easing::Back => 1.0 + 2.7 * (p - 1.0).powi(3) + 1.7 * (p - 1.0).powi(2),
            Easing::Hold => 0.0,
        }
    }

    /// The area under [`Easing::at`] from 0 to `p`, give or take a constant.
    fn sum(self, p: f64) -> f64 {
        match self {
            Easing::Linear => p * p / 2.0,
            Easing::EaseInOut => p.powi(3) - p.powi(4) / 2.0,
            Easing::EaseIn => p.powi(3) / 3.0,
            Easing::EaseOut => p * p - p.powi(3) / 3.0,
            Easing::Back => p + 2.7 / 4.0 * (p - 1.0).powi(4) + 1.7 / 3.0 * (p - 1.0).powi(3),
            Easing::Hold => 0.0,
        }
    }
}

/// How fast a clip plays at a moment.
pub fn speed_at(clip: &Clip, local_ms: f64) -> f64 {
    animated(clip, KeyframeProperty::Speed, local_ms)
}

/// How many milliseconds of the file a clip plays from its start until `local_ms`. It is the area
/// under the curve of its speed. Before the start it is negative.
pub fn played(clip: &Clip, local_ms: f64) -> f64 {
    if local_ms < 0.0 {
        return -area(clip, local_ms, 0.0);
    }
    area(clip, 0.0, local_ms)
}

/// The other way round: when a clip has played so much of the file.
pub fn local_at(clip: &Clip, played_ms: f64) -> f64 {
    let keys = clip.keyframes.iter();
    if !keys.clone().any(|k| k.property == KeyframeProperty::Speed) {
        return played_ms / clip.media().map_or(1.0, |m| m.speed);
    }
    // The speed is between 0.1 and 10.
    let ends = (played_ms * 10.0, played_ms / 10.0);
    let (mut low, mut high) = (ends.0.min(ends.1), ends.0.max(ends.1));
    for _ in 0..60 {
        let middle = (low + high) / 2.0;
        if played(clip, middle) < played_ms {
            low = middle;
        } else {
            high = middle;
        }
    }
    (low + high) / 2.0
}

fn area(clip: &Clip, from: f64, to: f64) -> f64 {
    let speed = clip.media().map_or(1.0, |m| m.speed);
    let keys: Vec<&Keyframe> = clip
        .keyframes
        .iter()
        .filter(|k| k.property == KeyframeProperty::Speed)
        .collect();
    let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
        return (to - from) * speed;
    };
    // Constant before the first and after the last keyframe.
    let before = to.min(first.at_ms as f64) - from;
    let after = to - from.max(last.at_ms as f64);
    let mut sum = before.max(0.0) * first.value + after.max(0.0) * last.value;
    for pair in keys.windows(2) {
        let (start, end) = (pair[0].at_ms as f64, pair[1].at_ms as f64);
        let (a, b) = (from.max(start), to.min(end));
        if b <= a {
            continue;
        }
        let width = end - start;
        let (p, q) = ((a - start) / width, (b - start) / width);
        let easing = speed_easing(pair[0].easing);
        let change = pair[1].value - pair[0].value;
        sum += width * (pair[0].value * (q - p) + change * (easing.sum(q) - easing.sum(p)));
    }
    sum
}

/// A speed must not go too far, because it could become negative.
fn speed_easing(easing: Easing) -> Easing {
    match easing {
        Easing::Back => Easing::EaseOut,
        other => other,
    }
}

pub fn animated(clip: &Clip, property: KeyframeProperty, local_ms: f64) -> f64 {
    let fallback = match property {
        KeyframeProperty::X => clip.transform.x,
        KeyframeProperty::Y => clip.transform.y,
        KeyframeProperty::Scale => clip.transform.scale,
        KeyframeProperty::Rotation => clip.transform.rotation,
        KeyframeProperty::Opacity => clip.transform.opacity,
        KeyframeProperty::Volume => clip.audio.volume,
        KeyframeProperty::Speed => clip.media().map_or(1.0, |m| m.speed),
        other => other.effect(&mut clip.effects.clone()).map_or(0.0, |v| *v),
    };
    let mut previous: Option<&Keyframe> = None;
    for key in clip.keyframes.iter().filter(|k| k.property == property) {
        if local_ms < key.at_ms as f64 {
            let Some(from) = previous else {
                return key.value;
            };
            let p = (local_ms - from.at_ms as f64) / (key.at_ms - from.at_ms) as f64;
            let easing = if property == KeyframeProperty::Speed {
                speed_easing(from.easing)
            } else {
                from.easing
            };
            return from.value + (key.value - from.value) * easing.at(p);
        }
        previous = Some(key);
    }
    previous.map_or(fallback, |k| k.value)
}

/// Whether the colours or the blur of a clip change while it is shown.
pub fn has_moving_look(clip: &Clip) -> bool {
    let mut e = Effects::default();
    clip.keyframes
        .iter()
        .any(|k| k.property.effect(&mut e).is_some())
}

/// The effects of a clip `local_ms` after its start.
pub fn effects_at(clip: &Clip, local_ms: f64) -> Effects {
    let mut effects = clip.effects.clone();
    for key in &clip.keyframes {
        if let Some(value) = key.property.effect(&mut effects) {
            *value = animated(clip, key.property, local_ms);
        }
    }
    effects
}

/// The strongest blur that a clip has at any time.
pub fn largest_blur(clip: &Clip) -> f64 {
    let blurs = clip.keyframes.iter();
    blurs
        .filter(|k| k.property == KeyframeProperty::Blur)
        .map(|k| k.value)
        .reduce(f64::max)
        .unwrap_or(clip.effects.blur)
}

/// The largest scale that a clip has at any time, not counting transitions.
pub fn largest_scale(clip: &Clip) -> f64 {
    let scales = clip.keyframes.iter();
    scales
        .filter(|k| k.property == KeyframeProperty::Scale)
        .map(|k| k.value)
        .reduce(f64::max)
        .unwrap_or(clip.transform.scale)
}

/// Places a clip as the user sees it at `local_ms`. A property that is animated gets a keyframe at
/// that moment, so the animation keeps working. Other properties change for the whole clip.
pub fn place(clip: &Clip, local_ms: Ms, patch: &TransformPatch) -> Command {
    let mut rest = patch.clone();
    let mut keyframes = clip.keyframes.clone();
    for (property, value) in [
        (KeyframeProperty::X, &mut rest.x),
        (KeyframeProperty::Y, &mut rest.y),
        (KeyframeProperty::Scale, &mut rest.scale),
        (KeyframeProperty::Rotation, &mut rest.rotation),
        (KeyframeProperty::Opacity, &mut rest.opacity),
    ] {
        if clip.keyframes.iter().any(|k| k.property == property)
            && let Some(value) = value.take()
        {
            set_keyframe(&mut keyframes, property, local_ms, value);
        }
    }
    let clip_id = clip.id.clone();
    let transform = Command::SetTransform {
        clip_id: clip_id.clone(),
        patch: rest.clone(),
    };
    if keyframes == clip.keyframes {
        return transform;
    }
    let animate = Command::SetKeyframes { clip_id, keyframes };
    if rest == TransformPatch::default() {
        animate
    } else {
        Command::batch("Move", vec![transform, animate])
    }
}

/// The same for effects as [`place`] for the position.
pub fn restyle(clip: &Clip, local_ms: Ms, property: KeyframeProperty, value: f64) -> Command {
    let clip_id = clip.id.clone();
    if clip.keyframes.iter().any(|k| k.property == property) {
        let mut keyframes = clip.keyframes.clone();
        set_keyframe(&mut keyframes, property, local_ms, value);
        return Command::SetKeyframes { clip_id, keyframes };
    }
    // They have the same names as the effects.
    let patch = serde_json::to_value(property)
        .ok()
        .and_then(|name| serde_json::from_value(json!({ name.as_str()?: value })).ok())
        .unwrap_or_default();
    Command::SetEffects { clip_id, patch }
}

/// Adds a keyframe or changes the value of the one that is already there.
pub fn set_keyframe(keys: &mut Vec<Keyframe>, property: KeyframeProperty, at_ms: Ms, value: f64) {
    match keys
        .iter_mut()
        .find(|k| k.property == property && k.at_ms == at_ms)
    {
        Some(key) => key.value = value,
        None => keys.push(Keyframe {
            property,
            at_ms,
            value,
            easing: Easing::default(),
        }),
    }
}

/// Layers visible at `at_ms`, bottom first.
pub fn layers_at(seq: &Sequence, at_ms: Ms) -> Vec<Layer> {
    let mut layers = Vec::new();
    for track in &seq.tracks {
        if track.hidden || track.kind == TrackKind::Audio {
            continue;
        }
        for (i, clip) in track.clips.iter().enumerate() {
            let end = clip.end_ms() + tail_ms(track, i);
            if at_ms >= clip.start_ms && at_ms < end {
                layers.push(layer(&track.id, clip, (at_ms - clip.start_ms) as f64));
            }
        }
    }
    layers
}

/// The placement of a clip `local` milliseconds after its start.
pub(crate) fn layer(track_id: &str, clip: &Clip, t: f64) -> Layer {
    let mut out = Layer {
        clip_id: clip.id.clone(),
        track_id: track_id.into(),
        x: animated(clip, KeyframeProperty::X, t),
        y: animated(clip, KeyframeProperty::Y, t),
        scale: animated(clip, KeyframeProperty::Scale, t),
        rotation: animated(clip, KeyframeProperty::Rotation, t),
        opacity: animated(clip, KeyframeProperty::Opacity, t),
        source_ms: 0,
        covered: [0.0; 4],
        circle: None,
    };
    let entering = effective_transition(clip).map(|(kind, d)| (movement(kind, false), t, d));
    let leaving = effective_exit(clip)
        .map(|(kind, d)| (movement(kind, true), clip.duration_ms as f64 - t, d));
    for (m, time, duration) in entering.into_iter().chain(leaving) {
        let p = (time / duration as f64).clamp(0.0, 1.0);
        let left = 1.0 - Easing::EaseInOut.at(p);
        out.x += m.x * left;
        out.y += m.y * left;
        out.rotation += m.rotation * left;
        let grown = if m.overshoot {
            Easing::Back.at(p)
        } else {
            1.0 - left
        };
        out.scale *= m.scale + (1.0 - m.scale) * grown;
        if m.fade {
            out.opacity *= p;
        }
        if let Some(side) = m.cover {
            // The picture is mirrored after it is covered.
            let mirrored = [clip.transform.flip_v, clip.transform.flip_h][side % 2];
            let side = if mirrored { (side + 2) % 4 } else { side };
            out.covered[side] = out.covered[side].max(left);
        }
        if m.circle && left > 0.0 {
            out.circle = Some(out.circle.unwrap_or(1.0).min(1.0 - left));
        }
    }
    if clip.fade_in_ms > 0 {
        out.opacity *= (t / clip.fade_in_ms as f64).min(1.0);
    }
    if clip.fade_out_ms > 0 {
        let remaining = clip.duration_ms as f64 - t;
        out.opacity *= (remaining / clip.fade_out_ms as f64).clamp(0.0, 1.0);
    }
    if let ClipContent::Media(m) = &clip.content {
        let inside = t.min((clip.duration_ms - 1) as f64).max(0.0);
        out.source_ms = m.source_in_ms + played(clip, inside) as Ms;
    }
    out
}

/// Volume of a clip at a moment inside it, including its fades.
pub fn volume_at(clip: &Clip, local_ms: Ms) -> f64 {
    if clip.audio.muted {
        return 0.0;
    }
    let mut v = animated(clip, KeyframeProperty::Volume, local_ms as f64);
    if clip.audio.fade_in_ms > 0 {
        v *= (local_ms as f64 / clip.audio.fade_in_ms as f64).clamp(0.0, 1.0);
    }
    if clip.audio.fade_out_ms > 0 {
        let remaining = (clip.duration_ms - local_ms) as f64;
        v *= (remaining / clip.audio.fade_out_ms as f64).clamp(0.0, 1.0);
    }
    v
}

/// Size of the whole picture in canvas pixels at scale 1, before cropping.
pub fn natural_size(project: &Project, seq: &Sequence, clip: &Clip) -> (f64, f64) {
    match &clip.content {
        ClipContent::Media(m) => {
            let (cw, ch) = (seq.width as f64, seq.height as f64);
            let Some(asset) = project
                .asset(&m.asset_id)
                .filter(|a| a.width > 0 && a.height > 0)
            else {
                return (cw, ch);
            };
            let (aw, ah) = (asset.width as f64, asset.height as f64);
            let k = match m.fit {
                Fit::Contain => (cw / aw).min(ch / ah),
                Fit::Cover => (cw / aw).max(ch / ah),
            };
            (aw * k, ah * k)
        }
        ClipContent::Text(t) => {
            let d = svg::text(t);
            (d.width, d.height)
        }
        ClipContent::Shape(s) => {
            let d = svg::shape(s);
            (d.width, d.height)
        }
        ClipContent::Adjustment => (seq.width as f64, seq.height as f64),
    }
}

/// Turns places on the canvas into places in the picture of a clip and back.
pub struct Mapping {
    /// The canvas in its own pixels.
    canvas: (f64, f64),
    /// The visible part of the picture at scale 1.
    size: (f64, f64),
    layer: Layer,
    transform: Transform,
}

impl Mapping {
    /// `local_ms` after the start of the clip.
    pub fn new(project: &Project, seq: &Sequence, clip: &Clip, local_ms: f64) -> Mapping {
        let (width, height) = natural_size(project, seq, clip);
        let t = clip.transform.clone();
        Mapping {
            canvas: (seq.width as f64, seq.height as f64),
            size: (
                width * (1.0 - t.crop_left - t.crop_right),
                height * (1.0 - t.crop_top - t.crop_bottom),
            ),
            layer: layer("", clip, local_ms),
            transform: t,
        }
    }

    /// `x` and `y` are offsets from the centre of the canvas like those of a clip. The result goes
    /// from 0 to 1 within the whole picture, before it is cropped.
    pub fn in_picture(&self, x: f64, y: f64) -> (f64, f64) {
        let (l, t) = (&self.layer, &self.transform);
        let (dx, dy) = ((x - l.x) * self.canvas.0, (y - l.y) * self.canvas.1);
        let (sin, cos) = l.rotation.to_radians().sin_cos();
        let side = |v: f64, size: f64, flip: bool, from: f64, to: f64| {
            let v = v / (size * l.scale) * if flip { -1.0 } else { 1.0 } + 0.5;
            from + v * (1.0 - from - to)
        };
        (
            side(
                dx * cos + dy * sin,
                self.size.0,
                t.flip_h,
                t.crop_left,
                t.crop_right,
            ),
            side(
                dy * cos - dx * sin,
                self.size.1,
                t.flip_v,
                t.crop_top,
                t.crop_bottom,
            ),
        )
    }

    pub fn on_canvas(&self, u: f64, v: f64) -> (f64, f64) {
        let (l, t) = (&self.layer, &self.transform);
        let side = |v: f64, size: f64, flip: bool, from: f64, to: f64| {
            let v = (v - from) / (1.0 - from - to) - 0.5;
            v * size * l.scale * if flip { -1.0 } else { 1.0 }
        };
        let dx = side(u, self.size.0, t.flip_h, t.crop_left, t.crop_right);
        let dy = side(v, self.size.1, t.flip_v, t.crop_top, t.crop_bottom);
        let (sin, cos) = l.rotation.to_radians().sin_cos();
        (
            l.x + (dx * cos - dy * sin) / self.canvas.0,
            l.y + (dx * sin + dy * cos) / self.canvas.1,
        )
    }

    /// Canvas pixels per width and height of the whole picture.
    pub fn scale(&self) -> (f64, f64) {
        let t = &self.transform;
        (
            self.size.0 * self.layer.scale / (1.0 - t.crop_left - t.crop_right),
            self.size.1 * self.layer.scale / (1.0 - t.crop_top - t.crop_bottom),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_clip(start: Ms, duration: Ms) -> Clip {
        Clip::new(start, duration, ClipContent::Text(TextProps::default()))
    }

    #[test]
    fn previous_clip_is_held_during_a_transition() {
        let mut seq = Sequence::new("s", ProjectKind::Vertical);
        let mut second = text_clip(1000, 1000);
        second.transition = Some(Transition {
            kind: TransitionKind::Fade,
            duration_ms: 400,
        });
        seq.tracks[0].clips = vec![text_clip(0, 1000), second];
        assert_eq!(layers_at(&seq, 999).len(), 1);
        let mid = layers_at(&seq, 1200);
        assert_eq!(mid.len(), 2);
        assert!((mid[1].opacity - 0.5).abs() < 1e-9);
        assert_eq!(layers_at(&seq, 1400).len(), 1);
    }

    #[test]
    fn moving_an_animated_clip_keeps_the_animation() {
        let mut clip = text_clip(0, 2000);
        set_keyframe(&mut clip.keyframes, KeyframeProperty::X, 0, 0.0);
        let patch = TransformPatch {
            x: Some(0.4),
            y: Some(0.1),
            ..Default::default()
        };
        let mut project = Project::new("p", ProjectKind::Vertical);
        project.sequences[0].tracks[0].clips.push(clip.clone());
        project.apply(&place(&clip, 1000, &patch)).unwrap();
        let moved = &project.sequences[0].tracks[0].clips[0];
        assert_eq!(animated(moved, KeyframeProperty::X, 0.0), 0.0);
        assert_eq!(animated(moved, KeyframeProperty::X, 1000.0), 0.4);
        assert_eq!((moved.transform.x, moved.transform.y), (0.0, 0.1));
    }

    #[test]
    fn places_on_the_canvas_and_in_the_picture_belong_together() {
        let project = Project::new("p", ProjectKind::Horizontal);
        let seq = &project.sequences[0];
        let mut clip = Clip::new(0, 1000, ClipContent::Adjustment);
        let centre = Mapping::new(&project, seq, &clip, 0.0);
        assert_eq!(centre.in_picture(0.25, -0.5), (0.75, 0.0));
        clip.transform = Transform {
            x: 0.1,
            y: -0.2,
            scale: 0.7,
            rotation: 35.0,
            flip_h: true,
            crop_left: 0.2,
            crop_bottom: 0.1,
            ..Default::default()
        };
        let map = Mapping::new(&project, seq, &clip, 0.0);
        // The centre of what is left after cropping.
        let (u, v) = map.in_picture(0.1, -0.2);
        assert!((u - 0.6).abs() < 1e-9 && (v - 0.45).abs() < 1e-9, "{u} {v}");
        for (x, y) in [(0.3, 0.1), (-0.4, 0.45)] {
            let (u, v) = map.in_picture(x, y);
            let back = map.on_canvas(u, v);
            assert!((back.0 - x).hypot(back.1 - y) < 1e-9, "{back:?}");
        }
    }

    #[test]
    fn the_position_in_a_file_is_the_sum_of_all_speeds() {
        let easings = [
            Easing::Linear,
            Easing::EaseInOut,
            Easing::EaseIn,
            Easing::EaseOut,
            Easing::Back,
            Easing::Hold,
        ];
        for easing in easings {
            let content = ClipContent::Media(MediaProps::default());
            let mut clip = Clip::new(0, 4000, content);
            let key = |at_ms, value| Keyframe {
                property: KeyframeProperty::Speed,
                at_ms,
                value,
                easing,
            };
            clip.keyframes = vec![key(500, 4.0), key(1700, 0.2), key(3000, 1.5)];
            for (from, to) in [(0, 400), (0, 1000), (0, 4000), (-700, 0)] {
                let middles = (from..to).map(|ms| speed_at(&clip, ms as f64 + 0.5));
                let want = middles.sum::<f64>();
                let got = played(&clip, to as f64) - played(&clip, from as f64);
                assert!(
                    (got - want).abs() < 0.5,
                    "{easing:?}: {got}, expected {want}"
                );
            }
            for ms in [-300.0, 0.0, 700.0, 2500.0, 3900.0] {
                let back = local_at(&clip, played(&clip, ms));
                assert!(
                    (back - ms).abs() < 1e-3,
                    "{easing:?}: {back} instead of {ms}"
                );
            }
        }
    }

    #[test]
    fn keyframes_interpolate_and_clamp_outside_their_range() {
        let mut clip = text_clip(0, 2000);
        let key = |at_ms, value, easing| Keyframe {
            property: KeyframeProperty::X,
            at_ms,
            value,
            easing,
        };
        clip.keyframes = vec![
            key(500, 0.0, Easing::Linear),
            key(1500, 1.0, Easing::Hold),
            key(1800, 3.0, Easing::Linear),
        ];
        for (t, want) in [
            (0.0, 0.0),
            (750.0, 0.25),
            (1500.0, 1.0),
            (1700.0, 1.0),
            (1900.0, 3.0),
        ] {
            let got = animated(&clip, KeyframeProperty::X, t);
            assert!((got - want).abs() < 1e-9, "at {t}: {got}");
        }
    }
}
