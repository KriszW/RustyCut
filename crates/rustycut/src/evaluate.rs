//! Works out what is on the canvas at a given time. The live preview uses the numbers directly and
//! the exporter turns the same rules into FFmpeg expressions, so both show the same picture.

use crate::command::Command;
use crate::model::*;
use crate::svg;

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

pub fn smoothstep(p: f64) -> f64 {
    let p = p.clamp(0.0, 1.0);
    p * p * (3.0 - 2.0 * p)
}

pub fn animated(clip: &Clip, property: KeyframeProperty, local_ms: f64) -> f64 {
    let fallback = match property {
        KeyframeProperty::X => clip.transform.x,
        KeyframeProperty::Y => clip.transform.y,
        KeyframeProperty::Scale => clip.transform.scale,
        KeyframeProperty::Rotation => clip.transform.rotation,
    };
    let mut previous: Option<&Keyframe> = None;
    for key in clip.keyframes.iter().filter(|k| k.property == property) {
        if local_ms < key.at_ms as f64 {
            let Some(from) = previous else {
                return key.value;
            };
            let p = (local_ms - from.at_ms as f64) / (key.at_ms - from.at_ms) as f64;
            let p = match from.easing {
                Easing::Linear => p,
                Easing::EaseInOut => smoothstep(p),
                Easing::Hold => 0.0,
            };
            return from.value + (key.value - from.value) * p;
        }
        previous = Some(key);
    }
    previous.map_or(fallback, |k| k.value)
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
                layers.push(layer(track, clip, at_ms - clip.start_ms));
            }
        }
    }
    layers
}

fn layer(track: &Track, clip: &Clip, local: Ms) -> Layer {
    let t = local as f64;
    let mut out = Layer {
        clip_id: clip.id.clone(),
        track_id: track.id.clone(),
        x: animated(clip, KeyframeProperty::X, t),
        y: animated(clip, KeyframeProperty::Y, t),
        scale: animated(clip, KeyframeProperty::Scale, t),
        rotation: animated(clip, KeyframeProperty::Rotation, t),
        opacity: clip.transform.opacity,
        source_ms: 0,
    };
    if let Some((kind, duration)) = effective_transition(clip) {
        let p = (t / duration as f64).min(1.0);
        let left = 1.0 - smoothstep(p);
        match kind {
            TransitionKind::Fade => out.opacity *= p,
            TransitionKind::SlideLeft => out.x += left,
            TransitionKind::SlideRight => out.x -= left,
            TransitionKind::SlideUp => out.y += left,
            TransitionKind::SlideDown => out.y -= left,
            TransitionKind::Zoom => {
                out.scale *= 1.0 - 0.4 * left;
                out.opacity *= p;
            }
        }
    }
    if clip.fade_in_ms > 0 {
        out.opacity *= (t / clip.fade_in_ms as f64).min(1.0);
    }
    if clip.fade_out_ms > 0 {
        let remaining = (clip.duration_ms - local) as f64;
        out.opacity *= (remaining / clip.fade_out_ms as f64).clamp(0.0, 1.0);
    }
    if let ClipContent::Media(m) = &clip.content {
        let inside = local.min(clip.duration_ms - 1).max(0);
        out.source_ms = m.source_in_ms + (inside as f64 * m.speed) as Ms;
    }
    out
}

/// Volume of a clip at a moment inside it, including its fades.
pub fn volume_at(clip: &Clip, local_ms: Ms) -> f64 {
    if clip.audio.muted {
        return 0.0;
    }
    let mut v = clip.audio.volume;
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
