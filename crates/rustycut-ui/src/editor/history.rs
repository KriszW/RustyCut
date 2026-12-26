//! Earlier versions of the open project.

use crate::desktop;
use crate::session::Session;
use crate::ui::*;
use leptos::prelude::*;
use leptos::task::spawn_local;
use rustycut::Project;
use rustycut::versions::Version;
use serde_json::json;

/// For example "Fri, 25 Dec, 09:41", in the language of the browser.
pub fn date_text(ms: i64) -> String {
    let date = js_sys::Date::new(&(ms as f64).into());
    let options = js_sys::Object::new();
    for (key, value) in [
        ("weekday", "short"),
        ("day", "numeric"),
        ("month", "short"),
        ("hour", "2-digit"),
        ("minute", "2-digit"),
    ] {
        let _ = js_sys::Reflect::set(&options, &key.into(), &value.into());
    }
    date.to_locale_string("default", &options).into()
}

async fn list(session: Session) -> Result<Vec<Version>, String> {
    match session.account() {
        Some((id, account)) => account.get(&format!("/projects/{id}/versions")).await,
        None => desktop::versions().await,
    }
}

async fn read(session: Session, version: &str) -> Result<Project, String> {
    match session.account() {
        Some((id, account)) => {
            account
                .get(&format!("/projects/{id}/versions/{version}"))
                .await
        }
        None => desktop::version(version).await,
    }
}

async fn keep(session: Session, name: Option<&str>) -> Result<(), String> {
    match session.account() {
        Some((id, account)) => {
            let body = json!({ "name": name });
            account
                .post(&format!("/projects/{id}/versions"), body)
                .await
        }
        None => desktop::keep_version(name).await,
    }
}

#[component]
pub fn History(open: RwSignal<bool>) -> impl IntoView {
    let session = expect_context::<Session>();
    let toasts = expect_context::<Toasts>();
    let versions = RwSignal::new(None::<Vec<Version>>);
    let name = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let load = move || {
        spawn_local(async move {
            match list(session).await {
                Ok(list) => {
                    versions.try_set(Some(list));
                }
                Err(e) => toasts.error(e),
            }
        });
    };
    Effect::new(move |_| {
        if open.get() {
            versions.set(None);
            load();
        }
    });
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let title = name.get_untracked().trim().to_string();
        if title.is_empty() {
            return;
        }
        spawn_local(async move {
            match keep(session, Some(&title)).await {
                Ok(()) => {
                    name.try_set(String::new());
                    load();
                }
                Err(e) => toasts.error(e),
            }
        });
    };
    let restore = move |version: Version| {
        busy.set(true);
        spawn_local(async move {
            // What is there now can be found again, even after the project was closed.
            let old = match keep(session, None).await {
                Ok(()) => read(session, &version.id).await,
                Err(e) => Err(e),
            };
            if busy.try_set(false).is_some() {
                return;
            }
            match old {
                Ok(old) => {
                    let change = session.project.with_untracked(|p| p.change_into(&old));
                    if session.apply(change) {
                        open.set(false);
                        toasts.info(format!(
                            "This is the version from {}. Undo takes it back.",
                            date_text(version.at)
                        ));
                    }
                }
                Err(e) => toasts.error(e),
            }
        });
    };
    view! {
        <Dialog open title="Earlier versions">
            <Show when=move || session.can_edit.get()>
                <form class="name-version" on:submit=save>
                    <TextField label="Name the current version" value=name required=true />
                    <button class="button" type="submit">
                        "Save"
                    </button>
                </form>
            </Show>
            <p class="muted">
                "Versions are also kept every few minutes while you edit. Later only the last one of each day stays, and the ones with a name."
            </p>
            <Show
                when=move || versions.get().is_some()
                fallback=|| view! { <p class="muted">"Loading…"</p> }
            >
                <ul class="people">
                    <For
                        each=move || versions.get().unwrap_or_default()
                        key=|v| (v.id.clone(), v.name.clone())
                        let:version
                    >
                        {
                            let date = date_text(version.at);
                            let label = format!("Restore the version from {date}");
                            let (title, detail) = match version.name.clone() {
                                Some(name) => (name, Some(date)),
                                None => (date, None),
                            };
                            view! {
                                <li>
                                    <span>
                                        <strong>{title}</strong>
                                        <small>{detail}</small>
                                    </span>
                                    <Show when=move || session.can_edit.get()>
                                        <button
                                            type="button"
                                            class="button small"
                                            aria-label=label.clone()
                                            disabled=busy
                                            on:click={
                                                let version = version.clone();
                                                move |_| restore(version.clone())
                                            }
                                        >
                                            "Restore"
                                        </button>
                                    </Show>
                                </li>
                            }
                        }
                    </For>
                </ul>
                <Show when=move || versions.with(|v| v.as_ref().is_some_and(Vec::is_empty))>
                    <p>"There are no earlier versions yet."</p>
                </Show>
            </Show>
            // Only a folder on this computer can be in a repository.
            <Show when=move || session.account().is_none()>
                <UseGit />
            </Show>
        </Dialog>
    }
}

/// Only there if the project is already in a Git repository, because nobody needs one.
#[component]
fn UseGit() -> impl IntoView {
    let toasts = expect_context::<Toasts>();
    let is_in_git = RwSignal::new(false);
    spawn_local(async move {
        is_in_git.try_set(desktop::is_in_git().await.unwrap_or(false));
    });
    let busy = RwSignal::new(false);
    let notes = RwSignal::new(Vec::<String>::new());
    let set_up = move |_| {
        busy.set(true);
        notes.set(Vec::new());
        spawn_local(async move {
            let result = desktop::use_git().await;
            if busy.try_set(false).is_some() {
                return;
            }
            match result {
                Ok(missing) if missing.is_empty() => {
                    notes.set(vec!["Done. You can commit the folder now.".into()]);
                }
                Ok(missing) => notes.set(missing),
                Err(e) => toasts.error(e),
            }
        });
    };
    view! {
        <Show when=move || is_in_git.get()>
            <div class="use-git">
                <p class="muted">
                    "This folder is in a Git repository. If you like, RustyCut can merge the edits of different branches."
                </p>
                <button type="button" class="button small" disabled=busy on:click=set_up>
                    "Set up for Git"
                </button>
            </div>
            <div role="status">
                {move || notes.get().into_iter().map(|n| view! { <p>{n}</p> }).collect_view()}
            </div>
        </Show>
    }
}
