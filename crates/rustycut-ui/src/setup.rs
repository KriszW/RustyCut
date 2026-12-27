//! Helps to get what RustyCut needs from others.

use crate::desktop::{self, Ffmpeg};
use crate::editor::share::CopyField;
use crate::ui::*;
use crate::work::{CANCELLED, Running, Work};
use leptos::prelude::*;
use leptos::task::spawn_local;

const FFMPEG_READY: &str = "FFmpeg is ready.";

/// Tells how to install FFmpeg on this computer if it is missing. Without it no video can be read.
#[component]
pub fn FfmpegHint() -> impl IntoView {
    let toasts = expect_context::<Toasts>();
    let work = Work::new();
    let found = RwSignal::new(None::<Ffmpeg>);
    let command = RwSignal::new(String::new());
    let look = move |asked: bool| {
        spawn_local(async move {
            match desktop::ffmpeg().await {
                Ok(ffmpeg) => {
                    match (asked, ffmpeg.state.as_str()) {
                        (true, "ready") => toasts.info(FFMPEG_READY),
                        (true, _) => toasts.info(
                            "FFmpeg was not found yet. If you just installed it, restart RustyCut.",
                        ),
                        _ => {}
                    }
                    command.try_set(ffmpeg.command.clone());
                    found.try_set(Some(ffmpeg));
                }
                Err(e) => toasts.error(e),
            }
        });
    };
    look(false);
    let install = move |_| {
        work.begin("Installing FFmpeg");
        spawn_local(async move {
            let result = desktop::watch("ffmpeg", work, || true, desktop::install_ffmpeg()).await;
            work.end();
            match result {
                Ok(()) => toasts.info(FFMPEG_READY),
                Err(e) if e == CANCELLED => toasts.info("FFmpeg was not installed."),
                Err(e) => toasts.error(e),
            }
            look(false);
        });
    };
    let missing = move || found.get().filter(|f| f.state != "ready");
    view! {
        {move || {
            missing()
                .map(|ffmpeg| {
                    let too_old = ffmpeg.state == "too_old";
                    view! {
                        <div class="hint" role="status">
                            <strong>
                                {if too_old { "FFmpeg is too old" } else { "One thing is missing: FFmpeg" }}
                            </strong>
                            <p>
                                {if too_old {
                                    "RustyCut reads and exports videos with it and needs version 7 or newer."
                                } else {
                                    "RustyCut reads and exports videos with it. It is free and works on this computer. Your files appear here as soon as it is installed."
                                }}
                            </p>
                            <Running work />
                            {if ffmpeg.can_install {
                                view! {
                                    <button
                                        type="button"
                                        class="button primary small"
                                        disabled=move || work.is_running()
                                        on:click=install
                                    >
                                        <IconView icon=Icon::Download />
                                        "Install FFmpeg"
                                    </button>
                                }
                                    .into_any()
                            } else {
                                view! {
                                    // Systems that come with an old version usually have no newer one.
                                    {(!too_old)
                                        .then(|| {
                                            view! {
                                                <small>"Enter this in a terminal:"</small>
                                                <CopyField label="Command" text=command />
                                            }
                                        })}
                                    <button
                                        type="button"
                                        class="button small"
                                        on:click=move |_| look(true)
                                    >
                                        "Check again"
                                    </button>
                                }
                                    .into_any()
                            }}
                            <WebLink
                                href="https://ffmpeg.org/download.html"
                                text="Other ways to install it"
                            />
                        </div>
                    }
                })
        }}
    }
}
