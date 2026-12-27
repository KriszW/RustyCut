//! Media files, text and shapes that can be added to the video.

use super::assistant::SpeechModel;
use super::record::Recorder;
use crate::desktop;
use crate::session::Session;
use crate::setup::FfmpegHint;
use crate::ui::*;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use rustycut::*;
use serde_json::json;
use web_sys::{DragEvent, FileList};

const ACCEPT: &str = "video/*,audio/*,image/*,.mkv,.mov,.avi,.flac,.opus,.cube";

/// Length of a new clip for something without a length of its own.
const STILL_MS: Ms = 4000;

fn asset_clip(session: Session, asset: &Asset) -> Clip {
    let sequence = session.sequence.get_untracked();
    let duration = match asset.kind {
        AssetKind::Image => STILL_MS,
        _ => asset.duration_ms.max(1),
    };
    // Shorts are watched full screen, so bars would look wrong.
    let fit = if sequence.height > sequence.width {
        Fit::Cover
    } else {
        Fit::Contain
    };
    Clip::new(
        0,
        duration,
        ClipContent::Media(MediaProps {
            asset_id: asset.id.clone(),
            fit,
            ..Default::default()
        }),
    )
}

/// Adds media at a certain place, for drag and drop.
pub fn add_asset_to_track(session: Session, asset_id: &str, track_id: &str, at: Ms) {
    let project = session.project.get_untracked();
    let sequence = session.sequence.get_untracked();
    let (Some(asset), Some(track)) = (project.asset(asset_id), sequence.track(track_id)) else {
        return;
    };
    if asset.kind == AssetKind::Lut {
        // It is dropped on the clip that gets the look.
        let clip = track
            .clips
            .iter()
            .find(|c| c.start_ms <= at && at < c.end_ms());
        if let Some(clip) = clip.filter(|_| track.kind == TrackKind::Visual) {
            session.select(&clip.id);
            session.apply(use_look(&clip.id, asset));
        }
        return;
    }
    let mut clip = asset_clip(session, asset);
    clip.start_ms = track.free_start(at, clip.duration_ms, None);
    let id = clip.id.clone();
    let track_id = track_id.to_string();
    if session.apply(Command::AddClip { track_id, clip }) {
        session.select(&id);
    }
}

fn use_look(clip_id: &str, asset: &Asset) -> Command {
    Command::SetEffects {
        clip_id: clip_id.into(),
        patch: EffectsPatch {
            lut: Some(asset.id.clone()),
            ..Default::default()
        },
    }
}

#[component]
pub fn MediaLibrary() -> impl IntoView {
    let session = expect_context::<Session>();
    let toasts = expect_context::<Toasts>();
    let picker = NodeRef::<html::Input>::new();
    // Name and percentage of files that are being sent to the server.
    let uploads = RwSignal::new(Vec::<(String, u32)>::new());
    let over = RwSignal::new(false);

    let upload = move |files: Option<FileList>| {
        let (Some(files), Some((project, account))) = (files, session.account()) else {
            return;
        };
        let files: Vec<_> = (0..files.length()).filter_map(|i| files.get(i)).collect();
        uploads.update(|u| u.extend(files.iter().map(|f| (f.name(), 0))));
        spawn_local(async move {
            for file in files {
                let name = file.name();
                let progress = |p: f64| {
                    uploads.try_update(|u| {
                        if let Some(u) = u.iter_mut().find(|u| u.0 == name) {
                            u.1 = (p * 100.0) as u32;
                        }
                    });
                };
                let result = account.upload(&project, &file, progress).await;
                uploads.try_update(|u| u.retain(|u| u.0 != name));
                if let Err(e) = result {
                    toasts.error(format!("{name}: {e}"));
                }
            }
        });
    };
    let add_files = move |_| {
        if session.account().is_some() {
            if let Some(input) = picker.get_untracked() {
                input.click();
            }
            return;
        }
        spawn_local(async move {
            if let Err(e) = desktop::import_media().await {
                toasts.error(e);
            }
        });
    };
    let assets = move || session.project.with(|p| p.assets.clone());
    view! {
        <div
            class="media"
            class:over=over
            on:dragover=move |ev: DragEvent| {
                let files = ev.data_transfer().is_some_and(|d| d.types().includes(&"Files".into(), 0));
                if files && session.account().is_some() {
                    ev.prevent_default();
                    over.set(true);
                }
            }
            on:dragleave=move |_| over.set(false)
            on:drop=move |ev: DragEvent| {
                ev.prevent_default();
                over.set(false);
                upload(ev.data_transfer().and_then(|d| d.files()));
            }
        >
            <h2>"Media"</h2>
            {session.account().is_none().then(|| view! { <FfmpegHint /> })}
            <button
                type="button"
                class="button wide"
                on:click=add_files
                disabled=move || !session.can_edit.get()
            >
                <IconView icon=Icon::Upload />
                "Add files"
            </button>
            <Recorder />
            <input
                node_ref=picker
                type="file"
                multiple
                accept=ACCEPT
                hidden
                on:change=move |ev| {
                    let input: web_sys::HtmlInputElement = event_target(&ev);
                    upload(input.files());
                    input.set_value("");
                }
            />
            <For each=move || uploads.get() key=|u| u.clone() let:item>
                <div class="upload">
                    <span>{item.0.clone()}</span>
                    <progress max="100" value=item.1 aria-label=format!("Uploading {}", item.0)></progress>
                </div>
            </For>
            <Show when=move || assets().is_empty() && uploads.with(Vec::is_empty)>
                <p class="muted">
                    {if session.account().is_some() {
                        "Choose files or drop them here."
                    } else {
                        "Choose files, or copy them into the project folder."
                    }}
                </p>
            </Show>
            <ul class="assets">
                <For each=assets key=|a| a.clone() let:asset>
                    <AssetItem asset />
                </For>
            </ul>
        </div>
    }
}

#[component]
fn AssetItem(asset: Asset) -> impl IntoView {
    let session = expect_context::<Session>();
    let toasts = expect_context::<Toasts>();
    let (id, missing) = (StoredValue::new(asset.id.clone()), asset.missing);
    let picture = move || {
        let asset = id.get_value();
        session.media.with(|m| m.get(&asset)?.thumbnail.clone())
    };
    let icon = match asset.kind {
        AssetKind::Video => Icon::Video,
        AssetKind::Audio => Icon::Audio,
        AssetKind::Image => Icon::Image,
        AssetKind::Lut => Icon::Look,
    };
    let detail = match (missing, asset.kind) {
        (true, _) => "File missing".to_string(),
        (_, AssetKind::Image) => format!("{}×{}", asset.width, asset.height),
        (_, AssetKind::Lut) => "Look (LUT)".to_string(),
        _ => time_text(asset.duration_ms),
    };
    let name = asset.name.clone();
    let (audio, look) = (asset.kind == AssetKind::Audio, asset.kind == AssetKind::Lut);
    let asset = StoredValue::new(asset);
    let add = move |_| {
        if look {
            match asset.with_value(|a| session.for_selected(|c| use_look(&c.id, a))) {
                Some(command) => {
                    session.apply(command);
                }
                None => toasts.info("Select the clips that should get this look first"),
            }
            return;
        }
        let clip = asset.with_value(|a| asset_clip(session, a));
        session.add_clip(clip, audio, false);
    };
    let title = if look {
        format!("Use {name} for the selected clips")
    } else {
        format!("Add {name} at the playhead")
    };
    view! {
        <li>
            <button
                type="button"
                class="asset"
                title=title
                disabled=move || missing || !session.can_edit.get()
                draggable="true"
                on:dragstart=move |ev: DragEvent| {
                    if let Some(data) = ev.data_transfer() {
                        let _ = data.set_data("text/plain", &id.get_value());
                    }
                }
                on:click=add
            >
                <span class="asset-picture">
                    <Show when=move || picture().is_some() fallback=move || view! { <IconView icon /> }>
                        <img src=picture alt="" loading="lazy" draggable="false" />
                    </Show>
                </span>
                <span class="asset-name">{name.clone()}</span>
                <small>{detail}</small>
            </button>
        </li>
    }
}

/// Makes a text and its vertical position for a canvas whose shorter side has the given length.
type TextStyle = fn(f64) -> (TextProps, f64);

#[component]
pub fn TextAndShapes() -> impl IntoView {
    let session = expect_context::<Session>();
    let add_text = move |style: TextStyle| {
        // Sizes follow the shorter side, so they suit both formats.
        let short = session
            .sequence
            .with_untracked(|s| s.width.min(s.height) as f64);
        let (text, y) = style(short);
        let mut clip = Clip::new(0, 3000, ClipContent::Text(text));
        clip.transform.y = y;
        session.add_clip(clip, false, true);
    };
    let add_adjustment = move |_| {
        // Usually it is wanted for everything that comes after the playhead.
        let at = session.playhead.get_untracked();
        let rest = session.sequence.with_untracked(|s| s.duration_ms()) - at;
        let length = if rest > 0 { rest } else { STILL_MS };
        session.add_clip(Clip::new(0, length, ClipContent::Adjustment), false, true);
    };
    let texts: [(&str, &str, TextStyle); 10] = [
        ("Title", "font-family: Poppins", |s| {
            let text = TextProps {
                text: "Title".into(),
                size: s * 0.12,
                shadow: true,
                ..Default::default()
            };
            (text, 0.0)
        }),
        ("HOOK", "font-family: Anton", |s| {
            let text = TextProps {
                text: "WAIT FOR IT".into(),
                font: Font::Anton,
                size: s * 0.15,
                color: "#ffe000".into(),
                stroke_width: s * 0.01,
                shadow: true,
                ..Default::default()
            };
            (text, -0.28)
        }),
        ("Caption", "font-family: Poppins", |s| {
            let text = TextProps {
                text: "Caption".into(),
                size: s * 0.07,
                background: "#000000cc".into(),
                ..Default::default()
            };
            (text, 0.25)
        }),
        ("POSTER", "font-family: 'Bebas Neue'", |s| {
            let text = TextProps {
                text: "POSTER".into(),
                font: Font::BebasNeue,
                size: s * 0.22,
                ..Default::default()
            };
            (text, 0.0)
        }),
        ("Handwritten", "font-family: Pacifico", |s| {
            let text = TextProps {
                text: "Hello".into(),
                font: Font::Pacifico,
                size: s * 0.12,
                ..Default::default()
            };
            (text, 0.0)
        }),
        ("Typed", "font-family: 'Space Mono'", |s| {
            let text = TextProps {
                text: "Once upon a time".into(),
                font: Font::SpaceMono,
                size: s * 0.07,
                animation: TextAnimation::Typewriter,
                animation_ms: 1500,
                ..Default::default()
            };
            (text, 0.0)
        }),
        ("Rising", "font-family: 'DM Serif Display'", |s| {
            let text = TextProps {
                text: "A new chapter".into(),
                font: Font::DmSerifDisplay,
                size: s * 0.12,
                animation: TextAnimation::Rise,
                ..Default::default()
            };
            (text, 0.0)
        }),
        ("SPOKEN", "font-family: 'Archivo Black'", |s| {
            let text = TextProps {
                text: "Every word lights up".into(),
                font: Font::ArchivoBlack,
                size: s * 0.08,
                uppercase: true,
                stroke_width: s * 0.008,
                highlight_color: "#ffe000".into(),
                ..Default::default()
            };
            (text, 0.2)
        }),
        ("Comic", "font-family: Bangers", |s| {
            let text = TextProps {
                text: "Boom!".into(),
                font: Font::Bangers,
                size: s * 0.2,
                color: "#ffe000".into(),
                stroke_width: s * 0.012,
                stroke_color: "#b91c1c".into(),
                ..Default::default()
            };
            (text, -0.1)
        }),
        ("NEWS", "font-family: 'Archivo Black'", |s| {
            let text = TextProps {
                text: "Breaking news".into(),
                font: Font::ArchivoBlack,
                size: s * 0.065,
                uppercase: true,
                background: "#dc2626".into(),
                animation: TextAnimation::Fade,
                ..Default::default()
            };
            (text, 0.32)
        }),
    ];
    let add_shape = move |kind: ShapeKind| {
        let short = session
            .sequence
            .with_untracked(|s| s.width.min(s.height) as f64);
        let size = (short * 0.4).round();
        let shape = ShapeProps {
            shape: kind,
            width: size,
            height: size,
            ..Default::default()
        };
        session.add_clip(
            Clip::new(0, STILL_MS, ClipContent::Shape(shape)),
            false,
            true,
        );
    };
    let locked = move || !session.can_edit.get();
    view! {
        <h2>"Text"</h2>
        <div class="tiles">
            {texts
                .map(|(label, font, style)| {
                    view! {
                        <button
                            type="button"
                            class="tile"
                            style=font
                            disabled=locked
                            on:click=move |_| add_text(style)
                        >
                            {label}
                        </button>
                    }
                })
                .collect_view()}
        </div>
        <h2>"Shapes"</h2>
        <div class="tiles">
            {ShapeKind::ALL
                .map(|kind| {
                    let picture = svg::shape(
                        &ShapeProps {
                            shape: kind,
                            width: 30.0,
                            height: 26.0,
                            ..Default::default()
                        },
                    );
                    view! {
                        <button
                            type="button"
                            class="tile"
                            disabled=locked
                            on:click=move |_| add_shape(kind)
                        >
                            <span class="icon" aria-hidden="true" inner_html=picture.markup></span>
                            {kind.label()}
                        </button>
                    }
                })
                .collect_view()}
        </div>
        <h2>"Adjustment"</h2>
        <button type="button" class="button wide" disabled=locked on:click=add_adjustment>
            <IconView icon=Icon::Adjust />
            "Adjustment layer"
        </button>
        <p class="muted">"Its colours and blur change everything underneath it."</p>
        <Captions />
    }
}

/// Name, words at once (0 for a number that suits the format) and what differs from the default
/// style. The size is a fraction of the shorter side of the canvas.
type CaptionLook = (&'static str, usize, fn(f64) -> TextPatch);

const CAPTIONS: [CaptionLook; 5] = [
    ("Classic", 0, |_| TextPatch::default()),
    ("Highlight", 0, |s| TextPatch {
        font: Some(Font::ArchivoBlack),
        uppercase: Some(true),
        size: Some(s * 0.07),
        highlight_color: Some("#ffe000".into()),
        ..Default::default()
    }),
    ("One word", 1, |s| TextPatch {
        font: Some(Font::Anton),
        uppercase: Some(true),
        size: Some(s * 0.14),
        color: Some("#ffe000".into()),
        ..Default::default()
    }),
    ("As spoken", 5, |s| TextPatch {
        size: Some(s * 0.065),
        animation: Some(TextAnimation::Spoken),
        ..Default::default()
    }),
    ("Box", 0, |s| TextPatch {
        size: Some(s * 0.055),
        background: Some("#000000cc".into()),
        stroke_width: Some(0.0),
        shadow: Some(false),
        ..Default::default()
    }),
];

/// Captions for everything that is said in the open sequence.
#[component]
fn Captions() -> impl IntoView {
    let session = expect_context::<Session>();
    let chosen = RwSignal::new(1usize);
    let no_model = move || session.installed.with(|i| !i.speech_model);
    let start = move |_| {
        let (_, words, style) = CAPTIONS[chosen.get_untracked()];
        let sequence = session.sequence.get_untracked();
        let short = sequence.width.min(sequence.height) as f64;
        session.run_tool(
            "Captions",
            json!({
                "tool": "add_captions",
                "sequence_id": sequence.id,
                "words_per_caption": words,
                "style": style(short),
            }),
        );
    };
    view! {
        <h2>"Captions"</h2>
        <p class="muted">"Writes down everything that is said. You can correct each caption."</p>
        <div class="chips" role="group" aria-label="Caption style">
            {CAPTIONS
                .iter()
                .enumerate()
                .map(|(i, (name, ..))| {
                    view! {
                        <button
                            type="button"
                            class="chip"
                            aria-pressed=move || (chosen.get() == i).to_string()
                            on:click=move |_| chosen.set(i)
                        >
                            {*name}
                        </button>
                    }
                })
                .collect_view()}
        </div>
        <SpeechModel />
        <button
            type="button"
            class="button wide"
            disabled=move || {
                no_model() || !session.can_edit.get() || session.tool.is_running()
            }
            on:click=start
        >
            <IconView icon=Icon::Magic />
            "Add captions"
        </button>
    }
}
