//! Preview features: smart edit and reels.

use super::assistant::SpeechModel;
use super::facecam::{FacecamChoice, FacecamSection, Source, sources_of_sequence};
use crate::session::Session;
use crate::ui::*;
use crate::work::{Running, Work};
use leptos::prelude::*;
use leptos::task::spawn_local;
use rustycut::facecam::FacecamPlace;
use rustycut::{AssetKind, Command, Ms, ReelInfo};
use serde_json::{Value, json};

#[component]
pub fn Auto() -> impl IntoView {
    view! {
        <SmartEdit />
        <Reels />
        <Vertical />
        <FacecamSection />
    }
}

/// Runs a job, shows its progress and opens the first new sequence.
fn run(session: Session, kind: &'static str, options: Value, work: Work) {
    let toasts = expect_context::<Toasts>();
    let name = if kind == "reels" {
        "Reels"
    } else {
        "Smart edit"
    };
    work.begin(name);
    spawn_local(async move {
        match session.run_job(kind, options, work).await {
            Ok(result) => {
                let ids: Vec<String> =
                    serde_json::from_value(result["sequence_ids"].clone()).unwrap_or_default();
                if let Some(id) = ids.first() {
                    session.select_sequence(id);
                }
                toasts.info(match (kind, ids.len()) {
                    ("reels", 1) => "1 reel is ready to edit".to_string(),
                    ("reels", n) => format!("{n} reels are ready to edit"),
                    _ => "The smart edit is ready. Your original is unchanged.".to_string(),
                });
            }
            Err(e) => session.explain_failure(name, &e),
        }
    });
}

#[component]
fn RunButton(
    #[prop(into)] label: String,
    work: Work,
    #[prop(into)] disabled: Signal<bool>,
    on_press: impl Fn() + 'static,
) -> impl IntoView {
    view! {
        // In front of the button, where people look at that moment. Below it could be out of sight.
        <Running work />
        <button
            type="button"
            class="button primary wide"
            disabled=move || disabled.get() || work.is_running()
            on:click=move |_| on_press()
        >
            <IconView icon=Icon::Magic />
            {label}
        </button>
    }
}

fn checkbox(label: &'static str, value: RwSignal<bool>, disabled: Signal<bool>) -> impl IntoView {
    view! {
        <label class="check">
            <input
                type="checkbox"
                prop:checked=value
                disabled=disabled
                on:change=move |ev| value.set(event_target_checked(&ev))
            />
            {label}
        </label>
    }
}

#[component]
fn SmartEdit() -> impl IntoView {
    let session = expect_context::<Session>();
    let work = Work::new();
    let (silences, best, captions, transitions) = (
        RwSignal::new(true),
        RwSignal::new(false),
        RwSignal::new(false),
        RwSignal::new(false),
    );
    let seconds = RwSignal::new("30".to_string());
    let music = RwSignal::new(String::new());
    let no_speech = Signal::derive(move || session.installed.with(|i| !i.speech_model));
    let songs = move || {
        session.project.with(|p| {
            let songs = p.assets.iter().filter(|a| a.kind == AssetKind::Audio);
            songs
                .map(|a| (a.id.clone(), a.name.clone()))
                .collect::<Vec<_>>()
        })
    };
    let nothing = Signal::derive(move || {
        !session.can_edit.get()
            || session
                .project
                .with(|p| p.assets.iter().all(|a| a.kind == AssetKind::Audio))
    });
    let start = move || {
        let target: f64 = seconds.get_untracked().parse().unwrap_or(30.0);
        let target = if best.get_untracked() {
            (target.clamp(1.0, 3600.0) * 1000.0) as Ms
        } else {
            0
        };
        let options = json!({
            "cut_silences": silences.get_untracked(),
            "target_ms": target,
            "music_asset_id": Some(music.get_untracked()).filter(|m| !m.is_empty()),
            "captions": captions.get_untracked() && !no_speech.get_untracked(),
            "transitions": transitions.get_untracked(),
        });
        run(session, "smart_edit", options, work);
    };
    let never = Signal::derive(|| false);
    view! {
        <section class="auto-section">
            <h2>"Smart edit " <PreviewBadge /></h2>
            <p class="muted">"Builds a first cut from all your footage. Everything in it can be changed."</p>
            {checkbox("Cut out silences", silences, never)}
            {checkbox("Keep only the best moments", best, never)}
            <Show when=move || best.get()>
                <label class="row-field">
                    <span>"Length"</span>
                    <span class="with-unit">
                        <input
                            type="text"
                            inputmode="numeric"
                            prop:value=seconds
                            on:input=move |ev| seconds.set(event_target_value(&ev))
                        />
                        <span aria-hidden="true">"s"</span>
                    </span>
                </label>
            </Show>
            {checkbox("Fade between different clips", transitions, never)}
            {checkbox("Add captions", captions, no_speech)}
            <SpeechModel />
            <label class="row-field">
                <span>"Cut to the beat of"</span>
                <select on:change=move |ev| music.set(event_target_value(&ev))>
                    <option value="">"No music"</option>
                    <For each=songs key=|s| s.clone() let:song>
                        <option value=song.0>{song.1}</option>
                    </For>
                </select>
            </label>
            <RunButton label="Create smart edit" work disabled=nothing on_press=start />
        </section>
    }
}

#[component]
fn Reels() -> impl IntoView {
    let session = expect_context::<Session>();
    let work = Work::new();
    let source = RwSignal::new(String::new());
    let count = RwSignal::new("3".to_string());
    let captions = RwSignal::new(true);
    let judge = RwSignal::new(true);
    let follow = RwSignal::new(true);
    let facecam = RwSignal::new(FacecamPlace::None);
    let no_speech = Signal::derive(move || session.installed.with(|i| !i.speech_model));
    let no_judge =
        Signal::derive(move || session.installed.with(|i| !i.speech_model || !i.assistant));
    let videos = move || {
        session.project.with(|p| {
            let videos = p.assets.iter().filter(|a| a.kind == AssetKind::Video);
            videos
                .map(|a| {
                    (
                        a.id.clone(),
                        format!("{} ({})", a.name, time_text(a.duration_ms)),
                    )
                })
                .collect::<Vec<_>>()
        })
    };
    let nothing = Signal::derive(move || !session.can_edit.get() || videos().is_empty());
    // The one that is used comes first.
    let sources = Memo::new(move |_| {
        session.project.with(|p| {
            let mut assets: Vec<_> = p.assets.iter().collect();
            assets.sort_by_key(|a| std::cmp::Reverse(a.duration_ms));
            let wanted = source.get();
            let assets = assets.into_iter();
            assets
                .filter(|a| wanted.is_empty() || a.id == wanted)
                .filter_map(|a| Source::new(a, a.duration_ms / 3))
                .collect::<Vec<_>>()
        })
    });
    let start = move || {
        let options = json!({
            "asset_id": source.get_untracked(),
            "count": count.get_untracked().parse::<usize>().unwrap_or(3),
            "captions": captions.get_untracked(),
            "judge_content": judge.get_untracked(),
            "follow_speaker": follow.get_untracked(),
            "facecam": facecam.get_untracked(),
        });
        run(session, "reels", options, work);
    };
    let reels = Memo::new(move |_| {
        session.project.with(|p| {
            let mut reels: Vec<(String, String, Ms, ReelInfo)> = p
                .sequences
                .iter()
                .filter_map(|s| {
                    Some((
                        s.id.clone(),
                        s.name.clone(),
                        s.duration_ms(),
                        s.reel.clone()?,
                    ))
                })
                .collect();
            reels.sort_by_key(|r| std::cmp::Reverse(r.3.score.total));
            reels
        })
    });
    view! {
        <section class="auto-section">
            <h2>"Reels " <PreviewBadge /></h2>
            <p class="muted">"Finds the most engaging moments of a long video and makes a vertical short from each."</p>
            <label class="row-field">
                <span>"From"</span>
                <select on:change=move |ev| source.set(event_target_value(&ev))>
                    <option value="">"The longest video"</option>
                    <For each=videos key=|v| v.clone() let:video>
                        <option value=video.0>{video.1}</option>
                    </For>
                </select>
            </label>
            <label class="row-field">
                <span>"How many"</span>
                <select on:change=move |ev| count.set(event_target_value(&ev))>
                    {["1", "3", "5", "10"]
                        .map(|n| view! { <option value=n selected=n == "3">{n}</option> })
                        .collect_view()}
                </select>
            </label>
            {checkbox("Add captions", captions, no_speech)}
            {checkbox("Keep the person who speaks in the picture", follow, Signal::derive(|| false))}
            {checkbox("Let the language model judge what is said", judge, no_judge)}
            <FacecamChoice place=facecam sources />
            <Show when=move || no_judge.get()>
                <p class="muted">
                    "Without the speech model and a language model, reels are chosen only by sound, pauses and cuts."
                </p>
            </Show>
            <RunButton label="Create reels" work disabled=nothing on_press=start />
            <ol class="reels">
                <For each=move || reels.get() key=|r| r.clone() let:reel>
                    <Reel id=reel.0 name=reel.1 length=reel.2 info=reel.3 />
                </For>
            </ol>
            <Show when=move || !reels.with(Vec::is_empty)>
                <p class="muted">
                    "The score compares moments of your video with each other. It cannot predict views."
                </p>
            </Show>
        </section>
    }
}

/// Only for a sequence that is not vertical yet.
#[component]
fn Vertical() -> impl IntoView {
    let session = expect_context::<Session>();
    let whole = RwSignal::new(false);
    let facecam = RwSignal::new(FacecamPlace::None);
    let sources = Memo::new(move |_| sources_of_sequence(session));
    let possible = Memo::new(move |_| {
        session
            .sequence
            .with(|s| s.width >= s.height && s.duration_ms() > 0)
    });
    let start = move |_| {
        let options = json!({
            "tool": "make_vertical",
            "sequence_id": session.sequence.with_untracked(|s| s.id.clone()),
            "whole_picture": whole.get_untracked(),
            "facecam": facecam.get_untracked(),
        });
        session.run_tool("Vertical version", options);
    };
    view! {
        <Show when=move || possible.get()>
            <section class="auto-section">
                <h2>"Vertical version"</h2>
                <p class="muted">
                    "Turns this edit into one for Shorts, Reels and TikTok. The picture follows the person who speaks. The original stays as it is."
                </p>
                {checkbox("Always show the whole width", whole, Signal::derive(|| false))}
                <FacecamChoice place=facecam sources />
                <button
                    type="button"
                    class="button primary wide"
                    disabled=move || !session.can_edit.get() || session.tool.is_running()
                    on:click=start
                >
                    <IconView icon=Icon::Vertical />
                    "Make vertical version"
                </button>
            </section>
        </Show>
    }
}

#[component]
fn Reel(id: String, name: String, length: Ms, info: ReelInfo) -> impl IntoView {
    let session = expect_context::<Session>();
    let score = info.score;
    let current = {
        let id = id.clone();
        move || session.sequence.with(|s| s.id == id)
    };
    let (open, remove) = (id.clone(), id);
    let measured = [
        ("Hook", score.hook),
        ("Energy", score.energy),
        ("Pace", score.pace),
        ("Complete", score.completeness),
        ("Length", score.length),
    ];
    let content = score.content.map(|c| ("Content", c));
    let parts: Vec<_> = content.into_iter().chain(measured).collect();
    let label = format!("Delete {name}");
    view! {
        <li class="reel" class:current=current>
            <button type="button" class="reel-open" on:click=move |_| session.select_sequence(&open)>
                <span class="score" title="Virality score out of 100">
                    {score.total}
                    <span class="hidden-text">" of 100"</span>
                </span>
                <span class="reel-text">
                    <strong>{name}</strong>
                    <small>{time_text(length)}</small>
                </span>
            </button>
            <IconButton
                icon=Icon::Delete
                label
                on_press=move |()| {
                    session.apply(Command::RemoveSequence { sequence_id: remove.clone() });
                }
                disabled=Signal::derive(move || !session.can_edit.get())
            />
            <details>
                <summary>"Why this score"</summary>
                <dl>
                    {parts
                        .into_iter()
                        .map(|(name, value)| {
                            view! {
                                <dt>{name}</dt>
                                <dd>
                                    <meter min="0" max="100" value=value></meter>
                                    {value}
                                </dd>
                            }
                        })
                        .collect_view()}
                </dl>
                <ul>
                    {score
                        .reasons
                        .into_iter()
                        .map(|r| view! { <li>{r}</li> })
                        .collect_view()}
                </ul>
            </details>
        </li>
    }
}
