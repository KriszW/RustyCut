//! The timeline: tracks, clips, trimming and the playhead.

use super::stage::follow_pointer;
use crate::session::Session;
use crate::ui::*;
use leptos::html;
use leptos::prelude::*;
use rustycut::{AssetKind, Clip, ClipContent, Command, Ms, Project, Sequence, Track, TrackKind};
use std::sync::Arc;
use web_sys::PointerEvent;

const ROW: f64 = 52.0;
/// Clips snap to the playhead and to each other within this many pixels.
const SNAP: f64 = 8.0;
const MIN_CLIP: Ms = 100;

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
        let count = ((width() / zoom.get()) / step) as usize;
        (0..=count.min(2000))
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
        <section class="timeline" aria-label="Timeline">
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
            <div class="timeline-scroll" node_ref=scroller>
                <div class="timeline-content" style:width=move || format!("calc(var(--track-head) + {}px)", width())>
                    <div class="ruler-row">
                        <div class="track-head corner"></div>
                        <div class="ruler" on:pointerdown=scrub>
                            {ticks}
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
        </section>
    }
}

#[component]
fn Toolbar() -> impl IntoView {
    let session = expect_context::<Session>();
    let locked = move || !session.can_edit.get();
    let no_clip = Signal::derive(move || locked() || session.clip.with(Option::is_none));
    let add_track = move |kind: TrackKind| {
        let sequence = session.sequence.get_untracked();
        let count = sequence.tracks.iter().filter(|t| t.kind == kind).count();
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
    let clips = move || track.with(|t| t.clips.iter().map(|c| c.id.clone()).collect::<Vec<_>>());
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
        <div class="track" class:audio=is_audio class:locked=flag(|t| t.locked)>
            <div class="track-head">
                <span class="track-name" title=name>
                    {name}
                </span>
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
                on:pointerdown=move |_| session.selected.set(String::new())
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
        clip.with(|c| c.as_ref().map(|c| c.label(&project)).unwrap_or_default())
    });
    let kind = move || {
        clip.with(|c| match c.as_ref().map(|c| &c.content) {
            Some(ClipContent::Text(_)) => "text",
            Some(ClipContent::Shape(_)) => "shape",
            _ if asset.with(|a| a.as_ref().is_some_and(|a| a.missing)) => "gone",
            _ if track.with(|t| t.kind == TrackKind::Audio) => "sound",
            _ => "video",
        })
    };
    let icon = Signal::derive(move || match kind() {
        "text" => Icon::Text,
        "shape" => Icon::Rectangle,
        "sound" => Icon::Audio,
        "gone" => Icon::Warning,
        _ if asset.with(|a| a.as_ref().is_some_and(|a| a.kind == AssetKind::Image)) => Icon::Image,
        _ => Icon::Video,
    });
    let selected = move || session.selected.with(|s| id.with_value(|id| s == id));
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
            session.selected.set(id.get_value());
            if session.can_edit.get_untracked() && !track.with_untracked(|t| t.locked) {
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
            aria-pressed=move || selected().to_string()
            aria-label=move || {
                let start = clip.with(|c| c.as_ref().map_or(0, |c| c.start_ms));
                format!("{} at {}", label.get(), time_text(start))
            }
            on:pointerdown=press(Part::Whole)
            on:keydown=move |ev| {
                if ev.key() == "Enter" {
                    session.selected.set(id.get_value());
                }
            }
        >
            <span class="clip-label">
                <IconView icon />
                {label}
            </span>
            <span class="trim start" on:pointerdown=press(Part::Start)></span>
            <span class="trim end" on:pointerdown=press(Part::End)></span>
        </div>
    }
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
            let to_timeline = |ms: Ms| (ms as f64 / m.speed) as Ms;
            first = first.max(clip.start_ms - to_timeline(m.source_in_ms));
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

fn snap_points(sequence: &Sequence, playhead: Ms, except: &str) -> Vec<Ms> {
    let clips = sequence.tracks.iter().flat_map(|t| &t.clips);
    clips
        .filter(|c| c.id != except)
        .flat_map(|c| [c.start_ms, c.end_ms()])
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
    let points = snap_points(&sequence, session.playhead.get_untracked(), &id);
    let (first, last) = limits(&project, &sequence.tracks[row], &clip);
    let rows = display_order(&sequence);
    let latest = StoredValue::new(None::<Command>);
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
            latest.set_value(Some(command));
        },
        move |finished| match latest.get_value().filter(|_| finished) {
            Some(command) => {
                session.apply(command);
            }
            None => session.cancel_preview(),
        },
    );
}
