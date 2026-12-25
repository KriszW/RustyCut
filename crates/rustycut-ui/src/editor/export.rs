//! Rendering the finished video.

use crate::api::Job;
use crate::desktop;
use crate::session::Session;
use crate::ui::*;
use gloo_timers::future::TimeoutFuture;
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
    let progress = RwSignal::new(None::<u32>);
    let job = RwSignal::new(None::<Job>);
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
        progress.set(Some(0));
        spawn_local(async move {
            let result = match session.account() {
                Some((id, account)) => {
                    async {
                        options["sequence"] = json!(sequence);
                        let started = session.start_job(&id, &account, "export", options).await?;
                        job.set(Some(started.clone()));
                        let done = session
                            .wait_for_job(&id, &account, started, progress)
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
                    spawn_local(async move {
                        while progress.try_get_untracked().flatten().is_some() {
                            TimeoutFuture::new(300).await;
                            if let Ok(p) = desktop::progress().await {
                                progress.try_update(|old| {
                                    if old.is_some() {
                                        *old = Some((p * 100.0) as u32);
                                    }
                                });
                            }
                        }
                    });
                    options["encoder"] = json!(encoder.get_untracked());
                    desktop::export(&sequence, &options).await.map(|done| {
                        let done = done?;
                        renderer.try_set(Some(match done.gpu_error {
                            Some(e) => format!("The graphics card could not be used: {e}"),
                            None => format!("Drawn by: {}", done.renderer),
                        }));
                        Some(done.file)
                    })
                }
            };
            progress.try_set(None);
            job.try_set(None);
            match result {
                Ok(file) => {
                    finished.try_set(file);
                }
                Err(e) if e == "cancelled" => toasts.info("Export cancelled"),
                Err(e) => toasts.error(e),
            }
        });
    };
    let cancel = move |_| {
        spawn_local(async move {
            let result = match (session.account(), job.get_untracked()) {
                (Some((id, account)), Some(job)) => {
                    let path = format!("/projects/{id}/jobs/{}", job.id);
                    account.delete(&path).await
                }
                (Some(_), None) => Ok(()),
                (None, _) => desktop::cancel_export().await,
            };
            if let Err(e) = result {
                toasts.error(e);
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
    let running = move || progress.get().is_some();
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
                <Show when=running>
                    <progress
                        max="100"
                        value=move || progress.get().unwrap_or(0)
                        aria-label="Export progress"
                    ></progress>
                    <p role="status">{move || format!("{} %", progress.get().unwrap_or(0))}</p>
                </Show>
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
                    <Show when=running>
                        <button type="button" class="button" on:click=cancel>
                            "Cancel"
                        </button>
                    </Show>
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
