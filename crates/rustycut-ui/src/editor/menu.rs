//! Context menus of the timeline, and the small window for renaming things.

use super::actions::{HIDE_FACES, TOOLS};
use crate::session::Session;
use crate::ui::*;
use leptos::html;
use leptos::prelude::*;
use rustycut::{Command, TrackKind, arrange};
use wasm_bindgen::JsCast;

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// The selected clips.
    Clips,
    Track(String),
    Marker(String),
}

/// The open menu and its position in the window.
#[derive(Clone, Copy)]
pub struct Menus {
    open: RwSignal<Option<(Target, f64, f64)>>,
    rename: RwSignal<Option<Target>>,
}

impl Menus {
    pub fn new() -> Self {
        Menus {
            open: RwSignal::new(None),
            rename: RwSignal::new(None),
        }
    }

    pub fn show(self, target: Target, x: f64, y: f64) {
        self.open.set(Some((target, x, y)));
    }

    /// Opens the menu next to a button.
    pub fn show_at(self, target: Target, button: Option<web_sys::EventTarget>) {
        let Some(button) = button.and_then(|b| b.dyn_into::<web_sys::Element>().ok()) else {
            return;
        };
        let r = button.get_bounding_client_rect();
        self.show(target, r.left(), r.bottom() + 4.0);
    }
}

type Action = Box<dyn Fn(Session) + 'static>;

struct Item {
    label: &'static str,
    keys: &'static str,
    enabled: bool,
    run: Action,
}

fn item(
    label: &'static str,
    keys: &'static str,
    enabled: bool,
    run: impl Fn(Session) + 'static,
) -> Item {
    Item {
        label,
        keys,
        enabled,
        run: Box::new(run),
    }
}

fn clip_items(session: Session) -> Vec<Vec<Item>> {
    let some = !session.selection.with(Vec::is_empty);
    let one = session.selection.with(|s| s.len() == 1);
    let copied = !session.clipboard.with(Vec::is_empty);
    use super::actions::Needs;
    let mut groups = vec![
        vec![
            item("Cut", "Ctrl+X", some, |s| s.cut()),
            item("Copy", "Ctrl+C", some, |s| {
                s.copy();
            }),
            item("Paste", "Ctrl+V", copied, |s| s.paste()),
            item("Paste look", "Ctrl+Shift+V", copied && some, |s| {
                s.paste_look()
            }),
            item("Duplicate", "Ctrl+D", some, |s| s.duplicate()),
        ],
        vec![
            item("Split", "S", true, |s| s.split()),
            item("Trim start to playhead", "Q", true, |s| {
                s.trim_to_playhead(true)
            }),
            item("Trim end to playhead", "W", true, |s| {
                s.trim_to_playhead(false)
            }),
        ],
    ];
    if one {
        let mut tools: Vec<Item> = Vec::new();
        if session.can_use(Needs::Picture) && session.can_use(Needs::Sound) {
            tools.push(item("Detach audio", "", true, |s| s.detach_audio()));
        }
        if session.can_use(Needs::Picture) {
            tools.push(item("Blurred background", "", true, |s| {
                s.blur_background()
            }));
        }
        let all = TOOLS.into_iter().chain([HIDE_FACES]);
        let usable = all.filter(|t| session.can_use(t.needs));
        tools.extend(usable.map(|t| item(t.label, "", true, move |s| s.use_tool(t))));
        if !tools.is_empty() {
            groups.push(tools);
        }
    }
    if session.can_match_sound() {
        let mut tools = vec![item("Match by sound", "", true, |s| s.match_sound())];
        if session.can_make_multicam() {
            tools.push(item("Multi-camera", "", true, |s| s.make_multicam()));
        }
        groups.push(tools);
    }
    groups.push(vec![
        item("Delete", "Del", some, |s| s.delete(false)),
        item("Delete and close gap", "Shift+Del", some, |s| {
            s.delete(true)
        }),
    ]);
    groups
}

fn track_items(session: Session, menus: Menus, id: String) -> Vec<Vec<Item>> {
    let sequence = session.sequence.get();
    let Some(index) = sequence.tracks.iter().position(|t| t.id == id) else {
        return Vec::new();
    };
    let track = &sequence.tracks[index];
    // The next track of the same kind, because sound is always shown below the picture.
    let next = |up: bool| {
        let same = |i: &usize| sequence.tracks[*i].kind == track.kind;
        if up {
            (index + 1..sequence.tracks.len()).find(same)
        } else {
            (0..index).rev().find(same)
        }
    };
    let go = |to: Option<usize>| {
        let track_id = id.clone();
        move |s: Session| {
            if let Some(index) = to {
                s.apply(Command::MoveTrack {
                    track_id: track_id.clone(),
                    index,
                });
            }
        }
    };
    let (up, down) = (next(true), next(false));
    let gaps = track.clips.iter().scan(0, |end, c| {
        let gap = c.start_ms > *end;
        *end = c.end_ms();
        Some(gap)
    });
    let has_gaps = gaps.into_iter().any(|g| g) && !track.locked;
    let close = arrange::close_gaps(track);
    let clips: Vec<String> = track.clips.iter().map(|c| c.id.clone()).collect();
    let above = if track.kind == TrackKind::Visual {
        ("Move in front", "Move behind")
    } else {
        ("Move up", "Move down")
    };
    let renamed = Target::Track(id.clone());
    vec![
        vec![
            item("Rename", "", true, move |_| {
                menus.rename.set(Some(renamed.clone()))
            }),
            item(above.0, "", up.is_some(), go(up)),
            item(above.1, "", down.is_some(), go(down)),
        ],
        vec![
            item("Select all clips", "", !clips.is_empty(), move |s| {
                s.select_many(clips.clone());
            }),
            item("Close all gaps", "", has_gaps, move |s| {
                s.apply(close.clone());
            }),
        ],
        vec![item("Delete track", "", !track.locked, move |s| {
            s.apply(Command::RemoveTrack {
                track_id: id.clone(),
            });
        })],
    ]
}

fn marker_items(menus: Menus, id: String) -> Vec<Vec<Item>> {
    let renamed = Target::Marker(id.clone());
    vec![vec![
        item("Rename", "", true, move |_| {
            menus.rename.set(Some(renamed.clone()))
        }),
        item("Delete marker", "", true, move |s| {
            s.apply(Command::RemoveMarker {
                marker_id: id.clone(),
            });
        }),
    ]]
}

/// Has to be on the page once.
#[component]
pub fn ContextMenu() -> impl IntoView {
    let session = expect_context::<Session>();
    let menus = expect_context::<Menus>();
    let node = NodeRef::<html::Div>::new();
    let position = RwSignal::new((0.0, 0.0));
    Effect::new(move |_| {
        let Some(menu) = node.get() else { return };
        let Some((_, x, y)) = menus.open.get() else {
            let _ = menu.hide_popover();
            return;
        };
        let _ = menu.show_popover();
        // Keep it inside the window. Its size is only known once it is visible.
        let size = menu.get_bounding_client_rect();
        let inside = |at: f64, length: f64, all: Result<wasm_bindgen::JsValue, _>| {
            let all = all.ok().and_then(|v| v.as_f64()).unwrap_or(f64::MAX);
            at.min(all - length - 8.0).max(8.0)
        };
        position.set((
            inside(x, size.width(), window().inner_width()),
            inside(y, size.height(), window().inner_height()),
        ));
        if let Ok(Some(first)) = menu.query_selector("button:not(:disabled)") {
            let _ = first.unchecked_into::<web_sys::HtmlElement>().focus();
        }
    });
    // The browser could close the menu by itself, but would also do so with the end of the click
    // that opened it.
    let outside = window_event_listener(leptos::ev::pointerdown, move |ev| {
        let target = ev.target().and_then(|t| t.dyn_into::<web_sys::Node>().ok());
        let menu = node.get_untracked();
        let inside = menu.is_some_and(|m| m.contains(target.as_ref()));
        if !inside && menus.open.with_untracked(Option::is_some) {
            menus.open.set(None);
        }
    });
    on_cleanup(move || outside.remove());
    let groups = move || match menus.open.get() {
        Some((Target::Clips, ..)) => clip_items(session),
        Some((Target::Track(id), ..)) => track_items(session, menus, id),
        Some((Target::Marker(id), ..)) => marker_items(menus, id),
        None => Vec::new(),
    };
    let keys = move |ev: web_sys::KeyboardEvent| {
        let step = match ev.key().as_str() {
            "ArrowDown" => 1,
            "ArrowUp" => -1,
            "Escape" | "Tab" => {
                menus.open.set(None);
                0
            }
            _ => return ev.stop_propagation(),
        };
        ev.prevent_default();
        ev.stop_propagation();
        let Some(menu) = node.get_untracked().filter(|_| step != 0) else {
            return;
        };
        let Ok(list) = menu.query_selector_all("button:not(:disabled)") else {
            return;
        };
        let count = list.length() as i32;
        let active = document().active_element();
        let is_active = |i: &i32| {
            let entry = list.get(*i as u32);
            entry.as_ref() == active.as_ref().map(|a| a.unchecked_ref())
        };
        let now = (0..count).find(is_active).unwrap_or(-step);
        if let Some(entry) = list.get((now + step).rem_euclid(count.max(1)) as u32) {
            let _ = entry.unchecked_into::<web_sys::HtmlElement>().focus();
        }
    };
    let locked = move || !session.can_edit.get();
    view! {
        <div
            node_ref=node
            class="menu"
            popover="manual"
            role="menu"
            style=move || {
                let (x, y) = position.get();
                format!("left: {x}px; top: {y}px")
            }
            on:keydown=keys
        >
            {move || {
                groups()
                    .into_iter()
                    .map(|group| {
                        let items = group
                            .into_iter()
                            .map(|i| {
                                let run = i.run;
                                view! {
                                    <button
                                        type="button"
                                        role="menuitem"
                                        disabled=move || locked() || !i.enabled
                                        on:click=move |_| {
                                            menus.open.set(None);
                                            run(session);
                                        }
                                    >
                                        <span>{i.label}</span>
                                        <kbd>{i.keys}</kbd>
                                    </button>
                                }
                            })
                            .collect_view();
                        view! { <div role="group">{items}</div> }
                    })
                    .collect_view()
            }}
        </div>
        <Rename />
    }
}

#[component]
fn Rename() -> impl IntoView {
    let session = expect_context::<Session>();
    let menus = expect_context::<Menus>();
    let open = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    Effect::new(move |_| {
        let Some(target) = menus.rename.get() else {
            return;
        };
        let current = session.sequence.with_untracked(|s| match &target {
            Target::Track(id) => s.track(id).map(|t| t.name.clone()),
            Target::Marker(id) => {
                let marker = s.markers.iter().find(|m| m.id == *id);
                marker.map(|m| m.label.clone())
            }
            Target::Clips => None,
        });
        name.set(current.unwrap_or_default());
        open.set(true);
    });
    let store = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let text = name.get_untracked().trim().to_string();
        let command = match menus.rename.get_untracked() {
            Some(Target::Track(track_id)) => Command::UpdateTrack {
                track_id,
                name: Some(text),
                muted: None,
                hidden: None,
                locked: None,
            },
            Some(Target::Marker(marker_id)) => Command::UpdateMarker {
                marker_id,
                at_ms: None,
                label: Some(text),
                color: None,
            },
            _ => return,
        };
        if session.apply(command) {
            open.set(false);
        }
    };
    view! {
        <Dialog open title="Rename">
            <form class="stack" on:submit=store>
                <TextField label="Name" value=name />
                <div class="actions">
                    <button type="submit" class="button primary">
                        "Rename"
                    </button>
                </div>
            </form>
        </Dialog>
    }
}
