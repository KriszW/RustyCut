//! The timeline: tracks, clips, trimming and the playhead.

use super::menu::{Menus, Target};
use super::stage::follow_pointer;
use crate::session::Session;
use crate::ui::*;
use leptos::html;
use leptos::prelude::*;
use rustycut::cameras::{camera_of, cameras};
use rustycut::evaluate::{local_at, played};
use rustycut::{
    AssetKind, Clip, ClipContent, Command, Marker, Ms, Project, Sequence, Track, TrackKind,
    TrackRole, arrange,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use wasm_bindgen::JsCast;
use web_sys::{MouseEvent, PointerEvent};

const ROW: f64 = 52.0;
/// Height of the ruler above the tracks.
const RULER: i32 = 26;
/// Clips snap to the playhead and to each other within this many pixels.
const SNAP: f64 = 8.0;
const MIN_CLIP: Ms = 100;
/// Milliseconds per value of a waveform.
const PEAK_MS: f64 = 20.0;

/// The rectangle that is being drawn to select clips, in window coordinates.
#[derive(Clone, Copy)]
struct Marquee(RwSignal<Option<[f64; 4]>>);

/// The times between which clips are drawn. A long video has thousands of clips, but only a few of
/// them are on the screen.
#[derive(Clone, Copy)]
struct Drawn(Memo<(Ms, Ms)>);

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Whole,
    Start,
    End,
}

/// Tracks from top to bottom: the topmost layer of the picture first, sound at the end.
fn display_order(sequence: &Sequence) -> Vec<usize> {
    let mut rows: Vec<usize> = (0..sequence.tracks.len()).rev().collect();
    rows.sort_by_key(|&i| sequence.tracks[i].kind == TrackKind::Audio);
    rows
}

#[component]
pub fn Timeline() -> impl IntoView {
    let session = expect_context::<Session>();
    // Pixels per second.
    let zoom = RwSignal::new(60.0f64);
    let scroller = NodeRef::<html::Div>::new();
    let marquee = RwSignal::new(None);
    provide_context(Marquee(marquee));
    // Scroll position and width of the visible part in pixels.
    let visible = RwSignal::new((0.0, 1000.0));
    let look = move || {
        if let Some(s) = scroller.get_untracked() {
            visible.set((s.scroll_left() as f64, s.client_width() as f64));
        }
    };
    let height = RwSignal::new(0);
    observe_size(scroller, move |s| {
        if height.try_set(s.client_height()).is_none() {
            look();
        }
    });
    // On a phone, an open panel leaves room for one track, which should be the one in use.
    Effect::new(move |_| {
        let (selected, height) = (session.selected.get(), height.get());
        let row = session.sequence.with_untracked(|s| {
            let holds = |&i: &usize| s.tracks[i].clips.iter().any(|c| c.id == selected);
            display_order(s).iter().position(holds)
        });
        if let (Some(row), Some(s)) = (row, scroller.get_untracked()) {
            // The ruler covers what is scrolled away.
            let (top, room) = (row as i32 * ROW as i32, height - RULER - ROW as i32);
            let scrolled = s.scroll_top();
            if top < scrolled || top > scrolled + room {
                s.set_scroll_top(if top < scrolled {
                    top
                } else {
                    top - room.max(0)
                });
            }
        }
    });
    // One screen more on each side. It moves in whole screens, so scrolling rarely changes it.
    let drawn = Memo::new(move |_| {
        let (left, width) = visible.get();
        let width = f64::max(width, 200.0);
        let screen = (left / width).floor();
        let time = |screen: f64| (screen * width / zoom.get() * 1000.0) as Ms;
        (time(screen - 1.0).max(0), time(screen + 3.0))
    });
    provide_context(Drawn(drawn));
    let width = move || {
        let length = session.sequence.with(|s| s.duration_ms());
        (length as f64 / 1000.0 + 20.0) * zoom.get()
    };
    let tracks = Memo::new(move |_| {
        session.sequence.with(|s| {
            let rows = display_order(s).into_iter();
            rows.map(|i| s.tracks[i].id.clone()).collect::<Vec<_>>()
        })
    });
    let seek_to = move |ev: &PointerEvent| {
        let Some(ruler) = document().query_selector(".ruler").ok().flatten() else {
            return;
        };
        let x = ev.client_x() as f64 - ruler.get_bounding_client_rect().left();
        session.seek((x / zoom.get_untracked() * 1000.0) as Ms);
    };
    let scrub = move |ev: PointerEvent| {
        ev.prevent_default();
        session.playing.set(false);
        seek_to(&ev);
        follow_pointer(ev.pointer_id(), move |ev| seek_to(&ev), |_| {});
    };
    // Keep the playhead visible while playing.
    Effect::new(move |_| {
        let x = session.playhead.get() as f64 / 1000.0 * zoom.get();
        if let (true, Some(s)) = (session.playing.get(), scroller.get_untracked()) {
            let left = s.scroll_left() as f64;
            let visible = s.client_width() as f64 - 180.0;
            if x < left || x > left + visible * 0.9 {
                s.set_scroll_left((x - visible * 0.1) as i32);
            }
        }
    });
    let ticks = move || {
        let step = [0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 300.0, 600.0]
            .into_iter()
            .find(|s| s * zoom.get() >= 70.0)
            .unwrap_or(1800.0);
        let (from, to) = drawn.get();
        let end = (to as f64 / 1000.0).min(width() / zoom.get());
        ((from as f64 / 1000.0 / step) as usize..=(end / step) as usize)
            .map(|i| {
                let seconds = i as f64 * step;
                view! {
                    <span style:left=format!("{}px", seconds * zoom.get())>
                        {time_text((seconds * 1000.0) as Ms)}
                    </span>
                }
            })
            .collect_view()
    };
    let position = move |ms: Ms| format!("{}px", ms as f64 / 1000.0 * zoom.get());
    let others = move || {
        let id = session.sequence.with(|s| s.id.clone());
        session
            .members
            .get()
            .into_iter()
            .filter(|m| m.presence.sequence_id == id)
            .map(|m| {
                view! {
                    <div
                        class="their-playhead"
                        style:left=position(m.presence.playhead_ms)
                        style:background-color=m.color.clone()
                    >
                        <span style:background-color=m.color.clone()>{m.name}</span>
                    </div>
                }
            })
            .collect_view()
    };
    let slider_label = "Timeline zoom";

    view! {
        <section class="timeline" aria-label="Timeline" on:pointerdown:capture=finish_typing>
            <Toolbar />
            <div class="timeline-zoom">
                <IconButton
                    icon=Icon::ZoomOut
                    label="Zoom out"
                    on_press=move |()| zoom.update(|z| *z = (*z / 1.5).max(2.0))
                />
                <input
                    type="range"
                    aria-label=slider_label
                    min="0.7"
                    max="6.2"
                    step="0.05"
                    prop:value=move || zoom.get().ln().to_string()
                    on:input=move |ev| {
                        if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                            zoom.set(v.exp());
                        }
                    }
                />
                <IconButton
                    icon=Icon::ZoomIn
                    label="Zoom in"
                    on_press=move |()| zoom.update(|z| *z = (*z * 1.5).min(500.0))
                />
            </div>
            <div class="timeline-scroll" node_ref=scroller on:scroll=move |_| look()>
                <div class="timeline-content" style:width=move || format!("calc(var(--track-head) + {}px)", width())>
                    <div class="ruler-row">
                        <div class="track-head corner"></div>
                        <div class="ruler" on:pointerdown=scrub>
                            {ticks}
                            <For
                                each=move || session.sequence.with(|s| s.markers.clone())
                                key=|m| m.id.clone()
                                let:marker
                            >
                                <MarkerFlag id=marker.id zoom />
                            </For>
                        </div>
                    </div>
                    <For each=move || tracks.get() key=|t| t.clone() let:id>
                        <TrackRow id zoom />
                    </For>
                    <div class="playhead-area">
                        {others}
                        <div
                            class="playhead"
                            style:left=move || position(session.playhead.get())
                            on:pointerdown=scrub
                        ></div>
                    </div>
                </div>
            </div>
            {move || {
                marquee
                    .get()
                    .map(|[left, top, width, height]| {
                        view! {
                            <div
                                class="marquee"
                                style=format!(
                                    "left: {left}px; top: {top}px; width: {width}px; height: {height}px",
                                )
                            ></div>
                        }
                    })
            }}
        </section>
    }
}

/// A marker on the ruler. It can be dragged; a click opens its menu.
#[component]
fn MarkerFlag(id: String, zoom: RwSignal<f64>) -> impl IntoView {
    let session = expect_context::<Session>();
    let menus = expect_context::<Menus>();
    let id = StoredValue::new(id);
    let marker = Memo::new(move |_| {
        session.sequence.with(|s| {
            let mut markers = s.markers.iter();
            markers.find(|m| id.with_value(|id| m.id == *id)).cloned()
        })
    });
    let get = move |f: fn(&Marker) -> String| {
        move || marker.with(|m| m.as_ref().map(f).unwrap_or_default())
    };
    let left = move || {
        let at = marker.with(|m| m.as_ref().map_or(0, |m| m.at_ms));
        format!("{}px", at as f64 / 1000.0 * zoom.get())
    };
    let press = move |ev: PointerEvent| {
        if ev.button() != 0 {
            return;
        }
        ev.prevent_default();
        ev.stop_propagation();
        let Some(marker) = marker.get_untracked() else {
            return;
        };
        let from = ev.client_x() as f64;
        let button = ev.current_target();
        let latest = Rc::new(RefCell::new(None::<Command>));
        let result = latest.clone();
        let sequence = session.sequence.get_untracked();
        let points = snap_points(&sequence, session.playhead.get_untracked(), &[]);
        follow_pointer(
            ev.pointer_id(),
            move |ev| {
                let moved = ev.client_x() as f64 - from;
                let per_ms = zoom.get_untracked() / 1000.0;
                if latest.borrow().is_none() && moved.abs() < 4.0
                    || !session.can_edit.get_untracked()
                {
                    return;
                }
                let wanted = (marker.at_ms + (moved / per_ms) as Ms).max(0);
                // Its own old place would hold it back.
                let near = snap(&points, wanted, (SNAP / per_ms) as Ms);
                let command = Command::UpdateMarker {
                    marker_id: marker.id.clone(),
                    at_ms: Some(near.filter(|p| *p != marker.at_ms).unwrap_or(wanted)),
                    label: None,
                    color: None,
                };
                session.preview(command.clone());
                latest.replace(Some(command));
            },
            move |finished| match result.take() {
                Some(command) if finished => {
                    session.apply(command);
                }
                Some(_) => session.cancel_preview(),
                None => {
                    session.seek(marker.at_ms);
                    menus.show_at(Target::Marker(id.get_value()), button);
                }
            },
        );
    };
    view! {
        <button
            type="button"
            class="marker"
            style:left=left
            style:color=get(|m| m.color.clone())
            title=get(|m| m.label.clone())
            aria-label=move || format!("Marker {}", get(|m| m.label.clone())())
            on:pointerdown=press
            on:keydown=move |ev| {
                if ev.key() == "Enter" || ev.key() == " " {
                    ev.prevent_default();
                    ev.stop_propagation();
                    menus.show_at(Target::Marker(id.get_value()), ev.current_target());
                }
            }
        >
            <IconView icon=Icon::Marker />
        </button>
    }
}

#[component]
fn Toolbar() -> impl IntoView {
    let menus = expect_context::<Menus>();
    let session = expect_context::<Session>();
    let locked = move || !session.can_edit.get();
    let no_clip = Signal::derive(move || locked() || session.clip.with(Option::is_none));
    let add_track = move |kind: TrackKind| {
        let sequence = session.sequence.get_untracked();
        let count = sequence
            .tracks
            .iter()
            .filter(|t| t.is_counted(kind))
            .count();
        let name = match kind {
            TrackKind::Visual => "Overlay",
            TrackKind::Audio => "Audio",
        };
        session.apply(Command::AddTrack {
            sequence_id: sequence.id.clone(),
            track: Track::new(format!("{name} {}", count + 1), kind),
            index: None,
        });
    };
    view! {
        <div class="toolbar" role="toolbar" aria-label="Edit">
            <IconButton
                icon=Icon::Undo
                label="Undo (Ctrl+Z)"
                on_press=move |()| session.undo()
                disabled=Signal::derive(move || !session.can_undo())
            />
            <IconButton
                icon=Icon::Redo
                label="Redo (Ctrl+Shift+Z)"
                on_press=move |()| session.redo()
                disabled=Signal::derive(move || !session.can_redo())
            />
            <span class="separator"></span>
            <IconButton
                icon=Icon::Split
                label="Split at the playhead (S)"
                on_press=move |()| session.split()
                disabled=Signal::derive(locked)
            />
            <IconButton
                icon=Icon::TrimStart
                label="Cut off everything before the playhead (Q)"
                on_press=move |()| session.trim_to_playhead(true)
                disabled=Signal::derive(locked)
            />
            <IconButton
                icon=Icon::TrimEnd
                label="Cut off everything after the playhead (W)"
                on_press=move |()| session.trim_to_playhead(false)
                disabled=Signal::derive(locked)
            />
            <IconButton
                icon=Icon::Copy
                label="Duplicate (Ctrl+D)"
                on_press=move |()| session.duplicate()
                disabled=no_clip
            />
            <IconButton
                icon=Icon::Delete
                label="Delete (Del). With Shift, the gap is closed"
                on_press=move |()| session.delete(false)
                disabled=no_clip
            />
            <IconButton
                icon=Icon::Marker
                label="Add a marker at the playhead (M)"
                on_press=move |()| session.add_marker()
                disabled=Signal::derive(locked)
            />
            <button
                type="button"
                class="icon-button"
                title="More for the selected clips"
                aria-label="More for the selected clips"
                aria-haspopup="menu"
                on:click=move |ev| menus.show_at(Target::Clips, ev.current_target())
            >
                <IconView icon=Icon::More />
            </button>
            <span class="separator"></span>
            <button
                type="button"
                class="button quiet small"
                disabled=locked
                on:click=move |_| add_track(TrackKind::Visual)
            >
                <IconView icon=Icon::Add />
                "Overlay track"
            </button>
            <button
                type="button"
                class="button quiet small"
                disabled=locked
                on:click=move |_| add_track(TrackKind::Audio)
            >
                <IconView icon=Icon::Add />
                "Audio track"
            </button>
            <Show when=move || session.working.get().is_some()>
                <span class="working" role="status">
                    <progress
                        max="100"
                        value=move || session.work_progress.get().unwrap_or(0)
                        aria-label="Progress"
                    ></progress>
                    {move || session.working.get().unwrap_or_default()}
                    "?"
                </span>
            </Show>
        </div>
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Switch {
    Mute,
    Hide,
    Lock,
}

#[component]
fn TrackRow(id: String, zoom: RwSignal<f64>) -> impl IntoView {
    let session = expect_context::<Session>();
    let menus = expect_context::<Menus>();
    let marquee = expect_context::<Marquee>();
    let Drawn(drawn) = expect_context();
    let id = StoredValue::new(id);
    let track = Memo::new(move |_| {
        session
            .sequence
            .with(|s| id.with_value(|id| s.track(id).cloned()))
            .unwrap_or_else(|| Track::new("", TrackKind::Visual))
    });
    let toggle = move |switch: Switch| {
        let (muted, hidden, locked) = track.with_untracked(|t| (t.muted, t.hidden, t.locked));
        session.apply(Command::UpdateTrack {
            track_id: id.get_value(),
            name: None,
            muted: (switch == Switch::Mute).then_some(!muted),
            hidden: (switch == Switch::Hide).then_some(!hidden),
            locked: (switch == Switch::Lock).then_some(!locked),
        });
    };
    let is_audio = Memo::new(move |_| track.with(|t| t.kind == TrackKind::Audio));
    let name = Memo::new(move |_| track.with(|t| t.name.clone()));
    let flag = move |f: fn(&Track) -> bool| Signal::derive(move || track.with(f));
    let icon = move |f: fn(&Track) -> bool, on: Icon, off: Icon| {
        Signal::derive(move || if track.with(f) { on } else { off })
    };
    let label = move |verb: &'static str| Signal::derive(move || format!("{verb} {}", name.get()));
    let clips = move || {
        let (from, to) = drawn.get();
        track.with(|t| {
            let clips = t.between(from, to).iter();
            clips.map(|c| c.id.clone()).collect::<Vec<_>>()
        })
    };
    let drop = move |ev: web_sys::DragEvent| {
        ev.prevent_default();
        let asset = ev
            .data_transfer()
            .and_then(|d| d.get_data("text/plain").ok());
        let Some(asset) = asset else { return };
        let Some(row) = ev.current_target() else {
            return;
        };
        let row: web_sys::Element = wasm_bindgen::JsCast::unchecked_into(row);
        let x = ev.client_x() as f64 - row.get_bounding_client_rect().left();
        let at = (x / zoom.get_untracked() * 1000.0) as Ms;
        super::library::add_asset_to_track(session, &asset, &id.get_value(), at);
    };
    view! {
        <div
            class="track"
            class:audio=is_audio
            class:locked=flag(|t| t.locked)
            class:camera-source=flag(|t| t.role == TrackRole::Camera)
        >
            <div class="track-head">
                <button
                    type="button"
                    class="track-name"
                    title=move || format!("{}: rename, move, delete", name.get())
                    aria-haspopup="menu"
                    on:click=move |ev| {
                        menus.show_at(Target::Track(id.get_value()), ev.current_target());
                    }
                >
                    {name}
                </button>
                <Show when=move || !is_audio.get()>
                    <IconButton
                        icon=icon(|t| t.hidden, Icon::Hidden, Icon::Visible)
                        label=label("Hide")
                        pressed=flag(|t| t.hidden)
                        on_press=move |()| toggle(Switch::Hide)
                    />
                </Show>
                <IconButton
                    icon=icon(|t| t.muted, Icon::Muted, Icon::Sound)
                    label=label("Mute")
                    pressed=flag(|t| t.muted)
                    on_press=move |()| toggle(Switch::Mute)
                />
                <IconButton
                    icon=icon(|t| t.locked, Icon::Lock, Icon::Unlocked)
                    label=label("Lock")
                    pressed=flag(|t| t.locked)
                    on_press=move |()| toggle(Switch::Lock)
                />
            </div>
            <div
                class="track-clips"
                on:pointerdown=move |ev| select_area(session, marquee, &ev)
                on:contextmenu=move |ev: MouseEvent| {
                    ev.prevent_default();
                    menus.show(Target::Clips, ev.client_x() as f64, ev.client_y() as f64);
                }
                on:dragover=|ev| ev.prevent_default()
                on:drop=drop
            >
                <For each=clips key=|c| c.clone() let:clip_id>
                    <ClipBlock id=clip_id track zoom />
                </For>
            </div>
        </div>
    }
}

#[component]
fn ClipBlock(id: String, track: Memo<Track>, zoom: RwSignal<f64>) -> impl IntoView {
    let session = expect_context::<Session>();
    let id = StoredValue::new(id);
    let clip = Memo::new(move |_| {
        track.with(|t| id.with_value(|id| t.clips.iter().find(|c| c.id == *id).cloned()))
    });
    let asset = Memo::new(move |_| {
        let project = session.project.get();
        clip.with(|c| project.asset(&c.as_ref()?.media()?.asset_id).cloned())
    });
    let label = Memo::new(move |_| {
        let project = session.project.get();
        let camera = |c: &Clip| {
            track.with(|t| t.role == TrackRole::Cut).then_some(())?;
            let name = |s: &Arc<Sequence>| Some(cameras(s)[camera_of(s, c)?].name.clone());
            session.sequence.with(name)
        };
        clip.with(|c| {
            c.as_ref()
                .map(|c| camera(c).unwrap_or_else(|| c.label(&project)))
                .unwrap_or_default()
        })
    });
    let kind = move || {
        clip.with(|c| match c.as_ref().map(|c| &c.content) {
            Some(ClipContent::Text(_)) => "text",
            Some(ClipContent::Shape(_)) => "shape",
            Some(ClipContent::Adjustment) => "adjustment",
            _ if asset.with(|a| a.as_ref().is_some_and(|a| a.missing)) => "gone",
            _ if track.with(|t| t.kind == TrackKind::Audio) => "sound",
            _ => "video",
        })
    };
    let icon = Signal::derive(move || match kind() {
        "text" => Icon::Text,
        "shape" => Icon::Rectangle,
        "adjustment" => Icon::Adjust,
        "sound" => Icon::Audio,
        "gone" => Icon::Warning,
        _ if asset.with(|a| a.as_ref().is_some_and(|a| a.kind == AssetKind::Image)) => Icon::Image,
        _ => Icon::Video,
    });
    let selected = move || {
        session
            .selection
            .with(|s| id.with_value(|id| s.contains(id)))
    };
    let menus = expect_context::<Menus>();
    let style = move || {
        let (start, length) =
            clip.with(|c| c.as_ref().map_or((0, 0), |c| (c.start_ms, c.duration_ms)));
        let z = zoom.get() / 1000.0;
        let picture = asset
            .with(|a| a.as_ref().map(|a| a.id.clone()))
            .and_then(|a| session.media.with(|m| m.get(&a)?.thumbnail.clone()))
            .filter(|_| kind() == "video")
            .map(|url| format!("background-image: url(\"{}\");", url.replace('"', "%22")))
            .unwrap_or_default();
        format!(
            "left: {}px; width: {}px; {picture}",
            start as f64 * z,
            (length as f64 * z).max(4.0)
        )
    };
    let editor_color = move || {
        session.members.with(|m| {
            let mut m = m.iter();
            m.find(|m| id.with_value(|id| m.presence.clip_id == *id))
                .map(|m| format!("0 0 0 2px {}", m.color))
        })
    };
    let press = move |part: Part| {
        move |ev: PointerEvent| {
            if ev.button() != 0 {
                return;
            }
            ev.stop_propagation();
            if ev.shift_key() || ev.ctrl_key() || ev.meta_key() {
                session.toggle_selected(&id.get_value());
                return;
            }
            let group = session.selection.get_untracked();
            let in_group =
                part == Part::Whole && group.len() > 1 && group.contains(&id.get_value());
            if !in_group {
                session.select(&id.get_value());
            }
            if !session.can_edit.get_untracked() || track.with_untracked(|t| t.locked) {
                return;
            }
            if in_group {
                drag_group(session, id.get_value(), group, &ev, zoom);
            } else {
                drag_clip(session, id.get_value(), part, &ev, zoom);
            }
        }
    };
    view! {
        <div
            class=move || format!("clip {}", kind())
            class:selected=selected
            style=style
            style:box-shadow=editor_color
            role="button"
            tabindex="0"
            data-clip=id.get_value()
            aria-pressed=move || selected().to_string()
            on:contextmenu=move |ev: MouseEvent| {
                ev.prevent_default();
                ev.stop_propagation();
                if !selected() {
                    session.select(&id.get_value());
                }
                menus.show(Target::Clips, ev.client_x() as f64, ev.client_y() as f64);
            }
            aria-label=move || {
                let start = clip.with(|c| c.as_ref().map_or(0, |c| c.start_ms));
                format!("{} at {}", label.get(), time_text(start))
            }
            on:pointerdown=press(Part::Whole)
            on:keydown=move |ev| {
                if ev.key() == "Enter" {
                    session.select(&id.get_value());
                }
            }
        >
            <Waveform clip asset zoom />
            <span class="clip-label">
                <IconView icon />
                {label}
            </span>
            <span class="trim start" on:pointerdown=press(Part::Start)></span>
            <span class="trim end" on:pointerdown=press(Part::End)></span>
        </div>
    }
}

/// The loudness of a clip over time.
#[component]
fn Waveform(
    clip: Memo<Option<Clip>>,
    asset: Memo<Option<rustycut::Asset>>,
    zoom: RwSignal<f64>,
) -> impl IntoView {
    const HEIGHT: f64 = 40.0;
    const STEP: f64 = 2.0;
    /// Browsers limit the size of a canvas. Longer clips are stretched.
    const WIDEST: f64 = 8000.0;
    let session = expect_context::<Session>();
    let node = NodeRef::<html::Canvas>::new();
    // Only what changes the picture, so that moving a clip does not draw it again.
    let shape = Memo::new(move |_| {
        clip.with(|c| {
            let c = c.as_ref()?;
            let m = c.media()?;
            let loud = if c.audio.muted {
                0.0
            } else {
                c.audio.volume.min(1.5)
            };
            let mut shown = Clip::new(0, c.duration_ms, c.content.clone());
            shown.id = String::new();
            let speeds = c.keyframes.iter();
            let speeds = speeds.filter(|k| k.property == rustycut::KeyframeProperty::Speed);
            shown.keyframes = speeds.cloned().collect();
            Some((m.source_in_ms, shown, loud))
        })
    });
    let peaks = Memo::new(move |_| {
        let id = asset.with(|a| a.as_ref().filter(|a| a.has_audio).map(|a| a.id.clone()))?;
        session.waveforms.with(|w| w.get(&id).cloned())
    });
    Effect::new(move |_| {
        let (Some(canvas), Some((from, shown, loud))) = (node.get(), shape.get()) else {
            return;
        };
        let duration = shown.duration_ms;
        let Some(peaks) = peaks.get() else { return };
        let width = (duration as f64 / 1000.0 * zoom.get()).clamp(1.0, WIDEST);
        canvas.set_width(width as u32);
        canvas.set_height(HEIGHT as u32);
        let context = canvas.get_context("2d").ok().flatten();
        let Some(context) =
            context.and_then(|c| c.dyn_into::<web_sys::CanvasRenderingContext2d>().ok())
        else {
            return;
        };
        let position = |i: usize| {
            let local = i as f64 * STEP / width * duration as f64;
            ((from as f64 + played(&shown, local)) / PEAK_MS) as usize
        };
        context.begin_path();
        context.move_to(0.0, HEIGHT);
        for i in 0..=(width / STEP) as usize {
            let start = position(i);
            let end = position(i + 1).max(start + 1);
            let part = peaks.get(start..end.min(peaks.len())).unwrap_or_default();
            let peak = part.iter().copied().max().unwrap_or(0) as f64 / 255.0;
            context.line_to(i as f64 * STEP, HEIGHT * (1.0 - (peak * loud).min(1.0)));
        }
        context.line_to(width, HEIGHT);
        context.set_fill_style_str("rgb(255 255 255 / 0.55)");
        context.fill();
    });
    view! {
        <Show when=move || peaks.with(|p| p.as_ref().is_some_and(|p| !p.is_empty()))>
            <canvas node_ref=node class="waveform" aria-hidden="true"></canvas>
        </Show>
    }
}

/// Selects the clips inside a rectangle that is drawn with the mouse. A finger scrolls instead.
fn select_area(session: Session, marquee: Marquee, ev: &PointerEvent) {
    if ev.button() != 0 {
        return;
    }
    let adding = ev.shift_key() || ev.ctrl_key() || ev.meta_key();
    if !adding {
        session.select("");
    }
    if ev.pointer_type() != "mouse" {
        return;
    }
    let before = if adding {
        session.selection.get_untracked()
    } else {
        Vec::new()
    };
    let from = (ev.client_x() as f64, ev.client_y() as f64);
    follow_pointer(
        ev.pointer_id(),
        move |ev| {
            let to = (ev.client_x() as f64, ev.client_y() as f64);
            if marquee.0.get_untracked().is_none() && (to.0 - from.0).hypot(to.1 - from.1) < 5.0 {
                return;
            }
            let (left, top) = (from.0.min(to.0), from.1.min(to.1));
            let (right, bottom) = (from.0.max(to.0), from.1.max(to.1));
            marquee.0.set(Some([left, top, right - left, bottom - top]));
            let mut ids = before.clone();
            let Ok(clips) = document().query_selector_all(".track:not(.locked) [data-clip]") else {
                return;
            };
            for i in 0..clips.length() {
                let Some(clip) = clips
                    .get(i)
                    .and_then(|n| n.dyn_into::<web_sys::Element>().ok())
                else {
                    continue;
                };
                let r = clip.get_bounding_client_rect();
                let hit =
                    r.left() < right && r.right() > left && r.top() < bottom && r.bottom() > top;
                let id = clip.get_attribute("data-clip").unwrap_or_default();
                if hit && !ids.contains(&id) {
                    ids.push(id);
                }
            }
            if session.selection.get_untracked() != ids {
                session.select_many(ids);
            }
        },
        move |_| marquee.0.set(None),
    );
}

/// How far the edges of a clip can move without hitting its neighbours or the end of the file.
fn limits(project: &Project, track: &Track, clip: &Clip) -> (Ms, Ms) {
    let before = track.clips.iter().filter(|c| c.end_ms() <= clip.start_ms);
    let after = track.clips.iter().filter(|c| c.start_ms >= clip.end_ms());
    let mut first = before.map(Clip::end_ms).max().unwrap_or(0);
    let mut last = after.map(|c| c.start_ms).min().unwrap_or(Ms::MAX);
    if let Some(m) = clip.media() {
        let asset = project.asset(&m.asset_id);
        if let Some(a) = asset.filter(|a| a.kind != AssetKind::Image) {
            let to_timeline = |ms: Ms| local_at(clip, ms as f64) as Ms;
            first = first.max(clip.start_ms + to_timeline(-m.source_in_ms));
            last = last.min(clip.start_ms + to_timeline(a.duration_ms - m.source_in_ms));
        }
    }
    (first, last.max(clip.end_ms()))
}

/// Moves `at` to the nearest interesting position if one is close enough.
fn snap(points: &[Ms], at: Ms, reach: Ms) -> Option<Ms> {
    let nearest = points.iter().copied().min_by_key(|p| (p - at).abs())?;
    ((nearest - at).abs() <= reach).then_some(nearest)
}

fn snap_points(sequence: &Sequence, playhead: Ms, except: &[String]) -> Vec<Ms> {
    let clips = sequence.tracks.iter().flat_map(|t| &t.clips);
    clips
        .filter(|c| !except.contains(&c.id))
        .flat_map(|c| [c.start_ms, c.end_ms()])
        .chain(sequence.markers.iter().map(|m| m.at_ms))
        .chain([0, playhead])
        .collect()
}

fn drag_clip(session: Session, id: String, part: Part, ev: &PointerEvent, zoom: RwSignal<f64>) {
    let project: Arc<Project> = session.project.get_untracked();
    let sequence: Arc<Sequence> = session.sequence.get_untracked();
    let Some((row, clip)) = sequence
        .tracks
        .iter()
        .enumerate()
        .find_map(|(i, t)| t.clips.iter().find(|c| c.id == id).map(|c| (i, c.clone())))
    else {
        return;
    };
    let from = (ev.client_x() as f64, ev.client_y() as f64);
    let per_ms = zoom.get_untracked() / 1000.0;
    let reach = (SNAP / per_ms) as Ms;
    let playhead = session.playhead.get_untracked();
    let points = snap_points(&sequence, playhead, std::slice::from_ref(&id));
    let (first, last) = limits(&project, &sequence.tracks[row], &clip);
    let rows = display_order(&sequence);
    let latest = Rc::new(RefCell::new(None::<Command>));
    let result = latest.clone();
    let mut moving = false;
    follow_pointer(
        ev.pointer_id(),
        move |ev| {
            let (dx, dy) = (ev.client_x() as f64 - from.0, ev.client_y() as f64 - from.1);
            if !moving && dx.hypot(dy) < 4.0 {
                return;
            }
            moving = true;
            let delta = (dx / per_ms) as Ms;
            let near = |at: Ms| {
                if ev.alt_key() {
                    None
                } else {
                    snap(&points, at, reach)
                }
            };
            let command = match part {
                Part::Start => {
                    let wanted = clip.start_ms + delta;
                    let start = near(wanted)
                        .unwrap_or(wanted)
                        .min(clip.end_ms() - MIN_CLIP)
                        .max(first);
                    Command::TrimClip {
                        clip_id: id.clone(),
                        start_ms: start,
                        duration_ms: clip.end_ms() - start,
                    }
                }
                Part::End => {
                    let wanted = clip.end_ms() + delta;
                    let end = near(wanted)
                        .unwrap_or(wanted)
                        .max(clip.start_ms + MIN_CLIP)
                        .min(last);
                    Command::TrimClip {
                        clip_id: id.clone(),
                        start_ms: clip.start_ms,
                        duration_ms: end - clip.start_ms,
                    }
                }
                Part::Whole => {
                    let wanted = clip.start_ms + delta;
                    let start = near(wanted)
                        .or_else(|| near(wanted + clip.duration_ms).map(|e| e - clip.duration_ms))
                        .unwrap_or(wanted);
                    let at = rows.iter().position(|&i| i == row).unwrap_or(0) as i64;
                    let target = at + (dy / ROW).round() as i64;
                    let target = rows[target.clamp(0, rows.len() as i64 - 1) as usize];
                    let fits = |t: &Track| t.kind == sequence.tracks[row].kind && !t.locked;
                    let track = Some(&sequence.tracks[target])
                        .filter(|t| fits(t))
                        .unwrap_or(&sequence.tracks[row]);
                    Command::MoveClip {
                        clip_id: id.clone(),
                        start_ms: track.free_start(start, clip.duration_ms, Some(&id)),
                        track_id: Some(track.id.clone()),
                    }
                }
            };
            session.preview(command.clone());
            latest.replace(Some(command));
        },
        move |finished| match result.take().filter(|_| finished) {
            Some(command) => {
                session.apply(command);
            }
            None => session.cancel_preview(),
        },
    );
}

/// Moves all selected clips together. Without a movement, only the pressed clip stays selected.
fn drag_group(
    session: Session,
    pressed: String,
    ids: Vec<String>,
    ev: &PointerEvent,
    zoom: RwSignal<f64>,
) {
    let project = session.project.get_untracked();
    let sequence = session.sequence.get_untracked();
    let clips = sequence.tracks.iter().flat_map(|t| &t.clips);
    let chosen = clips.filter(|c| ids.contains(&c.id));
    let edges: Vec<Ms> = chosen.flat_map(|c| [c.start_ms, c.end_ms()]).collect();
    let from = (ev.client_x() as f64, ev.client_y() as f64);
    let per_ms = zoom.get_untracked() / 1000.0;
    let reach = (SNAP / per_ms) as Ms;
    let points = snap_points(&sequence, session.playhead.get_untracked(), &ids);
    let latest = Rc::new(RefCell::new(None::<Command>));
    let result = latest.clone();
    let moving = Rc::new(Cell::new(false));
    let moved = moving.clone();
    follow_pointer(
        ev.pointer_id(),
        move |ev| {
            let (dx, dy) = (ev.client_x() as f64 - from.0, ev.client_y() as f64 - from.1);
            if !moving.get() && dx.hypot(dy) < 4.0 {
                return;
            }
            moving.set(true);
            let mut delta = (dx / per_ms) as Ms;
            if !ev.alt_key() {
                let near = |e: &Ms| Some(snap(&points, e + delta, reach)? - e);
                let best = edges
                    .iter()
                    .filter_map(near)
                    .min_by_key(|d| (d - delta).abs());
                delta = best.unwrap_or(delta);
            }
            // Rows are shown from top to bottom, tracks are counted from bottom to top.
            let rows = -(dy / ROW).round() as i64;
            for rows in [rows, 0] {
                let Ok(command) = arrange::move_group(&sequence, &ids, delta, rows) else {
                    continue;
                };
                // Where there is no room, the clips stay at the last place that had some.
                if (*project).clone().apply(&command).is_ok() {
                    session.preview(command.clone());
                    latest.replace(Some(command));
                    break;
                }
            }
        },
        move |finished| match result.take().filter(|_| finished) {
            Some(command) => {
                session.apply(command);
            }
            None => {
                session.cancel_preview();
                if !moved.get() {
                    session.select(&pressed);
                }
            }
        },
    );
}
