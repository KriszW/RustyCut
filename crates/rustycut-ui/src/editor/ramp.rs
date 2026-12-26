//! Changes of the speed within a clip.

use super::grade::{PointEditor, Points};
use crate::session::Session;
use crate::ui::Toasts;
use leptos::prelude::*;
use rustycut::arrange::{Ramp, set_ramp};
use rustycut::evaluate::speed_at;
use rustycut::{Clip, KeyframeProperty};

const RAMPS: [(&str, Option<Ramp>); 8] = [
    ("Constant", None),
    ("Slow middle", Some(Ramp::SlowMiddle)),
    ("Bullet", Some(Ramp::Bullet)),
    ("Fast middle", Some(Ramp::FastMiddle)),
    ("Speed up", Some(Ramp::SpeedUp)),
    ("Slow down", Some(Ramp::SlowDown)),
    ("Flash in", Some(Ramp::FlashIn)),
    ("Flash out", Some(Ramp::FlashOut)),
];

/// From 0.1 at the bottom to 10 at the top, with the normal speed in the middle.
fn height_of(speed: f64) -> f64 {
    (speed.log10() + 1.0) / 2.0
}

fn speed_of(height: f64) -> f64 {
    let speed = 10f64.powf(height * 2.0 - 1.0);
    // The normal speed is easy to hit.
    let speed = if (speed - 1.0).abs() < 0.04 {
        1.0
    } else {
        speed
    };
    (speed * 100.0).round() / 100.0
}

pub fn has_ramp(clip: &Clip) -> bool {
    let mut keys = clip.keyframes.iter();
    keys.any(|k| k.property == KeyframeProperty::Speed)
}

fn points_of(clip: &Clip) -> Points {
    let length = clip.duration_ms as f64;
    let end = [0.0, length].map(|at| [at / length, height_of(speed_at(clip, at))]);
    let keys = clip.keyframes.iter();
    let inside = keys
        .filter(|k| k.property == KeyframeProperty::Speed)
        .filter(|k| k.at_ms > 0 && k.at_ms < clip.duration_ms)
        .map(|k| [k.at_ms as f64 / length, height_of(k.value)]);
    let mut points = vec![end[0]];
    points.extend(inside);
    points.push(end[1]);
    points.dedup_by(|b, a| b[0] - a[0] < 0.01);
    points
}

/// Ready-made changes and a curve. The clip keeps showing the same part of its file.
#[component]
pub fn RampField() -> impl IntoView {
    let session = expect_context::<Session>();
    let toasts = expect_context::<Toasts>();
    let on = Memo::new(move |_| session.clip.with(|c| c.as_ref().is_some_and(has_ramp)));
    let points = Memo::new(move |_| {
        session
            .clip
            .with(|c| c.as_ref().map(points_of))
            .unwrap_or_default()
    });
    // While a point is moved, the clip gets longer and shorter. The curve must stay where it is.
    let shown = RwSignal::new(Points::new());
    let moving = RwSignal::new(false);
    Effect::new(move |_| {
        let points = points.get();
        if !moving.get() {
            shown.set(points);
        }
    });
    let shown = Memo::new(move |_| shown.get());
    let change = move |speeds: &[(f64, f64)], store: bool| {
        let Some(id) = session
            .clip
            .with_untracked(|c| c.as_ref().map(|c| c.id.clone()))
        else {
            return;
        };
        let command = session.stored_project(|p| set_ramp(p, &id, speeds));
        match command {
            Some(Ok(command)) if store => {
                session.apply(command);
            }
            Some(Ok(command)) => session.preview(command),
            Some(Err(e)) if store => toasts.error(e.to_string()),
            _ => {}
        }
    };
    let edit = move |(points, store): (Points, bool)| {
        let speeds: Vec<(f64, f64)> = points.iter().map(|[x, y]| (*x, speed_of(*y))).collect();
        moving.set(!store);
        change(&speeds, store);
    };
    let line = move || {
        let mut path = String::new();
        session.clip.with(|c| {
            let Some(c) = c else { return };
            for i in 0..=100 {
                let speed = speed_at(c, c.duration_ms as f64 * i as f64 / 100.0);
                let start = if i == 0 { 'M' } else { 'L' };
                path += &format!("{start}{i} {:.2}", 100.0 - height_of(speed) * 100.0);
            }
        });
        path
    };
    let range = move || {
        session.clip.with(|c| {
            let c = c.as_ref()?;
            let speeds = (0..=100).map(|i| speed_at(c, c.duration_ms as f64 * i as f64 / 100.0));
            let speeds: Vec<f64> = speeds.collect();
            let slowest = speeds.iter().copied().fold(f64::MAX, f64::min);
            let fastest = speeds.iter().copied().fold(0.0, f64::max);
            Some(format!("{slowest:.1}\u{d7} to {fastest:.1}\u{d7}"))
        })
    };
    view! {
        <p class="field-title">"Change of speed"</p>
        <div class="chips" role="group" aria-label="Change of speed">
            {RAMPS
                .map(|(name, ramp)| {
                    view! {
                        <button
                            type="button"
                            class="chip"
                            on:click=move |_| change(ramp.map_or(&[], Ramp::points), true)
                        >
                            {name}
                        </button>
                    }
                })
                .collect_view()}
        </div>
        <Show when=move || on.get()>
            <PointEditor
                label="Speed"
                points=shown
                on_change=edit
                version=Signal::derive(|| 0)
                fixed_ends=true
                class="is-wide"
            >
                <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
                    <path class="curve-grid" d="M25 0V100M50 0V100M75 0V100M0 50H100"></path>
                    <path class="curve-line master is-chosen" d=line></path>
                </svg>
            </PointEditor>
            <p class="muted">{range}". The line in the middle is the normal speed."</p>
        </Show>
    }
}
