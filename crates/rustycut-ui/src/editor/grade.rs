//! Colour wheels, curves and looks from files for the selected clips.

use super::inspector::{Section, effects};
use crate::session::Session;
use leptos::html;
use leptos::prelude::*;
use rustycut::look::Smooth;
use rustycut::{AssetKind, Clip, Curves, EffectsPatch, Wheel, Wheels};
use std::f64::consts::TAU;
use wasm_bindgen::JsCast;
use web_sys::{KeyboardEvent, PointerEvent};

/// How far the point of a wheel is from its centre at the edge, as a change of the colours.
const REACH: f64 = 0.6;
/// Two points of a curve keep this distance.
const GAP: f64 = 0.01;

/// Where the point of a wheel is, from -1 to 1. Red is on the right, green and blue follow
/// clockwise.
fn place_of(wheel: Wheel) -> (f64, f64) {
    let level = level_of(wheel);
    let sum = |part: fn(f64) -> f64| -> f64 {
        let parts = wheel.iter().enumerate();
        parts
            .map(|(i, v)| (v - level) * part(i as f64 * TAU / 3.0))
            .sum()
    };
    let k = 2.0 / 3.0 / REACH;
    (sum(f64::cos) * k, sum(f64::sin) * k)
}

/// The brightness of a wheel.
fn level_of(wheel: Wheel) -> f64 {
    wheel.iter().sum::<f64>() / 3.0
}

fn wheel_at((x, y): (f64, f64), level: f64) -> Wheel {
    let far = x.hypot(y).max(1.0);
    [0, 1, 2].map(|i| {
        let angle = i as f64 * TAU / 3.0;
        let v = level + (x * angle.cos() + y * angle.sin()) / far * REACH;
        // Nobody needs more digits, and they would make the project file longer.
        (v.clamp(-1.0, 1.0) * 1000.0).round() / 1000.0
    })
}

fn change(session: Session, store: bool, patch: impl Fn(&Clip) -> EffectsPatch) {
    if let Some(command) = session.for_selected(|c| effects(c, patch(c))) {
        if store {
            session.apply(command);
        } else {
            session.preview(command);
        }
    }
}

type Part = (&'static str, fn(&mut Wheels) -> &mut Wheel);

const WHEELS: [Part; 3] = [
    ("Shadows", |w| &mut w.lift),
    ("Midtones", |w| &mut w.gamma),
    ("Highlights", |w| &mut w.gain),
];

#[component]
pub fn GradeFields() -> impl IntoView {
    view! {
        <LutField />
        <Section title="Colour wheels" open=false>
            <div class="wheels">
                {WHEELS.map(|part| view! { <WheelField part /> }).collect_view()}
            </div>
        </Section>
        <Section title="Curves" open=false>
            <CurveField />
        </Section>
    }
}

#[component]
fn WheelField(part: Part) -> impl IntoView {
    let session = expect_context::<Session>();
    let (name, find) = part;
    let node = NodeRef::<html::Div>::new();
    let wheel = Memo::new(move |_| {
        session.clip.with(|c| {
            let mut wheels = c.as_ref().map(|c| c.effects.wheels.clone());
            wheels.as_mut().map_or([0.0; 3], |w| *find(w))
        })
    });
    let set = move |new: Wheel, store: bool| {
        change(session, store, |c| {
            let mut wheels = c.effects.wheels.clone();
            *find(&mut wheels) = new;
            EffectsPatch {
                wheels: Some(wheels),
                ..Default::default()
            }
        });
    };
    let dragging = RwSignal::new(false);
    let point = move |ev: &PointerEvent| {
        let r = node.get_untracked()?.get_bounding_client_rect();
        let x = (ev.client_x() as f64 - r.left()) / r.width() * 2.0 - 1.0;
        let y = (ev.client_y() as f64 - r.top()) / r.height() * 2.0 - 1.0;
        Some(wheel_at((x, y), level_of(wheel.get_untracked())))
    };
    let press = move |ev: PointerEvent| {
        if ev.button() != 0 {
            return;
        }
        ev.prevent_default();
        if let Some(element) = node.get_untracked() {
            let _ = element.set_pointer_capture(ev.pointer_id());
            let _ = element.focus();
        }
        dragging.set(true);
        if let Some(new) = point(&ev) {
            set(new, false);
        }
    };
    let drag = move |ev: PointerEvent| {
        if dragging.get_untracked()
            && let Some(new) = point(&ev)
        {
            set(new, false);
        }
    };
    let release = move |ev: PointerEvent| {
        if dragging.get_untracked() {
            dragging.set(false);
            if let Some(new) = point(&ev) {
                set(new, true);
            }
        }
    };
    let key = move |ev: KeyboardEvent| {
        let (dx, dy) = match ev.key().as_str() {
            "ArrowLeft" => (-1.0, 0.0),
            "ArrowRight" => (1.0, 0.0),
            "ArrowUp" => (0.0, -1.0),
            "ArrowDown" => (0.0, 1.0),
            _ => return,
        };
        ev.prevent_default();
        ev.stop_propagation();
        let step = if ev.shift_key() { 0.1 } else { 0.02 };
        let now = wheel.get_untracked();
        let (x, y) = place_of(now);
        set(
            wheel_at((x + dx * step, y + dy * step), level_of(now)),
            true,
        );
    };
    let level = move |ev, store: bool| {
        if let Ok(v) = event_target_value(&ev).parse::<f64>() {
            set(wheel_at(place_of(wheel.get_untracked()), v / 100.0), store);
        }
    };
    let spoken = move || {
        let [r, g, b] = wheel.get().map(|v| (v * 100.0).round());
        format!("red {r}, green {g}, blue {b}")
    };
    view! {
        <div class="wheel-field">
            <span>{name}</span>
            <div
                class="wheel"
                node_ref=node
                role="slider"
                tabindex="0"
                aria-label=format!("Colour of the {}", name.to_lowercase())
                aria-valuetext=spoken
                aria-valuenow=move || (level_of(wheel.get()) * 100.0).round().to_string()
                title="Drag to add a colour. Double-click to reset."
                on:pointerdown=press
                on:pointermove=drag
                on:pointerup=release
                on:pointercancel=move |_| {
                    dragging.set(false);
                    session.cancel_preview();
                }
                on:dblclick=move |_| set([0.0; 3], true)
                on:keydown=key
            >
                <span
                    class="wheel-point"
                    style:left=move || format!("{}%", 50.0 + place_of(wheel.get()).0 * 50.0)
                    style:top=move || format!("{}%", 50.0 + place_of(wheel.get()).1 * 50.0)
                ></span>
            </div>
            <input
                type="range"
                min="-100"
                max="100"
                step="1"
                aria-label=format!("Brightness of the {}", name.to_lowercase())
                prop:value=move || (level_of(wheel.get()) * 100.0).to_string()
                on:input=move |ev| level(ev, false)
                on:change=move |ev| level(ev, true)
            />
        </div>
    }
}

type Points = Vec<[f64; 2]>;
type Line = (&'static str, &'static str, fn(&mut Curves) -> &mut Points);

const LINES: [Line; 4] = [
    ("All", "master", |c| &mut c.master),
    ("Red", "red", |c| &mut c.red),
    ("Green", "green", |c| &mut c.green),
    ("Blue", "blue", |c| &mut c.blue),
];

#[component]
fn CurveField() -> impl IntoView {
    let session = expect_context::<Session>();
    let node = NodeRef::<html::Div>::new();
    let chosen = RwSignal::new(0usize);
    let curves = Memo::new(move |_| {
        session
            .clip
            .with(|c| c.as_ref().map(|c| c.effects.curves.clone()))
            .unwrap_or_default()
    });
    let points_of = |curves: &Curves, line: usize| -> Points {
        let points = LINES[line].2(&mut curves.clone()).clone();
        if points.is_empty() {
            vec![[0.0, 0.0], [1.0, 1.0]]
        } else {
            points
        }
    };
    let points = Memo::new(move |_| curves.with(|c| points_of(c, chosen.get())));
    let set = move |mut new: Points, store: bool| {
        for v in new.iter_mut().flatten() {
            *v = (*v * 1000.0).round() / 1000.0;
        }
        if new == [[0.0, 0.0], [1.0, 1.0]] {
            new.clear();
        }
        change(session, store, |c| {
            let mut curves = c.effects.curves.clone();
            *LINES[chosen.get_untracked()].2(&mut curves) = new.clone();
            EffectsPatch {
                curves: Some(curves),
                ..Default::default()
            }
        });
    };
    let path = |points: &Points| {
        let line = Smooth::new(points);
        let mut path = String::new();
        for i in 0..=64 {
            let x = i as f64 / 64.0;
            let start = if i == 0 { 'M' } else { 'L' };
            path += &format!("{start}{:.2} {:.2}", x * 100.0, 100.0 - line.at(x) * 100.0);
        }
        path
    };
    // The point that is moved, and all points before it was.
    let held = StoredValue::new(None::<(usize, Points)>);
    let selected = RwSignal::new(None::<usize>);
    let at = move |ev: &PointerEvent| {
        let r = node.get_untracked()?.get_bounding_client_rect();
        let x = (ev.client_x() as f64 - r.left()) / r.width();
        let y = 1.0 - (ev.client_y() as f64 - r.top()) / r.height();
        Some([x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)])
    };
    let moved = move |i: usize, points: &Points, [x, y]: [f64; 2]| {
        let mut new = points.clone();
        let from = if i > 0 { points[i - 1][0] + GAP } else { 0.0 };
        let to = points.get(i + 1).map_or(1.0, |p| p[0] - GAP);
        new[i] = [x.clamp(from.min(to), to.max(from)), y.clamp(0.0, 1.0)];
        new
    };
    let press = move |ev: PointerEvent| {
        let Some([x, y]) = at(&ev).filter(|_| ev.button() == 0) else {
            return;
        };
        ev.prevent_default();
        if let Some(element) = node.get_untracked() {
            let _ = element.set_pointer_capture(ev.pointer_id());
            let _ = element.focus();
        }
        let mut now = points.get_untracked();
        let near = |p: &[f64; 2]| (p[0] - x).hypot(p[1] - y);
        let closest = (0..now.len()).min_by(|a, b| near(&now[*a]).total_cmp(&near(&now[*b])));
        let i = match closest.filter(|i| near(&now[*i]) < 0.07) {
            Some(i) => i,
            None => {
                let i = now.partition_point(|p| p[0] < x);
                let free = |p: Option<&[f64; 2]>| p.is_none_or(|p| (p[0] - x).abs() >= GAP);
                if now.len() >= 16 || !free(i.checked_sub(1).map(|i| &now[i])) || !free(now.get(i))
                {
                    return;
                }
                now.insert(i, [x, y]);
                set(now.clone(), false);
                i
            }
        };
        selected.set(Some(i));
        held.set_value(Some((i, now)));
    };
    let drag = move |ev: PointerEvent| {
        if let (Some((i, points)), Some(to)) = (held.get_value(), at(&ev)) {
            set(moved(i, &points, to), false);
        }
    };
    let release = move |ev: PointerEvent| {
        if let (Some((i, points)), Some(to)) = (held.get_value(), at(&ev)) {
            held.set_value(None);
            set(moved(i, &points, to), true);
        }
    };
    let remove = move || {
        let mut now = points.get_untracked();
        if let Some(i) = selected.get_untracked().filter(|i| *i < now.len())
            && now.len() > 2
        {
            now.remove(i);
            selected.set(None);
            set(now, true);
        }
    };
    let key = move |ev: KeyboardEvent| {
        let step = if ev.shift_key() { 0.05 } else { 0.01 };
        let (dx, dy) = match ev.key().as_str() {
            "Delete" | "Backspace" => {
                ev.prevent_default();
                ev.stop_propagation();
                return remove();
            }
            "ArrowLeft" => (-step, 0.0),
            "ArrowRight" => (step, 0.0),
            "ArrowUp" => (0.0, step),
            "ArrowDown" => (0.0, -step),
            _ => return,
        };
        ev.prevent_default();
        ev.stop_propagation();
        let now = points.get_untracked();
        let i = selected.get_untracked().unwrap_or(0).min(now.len() - 1);
        selected.set(Some(i));
        let [x, y] = now[i];
        set(moved(i, &now, [x + dx, y + dy]), true);
    };
    view! {
        <div class="chips" role="group" aria-label="Curve">
            {LINES
                .iter()
                .enumerate()
                .map(|(i, (name, ..))| {
                    view! {
                        <button
                            type="button"
                            class="chip"
                            aria-pressed=move || (chosen.get() == i).to_string()
                            on:click=move |_| {
                                chosen.set(i);
                                selected.set(None);
                            }
                        >
                            {*name}
                        </button>
                    }
                })
                .collect_view()}
        </div>
        <div
            class="curve"
            node_ref=node
            role="application"
            tabindex="0"
            aria-label="Curve. Arrow keys move the selected point, Delete removes it."
            on:pointerdown=press
            on:pointermove=drag
            on:pointerup=release
            on:pointercancel=move |_| {
                held.set_value(None);
                session.cancel_preview();
            }
            on:dblclick=move |_| remove()
            on:keydown=key
        >
            <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
                <path class="curve-grid" d="M25 0V100M50 0V100M75 0V100M0 25H100M0 50H100M0 75H100M0 100L100 0"></path>
                {LINES
                    .iter()
                    .enumerate()
                    .map(|(i, (_, color, _))| {
                        let line = move || curves.with(|c| path(&points_of(c, i)));
                        let hidden = move || {
                            chosen.get() != i
                                && curves.with(|c| LINES[i].2(&mut c.clone()).is_empty())
                        };
                        view! {
                            <path
                                class=format!("curve-line {color}")
                                class:is-chosen=move || chosen.get() == i
                                class:is-hidden=hidden
                                d=line
                            ></path>
                        }
                    })
                    .collect_view()}
            </svg>
            {move || {
                points
                    .get()
                    .into_iter()
                    .enumerate()
                    .map(|(i, [x, y])| {
                        view! {
                            <span
                                class="curve-point"
                                class:is-selected=move || selected.get() == Some(i)
                                style:left=format!("{}%", x * 100.0)
                                style:top=format!("{}%", 100.0 - y * 100.0)
                            ></span>
                        }
                    })
                    .collect_view()
            }}
        </div>
        <div class="button-row">
            <button
                type="button"
                class="button small"
                disabled=move || curves.with(|c| *c == Curves::default())
                on:click=move |_| {
                    selected.set(None);
                    change(
                        session,
                        true,
                        |_| EffectsPatch {
                            curves: Some(Curves::default()),
                            ..Default::default()
                        },
                    );
                }
            >
                "Reset curves"
            </button>
        </div>
        <p class="muted">"Click to add a point, double-click to remove it."</p>
    }
}

/// Chooses one of the `.cube` files in the project.
#[component]
fn LutField() -> impl IntoView {
    let session = expect_context::<Session>();
    let files = Memo::new(move |_| {
        session.project.with(|p| {
            let looks = p.assets.iter().filter(|a| a.kind == AssetKind::Lut);
            looks
                .map(|a| (a.id.clone(), a.name.clone(), a.missing))
                .collect::<Vec<_>>()
        })
    });
    let value = Memo::new(move |_| {
        session
            .clip
            .with(|c| c.as_ref().map(|c| c.effects.lut.clone()))
            .unwrap_or_default()
    });
    let strength = Memo::new(move |_| {
        session
            .clip
            .with(|c| c.as_ref().map_or(1.0, |c| c.effects.lut_strength))
    });
    let choose = move |ev| {
        let lut = event_target_value(&ev);
        change(session, true, |_| EffectsPatch {
            lut: Some(lut.clone()),
            ..Default::default()
        });
    };
    let set_strength = move |ev: web_sys::Event, store: bool| {
        let input: web_sys::HtmlInputElement = ev.target().expect("an input").unchecked_into();
        if let Ok(v) = input.value().replace(',', ".").trim().parse::<f64>() {
            change(session, store, |_| EffectsPatch {
                lut_strength: Some((v / 100.0).clamp(0.0, 1.0)),
                ..Default::default()
            });
        }
    };
    let percent = move || format!("{}", (strength.get() * 100.0).round());
    view! {
        <Show
            when=move || files.with(|f| !f.is_empty())
            fallback=|| {
                view! {
                    <p class="muted">
                        "To use a finished look (LUT), add its .cube file under Media."
                    </p>
                }
            }
        >
            <label class="row-field">
                <span>"LUT"</span>
                <select on:change=choose>
                    <option value="" selected=move || value.with(String::is_empty)>
                        "None"
                    </option>
                    {move || {
                        files
                            .get()
                            .into_iter()
                            .map(|(id, name, missing)| {
                                let own = id.clone();
                                view! {
                                    <option
                                        value=id
                                        selected=move || value.with(|v| *v == own)
                                        disabled=missing
                                    >
                                        {name}
                                    </option>
                                }
                            })
                            .collect_view()
                    }}
                </select>
            </label>
            <Show when=move || value.with(|v| !v.is_empty())>
                <div class="number">
                    <label>
                        <span>"LUT strength"</span>
                        <input
                            type="range"
                            min="0"
                            max="100"
                            step="1"
                            prop:value=percent
                            on:input=move |ev| set_strength(ev, false)
                            on:change=move |ev| set_strength(ev, true)
                        />
                    </label>
                    <input
                        type="text"
                        inputmode="decimal"
                        aria-label="LUT strength in %"
                        prop:value=percent
                        on:change=move |ev| set_strength(ev, true)
                    />
                    <span class="unit" aria-hidden="true">
                        "%"
                    </span>
                </div>
            </Show>
        </Show>
    }
}
