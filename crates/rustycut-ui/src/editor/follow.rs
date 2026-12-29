//! Choosing something in the picture by drawing a box around it, for a clip that should follow it or
//! to hide it.

use super::stage::follow_pointer;
use crate::session::{Picking, Session};
use crate::ui::*;
use leptos::html;
use leptos::prelude::*;
use rustycut::evaluate::{animated, natural_size};
use rustycut::{AssetKind, Clip, KeyframeProperty, Ms, TrackKind};
use serde_json::json;
use web_sys::PointerEvent;

/// Smaller boxes are clicks.
const SMALLEST: f64 = 0.01;

/// Part of the canvas, from 0 to 1.
#[derive(Clone, Copy, PartialEq)]
pub struct Area {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

impl Area {
    fn between((ax, ay): (f64, f64), (bx, by): (f64, f64)) -> Area {
        Area {
            left: ax.min(bx),
            top: ay.min(by),
            width: (ax - bx).abs(),
            height: (ay - by).abs(),
        }
    }

    /// From the left, top, right and bottom edge.
    pub fn from_edges([left, top, right, bottom]: [f64; 4]) -> Area {
        Area::between((left, top), (right, bottom))
    }

    pub fn style(&self) -> String {
        format!(
            "left: {}%; top: {}%; width: {}%; height: {}%",
            self.left * 100.0,
            self.top * 100.0,
            self.width * 100.0,
            self.height * 100.0
        )
    }
}

impl Session {
    /// When the selected clip is visible together with a video that it could follow.
    fn shared_times(self) -> Vec<(Ms, Ms)> {
        let Some(clip) = self.clip.get() else {
            return Vec::new();
        };
        let project = self.project.get();
        let is_video = |c: &&Clip| {
            let asset = c.media().and_then(|m| project.asset(&m.asset_id));
            c.id != clip.id && asset.is_some_and(|a| a.kind == AssetKind::Video && !a.missing)
        };
        self.sequence.with(|s| {
            let tracks = s.tracks.iter();
            let tracks = tracks.filter(|t| t.kind == TrackKind::Visual && !t.hidden);
            let videos = tracks.flat_map(|t| &t.clips).filter(is_video);
            videos
                .map(|v| (v.start_ms.max(clip.start_ms), v.end_ms().min(clip.end_ms())))
                .filter(|(start, end)| start < end)
                .collect()
        })
    }

    /// Starts or ends choosing something in the picture.
    pub fn pick(self, purpose: Picking) {
        if self.picking.get_untracked() == Some(purpose) {
            self.picking.set(None);
            return;
        }
        self.playing.set(false);
        let times = match purpose {
            Picking::Follow => untrack(|| self.shared_times()),
            Picking::Hide => {
                let clip = self.clip.get_untracked();
                clip.map(|c| (c.start_ms, c.end_ms())).into_iter().collect()
            }
        };
        let at = self.playhead.get_untracked();
        if !times
            .iter()
            .any(|(start, end)| (*start..*end).contains(&at))
            && let Some(first) = times.iter().map(|t| t.0).min()
        {
            self.seek(first);
        }
        self.picking.set(Some(purpose));
    }

    fn picked(self, area: Area) {
        let Some(purpose) = self.picking.get_untracked() else {
            return;
        };
        self.picking.set(None);
        let (label, tool) = match purpose {
            Picking::Follow => ("Follow an object", "follow_object"),
            Picking::Hide => ("Hide something", "hide_object"),
        };
        let options = json!({
            "tool": tool,
            "clip_id": self.selected.get_untracked(),
            "at_ms": self.playhead.get_untracked(),
            "x": area.left + area.width / 2.0 - 0.5,
            "y": area.top + area.height / 2.0 - 0.5,
            "width": area.width,
            "height": area.height,
        });
        self.run_tool(label, options);
    }

    /// Where the selected clip is, if it only covers a part of the picture.
    fn own_area(self) -> Option<Area> {
        if self.picking.get() != Some(Picking::Follow) {
            return None;
        }
        let clip = self.clip.get()?;
        let (project, sequence) = (self.project.get(), self.sequence.get());
        let local = (self.playhead.get() - clip.start_ms) as f64;
        let now = |property| animated(&clip, property, local);
        let (w, h) = natural_size(&project, &sequence, &clip);
        let t = &clip.transform;
        let k = now(KeyframeProperty::Scale);
        let mut width = w * k * (1.0 - t.crop_left - t.crop_right) / sequence.width as f64;
        let mut height = h * k * (1.0 - t.crop_top - t.crop_bottom) / sequence.height as f64;
        let (mut x, mut y) = (now(KeyframeProperty::X), now(KeyframeProperty::Y));
        if let Some(mask) = clip.mask.as_ref().filter(|m| !m.invert) {
            x += mask.x * width;
            y += mask.y * height;
            width *= mask.width.min(1.0);
            height *= mask.height.min(1.0);
        }
        let area = Area {
            left: 0.5 + x - width / 2.0,
            top: 0.5 + y - height / 2.0,
            width,
            height,
        };
        let inside = area.left >= 0.0
            && area.top >= 0.0
            && area.left + width <= 1.0
            && area.top + height <= 1.0;
        (inside && width.min(height) >= SMALLEST && width.max(height) < 0.95).then_some(area)
    }
}

#[component]
pub fn FollowButton() -> impl IntoView {
    let session = expect_context::<Session>();
    let possible = Memo::new(move |_| !session.shared_times().is_empty());
    view! {
        <Show when=move || possible.get()>
            <button
                type="button"
                class="button quiet wide"
                title="Moves along with a face, a car or anything else in a video"
                aria-pressed=move || (session.picking.get() == Some(Picking::Follow)).to_string()
                disabled=move || session.tool.is_running()
                on:click=move |_| session.pick(Picking::Follow)
            >
                <IconView icon=Icon::Follow />
                "Follow an object"
            </button>
        </Show>
    }
}

/// Lies on top of the preview while the object is being chosen.
#[component]
pub fn ObjectPicker() -> impl IntoView {
    let session = expect_context::<Session>();
    Effect::new(move |before: Option<String>| {
        // It belongs to the clip for which it was opened.
        let now = session.selected.get();
        if before.is_some_and(|b| b != now) {
            session.picking.set(None);
        }
        now
    });
    let surface = NodeRef::<html::Div>::new();
    let drawn = RwSignal::new(None::<Area>);
    let own = Memo::new(move |_| session.own_area());
    let draw = move |ev: PointerEvent| {
        ev.stop_propagation();
        ev.prevent_default();
        let Some(bounds) = surface
            .get_untracked()
            .map(|e| e.get_bounding_client_rect())
        else {
            return;
        };
        let (left, top) = (bounds.left(), bounds.top());
        let (width, height) = (bounds.width().max(1.0), bounds.height().max(1.0));
        let place = move |ev: &PointerEvent| {
            (
                ((ev.client_x() as f64 - left) / width).clamp(0.0, 1.0),
                ((ev.client_y() as f64 - top) / height).clamp(0.0, 1.0),
            )
        };
        let from = place(&ev);
        follow_pointer(
            ev.pointer_id(),
            move |ev| {
                drawn.try_set(Some(Area::between(from, place(&ev))));
            },
            move |finished| {
                let area = drawn.try_get_untracked().flatten();
                drawn.try_set(None);
                let large = |a: &Area| a.width >= SMALLEST && a.height >= SMALLEST;
                if let Some(area) = area.filter(|a| finished && large(a)) {
                    session.picked(area);
                }
            },
        );
    };
    view! {
        <Show when=move || session.picking.get().is_some()>
            <div class="picker" node_ref=surface on:pointerdown=draw>
                <Show when=move || drawn.with(Option::is_none)>
                    <div class="picker-own" style=move || own.get().map(|a| a.style())></div>
                </Show>
                <div class="picker-box" style=move || drawn.get().map(|a| a.style())></div>
            </div>
        </Show>
    }
}

/// Takes the place of the controls for playing while the object is being chosen.
#[component]
pub fn PickerBar() -> impl IntoView {
    let session = expect_context::<Session>();
    let own = Memo::new(move |_| session.own_area());
    let use_own = move |_| {
        if let Some(area) = own.get_untracked() {
            session.picked(area);
        }
    };
    let request = move || match session.picking.get() {
        Some(Picking::Hide) => "Draw a box around what nobody should recognise",
        _ => "Draw a box around what it should follow",
    };
    view! {
        <div class="transport picker-bar">
            <span role="status">{request}</span>
            <Show when=move || own.with(Option::is_some)>
                <button type="button" class="button small" on:click=use_own>
                    "Use dashed box"
                </button>
            </Show>
            <button
                type="button"
                class="button small"
                on:click=move |_| session.picking.set(None)
            >
                "Cancel"
            </button>
        </div>
    }
}
