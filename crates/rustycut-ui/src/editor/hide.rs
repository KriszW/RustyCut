//! Faces and other things that nobody should recognise in a video or picture.

use super::actions::HIDE_FACES;
use super::follow::Area;
use super::inspector::Section;
use crate::session::{Picking, Session};
use leptos::prelude::*;
use rustycut::evaluate::{Mapping, animated, played};
use rustycut::{Asset, Clip, Command, HiddenArea, KeyframeProperty};

impl Session {
    /// The hidden areas in the file of the selected clip.
    fn hidden<T: Default>(self, read: impl FnOnce(&Clip, &Asset) -> T) -> T {
        self.clip.with(|clip| {
            let Some((clip, media)) = clip.as_ref().and_then(|c| Some((c, c.media()?))) else {
                return T::default();
            };
            let read = |p: &rustycut::Project| p.asset(&media.asset_id).map(|a| read(clip, a));
            self.project.with(|p| read(p)).unwrap_or_default()
        })
    }

    /// Shows one area again, or all of them.
    fn show_again(self, id: Option<&str>) {
        let command = untrack(|| {
            self.hidden(|_, asset| {
                let keep = |a: &&HiddenArea| id.is_some_and(|id| a.id != id);
                Some(Command::SetHidden {
                    asset_id: asset.id.clone(),
                    areas: asset.hidden_areas.iter().filter(keep).cloned().collect(),
                })
            })
        });
        if let Some(command) = command {
            self.apply(command);
        }
    }
}

/// Where an area is in its picture while the clip is played.
fn place(clip: &Clip, asset: &Asset, area: &HiddenArea, at_ms: i64) -> Option<[f64; 4]> {
    let local = at_ms - clip.start_ms;
    if !(0..clip.duration_ms).contains(&local) {
        return None;
    }
    let from = clip.media()?.source_in_ms as f64;
    let ms = from + played(clip, local as f64);
    area.at(ms.clamp(0.0, asset.duration_ms.max(0) as f64))
}

#[component]
pub fn HideFields() -> impl IntoView {
    let session = expect_context::<Session>();
    let busy = move || session.tool.is_running();
    let count = Memo::new(move |_| session.hidden(|_, asset| asset.hidden_areas.len()));
    let now = Memo::new(move |_| {
        let at = session.playhead.get();
        session.hidden(|clip, asset| {
            let areas = asset.hidden_areas.iter();
            areas
                .filter(|a| place(clip, asset, a, at).is_some())
                .map(|a| (a.id.clone(), a.name.clone()))
                .collect::<Vec<_>>()
        })
    });
    let point = move |id: Option<String>| {
        session.pointed_area.try_set(id);
    };
    on_cleanup(move || point(None));
    view! {
        <Section title="Hide faces">
            <div class="tools">
                <button
                    type="button"
                    class="tool"
                    title=HIDE_FACES.hint
                    disabled=busy
                    on:click=move |_| session.use_tool(HIDE_FACES)
                >
                    {HIDE_FACES.label}
                </button>
                <button
                    type="button"
                    class="tool"
                    title="One person, a number plate, a screen or anything else"
                    aria-pressed=move || (session.picking.get() == Some(Picking::Hide)).to_string()
                    disabled=busy
                    on:click=move |_| session.pick(Picking::Hide)
                >
                    "Hide something"
                </button>
            </div>
            <Show when=move || { count.get() > 0 }>
                <p class="muted">
                    "It stays hidden in every clip of this file. Watch the whole video before you publish it: a face from the side or far away can be missed."
                </p>
                <p class="field-title">"Hidden at the playhead"</p>
                <Show when=move || now.with(Vec::is_empty)>
                    <p class="muted">"Nothing"</p>
                </Show>
                <ul class="hidden-areas">
                    <For each=move || now.get() key=|a| a.clone() let:area>
                        {
                            let (id, name) = area;
                            let label = format!("Show {name} again");
                            let (hovered, focused) = (id.clone(), id.clone());
                            view! {
                                <li
                                    on:pointerenter=move |_| point(Some(hovered.clone()))
                                    on:pointerleave=move |_| point(None)
                                    on:focusin=move |_| point(Some(focused.clone()))
                                    on:focusout=move |_| point(None)
                                >
                                    <span>{name}</span>
                                    <button
                                        type="button"
                                        class="button quiet small"
                                        aria-label=label
                                        on:click=move |_| {
                                            point(None);
                                            session.show_again(Some(&id));
                                        }
                                    >
                                        "Show again"
                                    </button>
                                </li>
                            }
                        }
                    </For>
                </ul>
                <button
                    type="button"
                    class="button quiet small"
                    on:click=move |_| session.show_again(None)
                >
                    {move || format!("Show everything again ({})", count.get())}
                </button>
            </Show>
        </Section>
    }
}

/// Shows on the preview which area is meant in the list.
#[component]
pub fn PointedArea() -> impl IntoView {
    let session = expect_context::<Session>();
    let style = Memo::new(move |_| {
        let id = session.pointed_area.get()?;
        let at = session.playhead.get();
        let sequence = session.sequence.get();
        let project = session.project.get();
        session.hidden(|clip, asset| {
            let area = asset.hidden_areas.iter().find(|a| a.id == id)?;
            let [x, y, w, h] = place(clip, asset, area, at)?;
            let local = (at - clip.start_ms) as f64;
            let map = Mapping::new(&project, &sequence, clip, local);
            let ((x, y), (across, down)) = (map.on_canvas(x, y), map.scale());
            let width = w * across / sequence.width.max(1) as f64;
            let height = h * down / sequence.height.max(1) as f64;
            let area = Area {
                left: 0.5 + x - width / 2.0,
                top: 0.5 + y - height / 2.0,
                width,
                height,
            };
            let turned = animated(clip, KeyframeProperty::Rotation, local);
            Some(format!("{}; transform: rotate({turned}deg)", area.style()))
        })
    });
    view! { <div class="pointed-area" style=move || style.get()></div> }
}
