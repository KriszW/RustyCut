//! Shows how bright and colourful the current picture is.

use super::painter::Painter;
use super::stage::{Drawn, paint};
use crate::session::Session;
use leptos::html;
use leptos::prelude::*;
use rustycut::evaluate::Layer;
use rustycut::scopes::{self, Picture, Scope};
use std::rc::Rc;
use std::time::Duration;
use wasm_bindgen::{Clamped, JsCast};
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, ImageData};

/// Pixels on the longer side of the picture that is measured.
const SIDE: f64 = 256.0;
/// Measuring this often is enough while a video plays.
const PAUSE: Duration = Duration::from_millis(70);

fn show(canvas: &HtmlCanvasElement, picture: &Picture) -> Option<()> {
    let (w, h) = (picture.width as u32, picture.height as u32);
    if (canvas.width(), canvas.height()) != (w, h) {
        canvas.set_width(w);
        canvas.set_height(h);
    }
    let context = canvas.get_context("2d").ok()??;
    let context: CanvasRenderingContext2d = context.unchecked_into();
    let data = ImageData::new_with_u8_clamped_array_and_sh(Clamped(&picture.pixels), w, h).ok()?;
    context.put_image_data(&data, 0.0, 0.0).ok()
}

#[component]
pub fn Scopes(layers: Memo<Vec<Layer>>) -> impl IntoView {
    let session = expect_context::<Session>();
    let drawn = expect_context::<Drawn>();
    let nodes = Scope::ALL.map(|_| NodeRef::<html::Canvas>::new());
    let painter = StoredValue::new_local(None::<Painter>);
    let problem = RwSignal::new(None::<String>);
    let waiting = StoredValue::new(false);
    let measure = move || {
        let result = painter.try_update_value(|painter| {
            if painter.as_ref().is_none_or(Painter::is_lost) {
                let canvas = document().create_element("canvas").ok();
                let canvas = canvas.ok_or("this browser cannot draw")?.unchecked_into();
                let again = move || {
                    drawn.news.try_update(|n| *n += 1);
                };
                *painter = Some(Painter::new(canvas, Rc::new(again))?);
            }
            let painter = painter.as_mut().ok_or("this browser cannot draw")?;
            let longest = session
                .sequence
                .with_untracked(|s| s.width.max(s.height).max(1) as f64);
            paint(painter, session, layers, usize::MAX, SIDE / longest)?;
            painter.pixels()
        });
        match result {
            Some(Ok(((width, height), pixels))) => {
                let picture = Picture {
                    width: width as usize,
                    height: height as usize,
                    pixels,
                };
                for (scope, node) in Scope::ALL.into_iter().zip(nodes) {
                    if let Some(canvas) = node.get_untracked() {
                        show(&canvas, &scopes::draw(scope, &picture));
                    }
                }
            }
            Some(Err(e)) => problem.set(Some(e)),
            None => {}
        }
    };
    Effect::new(move |_| {
        drawn.news.track();
        layers.track();
        session.sequence.track();
        session.media.track();
        if problem.with(Option::is_none) && !waiting.get_value() {
            waiting.set_value(true);
            set_timeout(
                move || {
                    if waiting.try_set_value(false).is_none() {
                        measure();
                    }
                },
                PAUSE,
            );
        }
    });
    view! {
        <div class="scopes">
            {Scope::ALL
                .into_iter()
                .zip(nodes)
                .map(|(scope, node)| {
                    let kind = match scope {
                        Scope::Vectorscope => "scope is-round",
                        Scope::Histogram => "scope",
                        _ => "scope has-levels",
                    };
                    view! {
                        <figure class=kind>
                            <div>
                                <canvas node_ref=node aria-hidden="true"></canvas>
                            </div>
                            <figcaption>{scope.label()}</figcaption>
                        </figure>
                    }
                })
                .collect_view()}
            {move || problem.get().map(|p| view! { <p class="muted">{p}</p> })}
        </div>
    }
}
