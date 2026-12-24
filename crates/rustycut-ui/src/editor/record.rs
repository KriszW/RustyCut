//! Recording a voice while the video plays.

use crate::desktop;
use crate::session::Session;
use crate::ui::*;
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;
use rustycut::{Asset, Clip, ClipContent, MediaProps, Ms};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Blob, BlobEvent, File, FilePropertyBag, MediaRecorder, MediaStream, MediaStreamConstraints,
    MediaStreamTrack,
};

/// A recording that is going on.
struct Recording {
    recorder: MediaRecorder,
    stream: MediaStream,
    // The browser calls these until the recording is over.
    _on_data: Closure<dyn FnMut(BlobEvent)>,
    _on_stop: Closure<dyn FnMut()>,
}

async fn microphone() -> Result<MediaStream, String> {
    let refused = |_| "The microphone cannot be used. Allow it in the browser or system settings.";
    let devices = window().navigator().media_devices();
    // Browsers hide the microphone on pages that are not encrypted.
    let devices = devices
        .ok()
        .filter(|d| !d.is_undefined())
        .ok_or("Recording needs an address that starts with https://")?;
    let wanted = MediaStreamConstraints::new();
    wanted.set_audio(&true.into());
    let promise = devices
        .get_user_media_with_constraints(&wanted)
        .map_err(refused)?;
    let stream = JsFuture::from(promise).await.map_err(refused)?;
    Ok(stream.unchecked_into())
}

/// Switches the microphone off.
fn release(stream: &MediaStream) {
    for track in stream.get_tracks() {
        track.unchecked_into::<MediaStreamTrack>().stop();
    }
}

/// Stores the recording as a file of the project.
async fn store(session: Session, data: Blob) -> Result<Asset, String> {
    let text = |e: JsValue| format!("{e:?}");
    let ending = if data.type_().contains("mp4") {
        "m4a"
    } else {
        "webm"
    };
    let count = session.project.with_untracked(|p| {
        let voices = p.assets.iter().filter(|a| a.name.starts_with("Voice "));
        voices.count()
    });
    let name = format!("Voice {}.{ending}", count + 1);
    if let Some((project, account)) = session.account() {
        let options = FilePropertyBag::new();
        options.set_type(&data.type_());
        let parts = js_sys::Array::of1(&data);
        let file =
            File::new_with_blob_sequence_and_options(&parts, &name, &options).map_err(text)?;
        return account.upload(&project, &file, |_| {}).await;
    }
    let buffer = JsFuture::from(data.array_buffer()).await.map_err(text)?;
    desktop::save_recording(&name, js_sys::Uint8Array::new(&buffer).to_vec()).await
}

#[component]
pub fn Recorder() -> impl IntoView {
    let session = expect_context::<Session>();
    let toasts = expect_context::<Toasts>();
    let current = StoredValue::new_local(None::<Recording>);
    let recording = RwSignal::new(false);
    let saving = RwSignal::new(false);
    // The browser may still be asking for permission.
    let starting = RwSignal::new(false);

    let finish = move |chunks: js_sys::Array, start: Ms| {
        let kind = chunks.get(0).dyn_into::<Blob>().map(|b| b.type_());
        let options = web_sys::BlobPropertyBag::new();
        options.set_type(&kind.unwrap_or_default());
        let Ok(data) = Blob::new_with_blob_sequence_and_options(&chunks, &options) else {
            return;
        };
        saving.set(true);
        spawn_local(async move {
            let stored = store(session, data).await;
            if saving.try_set(false).is_some() {
                return;
            }
            let asset = match stored {
                Ok(asset) => asset,
                Err(e) => return toasts.error(format!("Recording: {e}")),
            };
            // The file is announced to everybody first.
            for _ in 0..100 {
                match session
                    .project
                    .try_with_untracked(|p| p.asset(&asset.id).is_some())
                {
                    Some(true) => break,
                    Some(false) => TimeoutFuture::new(100).await,
                    None => return,
                }
            }
            let content = ClipContent::Media(MediaProps {
                asset_id: asset.id.clone(),
                ..Default::default()
            });
            session.playhead.set(start);
            session.add_clip(Clip::new(0, asset.duration_ms.max(1), content), true, false);
        });
    };
    let stop = move || {
        session.playing.set(false);
        recording.set(false);
        current.with_value(|c| {
            if let Some(c) = c {
                let _ = c.recorder.stop();
                release(&c.stream);
            }
        });
    };
    let start = move || {
        starting.set(true);
        spawn_local(async move {
            let stream = microphone().await;
            if starting.try_set(false).is_some() {
                // The editor was closed.
                if let Ok(stream) = stream {
                    release(&stream);
                }
                return;
            }
            let stream = match stream {
                Ok(stream) => stream,
                Err(e) => return toasts.error(e),
            };
            let Ok(recorder) = MediaRecorder::new_with_media_stream(&stream) else {
                return toasts.error("This browser cannot record");
            };
            let Some(from) = session.playhead.try_get_untracked() else {
                return;
            };
            let chunks = js_sys::Array::new();
            let collected = chunks.clone();
            let on_data = Closure::new(move |ev: BlobEvent| {
                if let Some(data) = ev.data() {
                    collected.push(&data);
                }
            });
            let on_stop = Closure::new(move || finish(chunks.clone(), from));
            recorder.set_ondataavailable(Some(on_data.as_ref().unchecked_ref()));
            recorder.set_onstop(Some(on_stop.as_ref().unchecked_ref()));
            if recorder.start().is_err() {
                return toasts.error("This browser cannot record");
            }
            current.set_value(Some(Recording {
                recorder,
                stream,
                _on_data: on_data,
                _on_stop: on_stop,
            }));
            recording.set(true);
            // Speaking is easier while the video plays. An empty timeline just waits.
            let end = session.sequence.with_untracked(|s| s.duration_ms());
            if from < end {
                session.playing.set(true);
            }
        });
    };
    on_cleanup(move || {
        current.try_with_value(|c| {
            if let Some(c) = c {
                c.recorder.set_onstop(None);
                release(&c.stream);
            }
        });
    });
    let label = move || match (recording.get(), saving.get()) {
        (true, _) => "Stop recording",
        (_, true) => "Saving\u{2026}",
        _ => "Record voice",
    };
    let icon = Signal::derive(move || {
        if recording.get() {
            Icon::Stop
        } else {
            Icon::Microphone
        }
    });
    view! {
        <button
            type="button"
            class="button wide"
            class:recording=recording
            title="Records from the playhead on, while the video plays"
            disabled=move || saving.get() || starting.get() || !session.can_edit.get()
            on:click=move |_| if recording.get_untracked() { stop() } else { start() }
        >
            <IconView icon />
            {label}
        </button>
    }
}
