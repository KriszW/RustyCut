//! Working on a project together.

use crate::api::{Account, ProjectMember};
use crate::desktop;
use crate::session::Session;
use crate::ui::*;
use crate::work::{Running, Work};
use crate::{App, Route};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

#[component]
pub fn CopyField(label: &'static str, text: RwSignal<String>) -> impl IntoView {
    let copied = RwSignal::new(false);
    let copy = move |_| {
        let promise = window()
            .navigator()
            .clipboard()
            .write_text(&text.get_untracked());
        spawn_local(async move {
            if wasm_bindgen_futures::JsFuture::from(promise).await.is_ok() {
                copied.try_set(true);
            }
        });
    };
    view! {
        <div class="copy-field">
            <input type="text" readonly aria-label=label prop:value=text />
            <button type="button" class="button" on:click=copy>
                <IconView icon=Signal::derive(move || {
                    if copied.get() { Icon::Check } else { Icon::Copy }
                }) />
                {move || if copied.get() { "Copied" } else { "Copy" }}
            </button>
        </div>
    }
}

#[component]
pub fn Share(open: RwSignal<bool>) -> impl IntoView {
    let session = expect_context::<Session>();
    view! {
        <Dialog open title="Share">
            {move || match session.account() {
                Some((id, account)) => view! { <Members id account /> }.into_any(),
                None => view! { <Publish /> }.into_any(),
            }}
        </Dialog>
    }
}

#[component]
fn Members(id: String, account: Account) -> impl IntoView {
    let toasts = expect_context::<Toasts>();
    let context = StoredValue::new((id, account.clone()));
    let members = RwSignal::new(Vec::<ProjectMember>::new());
    let email = RwSignal::new(String::new());
    let role = RwSignal::new("editor".to_string());
    let link = RwSignal::new(String::new());
    let me = account.user.id.clone();
    let is_admin = account.user.is_admin;
    let is_owner = Memo::new(move |_| {
        members.with(|m| m.iter().any(|m| m.user_id == me && m.role == "owner"))
    });
    let load = move || {
        spawn_local(async move {
            let (id, account) = context.get_value();
            match account.get(&format!("/projects/{id}/members")).await {
                Ok(list) => {
                    members.try_set(list);
                }
                Err(e) => toasts.error(e),
            }
        });
    };
    load();
    let add = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        spawn_local(async move {
            let (id, account) = context.get_value();
            let body = json!({"email": email.get_untracked(), "role": role.get_untracked()});
            let path = format!("/projects/{id}/members");
            match account.post::<ProjectMember>(&path, body).await {
                Ok(_) => {
                    email.try_set(String::new());
                    load();
                }
                Err(e) => toasts.error(e),
            }
        });
    };
    let remove = move |user: String| {
        spawn_local(async move {
            let (id, account) = context.get_value();
            if let Err(e) = account
                .delete(&format!("/projects/{id}/members/{user}"))
                .await
            {
                toasts.error(e);
            }
            load();
        });
    };
    let invite = move |_| {
        spawn_local(async move {
            let (id, account) = context.get_value();
            match account.invite_link(Some(&id)).await {
                Ok(text) => {
                    link.try_set(text);
                }
                Err(e) => toasts.error(e),
            }
        });
    };
    view! {
        <ul class="people">
            <For each=move || members.get() key=|m| m.clone() let:member>
                {
                    let owner = member.role == "owner";
                    let user = member.user_id.clone();
                    let label = format!("Remove {}", member.name);
                    let role = match member.role.as_str() {
                        "owner" => "Owner",
                        "viewer" => "Can view",
                        _ => "Can edit",
                    };
                    view! {
                        <li>
                            <span>
                                <strong>{member.name.clone()}</strong>
                                <small>{member.email.clone()}</small>
                            </span>
                            <span class="muted">{role}</span>
                            {(!owner)
                                .then(|| {
                                    view! {
                                        <Show when=move || is_owner.get()>
                                            <IconButton
                                                icon=Icon::Close
                                                label=label.clone()
                                                on_press={
                                                    let user = user.clone();
                                                    move |()| remove(user.clone())
                                                }
                                            />
                                        </Show>
                                    }
                                })}
                        </li>
                    }
                }
            </For>
        </ul>
        <Show when=move || is_owner.get()>
            <form class="stack" on:submit=add>
                <TextField label="Add somebody by email" value=email kind="email" required=true />
                <label class="row-field">
                    <span>"They can"</span>
                    <select on:change=move |ev| role.set(event_target_value(&ev))>
                        <option value="editor">"Edit"</option>
                        <option value="viewer">"Only view"</option>
                    </select>
                </label>
                <button class="button primary" type="submit">
                    "Add"
                </button>
            </form>
            <Show when=move || is_admin>
                <hr />
                <Show
                    when=move || !link.with(String::is_empty)
                    fallback=move || {
                        view! {
                            <button type="button" class="button wide" on:click=invite>
                                <IconView icon=Icon::Link />
                                "Create a link for somebody without an account"
                            </button>
                        }
                    }
                >
                    <p class="muted">"This link works once, within 7 days."</p>
                    <CopyField label="Invitation link" text=link />
                </Show>
            </Show>
        </Show>
    }
}

/// Copies a local project to the server, where others can join.
#[component]
fn Publish() -> impl IntoView {
    let app = expect_context::<App>();
    let session = expect_context::<Session>();
    let work = Work::new();
    let publish = move |_| {
        let Some(account) = app.account.get_untracked() else {
            return;
        };
        work.begin("Copy");
        spawn_local(async move {
            let copy = desktop::publish(&account.server, &account.token);
            let result = session.watch("publish", work, copy).await;
            work.end();
            match result {
                Ok(id) => Route::Cloud(id).go(),
                Err(e) => session.explain_failure("Copy", &e),
            }
        });
    };
    view! {
        <Show
            when=move || app.account.get().is_some()
            fallback=|| {
                view! {
                    <p>
                        "This project is only on your computer. To share it or continue on another device, first connect to a server on the start page."
                    </p>
                }
            }
        >
            <p>
                "This copies the project and all its media to your server. The copy opens afterwards; the folder on this computer stays as it is."
            </p>
            <button type="button" class="button primary wide" on:click=publish disabled=move || work.is_running()>
                <IconView icon=Icon::Cloud />
                "Copy to the server"
            </button>
            <Running work />
        </Show>
    }
}
