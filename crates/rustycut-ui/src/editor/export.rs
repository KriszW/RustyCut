//! Rendering the finished video.

use crate::desktop;
use crate::session::Session;
use crate::ui::*;
use crate::work::{Running, Work};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

#[component]
pub fn Export(open: RwSignal<bool>) -> impl IntoView {
    let session = expect_context::<Session>();
    let toasts = expect_context::<Toasts>();
    let quality = RwSignal::new("standard".to_string());
    let encoder = RwSignal::new("auto".to_string());
    let format = RwSignal::new("mp4".to_string());
    // Empty for the size and frame rate of the sequence.
    let size = RwSignal::new(String::new());
    let fps = RwSignal::new(String::new());
    let is_sound = move || matches!(format.get().as_str(), "mp3" | "wav");
    let work = Work::new();
    // A link on the server, or a path on this computer.
    let finished = RwSignal::new(None::<String>);
    // What drew the video, only known on this computer.
    let renderer = RwSignal::new(None::<String>);
    let cloud = session.account().is_some();

    let start = move |_| {
        let sequence = session.sequence.with_untracked(|s| s.id.clone());
        let mut options = json!({
            "quality": quality.get_untracked(),
            "format": format.get_untracked(),
        });
        for (name, value) in [("size", size), ("fps", fps)] {
            if let Ok(number) = value.get_untracked().parse::<u32>() {
                options[name] = json!(number);
            }
        }
        finished.set(None);
        renderer.set(None);
        work.begin("Export");
        spawn_local(async move {
            let result = match session.account() {
                Some((id, account)) => {
                    async {
                        options["sequence"] = json!(sequence);
                        let done = session
                            .run_on_server(&id, &account, "export", options, work)
                            .await?;
                        // Fresh, because links expire.
                        let access: crate::api::ProjectAccess =
                            account.get(&format!("/projects/{id}")).await?;
                        let path = format!("/projects/{id}/jobs/{}/file", done.id);
                        Ok(Some(format!(
                            "{}?{}",
                            account.url(&path),
                            access.media_query
                        )))
                    }
                    .await
                }
                None => {
                    options["encoder"] = json!(encoder.get_untracked());
                    let export = desktop::export(&sequence, &options);
                    session.watch("export", work, export).await.map(|done| {
                        let done = done?;
                        renderer.try_set(Some(match done.gpu_error {
                            Some(e) => format!("The graphics card could not be used: {e}"),
                            None => format!("Drawn by: {}", done.renderer),
                        }));
                        Some(done.file)
                    })
                }
            };
            work.end();
            match result {
                Ok(file) => {
                    finished.try_set(file);
                }
                Err(e) => session.explain_failure("Export", &e),
            }
        });
    };
    let details = move || {
        session.sequence.with(|s| {
            format!(
                "{} · {}×{} · {} fps · {}",
                s.name,
                s.width,
                s.height,
                s.fps,
                time_text(s.duration_ms())
            )
        })
    };
    let empty = move || session.sequence.with(|s| s.duration_ms() == 0);
    let running = move || work.is_running();
    let choice = move |signal: RwSignal<String>,
                       options: &'static [(&'static str, &'static str)]| {
        view! {
            <select disabled=running on:change=move |ev| signal.set(event_target_value(&ev))>
                {options
                    .iter()
                    .map(|(v, text)| {
                        view! {
                            <option value=*v selected=move || signal.get() == *v>
                                {*text}
                            </option>
                        }
                    })
                    .collect_view()}
            </select>
        }
    };
    view! {
        <Dialog open title="Export video">
            <div class="stack">
                <p class="muted">{details}</p>
                <label class="row-field">
                    <span>"File type"</span>
                    {choice(
                        format,
                        &[
                            ("mp4", "MP4 video (plays everywhere)"),
                            ("webm", "WebM video (smaller, slow)"),
                            ("gif", "GIF (short, no sound)"),
                            ("mp3", "MP3 (sound only)"),
                            ("wav", "WAV (sound only, lossless)"),
                        ],
                    )}
                </label>
                <Show when=move || !is_sound()>
                    <label class="row-field">
                        <span>"Size"</span>
                        {choice(
                            size,
                            &[
                                ("", "Same as the project"),
                                ("480", "480p"),
                                ("720", "720p"),
                                ("1080", "1080p"),
                                ("1440", "1440p"),
                                ("2160", "4K"),
                            ],
                        )}
                    </label>
                    <label class="row-field">
                        <span>"Frames per second"</span>
                        {choice(
                            fps,
                            &[
                                ("", "Same as the project"),
                                ("15", "15"),
                                ("24", "24"),
                                ("25", "25"),
                                ("30", "30"),
                                ("50", "50"),
                                ("60", "60"),
                            ],
                        )}
                    </label>
                </Show>
                <label class="row-field">
                    <span>"Quality"</span>
                    {choice(
                        quality,
                        &[
                            ("draft", "Draft (half size, fast)"),
                            ("standard", "Standard"),
                            ("high", "High (large file, slow)"),
                        ],
                    )}
                </label>
                {(!cloud)
                    .then(|| {
                        view! {
                            <label class="row-field">
                                <span>"Encoder"</span>
                                {choice(
                                    encoder,
                                    &[
                                        ("auto", "Automatic (graphics card if possible)"),
                                        ("x264", "Processor (x264)"),
                                    ],
                                )}
                            </label>
                        }
                    })}
                <Running work />
                <Show when=move || finished.get().is_some()>
                    <p class="success" role="status">
                        <IconView icon=Icon::Check />
                        {move || {
                            if cloud {
                                "Your file is ready.".to_string()
                            } else {
                                format!("Saved to {}", finished.get().unwrap_or_default())
                            }
                        }}
                    </p>
                    <Show when=move || renderer.get().is_some()>
                        <p class="muted">{move || renderer.get()}</p>
                    </Show>
                </Show>
                <div class="actions">
                    <Show when=move || cloud && finished.get().is_some()>
                        <a
                            class="button"
                            href=move || finished.get()
                            download=""
                            on:click=move |ev| {
                                // Apps leave downloads to the browser.
                                if desktop::is_app() {
                                    ev.prevent_default();
                                    let url = finished.get_untracked().unwrap_or_default();
                                    spawn_local(async move {
                                        if let Err(e) = desktop::open_link(&url).await {
                                            toasts.error(e);
                                        }
                                    });
                                }
                            }
                        >
                            <IconView icon=Icon::Download />
                            "Download"
                        </a>
                    </Show>
                    <button
                        type="button"
                        class="button primary"
                        on:click=start
                        disabled=move || {
                            running() || empty() || cloud && !session.can_edit.get()
                        }
                    >
                        "Export"
                    </button>
                </div>
            </div>
        </Dialog>
    }
}
