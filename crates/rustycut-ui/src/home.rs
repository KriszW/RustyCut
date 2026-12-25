//! The list of projects.

use crate::account::{AccountSettings, AssistantSettings, People, SignIn};
use crate::api::{self, DeletedProject, ProjectSummary};
use crate::desktop::{self, RecentProject};
use crate::editor::history::date_text;
use crate::ui::*;
use crate::{App, Route};
use leptos::prelude::*;
use leptos::task::spawn_local;
use rustycut::ProjectKind;
use serde_json::json;

fn kind_icon(kind: ProjectKind) -> Icon {
    match kind {
        ProjectKind::Vertical => Icon::Vertical,
        ProjectKind::Horizontal => Icon::Horizontal,
    }
}

fn kind_name(kind: ProjectKind) -> &'static str {
    match kind {
        ProjectKind::Vertical => "Vertical 9:16",
        ProjectKind::Horizontal => "Standard 16:9",
    }
}

#[component]
pub fn Home() -> impl IntoView {
    let app = expect_context::<App>();
    let toasts = expect_context::<Toasts>();
    let creating = RwSignal::new(false);
    let connecting = RwSignal::new(false);
    let settings = RwSignal::new(false);
    let server_settings = RwSignal::new(false);
    let managing = RwSignal::new(false);
    let own_account = RwSignal::new(false);
    // A successful sign-in closes the window.
    Effect::new(move |_| {
        if app.account.get().is_some() {
            connecting.set(false);
        }
    });

    let sign_out = move || {
        let Some(account) = app.account.get_untracked() else {
            return;
        };
        app.set_account(None);
        spawn_local(async move {
            let _ = account.post::<()>("/auth/logout", json!({})).await;
        });
    };
    let open_folder = move |_| {
        spawn_local(async move {
            match desktop::pick_folder().await {
                Ok(Some(path)) => Route::Local(path).go(),
                Ok(None) => {}
                Err(e) => toasts.error(e),
            }
        });
    };
    let is_admin = move || {
        app.account
            .with(|a| a.as_ref().is_some_and(|a| a.user.is_admin))
    };

    view! {
        <header class="topbar">
            <strong class="brand">"RustyCut"</strong>
            <span class="spacer"></span>
            <Show when=move || app.local.get()>
                <IconButton
                    icon=Icon::Settings
                    label="Assistant settings"
                    on_press=move |()| settings.set(true)
                />
            </Show>
            <Show when=is_admin>
                <Show when=move || !app.local.get()>
                    <IconButton
                        icon=Icon::Settings
                        label="Assistant settings"
                        on_press=move |()| server_settings.set(true)
                    />
                </Show>
                <button class="button quiet" on:click=move |_| managing.set(true)>
                    <IconView icon=Icon::People />
                    "People"
                </button>
            </Show>
            <Show
                when=move || app.account.get().is_some()
                fallback=move || {
                    view! {
                        <button class="button quiet" on:click=move |_| connecting.set(true)>
                            <IconView icon=Icon::Cloud />
                            "Connect to a server"
                        </button>
                    }
                }
            >
                <button
                    class="button quiet"
                    title="Your account"
                    aria-label="Your account"
                    on:click=move |_| own_account.set(true)
                >
                    <IconView icon=Icon::Account />
                    <span class="wide-only">
                        {move || app.account.get().map(|a| a.user.name)}
                    </span>
                </button>
                <IconButton
                    icon=Icon::SignOut
                    label="Sign out"
                    on_press=move |()| sign_out()
                />
            </Show>
        </header>
        <main class="home">
            <div class="home-title">
                <h1>"Projects"</h1>
                <span class="spacer"></span>
                <Show when=move || app.local.get()>
                    <button class="button" on:click=open_folder>
                        <IconView icon=Icon::Folder />
                        "Open folder"
                    </button>
                </Show>
                <button
                    class="button primary"
                    on:click=move |_| creating.set(true)
                    disabled=move || !app.local.get() && app.account.get().is_none()
                >
                    <IconView icon=Icon::Add />
                    "New project"
                </button>
            </div>
            <Show when=move || app.local.get()>
                <LocalProjects />
            </Show>
            {move || {
                app.account.get().map(|account| view! { <CloudProjects account /> })
            }}
            <Show when=move || !app.local.get() && app.account.get().is_none()>
                <div class="empty">
                    <IconView icon=Icon::Cloud />
                    <p>"Connect to your RustyCut server to open your projects."</p>
                    <button class="button primary" on:click=move |_| connecting.set(true)>
                        "Connect"
                    </button>
                </div>
            </Show>
        </main>
        <NewProject open=creating />
        <Dialog open=connecting title="Connect to a server">
            <SignIn after=StoredValue::new(None) />
        </Dialog>
        <AssistantSettings open=settings account=None />
        {move || {
            let account = app.account.get().filter(|a| a.user.is_admin);
            account.map(|a| view! { <AssistantSettings open=server_settings account=Some(a) /> })
        }}
        <People open=managing />
        <AccountSettings open=own_account />
    }
}

#[component]
fn ProjectCard(
    route: Route,
    name: String,
    kind: ProjectKind,
    detail: String,
    #[prop(optional_no_strip)] on_delete: Option<Callback<()>>,
) -> impl IntoView {
    let label = format!("Delete {name}");
    view! {
        <li class="card">
            <a href=route.hash()>
                <span class=format!("card-shape {}", if kind == ProjectKind::Vertical { "tall" } else { "wide" })>
                    <IconView icon=kind_icon(kind) />
                </span>
                <span class="card-text">
                    <strong>{name}</strong>
                    <small>{kind_name(kind)}</small>
                    <small title=detail.clone()>{detail.clone()}</small>
                </span>
            </a>
            {on_delete
                .map(|on_press| {
                    view! { <IconButton icon=Icon::Delete label on_press class="card-delete" /> }
                })}
        </li>
    }
}

#[component]
fn LocalProjects() -> impl IntoView {
    let projects = RwSignal::new(None::<Vec<RecentProject>>);
    spawn_local(async move {
        projects.try_set(Some(desktop::recent_projects().await.unwrap_or_default()));
    });
    view! {
        <section aria-labelledby="local-title">
            <h2 id="local-title">"On this computer"</h2>
            <ul class="cards">
                <For
                    each=move || projects.get().unwrap_or_default()
                    key=|p| p.path.clone()
                    let:project
                >
                    <ProjectCard
                        route=Route::Local(project.path.clone())
                        name=project.name
                        kind=project.kind
                        detail=project.path
                    />
                </For>
            </ul>
            <Show when=move || projects.get().is_some_and(|p| p.is_empty())>
                <p class="muted">
                    "No projects yet. A project is a folder, and all media inside it belongs to the project."
                </p>
            </Show>
        </section>
    }
}

#[component]
fn CloudProjects(account: api::Account) -> impl IntoView {
    let toasts = expect_context::<Toasts>();
    let app = expect_context::<App>();
    let account = StoredValue::new(account);
    let projects = RwSignal::new(None::<Vec<ProjectSummary>>);
    let trash = RwSignal::new(Vec::<DeletedProject>::new());
    let doomed = RwSignal::new(None::<ProjectSummary>);
    let confirming = RwSignal::new(false);
    let load = move || {
        spawn_local(async move {
            let account = account.get_value();
            match account.get("/projects").await {
                Ok(list) => {
                    projects.try_set(Some(list));
                }
                Err(e) if e.contains("sign in") => app.set_account(None),
                Err(e) => {
                    projects.try_set(Some(Vec::new()));
                    toasts.error(e);
                }
            }
            if let Ok(list) = account.get("/trash").await {
                trash.try_set(list);
            }
        });
    };
    load();
    let delete = move |_| {
        confirming.set(false);
        let Some(project) = doomed.get_untracked() else {
            return;
        };
        spawn_local(async move {
            let account = account.get_value();
            if let Err(e) = account.delete(&format!("/projects/{}", project.id)).await {
                toasts.error(e);
            }
            load();
        });
    };
    view! {
        <section aria-labelledby="cloud-title">
            <h2 id="cloud-title">"On the server"</h2>
            <Show
                when=move || projects.get().is_some()
                fallback=|| view! { <p class="muted">"Loading…"</p> }
            >
                <ul class="cards">
                    <For
                        each=move || projects.get().unwrap_or_default()
                        key=|p| (p.id.clone(), p.name.clone())
                        let:project
                    >
                        {
                            let doomed_project = project.clone();
                            let role = match project.role.as_str() {
                                "owner" => "Yours",
                                "viewer" => "Shared, view only",
                                _ => "Shared with you",
                            };
                            let date = project.updated_at.split('T').next().unwrap_or_default();
                            let on_delete = (project.role == "owner")
                                .then(|| {
                                    Callback::new(move |()| {
                                        doomed.set(Some(doomed_project.clone()));
                                        confirming.set(true);
                                    })
                                });
                            view! {
                                <ProjectCard
                                    route=Route::Cloud(project.id.clone())
                                    name=project.name.clone()
                                    kind=project.kind
                                    detail=format!("{role} · {date}")
                                    on_delete=on_delete
                                />
                            }
                        }
                    </For>
                </ul>
                <Show when=move || projects.get().is_some_and(|p| p.is_empty())>
                    <p class="muted">"No projects yet."</p>
                </Show>
            </Show>
            <Show when=move || !trash.with(Vec::is_empty)>
                <Trash account=account.get_value() trash on_change=load />
            </Show>
        </section>
        <Dialog open=confirming title="Delete project?">
            <p>
                "“"{move || doomed.get().map(|p| p.name)}
                "” disappears for everybody and moves to your trash. You can restore it from there for some time."
            </p>
            <div class="actions">
                <button class="button" on:click=move |_| confirming.set(false)>
                    "Keep"
                </button>
                <button class="button danger" on:click=delete>
                    "Delete"
                </button>
            </div>
        </Dialog>
    }
}

/// Deleted projects of this person, which are kept for a while.
#[component]
fn Trash(
    account: api::Account,
    trash: RwSignal<Vec<DeletedProject>>,
    #[prop(into)] on_change: Callback<()>,
) -> impl IntoView {
    let toasts = expect_context::<Toasts>();
    let account = StoredValue::new(account);
    let doomed = RwSignal::new(None::<DeletedProject>);
    let confirming = RwSignal::new(false);
    let restore = move |id: String| {
        spawn_local(async move {
            let path = format!("/trash/{id}/restore");
            if let Err(e) = account.get_value().post::<()>(&path, json!({})).await {
                toasts.error(e);
            }
            on_change.run(());
        });
    };
    let delete = move |_| {
        confirming.set(false);
        let Some(project) = doomed.get_untracked() else {
            return;
        };
        spawn_local(async move {
            let path = format!("/trash/{}", project.id);
            if let Err(e) = account.get_value().delete(&path).await {
                toasts.error(e);
            }
            on_change.run(());
        });
    };
    view! {
        <details class="trash">
            <summary>{move || format!("Trash ({})", trash.with(Vec::len))}</summary>
            <ul class="people">
                <For each=move || trash.get() key=|p| p.id.clone() let:project>
                    {
                        let until = js_sys::Date::parse(&project.gone_at);
                        let (id, forever) = (project.id.clone(), project.clone());
                        let label = format!("Restore {}", project.name);
                        view! {
                            <li>
                                <span>
                                    <strong>{project.name.clone()}</strong>
                                    <small>"Kept until " {date_text(until as i64)}</small>
                                </span>
                                <button
                                    type="button"
                                    class="button small"
                                    aria-label=label
                                    on:click=move |_| restore(id.clone())
                                >
                                    "Restore"
                                </button>
                                <IconButton
                                    icon=Icon::Delete
                                    label=format!("Delete {} for good", project.name)
                                    on_press=move |()| {
                                        doomed.set(Some(forever.clone()));
                                        confirming.set(true);
                                    }
                                />
                            </li>
                        }
                    }
                </For>
            </ul>
        </details>
        <Dialog open=confirming title="Delete for good?">
            <p>
                "“"{move || doomed.get().map(|p| p.name)}
                "” and all its media will be deleted now. This cannot be undone."
            </p>
            <div class="actions">
                <button class="button" on:click=move |_| confirming.set(false)>
                    "Keep"
                </button>
                <button class="button danger" on:click=delete>
                    "Delete for good"
                </button>
            </div>
        </Dialog>
    }
}

#[component]
fn NewProject(open: RwSignal<bool>) -> impl IntoView {
    let app = expect_context::<App>();
    let toasts = expect_context::<Toasts>();
    let name = RwSignal::new(String::new());
    let kind = RwSignal::new(ProjectKind::Vertical);
    let on_server = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let both = move || app.local.get() && app.account.get().is_some();

    let create = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        spawn_local(async move {
            let (title, kind) = (name.get_untracked(), kind.get_untracked());
            let account = app.account.get_untracked();
            let server = !app.local.get_untracked() || on_server.get_untracked();
            let result = match account.filter(|_| server) {
                Some(account) => account
                    .post::<ProjectSummary>("/projects", json!({"name": title, "kind": kind}))
                    .await
                    .map(|p| Some(Route::Cloud(p.id))),
                None => {
                    async {
                        let Some(parent) = desktop::pick_folder().await? else {
                            return Ok(None);
                        };
                        let path = desktop::create_project(&parent, &title, kind).await?;
                        Ok(Some(Route::Local(path)))
                    }
                    .await
                }
            };
            busy.try_set(false);
            match result {
                Ok(Some(route)) => {
                    open.try_set(false);
                    route.go();
                }
                Ok(None) => {}
                Err(e) => toasts.error(e),
            }
        });
    };
    let choice = move |value: ProjectKind, title: &'static str, text: &'static str| {
        view! {
            <label class="choice">
                <input
                    type="radio"
                    name="kind"
                    prop:checked=move || kind.get() == value
                    on:change=move |_| kind.set(value)
                />
                <span class=format!(
                    "card-shape {}",
                    if value == ProjectKind::Vertical { "tall" } else { "wide" },
                )>
                    <IconView icon=kind_icon(value) />
                </span>
                <strong>{title}</strong>
                <small>{text}</small>
            </label>
        }
    };
    view! {
        <Dialog open title="New project">
            <form class="stack" on:submit=create>
                <TextField label="Name" value=name required=true />
                <fieldset class="choices">
                    <legend>"What are you making?"</legend>
                    {choice(ProjectKind::Vertical, "Short", "9:16 for Shorts, Reels and TikTok")}
                    {choice(ProjectKind::Horizontal, "Video", "16:9 for YouTube and everything else")}
                </fieldset>
                <Show when=both>
                    <label class="check">
                        <input
                            type="checkbox"
                            prop:checked=on_server
                            on:change=move |ev| on_server.set(event_target_checked(&ev))
                        />
                        "Store it on the server, to work on it with others and on other devices"
                    </label>
                </Show>
                <Show when=move || app.local.get() && !on_server.get()>
                    <p class="muted">
                        "Next, choose where to put it. A folder with the name of the project is created there."
                    </p>
                </Show>
                <button class="button primary" type="submit" disabled=busy>
                    "Create"
                </button>
            </form>
        </Dialog>
    }
}
