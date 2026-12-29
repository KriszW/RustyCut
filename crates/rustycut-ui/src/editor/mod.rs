//! The editor screen.

mod actions;
mod assistant;
mod auto;
mod cameras;
mod export;
mod facecam;
mod follow;
mod grade;
mod hide;
pub mod history;
mod inspector;
mod library;
mod menu;
mod painter;
mod ramp;
mod record;
mod scopes;
pub mod share;
mod stage;
mod timeline;

use crate::Route;
use crate::session::{Connection, Session, Source};
use crate::ui::*;
use leptos::ev;
use leptos::prelude::*;
use rustycut::{Command, Ms};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Media,
    Text,
    Assistant,
    Auto,
    /// Only separate on narrow screens. Wide ones always show it on the right.
    Properties,
}

const PANELS: [(Panel, Icon, &str); 5] = [
    (Panel::Media, Icon::Video, "Media"),
    (Panel::Text, Icon::Text, "Text"),
    (Panel::Assistant, Icon::Ai, "Assistant"),
    (Panel::Auto, Icon::Magic, "Auto"),
    (Panel::Properties, Icon::Properties, "Edit"),
];

#[component]
pub fn Editor(source: Source) -> impl IntoView {
    let session = Session::open(source);
    provide_context(session);
    provide_context(menu::Menus::new());
    run_playback(session);
    handle_keys(session);
    let panel = RwSignal::new(Some(Panel::Media));
    let is_open = move |p: Panel| panel.get() == Some(p);

    let body = move || match session.connection.get() {
        Connection::Opening => view! {
            <main class="center" aria-busy="true">
                <p class="muted">"Opening project…"</p>
            </main>
        }
        .into_any(),
        Connection::Failed(reason) => view! {
            <main class="center">
                <IconView icon=Icon::Warning />
                <p>{capitalise(&reason)}</p>
                <a class="button" href=Route::Home.hash()>
                    "Back to projects"
                </a>
            </main>
        }
        .into_any(),
        _ => ().into_any(),
    };
    let ready = Memo::new(move |_| {
        matches!(
            session.connection.get(),
            Connection::Live | Connection::Reconnecting
        )
    });
    Effect::new(move |_| {
        // On a phone there is little space, so an edit that has begun is more useful than the media.
        let narrow = window().match_media("(max-width: 800px)").ok().flatten();
        let begun = session.sequence.with_untracked(|s| s.duration_ms() > 0);
        if ready.get() && begun && narrow.is_some_and(|m| m.matches()) {
            panel.set(None);
        }
    });
    view! {
        {body}
        <Show when=move || ready.get()>
            <div class="editor">
                <TopBar />
                <nav class="rail" aria-label="Tools">
                    {PANELS
                        .map(|(p, icon, label)| {
                            view! {
                                <button
                                    type="button"
                                    class:only-narrow=p == Panel::Properties
                                    aria-pressed=move || is_open(p).to_string()
                                    on:click=move |_| {
                                        panel.update(|o| *o = if *o == Some(p) { None } else { Some(p) })
                                    }
                                >
                                    <IconView icon />
                                    <span>{label}</span>
                                </button>
                            }
                        })
                        .collect_view()}
                </nav>
                // Panels stay in the page, so a chat or a half-filled form is not lost.
                <aside class="panel" class:closed=move || {
                    panel.get().is_none_or(|p| p == Panel::Properties)
                }>
                    <div class="panel-page" hidden=move || !is_open(Panel::Media)>
                        <library::MediaLibrary />
                    </div>
                    <div class="panel-page" hidden=move || !is_open(Panel::Text)>
                        <library::TextAndShapes />
                    </div>
                    <div class="panel-page" hidden=move || !is_open(Panel::Assistant)>
                        <assistant::Assistant />
                    </div>
                    <div class="panel-page" hidden=move || !is_open(Panel::Auto)>
                        <auto::Auto />
                    </div>
                </aside>
                <stage::Stage />
                <aside
                    class="inspector"
                    class:open=move || is_open(Panel::Properties)
                    aria-label="Properties"
                >
                    <inspector::Inspector />
                </aside>
                <timeline::Timeline />
                <menu::ContextMenu />
            </div>
        </Show>
    }
}

#[component]
fn TopBar() -> impl IntoView {
    let session = expect_context::<Session>();
    let sharing = RwSignal::new(false);
    let exporting = RwSignal::new(false);
    let looking_back = RwSignal::new(false);
    let rename = move |ev: ev::Event| {
        let name = event_target_value(&ev).trim().to_string();
        if !name.is_empty() && session.project.with_untracked(|p| p.name != name) {
            session.apply(Command::RenameProject { name });
        }
    };
    let remove_sequence = move |()| {
        let id = session.sequence.with_untracked(|s| s.id.clone());
        if session.apply(Command::RemoveSequence { sequence_id: id }) {
            session.select_sequence("");
        }
    };
    let several = move || session.project.with(|p| p.sequences.len() > 1);
    view! {
        <header class="topbar">
            <a class="icon-button" href=Route::Home.hash() aria-label="Back to projects" title="Projects">
                <IconView icon=Icon::Back />
            </a>
            <input
                class="project-name"
                aria-label="Project name"
                prop:value=move || session.project.with(|p| p.name.clone())
                disabled=move || !session.can_edit.get()
                on:change=rename
            />
            <select
                class="sequence-select"
                aria-label="Sequence"
                prop:value=move || session.sequence.with(|s| s.id.clone())
                on:change=move |ev| session.select_sequence(&event_target_value(&ev))
            >
                <For
                    each=move || {
                        session
                            .project
                            .with(|p| {
                                p.sequences
                                    .iter()
                                    .map(|s| (s.id.clone(), s.name.clone()))
                                    .collect::<Vec<_>>()
                            })
                    }
                    key=|s| s.clone()
                    let:item
                >
                    {
                        let id = item.0.clone();
                        view! {
                            <option
                                value=item.0
                                selected=move || session.sequence.with(|s| s.id == id)
                            >
                                {item.1}
                            </option>
                        }
                    }
                </For>
            </select>
            <Show when=several>
                <IconButton
                    icon=Icon::Delete
                    label="Delete this sequence"
                    on_press=remove_sequence
                    disabled=Signal::derive(move || !session.can_edit.get())
                />
            </Show>
            <Show when=move || session.connection.get() == Connection::Reconnecting>
                <span class="notice" role="status">
                    <IconView icon=Icon::Warning />
                    "Offline. Your edits are kept."
                </span>
            </Show>
            <span class="spacer"></span>
            <Show when=move || session.account().is_some()>
                <ul class="avatars" aria-label="Also here">
                    <For each=move || session.members.get() key=|m| m.id.clone() let:member>
                        <li style:background-color=member.color.clone() title=member.name.clone()>
                            <span aria-hidden="true">
                                {member.name.chars().next().map(|c| c.to_uppercase().to_string())}
                            </span>
                            <span class="hidden-text">{member.name.clone()}</span>
                        </li>
                    </For>
                </ul>
            </Show>
            <IconButton
                icon=Icon::History
                label="Earlier versions"
                on_press=move |()| looking_back.set(true)
            />
            <button class="button quiet" aria-label="Share" on:click=move |_| sharing.set(true)>
                <IconView icon=Icon::People />
                <span class="wide-only">"Share"</span>
            </button>
            <button class="button primary" aria-label="Export" on:click=move |_| exporting.set(true)>
                <IconView icon=Icon::Export />
                <span class="wide-only">"Export"</span>
            </button>
        </header>
        <share::Share open=sharing />
        <export::Export open=exporting />
        <history::History open=looking_back />
    }
}

/// Calls a function before every repaint until the editor is closed.
fn run_playback(session: Session) {
    type Frame = Closure<dyn FnMut(f64)>;
    let alive = StoredValue::new(true);
    let last = StoredValue::new(None::<f64>);
    // Keeps fractions of a millisecond, which would otherwise be lost sixty times a second.
    let exact = StoredValue::new(0.0);
    let frame: Rc<RefCell<Option<Frame>>> = Rc::default();
    let again = frame.clone();
    let request = |frame: &Frame| {
        let _ = window().request_animation_frame(frame.as_ref().unchecked_ref());
    };
    *frame.borrow_mut() = Some(Closure::new(move |now: f64| {
        if alive.try_get_value() != Some(true) {
            // Dropping the closure while it runs is not allowed, so it is emptied later.
            let again = again.clone();
            set_timeout(
                move || drop(again.borrow_mut().take()),
                std::time::Duration::from_millis(0),
            );
            return;
        }
        if session.playing.get_untracked() {
            let shown = session.playhead.get_untracked();
            let mut at = exact.get_value();
            if (at - shown as f64).abs() > 1.0 {
                at = shown as f64;
            }
            // A tab in the background gets no frames. Do not jump ahead afterwards.
            at += last.get_value().map_or(0.0, |l| (now - l).min(250.0));
            let end = session.sequence.with_untracked(|s| s.duration_ms());
            if at >= end as f64 {
                session.playing.set(false);
                at = end as f64;
            }
            exact.set_value(at);
            session.playhead.set(at as Ms);
            last.set_value(Some(now));
        } else {
            last.set_value(None);
        }
        if let Some(frame) = again.borrow().as_ref() {
            request(frame);
        }
    }));
    if let Some(frame) = frame.borrow().as_ref() {
        request(frame);
    }
}

impl Session {
    pub fn toggle_play(self) {
        let end = self.sequence.with_untracked(|s| s.duration_ms());
        if !self.playing.get_untracked() && self.playhead.get_untracked() >= end {
            self.playhead.set(0);
        }
        self.playing.update(|p| *p = !*p && end > 0);
    }
}

fn handle_keys(session: Session) {
    let handle = window_event_listener(ev::keydown, move |ev| {
        let typing = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .is_some_and(|e| {
                let name = e.tag_name();
                let slider = e.get_attribute("type").as_deref() == Some("range");
                let checkbox = e.get_attribute("type").as_deref() == Some("checkbox");
                name == "TEXTAREA" || name == "SELECT" || name == "INPUT" && !slider && !checkbox
            });
        // Keys belong to an open window, even if nothing inside it has the focus.
        let window_open = matches!(document().query_selector("dialog[open]"), Ok(Some(_)));
        if typing || window_open || ev.default_prevented() {
            return;
        }
        let command = ev.ctrl_key() || ev.meta_key();
        let on_button = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .is_some_and(|e| matches!(e.tag_name().as_str(), "BUTTON" | "A" | "INPUT"));
        let frame = || 1000 / session.sequence.with_untracked(|s| s.fps.max(1)) as Ms;
        let step = if ev.shift_key() { 1000 } else { frame() };
        match (command, ev.key().to_lowercase().as_str()) {
            (true, "z") if ev.shift_key() => session.redo(),
            (true, "z") => session.undo(),
            (true, "y") => session.redo(),
            (true, "d") => session.duplicate(),
            (true, "a") => session.select_all(),
            (true, "c") => {
                let marked = window().get_selection().ok().flatten();
                if marked.is_some_and(|m| !m.is_collapsed()) || !session.copy() {
                    return;
                }
            }
            (true, "x") => session.cut(),
            (true, "v") if ev.shift_key() => session.paste_look(),
            (true, "v") => session.paste(),
            // Space presses the focused button.
            (false, " ") if !on_button => session.toggle_play(),
            (false, "k") => session.toggle_play(),
            (false, "s") => session.split(),
            (false, "q") => session.trim_to_playhead(true),
            (false, "w") => session.trim_to_playhead(false),
            (false, "m") => session.add_marker(),
            (false, key @ ("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"))
                if untrack(|| session.has_cameras()) =>
            {
                session.switch_camera(key.parse().unwrap_or(1));
            }
            (false, "arrowup") => session.jump(false),
            (false, "arrowdown") => session.jump(true),
            (false, "delete" | "backspace") => session.delete(ev.shift_key()),
            (false, "escape") if session.picking.get_untracked().is_some() => {
                session.picking.set(None)
            }
            (false, "escape") => session.select(""),
            (false, "arrowleft") => session.seek(session.playhead.get_untracked() - step),
            (false, "arrowright") => session.seek(session.playhead.get_untracked() + step),
            (false, "home") => session.seek(0),
            (false, "end") => session.seek(Ms::MAX),
            _ => return,
        }
        ev.prevent_default();
    });
    on_cleanup(move || handle.remove());
}
