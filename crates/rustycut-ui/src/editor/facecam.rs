//! Gives the small camera picture of a recording a part of its own in a vertical video.

use super::follow::Area;
use super::stage::follow_pointer;
use crate::session::Session;
use crate::ui::*;
use crate::work::{Running, Work};
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use rustycut::facecam::{self, FacecamPlace};
use rustycut::{Asset, AssetKind, Command, Facecam, FoundBy, Ms};
use serde_json::json;
use web_sys::{KeyboardEvent, PointerEvent};

const PLACES: [(FacecamPlace, &str); 3] = [
    (FacecamPlace::None, "No split"),
    (FacecamPlace::Top, "On top"),
    (FacecamPlace::Bottom, "At the bottom"),
];

/// Where somebody starts who cannot draw a box.
const USUAL: [f64; 4] = [0.0, 0.7, 0.25, 1.0];

/// A video in which the facecam can be marked, and a moment that is likely to show it.
#[derive(Clone, PartialEq)]
pub struct Source {
    id: String,
    name: String,
    at_ms: Ms,
}

impl Source {
    pub fn new(asset: &Asset, at_ms: Ms) -> Option<Source> {
        let video = asset.kind == AssetKind::Video && !asset.missing;
        (video && asset.width > 0 && asset.height > 0).then(|| Source {
            id: asset.id.clone(),
            name: asset.name.clone(),
            at_ms,
        })
    }
}

/// The videos that fill the picture of the open sequence.
pub fn sources_of_sequence(session: Session) -> Vec<Source> {
    let (project, sequence) = (session.project.get(), session.sequence.get());
    let mut list: Vec<Source> = Vec::new();
    for (clip, asset) in facecam::main_clips(&project, &sequence) {
        let start = clip.media().map_or(0, |m| m.source_in_ms);
        if list.iter().all(|s| s.id != asset.id) {
            list.extend(Source::new(asset, start));
        }
    }
    list
}

#[component]
fn Places(
    #[prop(into)] chosen: Signal<FacecamPlace>,
    #[prop(into)] disabled: Signal<bool>,
    #[prop(into)] choose: Callback<FacecamPlace>,
) -> impl IntoView {
    view! {
        <div class="chips" role="group" aria-label="Facecam">
            {PLACES
                .map(|(place, name)| {
                    view! {
                        <button
                            type="button"
                            class="chip"
                            aria-pressed=move || (chosen.get() == place).to_string()
                            disabled=disabled
                            on:click=move |_| choose.run(place)
                        >
                            {name}
                        </button>
                    }
                })
                .collect_view()}
        </div>
    }
}

/// The choice for videos that are about to be made.
#[component]
pub fn FacecamChoice(
    place: RwSignal<FacecamPlace>,
    #[prop(into)] sources: Signal<Vec<Source>>,
) -> impl IntoView {
    view! {
        <p class="field-title">"Facecam"</p>
        <Places chosen=place disabled=false choose=move |p| place.set(p) />
        <Show when=move || place.get() != FacecamPlace::None>
            <p class="muted">
                "The small camera picture gets a part of its own, and the game or screen fills the rest."
            </p>
            <MarkFacecam sources />
        </Show>
    }
}

/// The choice for the open sequence, if it is vertical already.
#[component]
pub fn FacecamSection() -> impl IntoView {
    let session = expect_context::<Session>();
    let sources = Memo::new(move |_| {
        let vertical = session.sequence.with(|s| s.height > s.width);
        if vertical {
            sources_of_sequence(session)
        } else {
            Vec::new()
        }
    });
    let place = Memo::new(move |_| session.sequence.with(|s| facecam::place(s)));
    let disabled = Signal::derive(move || !session.can_edit.get() || session.tool.is_running());
    let choose = move |chosen: FacecamPlace| {
        // Choosing the same side again also divides clips that were added since then.
        if chosen == FacecamPlace::None && place.get_untracked() == chosen {
            return;
        }
        let options = json!({
            "tool": "place_facecam",
            "sequence_id": session.sequence.with_untracked(|s| s.id.clone()),
            "place": chosen,
        });
        session.run_tool("Facecam", options);
    };
    view! {
        <Show when=move || sources.with(|s| !s.is_empty())>
            <section class="auto-section">
                <h2>"Facecam"</h2>
                <p class="muted">
                    "Shows the small camera picture of a recording above or below the game or screen. Apps cover the bottom with buttons, so on top is usual."
                </p>
                <Places chosen=place disabled choose />
                <MarkFacecam sources />
            </section>
        </Show>
    }
}

/// Which part of the box a pointer took hold of.
#[derive(Clone, Copy, PartialEq)]
enum Grip {
    /// Nothing, so a new box begins here.
    New,
    Whole,
    /// The corner on the right or left, and at the bottom or top.
    Corner(bool, bool),
}

const CORNERS: [(&str, bool, bool); 4] = [
    ("nw", false, false),
    ("ne", true, false),
    ("sw", false, true),
    ("se", true, true),
];

fn drag([l, t, r, b]: [f64; 4], grip: Grip, from: (f64, f64), to: (f64, f64)) -> [f64; 4] {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let between = |a: f64, b: f64| (a.min(b), a.max(b));
    let (x, y) = match grip {
        Grip::New => (between(from.0, to.0), between(from.1, to.1)),
        Grip::Whole => {
            let (dx, dy) = (dx.clamp(-l, 1.0 - r), dy.clamp(-t, 1.0 - b));
            ((l + dx, r + dx), (t + dy, b + dy))
        }
        Grip::Corner(right, lower) => {
            let side = |low: f64, high: f64, end: bool, by: f64| match end {
                true => between(low, (high + by).clamp(0.0, 1.0)),
                false => between((low + by).clamp(0.0, 1.0), high),
            };
            (side(l, r, right, dx), side(t, b, lower, dy))
        }
    };
    [x.0, y.0, x.1, y.1]
}

/// Opens a window in which the facecam of a video can be looked for or marked.
#[component]
fn MarkFacecam(#[prop(into)] sources: Signal<Vec<Source>>) -> impl IntoView {
    let session = expect_context::<Session>();
    let open = RwSignal::new(false);
    let work = Work::new();
    // Nobody could use the result any more.
    Effect::new(move |_| {
        if !open.get() && work.running().is_some() {
            work.stop();
        }
    });
    let nothing = move || !session.can_edit.get() || sources.with(Vec::is_empty);
    view! {
        <button
            type="button"
            class="button quiet wide"
            disabled=nothing
            on:click=move |_| open.set(true)
        >
            <IconView icon=Icon::People />
            "Mark the facecam"
        </button>
        <Dialog open title="Where is the facecam?">
            <Marker sources=sources.get_untracked() open work />
        </Dialog>
    }
}

#[component]
fn Marker(sources: Vec<Source>, open: RwSignal<bool>, work: Work) -> impl IntoView {
    let session = expect_context::<Session>();
    let toasts = expect_context::<Toasts>();
    let several = sources.len() > 1;
    let chosen = RwSignal::new(0);
    let names: Vec<String> = sources.iter().map(|s| s.name.clone()).collect();
    let sources = StoredValue::new(sources);
    let source = move || sources.with_value(|s| s.get(chosen.get()).cloned());
    let id = Memo::new(move |_| source().map(|s| s.id).unwrap_or_default());
    let known = move |id: &str| {
        let facecam = |p: &rustycut::Project| p.asset(id).and_then(|a| a.facecam);
        session.stored_project(facecam).flatten()
    };
    let found = RwSignal::new(None::<Facecam>);
    Effect::new(move |_| found.set(id.with(|id| known(id))));

    let video = NodeRef::<html::Video>::new();
    let at_ms = RwSignal::new(0);
    Effect::new(move |_| at_ms.set(source().map_or(0, |s| s.at_ms)));
    let show_moment = move || {
        let Some(video) = video.try_get_untracked().flatten() else {
            return;
        };
        let target = at_ms.get_untracked() as f64 / 1000.0;
        // Its end calls this again.
        if !video.seeking() && (video.current_time() - target).abs() > 0.02 {
            video.set_current_time(target);
        }
    };
    let asset = Memo::new(move |_| session.project.with(|p| id.with(|id| p.asset(id).cloned())));
    let length = move || asset.with(|a| a.as_ref().map_or(0, |a| a.duration_ms));
    let link = move || {
        let links = session.media.get();
        let link = id.with(|id| links.get(id).cloned())?;
        link.ready.then_some(link.playable)
    };
    let ratio = move || {
        let ratio = asset.with(|a| a.as_ref().map(|a| a.width as f64 / a.height.max(1) as f64));
        format!("--ratio: {:.4}", ratio.unwrap_or(16.0 / 9.0))
    };

    let surface = NodeRef::<html::Div>::new();
    let grab = move |ev: PointerEvent, grip: Option<Grip>| {
        ev.stop_propagation();
        let Some(bounds) = surface
            .get_untracked()
            .map(|e| e.get_bounding_client_rect())
        else {
            return;
        };
        let place = move |ev: &PointerEvent| {
            let share = |at: i32, from: f64, size: f64| {
                ((at as f64 - from) / size.max(1.0)).clamp(0.0, 1.0)
            };
            (
                share(ev.client_x(), bounds.left(), bounds.width()),
                share(ev.client_y(), bounds.top(), bounds.height()),
            )
        };
        let from = place(&ev);
        let before = found.get_untracked();
        let edges = before.map_or([0.0; 4], |f| f.edges());
        let [l, t, r, b] = edges;
        let inside = (l..=r).contains(&from.0) && (t..=b).contains(&from.1);
        let grip = grip.unwrap_or(match before {
            Some(_) if inside => Grip::Whole,
            _ => Grip::New,
        });
        follow_pointer(
            ev.pointer_id(),
            move |ev| {
                let area = drag(edges, grip, from, place(&ev));
                // A click is not a new box.
                let small = area[2] - area[0] < 0.02 || area[3] - area[1] < 0.02;
                let new = match grip {
                    Grip::New if small => before,
                    _ => Some(Facecam::new(area, FoundBy::Hand)),
                };
                found.try_set(new);
            },
            move |finished| {
                if !finished {
                    found.try_set(before);
                }
            },
        );
    };
    let nudge = move |ev: KeyboardEvent| {
        const STEP: f64 = 0.005;
        let (dx, dy) = match ev.key().as_str() {
            "ArrowLeft" => (-STEP, 0.0),
            "ArrowRight" => (STEP, 0.0),
            "ArrowUp" => (0.0, -STEP),
            "ArrowDown" => (0.0, STEP),
            _ => return,
        };
        ev.prevent_default();
        let grip = match ev.shift_key() {
            true => Grip::Corner(true, true),
            false => Grip::Whole,
        };
        found.update(|f| {
            let area = match f {
                Some(f) => drag(f.edges(), grip, (0.0, 0.0), (dx, dy)),
                None => USUAL,
            };
            *f = Some(Facecam::new(area, FoundBy::Hand));
        });
    };

    let search = move |_| {
        const NAME: &str = "Looking for the facecam";
        let asset_id = id.get_untracked();
        let options = json!({"tool": "mark_facecam", "asset_id": asset_id});
        work.begin(NAME);
        spawn_local(async move {
            let result = session.run_job("clip_tool", options, work).await;
            if open.try_get_untracked() != Some(true) {
                return;
            }
            match result {
                Ok(result) => {
                    let command = serde_json::from_value::<Command>(result["command"].clone());
                    let here = id.try_get_untracked().as_ref() == Some(&asset_id);
                    if let Some(facecam) = command.ok().and_then(|c| marked(&c))
                        && here
                    {
                        found.set(Some(facecam));
                    }
                }
                Err(e) => session.explain_failure(NAME, &e),
            }
        });
    };
    let store = move |facecam: Option<Facecam>| {
        let id = id.get_untracked();
        if facecam != known(&id) {
            match session.stored_project(|p| facecam::correct(p, &id, facecam)) {
                Some(Ok(command)) => {
                    if !session.apply(command) {
                        return;
                    }
                }
                Some(Err(e)) => return toasts.error(e.to_string()),
                None => return,
            }
        }
        open.set(false);
    };
    let adjusted = move || {
        let count = session
            .project
            .with(|p| id.with(|id| facecam::divided(p, id).count()));
        match count {
            0 => None,
            1 => Some("The vertical video that shows it is adjusted.".to_string()),
            n => Some(format!(
                "The {n} vertical videos that show it are adjusted."
            )),
        }
    };
    let guess = move || found.with(|f| f.is_some_and(|f| f.found_by == FoundBy::Face));
    let area = move || found.get().map(|f| Area::from_edges(f.edges()));
    view! {
        <p class="muted">
            "Draw a box around the small camera picture. Drag the box or its corners to correct it. "
            {adjusted}
        </p>
        <Show when=move || several>
            <label class="row-field">
                <span>"Video"</span>
                <select on:change=move |ev| {
                    work.stop();
                    chosen.set(event_target_value(&ev).parse().unwrap_or(0));
                }>
                    {names
                        .iter()
                        .enumerate()
                        .map(|(i, name)| view! { <option value=i.to_string()>{name.clone()}</option> })
                        .collect_view()}
                </select>
            </label>
        </Show>
        <div
            class="facecam-picture"
            style=ratio
            node_ref=surface
            tabindex="0"
            role="group"
            aria-label="Facecam. The arrow keys move the box, and together with Shift they change its size."
            on:pointerdown=move |ev| grab(ev, None)
            on:keydown=nudge
        >
            <Show when=move || link().is_some() fallback=|| view! { <span>"Preparing preview…"</span> }>
                <video
                    node_ref=video
                    preload="auto"
                    playsinline
                    disablepictureinpicture
                    crossorigin="anonymous"
                    prop:muted=true
                    src=link
                    on:loadeddata=move |_| show_moment()
                    on:seeked=move |_| show_moment()
                ></video>
            </Show>
            <div class="facecam-shade">
                <div class="picker-box" style=move || area().map(|a| a.style())></div>
            </div>
            {CORNERS
                .map(|(name, right, lower)| {
                    let style = move || {
                        let [l, t, r, b] = found.get()?.edges();
                        let (x, y) = (if right { r } else { l }, if lower { b } else { t });
                        Some(
                            format!(
                                "left: {}%; top: {}%; transform: translate(-50%, -50%)",
                                x * 100.0,
                                y * 100.0,
                            ),
                        )
                    };
                    view! {
                        <Show when=move || found.with(Option::is_some)>
                            <span
                                class=format!("handle {name}")
                                style=style
                                on:pointerdown=move |ev| grab(ev, Some(Grip::Corner(right, lower)))
                            ></span>
                        </Show>
                    }
                })
                .collect_view()}
        </div>
        <label class="row-field facecam-moment">
            <span>"Moment " {move || time_text(at_ms.get())}</span>
            <input
                type="range"
                min="0"
                max=move || length().to_string()
                step="100"
                prop:value=move || at_ms.get().to_string()
                on:input=move |ev| {
                    at_ms.set(event_target_value(&ev).parse().unwrap_or(0));
                    show_moment();
                }
            />
        </label>
        <Show when=guess>
            <p class="muted" role="status">
                "This camera picture has no clear edges, so the box is a guess around the face. Please check it."
            </p>
        </Show>
        <Running work />
        <div class="actions">
            <Show when=move || found.with(Option::is_some)>
                <button type="button" class="button quiet" on:click=move |_| store(None)>
                    "There is none"
                </button>
            </Show>
            <button
                type="button"
                class="button"
                disabled=move || work.is_running()
                on:click=search
            >
                <IconView icon=Icon::Magic />
                "Find it"
            </button>
            <button
                type="button"
                class="button primary"
                disabled=move || found.with(Option::is_none) || work.is_running()
                on:click=move |_| store(found.get_untracked())
            >
                "Done"
            </button>
        </div>
    }
}

/// The facecam in the answer of the tool, which would also adjust the sequences.
fn marked(command: &Command) -> Option<Facecam> {
    match command {
        Command::SetFacecam { facecam, .. } => *facecam,
        Command::Batch { commands, .. } => commands.iter().find_map(marked),
        _ => None,
    }
}
