//! The canvas. Objects are placed with the same maths as the export and can be moved, scaled and
//! rotated directly.

use super::cameras::Cameras;
use super::follow::{ObjectPicker, PickerBar};
use super::hide::PointedArea;
use super::painter::{Painter, Shown};
use super::scopes::Scopes;
use crate::session::{Picking, Session};
use crate::ui::*;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use rustycut::evaluate::{
    Layer, effects_at, has_moving_look, largest_blur, layers_at, natural_size, place, played,
    speed_at, volume_at,
};
use rustycut::{
    AssetKind, BlendMode, Clip, ClipContent, Command, Effects, Keyframe, KeyframeProperty, Ms,
    Project, TextPatch, TrackKind, TransformPatch, look, svg,
};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::JsCast;
use web_sys::PointerEvent;

/// Media that is about to be shown is loaded this early.
const PRELOAD_MS: Ms = 3000;
/// Distance in pixels within which objects snap to the centre.
const SNAP: f64 = 7.0;
/// Handles keep this distance in pixels from the edge of the preview.
const HANDLE_MARGIN: f64 = 14.0;
/// Pointer movement below this is a click.
const DRAG_THRESHOLD: f64 = 3.0;

#[derive(Clone, Copy, PartialEq)]
enum Grip {
    Move,
    Scale,
    Rotate,
}

#[derive(Clone, Copy)]
struct Drag {
    grip: Grip,
    /// Pointer position at the start.
    from: (f64, f64),
    /// Centre of the object on the page.
    center: (f64, f64),
    x: f64,
    y: f64,
    scale: f64,
    rotation: f64,
    moved: bool,
}

/// How the drawn part of the preview and the elements on the page work together.
#[derive(Clone, Copy)]
pub struct Drawn {
    /// Changes when a video or picture on the page shows something new.
    pub news: RwSignal<u32>,
    /// So many layers from the bottom are drawn, and their elements are invisible.
    layers: RwSignal<usize>,
}

#[component]
pub fn Stage() -> impl IntoView {
    let session = expect_context::<Session>();
    let drawn = Drawn {
        news: RwSignal::new(0),
        layers: RwSignal::new(0),
    };
    provide_context(drawn);
    let area = NodeRef::<html::Div>::new();
    let space = RwSignal::new((0.0, 0.0));
    observe_size(area, move |e| {
        space.try_set((e.client_width() as f64, e.client_height() as f64));
    });
    let size = Memo::new(move |_| session.sequence.with(|s| (s.width as f64, s.height as f64)));
    // Screen pixels per canvas pixel.
    let zoom = Memo::new(move |_| {
        let ((aw, ah), (w, h)) = (space.get(), size.get());
        ((aw - 24.0) / w).min((ah - 24.0) / h).max(0.01)
    });
    let guides = RwSignal::new((false, false));
    let lines = RwSignal::new(false);
    let scopes = RwSignal::new(false);
    let cameras = RwSignal::new(true);
    let has_cameras = Memo::new(move |_| session.has_cameras());
    let upright = Memo::new(move |_| size.with(|(w, h)| h > w));
    let mounted = Memo::new(move |_| {
        let at = session.playhead.get();
        session.sequence.with(|s| {
            let near =
                |c: &&Clip| c.start_ms <= at + PRELOAD_MS && c.end_ms() + PRELOAD_MS / 3 >= at;
            s.tracks
                .iter()
                .flat_map(|t| {
                    let audio = t.kind == TrackKind::Audio;
                    let clips = t.clips.iter().filter(near);
                    clips.map(move |c| (c.id.clone(), audio))
                })
                .collect::<Vec<_>>()
        })
    });
    let layers = Memo::new(move |_| {
        let at = session.playhead.get();
        session.sequence.with(|s| {
            // At the very end the last frame stays visible.
            let last = (s.duration_ms() - 1).max(0);
            let mut layers = layers_at(s, at.min(last));
            if session.picking.get() == Some(Picking::Follow) {
                // It could hide what it should follow.
                session
                    .selected
                    .with(|id| layers.retain(|l| l.clip_id != *id));
            }
            layers
        })
    });
    let track_pointer = move |ev: PointerEvent| {
        if let Some(element) = area.get_untracked() {
            let (w, h) = size.get_untracked();
            let zoom = zoom.get_untracked();
            let r = element.get_bounding_client_rect();
            let x = (ev.client_x() as f64 - r.left() - r.width() / 2.0) / (w * zoom);
            let y = (ev.client_y() as f64 - r.top() - r.height() / 2.0) / (h * zoom);
            let inside = x.abs() <= 0.5 && y.abs() <= 0.5;
            session.pointer.set(inside.then_some((x, y)));
        }
    };
    let empty = move || session.sequence.with(|s| s.duration_ms() == 0);

    view! {
        <main class="stage" aria-label="Preview" on:pointerdown:capture=finish_typing>
            <div
                class="stage-area"
                node_ref=area
                on:pointermove=track_pointer
                on:pointerleave=move |_| session.pointer.set(None)
                on:pointerdown=move |_| session.select("")
            >
                <div
                    class="canvas"
                    style:width=move || format!("{}px", size.get().0)
                    style:height=move || format!("{}px", size.get().1)
                    style:transform=move || format!("translate(-50%, -50%) scale({})", zoom.get())
                    style:background-color=move || session.sequence.with(|s| s.background.clone())
                >
                    <For each=move || mounted.get() key=|m| m.clone() let:item>
                        {
                            let (id, audio) = item;
                            if audio {
                                view! { <AudioClip id /> }.into_any()
                            } else {
                                view! { <VisualClip id layers size zoom guides /> }.into_any()
                            }
                        }
                    </For>
                    <DrawnLayers layers zoom />
                </div>
                <div
                    class="overlay"
                    style:width=move || format!("{}px", size.get().0 * zoom.get())
                    style:height=move || format!("{}px", size.get().1 * zoom.get())
                >
                    <Show when=move || guides.get().0>
                        <div class="guide vertical"></div>
                    </Show>
                    <Show when=move || guides.get().1>
                        <div class="guide horizontal"></div>
                    </Show>
                    <Show when=empty>
                        <p class="stage-hint">"Add a video from the Media panel to start"</p>
                    </Show>
                    <Show when=move || lines.get()>
                        <div class="grid-lines" class:upright=upright></div>
                    </Show>
                    <Handles layers size zoom space guides />
                    <OtherPeople layers size zoom />
                    <ObjectPicker />
                    <PointedArea />
                </div>
            </div>
            <Show when=move || cameras.get() && has_cameras.get()>
                <Cameras />
            </Show>
            <Show when=move || scopes.get()>
                <Scopes layers />
            </Show>
            <Show
                when=move || session.picking.get().is_some()
                fallback=move || view! { <Transport lines scopes cameras has_cameras /> }
            >
                <PickerBar />
            </Show>
        </main>
    }
}

/// Whether the browser cannot show a clip exactly with its own filters.
fn needs_drawing(project: &Project, clip: &Clip) -> bool {
    let animated = |k: &Keyframe| k.property == KeyframeProperty::LutStrength;
    let e = &clip.effects;
    let lut = e.lut_strength > 0.0 || clip.keyframes.iter().any(animated);
    // The browser's own blur makes the edges darker.
    let blurry = largest_blur(clip) > 0.0;
    let asset = clip.media().and_then(|m| project.asset(&m.asset_id));
    let hiding = asset.is_some_and(|a| !a.hidden_areas.is_empty());
    let special = clip.is_adjustment() || clip.look_area.is_some() || hiding;
    special || blurry || !e.lut.is_empty() && lut
}

/// The picture or video of a clip on the page.
fn shown(id: &str) -> Option<Shown> {
    // Ids only have letters, digits, _ and -.
    let layer = document().query_selector(&format!(".canvas [data-clip={id:?}]"));
    let layer = layer.ok()??;
    if let Ok(Some(video)) = layer.query_selector("video") {
        return Some(Shown::Video(video.unchecked_into()));
    }
    let image = layer.query_selector(".picture > img").ok()??;
    Some(Shown::Image(image.unchecked_into()))
}

/// Draws the lowest `count` layers at the playhead.
pub fn paint(
    painter: &mut Painter,
    session: Session,
    layers: Memo<Vec<Layer>>,
    count: usize,
    scale: f64,
) -> Result<(), String> {
    let address = |id: &str| {
        let media = session.media;
        media.with_untracked(|m| Some(m.get(id)?.playable.clone()))
    };
    session.project.with_untracked(|project| {
        session.sequence.with_untracked(|sequence| {
            layers.with_untracked(|layers| {
                let last = (sequence.duration_ms() - 1).max(0);
                let at = session.playhead.get_untracked().min(last);
                let layers = &layers[..count.min(layers.len())];
                painter.draw(project, sequence, layers, at, scale, &shown, &address)
            })
        })
    })
}

/// Draws the lower layers if one of them needs more than the browser can do with filters. The
/// elements stay on the page, because they play the videos and can be moved.
#[component]
fn DrawnLayers(layers: Memo<Vec<Layer>>, zoom: Memo<f64>) -> impl IntoView {
    let session = expect_context::<Session>();
    let toasts = expect_context::<Toasts>();
    let drawn = expect_context::<Drawn>();
    let node = NodeRef::<html::Canvas>::new();
    let painter = StoredValue::new_local(None::<Painter>);
    let failed = RwSignal::new(false);
    let waiting = StoredValue::new(false);
    let needed = Memo::new(move |_| {
        if failed.get() {
            return 0;
        }
        let clips = session.project.with(|p| {
            session.sequence.with(|s| {
                let all = s.tracks.iter().flat_map(|t| &t.clips);
                let special = all.filter(|c| needs_drawing(p, c));
                special.map(|c| c.id.clone()).collect::<Vec<_>>()
            })
        });
        let last = layers.with(|l| l.iter().rposition(|l| clips.contains(&l.clip_id)));
        last.map_or(0, |i| i + 1)
    });
    let draw = move || {
        let count = needed.get_untracked();
        let Some(canvas) = node.get_untracked().filter(|_| count > 0) else {
            return;
        };
        let result = painter.try_update_value(|painter| {
            if painter.as_ref().is_none_or(Painter::is_lost) {
                let again = move || {
                    drawn.news.try_update(|n| *n += 1);
                };
                *painter = Some(Painter::new(canvas, Rc::new(again))?);
            }
            let Some(painter) = painter else {
                return Ok(());
            };
            let pixels = window().device_pixel_ratio();
            let scale = (zoom.get_untracked() * pixels).min(1.0);
            paint(painter, session, layers, count, scale)?;
            painter.present();
            Ok::<(), String>(())
        });
        match result {
            Some(Ok(())) => drawn.layers.set(count),
            Some(Err(e)) => {
                failed.set(true);
                toasts.error(format!(
                    "The preview cannot show every look and hidden face here, but the export can: {e}"
                ));
            }
            None => {}
        }
    };
    Effect::new(move |_| {
        drawn.news.track();
        layers.track();
        zoom.track();
        session.sequence.track();
        session.media.track();
        if needed.get() == 0 {
            drawn.layers.set(0);
            return;
        }
        // Several changes at once are drawn together.
        if !waiting.get_value() {
            waiting.set_value(true);
            request_animation_frame(move || {
                if waiting.try_set_value(false).is_none() {
                    draw();
                }
            });
        }
    });
    let style = move || match drawn.layers.get() {
        0 => "visibility: hidden".to_string(),
        n => format!("z-index: {}", n - 1),
    };
    view! { <canvas class="drawn-layers" node_ref=node style=style aria-hidden="true"></canvas> }
}

#[component]
fn Transport(
    /// Whether lines for composing the picture are shown.
    lines: RwSignal<bool>,
    scopes: RwSignal<bool>,
    /// Whether all cameras are shown next to each other.
    cameras: RwSignal<bool>,
    has_cameras: Memo<bool>,
) -> impl IntoView {
    let session = expect_context::<Session>();
    let full_screen = |()| {
        if document().fullscreen_element().is_some() {
            document().exit_fullscreen();
        } else if let Ok(Some(stage)) = document().query_selector(".stage") {
            let _ = stage.request_fullscreen();
        }
    };
    let icon = Signal::derive(move || {
        if session.playing.get() {
            Icon::Pause
        } else {
            Icon::Play
        }
    });
    let label = Signal::derive(move || {
        String::from(if session.playing.get() {
            "Pause"
        } else {
            "Play"
        })
    });
    view! {
        <div class="transport">
            <IconButton
                icon=Icon::Start
                label="Go to the start"
                on_press=move |()| session.seek(0)
            />
            <IconButton icon label class="play" on_press=move |()| session.toggle_play() />
            <span class="time">
                {move || time_text(session.playhead.get())} " / "
                {move || time_text(session.sequence.with(|s| s.duration_ms()))}
            </span>
            <IconButton
                icon=Icon::Grid
                label="Show thirds and the area that apps do not cover"
                pressed=Signal::from(lines)
                on_press=move |()| lines.update(|l| *l = !*l)
            />
            <IconButton
                icon=Icon::Scopes
                label="Show scopes for brightness and colour"
                pressed=Signal::from(scopes)
                on_press=move |()| scopes.update(|s| *s = !*s)
            />
            <Show when=move || has_cameras.get()>
                <IconButton
                    icon=Icon::Cameras
                    label="Show all cameras"
                    pressed=Signal::from(cameras)
                    on_press=move |()| cameras.update(|c| *c = !*c)
                />
            </Show>
            <IconButton icon=Icon::FullScreen label="Full screen" on_press=full_screen />
        </div>
    }
}

/// Finds a clip of the current sequence. It is empty for a moment while a clip is being removed.
fn clip_signal(session: Session, id: String) -> Memo<Option<Clip>> {
    Memo::new(move |_| {
        session.sequence.with(|s| {
            let mut clips = s.tracks.iter().flat_map(|t| &t.clips);
            clips.find(|c| c.id == id).cloned()
        })
    })
}

#[component]
fn VisualClip(
    id: String,
    layers: Memo<Vec<Layer>>,
    size: Memo<(f64, f64)>,
    zoom: Memo<f64>,
    guides: RwSignal<(bool, bool)>,
) -> impl IntoView {
    let session = expect_context::<Session>();
    let drawn = expect_context::<Drawn>();
    let clip = clip_signal(session, id.clone());
    let id = StoredValue::new(id);
    let position = Memo::new(move |_| {
        id.with_value(|id| {
            layers.with(|l| {
                l.iter()
                    .position(|l| l.clip_id == *id)
                    .map(|i| (i, l[i].clone()))
            })
        })
    });
    let natural = Memo::new(move |_| {
        let project = session.project.get();
        let sequence = session.sequence.get();
        clip.get()
            .map(|c| natural_size(&project, &sequence, &c))
            .unwrap_or((1.0, 1.0))
    });
    let outer = move || {
        let (Some((order, l)), Some(clip)) = (position.get(), clip.get()) else {
            return "visibility: hidden".to_string();
        };
        let ((w, h), (nw, nh)) = (size.get(), natural.get());
        let t = &clip.transform;
        let (cw, ch) = (
            nw * (1.0 - t.crop_left - t.crop_right),
            nh * (1.0 - t.crop_top - t.crop_bottom),
        );
        let visible = if l.covered == [0.0; 4] {
            String::new()
        } else {
            let [top, right, bottom, left] = l.covered.map(|c| c * 100.0);
            format!("clip-path: inset({top}% {right}% {bottom}% {left}%);")
        };
        let flip = |on: bool| if on { -1.0 } else { 1.0 };
        // Chromium does not draw anything without a size, and sometimes forgets to do it later.
        let scale = l.scale.max(0.001);
        format!(
            "z-index: {order}; left: {}px; top: {}px; width: {}px; height: {}px; opacity: {}; \
             transform: translate(-50%, -50%) rotate({}deg) scale({}, {}); mix-blend-mode: {}; {visible}",
            w * (0.5 + l.x),
            h * (0.5 + l.y),
            cw,
            ch,
            l.opacity,
            l.rotation,
            scale * flip(t.flip_h),
            scale * flip(t.flip_v),
            css_blend(clip.effects.blend),
        )
    };
    // Only changes with the playhead if the colours are animated.
    let effects = Memo::new(move |_| {
        clip.with(|c| {
            let c = c.as_ref()?;
            if !has_moving_look(c) {
                return Some(c.effects.clone());
            }
            let local = session.playhead.get() - c.start_ms;
            Some(effects_at(c, local as f64))
        })
    });
    let look = Memo::new(move |_| {
        let key = clip.with(|c| c.as_ref().and_then(|c| c.key.clone()));
        effects.with(|e| {
            let e = e.as_ref()?;
            Some([
                look::svg_filter(e, key.as_ref()),
                css_filters(e),
                look::svg_tables(e),
                css_blur(e),
            ])
        })
    });
    let filter_id = id.with_value(|id| format!("look-{id}"));
    let filter_element = {
        let filter_id = filter_id.clone();
        move || {
            let [first, _, second, _] = look.get().unwrap_or_default();
            // The browser would otherwise calculate with linear colours.
            let filter = |id: &str, content: &str| {
                format!(
                    r#"<filter id="{filter_id}{id}" x="0" y="0" width="100%" height="100%" color-interpolation-filters="sRGB">{content}</filter>"#
                )
            };
            let (first, second) = (filter("", &first), filter("-tables", &second));
            format!(r#"<svg width="0" height="0">{first}{second}</svg>"#)
        }
    };
    let filters = move || {
        let [first, css, second, blur] = look.get().unwrap_or_default();
        let own = |id: &str, content: &str| {
            if content.is_empty() {
                String::new()
            } else {
                format!("url(#{filter_id}{id}) ")
            }
        };
        let all = own("", &first) + &css + &own("-tables", &second) + &blur;
        if all.is_empty() { "none".into() } else { all }
    };
    let cropped = Memo::new(move |_| {
        let (nw, nh) = natural.get();
        clip.with(|c| {
            c.as_ref().map_or((nw, nh), |c| {
                let t = &c.transform;
                (
                    nw * (1.0 - t.crop_left - t.crop_right),
                    nh * (1.0 - t.crop_top - t.crop_bottom),
                )
            })
        })
    });
    let circle = Memo::new(move |_| {
        let (w, h) = cropped.get();
        let radius = position.with(|p| p.as_ref()?.1.circle)? * (w / 2.0).hypot(h / 2.0);
        Some(format!("circle({radius}px at center)"))
    });
    let mask = Memo::new(move |_| {
        let (w, h) = cropped.get();
        clip.with(|c| {
            let mask = c.as_ref()?.mask.as_ref()?;
            Some(format!(
                "url(\"{}\")",
                svg::data_url(&svg::mask(mask, w, h))
            ))
        })
    });
    let vignette = Memo::new(move |_| {
        let (w, h) = cropped.get();
        let strength = clip.with(|c| c.as_ref().map_or(0.0, |c| c.effects.vignette));
        (strength > 0.0)
            .then(|| format!("url(\"{}\")", svg::data_url(&svg::vignette(strength, w, h))))
    });
    let inner = move || {
        let (nw, nh) = natural.get();
        let (left, top) = clip.get().map_or((0.0, 0.0), |c| {
            (c.transform.crop_left, c.transform.crop_top)
        });
        format!(
            "width: {nw}px; height: {nh}px; left: {}px; top: {}px;",
            -nw * left,
            -nh * top
        )
    };
    // The element only has to be replaced when the clip shows something else.
    let kind = Memo::new(move |_| {
        let project = session.project.get();
        match clip.get()?.content {
            ClipContent::Media(m) => project
                .asset(&m.asset_id)
                .map(|a| (a.kind, a.id.clone(), a.missing)),
            _ => None,
        }
    });
    let content = move || match kind.get() {
        Some((_, _, true)) => view! {
            <div class="missing" style=inner>
                <span>"File missing"</span>
            </div>
        }
        .into_any(),
        Some((AssetKind::Image, asset, _)) => {
            let source = move || {
                session
                    .media
                    .with(|m| Some(m.get(&asset)?.playable.clone()))
            };
            let news = move |_| drawn.news.update(|n| *n += 1);
            view! {
                <img
                    alt=""
                    draggable="false"
                    crossorigin="anonymous"
                    style=inner
                    src=source
                    on:load=news
                />
            }
            .into_any()
        }
        Some((_, asset, _)) => {
            let active = Signal::derive(move || position.get().map(|p| p.1.source_ms));
            view! { <MediaElement clip asset active style=Signal::derive(inner) /> }.into_any()
        }
        None => {
            // Time since the start of the clip, on the same frames as in the exported video.
            let local = Memo::new(move |_| {
                let (start, animated) = clip.with(|c| match c {
                    Some(c) => (
                        c.start_ms,
                        matches!(&c.content, ClipContent::Text(t) if t.is_animated()),
                    ),
                    None => (0, false),
                });
                if !animated {
                    return 0;
                }
                let fps = session.sequence.with(|s| s.fps.max(1) as f64);
                let frame =
                    ((session.playhead.get() - start).max(0) as f64 * fps / 1000.0 + 0.01).floor();
                (frame * 1000.0 / fps).round() as Ms
            });
            let markup = Memo::new(move |_| {
                clip.with(|c| {
                    let Some(c) = c else {
                        return String::new();
                    };
                    match &c.content {
                        ClipContent::Text(t) if t.is_animated() => {
                            svg::text_at(t, local.get(), c.duration_ms).markup
                        }
                        ClipContent::Text(t) => svg::text(t).markup,
                        ClipContent::Shape(s) => svg::shape(s).markup,
                        ClipContent::Media(_) | ClipContent::Adjustment => String::new(),
                    }
                })
            });
            // Colours are checked and text is escaped by the shared library.
            view! { <div class="drawing" style=inner inner_html=markup></div> }.into_any()
        }
    };
    let press = move |ev: PointerEvent| {
        if ev.button() != 0 {
            return;
        }
        ev.stop_propagation();
        session.select(&id.get_value());
        start_drag(session, Grip::Move, &ev, layers, size, zoom, guides);
    };
    view! {
        <div
            class="layer"
            class:is-drawn=move || {
                position.with(|p| p.as_ref().is_some_and(|p| p.0 < drawn.layers.get()))
            }
            class:is-adjustment=move || {
                let adjusts = clip.with(|c| c.as_ref().is_some_and(Clip::is_adjustment));
                adjusts && !session.selection.with(|s| id.with_value(|id| s.contains(id)))
            }
            data-clip=id.get_value()
            style=outer
            on:pointerdown=press
        >
            <div class="filter-source" aria-hidden="true" inner_html=filter_element></div>
            <div
                class="masked"
                style:clip-path=move || circle.get()
                style:mask-image=move || mask.get()
                style:-webkit-mask-image=move || mask.get()
            >
                <div class="picture" style:filter=filters>
                    {content}
                </div>
                <Show when=move || vignette.with(Option::is_some)>
                    <div class="vignette" style:background-image=move || vignette.get()></div>
                </Show>
            </div>
        </div>
    }
}

fn css_blend(mode: BlendMode) -> &'static str {
    match mode {
        BlendMode::Normal => "normal",
        BlendMode::Multiply => "multiply",
        BlendMode::Screen => "screen",
        BlendMode::Overlay => "overlay",
        BlendMode::HardLight => "hard-light",
        BlendMode::Darken => "darken",
        BlendMode::Lighten => "lighten",
        BlendMode::Add => "plus-lighter",
        BlendMode::Difference => "difference",
    }
}

fn css_filters(e: &Effects) -> String {
    let mut filter = String::new();
    for (name, value, neutral, unit) in [
        ("brightness", e.brightness, 1.0, ""),
        ("contrast", e.contrast, 1.0, ""),
        ("saturate", e.saturation, 1.0, ""),
        ("hue-rotate", e.hue, 0.0, "deg"),
    ] {
        if value != neutral {
            filter += &format!("{name}({value}{unit}) ");
        }
    }
    filter
}

fn css_blur(e: &Effects) -> String {
    if e.blur > 0.0 {
        format!("blur({}px)", e.blur)
    } else {
        String::new()
    }
}

#[component]
fn AudioClip(id: String) -> impl IntoView {
    let session = expect_context::<Session>();
    let clip = clip_signal(session, id);
    let asset = Memo::new(move |_| {
        clip.get()
            .and_then(|c| c.media().map(|m| m.asset_id.clone()))
    });
    let active = Signal::derive(move || {
        let (clip, at) = (clip.get()?, session.playhead.get());
        let local = at - clip.start_ms;
        let from = clip.media()?.source_in_ms;
        (local >= 0 && local < clip.duration_ms).then(|| from + played(&clip, local as f64) as Ms)
    });
    move || {
        asset
            .get()
            .map(|asset| view! { <MediaElement clip asset active style="display: none" /> })
    }
}

/// A video or audio element that follows the playhead.
#[component]
pub fn MediaElement(
    clip: Memo<Option<Clip>>,
    asset: String,
    /// Position in the file while the clip is visible.
    #[prop(into)]
    active: Signal<Option<Ms>>,
    #[prop(into)] style: Signal<String>,
) -> impl IntoView {
    let session = expect_context::<Session>();
    let drawn = expect_context::<Drawn>();
    let node = NodeRef::<html::Video>::new();
    let seeked = RwSignal::new(0u32);
    let failed = RwSignal::new(false);
    let source = {
        let asset = asset.clone();
        Memo::new(move |_| {
            session
                .media
                .with(|m| Some(m.get(&asset)?.playable.clone()))
        })
    };
    let preparing = move || {
        session
            .media
            .with(|m| m.get(&asset).is_none_or(|m| !m.ready))
    };
    let muted = Memo::new(move |_| {
        session.sequence.with(|s| {
            clip.with(|c| {
                let Some(c) = c else { return true };
                let track = s
                    .tracks
                    .iter()
                    .find(|t| t.clips.iter().any(|x| x.id == c.id));
                c.audio.muted || track.is_none_or(|t| t.muted)
            })
        })
    });
    Effect::new(move |_| {
        source.track();
        failed.set(false);
    });
    Effect::new(move |_| {
        let Some(element) = node.get() else { return };
        seeked.track();
        source.track();
        let Some(clip) = clip.get() else {
            let _ = element.pause();
            return;
        };
        let local = session.playhead.get() - clip.start_ms;
        let speed = speed_at(&clip, local as f64);
        let first = clip.media().map_or(0, |m| m.source_in_ms) as f64 / 1000.0;
        let wanted = active.get().map(|ms| ms as f64 / 1000.0);
        let playing = session.playing.get() && wanted.is_some();
        // Before it is shown, a clip waits at its first frame.
        let target = wanted.unwrap_or(first);
        let distance = (element.current_time() - target).abs();
        element.set_muted(muted.get());
        element.set_volume(volume_at(&clip, local).min(1.0));
        if playing {
            // Changing it for every little difference would make the sound rough.
            if (element.playback_rate() / speed - 1.0).abs() > 0.02 || speed == 1.0 {
                element.set_playback_rate(speed.clamp(0.1, 10.0));
            }
            if element.paused() {
                if distance > 0.05 {
                    element.set_current_time(target);
                }
                if let Ok(started) = element.play() {
                    // It fails if somebody stops again right away, which does not matter.
                    spawn_local(async move {
                        let _ = wasm_bindgen_futures::JsFuture::from(started).await;
                    });
                }
            } else if distance > 0.3 && !element.seeking() {
                element.set_current_time(target);
            }
        } else {
            if !element.paused() {
                let _ = element.pause();
            }
            // Wait for the previous seek. Its end runs this effect again.
            if distance > 0.012 && !element.seeking() {
                element.set_current_time(target);
            }
        }
    });
    // Browsers built on Chromium sometimes keep showing an older picture after quick jumps, and on
    // Android they show nothing before the first seek. Another tiny seek brings the right picture.
    let repainted = StoredValue::new(f64::NAN);
    let repaint = move || {
        let resting = move || {
            let element = node.try_get_untracked().flatten()?;
            (element.paused() && !element.seeking()).then_some(element)
        };
        let Some(at) = resting().map(|e| e.current_time()) else {
            return;
        };
        let known = repainted.get_value();
        if (at - known).abs() < 0.002 {
            return;
        }
        set_timeout(
            move || {
                if let Some(element) = resting()
                    && element.current_time() == at
                {
                    repainted.set_value(at);
                    element.set_current_time(at + 0.0005);
                }
            },
            std::time::Duration::from_millis(120),
        );
    };
    view! {
        <video
            node_ref=node
            preload="auto"
            playsinline
            disablepictureinpicture
            crossorigin="anonymous"
            style=style
            src=source
            on:seeked=move |_| {
                seeked.update(|n| *n += 1);
                drawn.news.update(|n| *n += 1);
                repaint();
            }
            on:loadeddata=move |_| {
                seeked.update(|n| *n += 1);
                drawn.news.update(|n| *n += 1);
                // This can be another file than before.
                repainted.set_value(f64::NAN);
                repaint();
            }
            on:error=move |_| failed.set(true)
        ></video>
        <Show when=move || failed.get() && active.get().is_some()>
            <div class="missing" style=style>
                <span>
                    {if preparing() { "Preparing preview…" } else { "This file cannot be shown" }}
                </span>
            </div>
        </Show>
    }
}

fn selected_layer(session: Session, layers: Memo<Vec<Layer>>) -> Option<Layer> {
    session
        .selected
        .with(|id| layers.with(|l| l.iter().find(|l| l.clip_id == *id).cloned()))
}

/// Where a layer is on the canvas, in screen pixels.
#[derive(Clone, PartialEq)]
struct Outline {
    center: (f64, f64),
    size: (f64, f64),
    rotation: f64,
}

/// A handle and whether it had to be moved to stay within reach.
#[derive(Clone, PartialEq)]
struct Handle {
    style: String,
    moved: bool,
}

impl Outline {
    fn style(&self) -> String {
        format!(
            "left: {}px; top: {}px; width: {}px; height: {}px; \
             transform: translate(-50%, -50%) rotate({}deg);",
            self.center.0, self.center.1, self.size.0, self.size.1, self.rotation
        )
    }

    /// The handle at a distance from the centre. A video that fills the picture can be much larger
    /// than the preview, so its corners may be far outside.
    fn handle(&self, (dx, dy): (f64, f64), canvas: (f64, f64), space: (f64, f64)) -> Handle {
        let (sin, cos) = self.rotation.to_radians().sin_cos();
        let x = self.center.0 + dx * cos - dy * sin;
        let y = self.center.1 + dx * sin + dy * cos;
        // The canvas is in the middle of the space.
        let within = |at: f64, canvas: f64, space: f64| {
            let half = (space / 2.0 - HANDLE_MARGIN).max(0.0);
            at.clamp(canvas / 2.0 - half, canvas / 2.0 + half)
        };
        let near = (within(x, canvas.0, space.0), within(y, canvas.1, space.1));
        Handle {
            style: format!(
                "left: {}px; top: {}px; transform: translate(-50%, -50%) rotate({}deg);",
                near.0, near.1, self.rotation
            ),
            moved: near != (x, y),
        }
    }
}

fn outline(session: Session, layer: &Layer, (w, h): (f64, f64), zoom: f64) -> Option<Outline> {
    let project = session.project.get();
    let sequence = session.sequence.get();
    let mut clips = sequence.tracks.iter().flat_map(|t| &t.clips);
    let clip = clips.find(|c| c.id == layer.clip_id)?;
    let (nw, nh) = natural_size(&project, &sequence, clip);
    let t = &clip.transform;
    let k = layer.scale * zoom;
    Some(Outline {
        center: (w * zoom * (0.5 + layer.x), h * zoom * (0.5 + layer.y)),
        size: (
            nw * k * (1.0 - t.crop_left - t.crop_right),
            nh * k * (1.0 - t.crop_top - t.crop_bottom),
        ),
        rotation: layer.rotation,
    })
}

#[component]
fn Handles(
    layers: Memo<Vec<Layer>>,
    size: Memo<(f64, f64)>,
    zoom: Memo<f64>,
    /// Size of the area around the canvas.
    space: RwSignal<(f64, f64)>,
    guides: RwSignal<(bool, bool)>,
) -> impl IntoView {
    let session = expect_context::<Session>();
    let shown = Memo::new(move |_| {
        let layer = selected_layer(session, layers)?;
        outline(session, &layer, size.get(), zoom.get())
    });
    // Moves with the object: the side of the centre, and pixels beyond the edge.
    let handle = move |(x, y): (f64, f64), beyond: f64| {
        Memo::new(move |_| {
            let outline = shown.get()?;
            let ((w, h), zoom) = (size.get(), zoom.get());
            let from_center = (
                x * outline.size.0 / 2.0,
                y * (outline.size.1 / 2.0 + beyond),
            );
            Some(outline.handle(from_center, (w * zoom, h * zoom), space.get()))
        })
    };
    let handles = [
        ("nw", handle((-1.0, -1.0), 0.0), Grip::Scale),
        ("ne", handle((1.0, -1.0), 0.0), Grip::Scale),
        ("sw", handle((-1.0, 1.0), 0.0), Grip::Scale),
        ("se", handle((1.0, 1.0), 0.0), Grip::Scale),
        ("rotate", handle((0.0, -1.0), 29.0), Grip::Rotate),
    ];
    let grab = move |grip: Grip| {
        move |ev: PointerEvent| {
            ev.stop_propagation();
            start_drag(session, grip, &ev, layers, size, zoom, guides);
        }
    };
    let nudge = move |ev: web_sys::KeyboardEvent| {
        let step = if ev.shift_key() { 0.05 } else { 0.005 };
        let (dx, dy) = match ev.key().as_str() {
            "ArrowLeft" => (-step, 0.0),
            "ArrowRight" => (step, 0.0),
            "ArrowUp" => (0.0, -step),
            "ArrowDown" => (0.0, step),
            _ => return,
        };
        ev.prevent_default();
        if let (Some(clip), Some(l)) = (
            session.clip.get_untracked(),
            untrack(|| selected_layer(session, layers)),
        ) {
            let patch = TransformPatch {
                x: (dx != 0.0).then_some(l.x + dx),
                y: (dy != 0.0).then_some(l.y + dy),
                ..Default::default()
            };
            let local = session.playhead.get_untracked() - clip.start_ms;
            session.apply(place(&clip, local, &patch));
        }
    };
    let is_shown = Memo::new(move |_| shown.with(Option::is_some) && session.can_edit.get());
    view! {
        <Show when=move || is_shown.get()>
            <div
                class="handles"
                style=move || shown.with(|s| s.as_ref().map(Outline::style))
                tabindex="0"
                role="group"
                aria-label="Selected object. Move it with the arrow keys."
                on:keydown=nudge
            ></div>
            {handles
                .map(|(name, handle, grip)| {
                    view! {
                        <span
                            class=format!("handle {name}")
                            class:moved=move || handle.with(|h| h.as_ref().is_some_and(|h| h.moved))
                            style=move || handle.with(|h| h.as_ref().map(|h| h.style.clone()))
                            on:pointerdown=grab(grip)
                        ></span>
                    }
                })
                .collect_view()}
        </Show>
    }
}

#[component]
fn OtherPeople(layers: Memo<Vec<Layer>>, size: Memo<(f64, f64)>, zoom: Memo<f64>) -> impl IntoView {
    let session = expect_context::<Session>();
    let here = move || {
        let id = session.sequence.with(|s| s.id.clone());
        let mut members = session.members.get();
        members.retain(|m| m.presence.sequence_id == id);
        members
    };
    move || {
        let (size, zoom) = (size.get(), zoom.get());
        here()
            .into_iter()
            .map(|m| {
                let selection = layers
                    .with(|l| l.iter().find(|l| l.clip_id == m.presence.clip_id).cloned())
                    .and_then(|l| outline(session, &l, size, zoom))
                    .map(|outline| {
                        let style = format!("{} border-color: {}", outline.style(), m.color);
                        view! { <div class="their-selection" style=style></div> }
                    });
                let pointer = m.presence.pointer.map(|(x, y)| {
                    let style = format!(
                        "left: {}px; top: {}px; color: {}",
                        size.0 * zoom * (0.5 + x),
                        size.1 * zoom * (0.5 + y),
                        m.color
                    );
                    view! {
                        <div class="their-pointer" style=style>
                            <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
                                <path d="M1 1l5 14 2.5-6L15 6.500z" fill="currentColor" />
                            </svg>
                            <span style:background-color=m.color.clone()>{m.name.clone()}</span>
                        </div>
                    }
                });
                view! {
                    {selection}
                    {pointer}
                }
            })
            .collect_view()
    }
}

/// Follows the pointer until it is released, then stores the result as one edit.
fn start_drag(
    session: Session,
    grip: Grip,
    ev: &PointerEvent,
    layers: Memo<Vec<Layer>>,
    size: Memo<(f64, f64)>,
    zoom: Memo<f64>,
    guides: RwSignal<(bool, bool)>,
) {
    let (Some(clip), Some(layer)) = (
        session.clip.get_untracked(),
        untrack(|| selected_layer(session, layers)),
    ) else {
        return;
    };
    if !session.can_edit.get_untracked() {
        return;
    }
    session.playing.set(false);
    ev.prevent_default();
    let (w, h) = size.get_untracked();
    let k = zoom.get_untracked();
    let canvas = document()
        .query_selector(".overlay")
        .ok()
        .flatten()
        .map(|e| e.get_bounding_client_rect());
    let Some(canvas) = canvas else { return };
    let mut drag = Drag {
        grip,
        from: (ev.client_x() as f64, ev.client_y() as f64),
        center: (
            canvas.left() + w * k * (0.5 + layer.x),
            canvas.top() + h * k * (0.5 + layer.y),
        ),
        x: layer.x,
        y: layer.y,
        scale: layer.scale,
        rotation: layer.rotation,
        moved: false,
    };
    let local = session.playhead.get_untracked() - clip.start_ms;
    let latest = Rc::new(RefCell::new(None::<Command>));
    let result = latest.clone();
    follow_pointer(
        ev.pointer_id(),
        move |ev| {
            let at = (ev.client_x() as f64, ev.client_y() as f64);
            let (dx, dy) = (at.0 - drag.from.0, at.1 - drag.from.1);
            if !drag.moved && dx.hypot(dy) < DRAG_THRESHOLD {
                return;
            }
            drag.moved = true;
            let from_center = |p: (f64, f64)| (p.0 - drag.center.0, p.1 - drag.center.1);
            let (a, b) = (from_center(drag.from), from_center(at));
            let mut patch = TransformPatch::default();
            match drag.grip {
                Grip::Move => {
                    let (mut x, mut y) = (drag.x + dx / (w * k), drag.y + dy / (h * k));
                    let snap = !ev.alt_key();
                    let snap_x = snap && (x * w * k).abs() < SNAP;
                    let snap_y = snap && (y * h * k).abs() < SNAP;
                    if snap_x {
                        x = 0.0;
                    }
                    if snap_y {
                        y = 0.0;
                    }
                    guides.set((snap_x, snap_y));
                    (patch.x, patch.y) = (Some(x), Some(y));
                }
                Grip::Scale => {
                    let ratio = b.0.hypot(b.1) / a.0.hypot(a.1).max(12.0);
                    patch.scale = Some((drag.scale * ratio).clamp(0.01, 20.0));
                }
                Grip::Rotate => {
                    let turn = (b.1.atan2(b.0) - a.1.atan2(a.0)).to_degrees();
                    let mut angle = (drag.rotation + turn + 540.0).rem_euclid(360.0) - 180.0;
                    let step = if ev.shift_key() { 15.0 } else { 90.0 };
                    let nearest = (angle / step).round() * step;
                    if ev.shift_key() || (angle - nearest).abs() < 3.0 {
                        angle = nearest;
                    }
                    patch.rotation = Some(angle);
                }
            }
            let command = place(&clip, local, &patch);
            session.preview(command.clone());
            latest.replace(Some(command));
        },
        move |finished| {
            guides.set((false, false));
            match result.take().filter(|_| finished) {
                Some(command) => {
                    session.apply(command);
                }
                None => session.cancel_preview(),
            }
        },
    );
}

/// Calls `moved` for every movement of a pointer and `ended` once. `ended` gets false if the system
/// took the pointer away, for example to scroll.
///
/// The element under the pointer can be removed meanwhile, for example when a clip is dragged to
/// another track. That is why nothing here, or in the callers, is kept in a `StoredValue`.
pub fn follow_pointer(
    pointer: i32,
    moved: impl FnMut(PointerEvent) + 'static,
    ended: impl FnOnce(bool) + 'static,
) {
    use leptos::ev::{pointercancel, pointermove, pointerup};
    type Handles = Vec<WindowListenerHandle>;
    let handles = Rc::new(RefCell::new(Handles::new()));
    let moved = RefCell::new(moved);
    let ended = Rc::new(RefCell::new(Some(ended)));
    let finish = {
        let handles = handles.clone();
        move |id: i32, complete: bool| {
            if id != pointer {
                return;
            }
            for handle in handles.take() {
                handle.remove();
            }
            let ended = ended.take();
            if let Some(ended) = ended {
                ended(complete);
            }
        }
    };
    let finish_up = finish.clone();
    let list = vec![
        window_event_listener(pointermove, move |ev| {
            if ev.pointer_id() == pointer {
                (moved.borrow_mut())(ev);
            }
        }),
        window_event_listener(pointerup, move |ev| finish_up(ev.pointer_id(), true)),
        window_event_listener(pointercancel, move |ev| finish(ev.pointer_id(), false)),
    ];
    handles.replace(list);
}

/// Changes the words of a text clip.
pub fn set_text(clip: &Clip, text: String) -> Command {
    Command::SetText {
        clip_id: clip.id.clone(),
        patch: TextPatch {
            text: Some(text),
            ..Default::default()
        },
    }
}
