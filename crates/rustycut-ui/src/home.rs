//! Signing in and the list of projects.

use crate::api::{self, ProjectSummary};
use crate::desktop::{self, LlmSettings, RecentProject};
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

/// Full-page sign-in for the website.
#[component]
pub fn Welcome(#[prop(optional, into)] invite: String, after: Route) -> impl IntoView {
    view! {
        <main class="welcome">
            <div class="welcome-card">
                <h1>"RustyCut"</h1>
                <SignIn invite after=StoredValue::new(Some(after)) />
            </div>
        </main>
    }
}

/// Completes an address typed by a person. Phone keyboards like to start with a capital letter.
fn server_address(typed: &str) -> String {
    let typed = typed.trim();
    let full = if typed.contains("://") {
        typed.to_string()
    } else {
        format!("https://{typed}")
    };
    // The browser writes the protocol and the host in lower case.
    let clean = web_sys::Url::new(&full).map_or(full, |u| u.href());
    clean.trim_end_matches('/').to_string()
}

/// Signs in, creates the first account of a server, or accepts an invitation.
#[component]
fn SignIn(
    #[prop(optional, into)] invite: String,
    #[prop(into)] after: StoredValue<Option<Route>>,
) -> impl IntoView {
    let app = expect_context::<App>();
    let is_app = desktop::is_app();
    let server = RwSignal::new(String::new());
    let (email, name, password) = (
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
    );
    let invite_code = RwSignal::new(invite);
    let first = RwSignal::new(false);
    let joining = RwSignal::new(!invite_code.get_untracked().is_empty());
    let error = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    if !is_app {
        spawn_local(async move {
            if let Ok(info) = api::server_info("").await {
                first.try_set(info.needs_first_account);
            }
        });
    }
    let registering = Memo::new(move |_| first.get() || joining.get());

    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        error.set(String::new());
        spawn_local(async move {
            let address = if is_app {
                server_address(&server.get_untracked())
            } else {
                String::new()
            };
            let register = registering.get_untracked();
            let result = async {
                // Apps only learn about a brand-new server once its address was entered.
                if is_app && !register && api::server_info(&address).await?.needs_first_account {
                    first.set(true);
                    return Err(
                        "This server is new. Choose a name and password for its first account."
                            .to_string(),
                    );
                }
                let mut body = json!({
                    "email": email.get_untracked(), "password": password.get_untracked(),
                });
                let path = if register {
                    body["name"] = json!(name.get_untracked());
                    // The code can be pasted as the whole link.
                    let code = invite_code.get_untracked();
                    body["invite"] = json!(code.rsplit('/').next().unwrap_or_default().trim());
                    "/auth/register"
                } else {
                    "/auth/login"
                };
                api::sign_in(&address, path, body).await
            }
            .await;
            busy.try_set(false);
            match result {
                Ok(account) => {
                    if let Some(Some(route)) = after.try_get_value() {
                        route.go();
                    }
                    app.set_account(Some(account));
                }
                Err(e) => {
                    error.try_set(e);
                }
            }
        });
    };
    let title = move || match (first.get(), joining.get()) {
        (true, _) => "Create the first account",
        (_, true) => "Accept your invitation",
        _ => "Sign in",
    };
    view! {
        <form class="stack" on:submit=submit>
            <h2>{title}</h2>
            <Show when=move || first.get()>
                <p class="muted">"It becomes the administrator of this server."</p>
            </Show>
            {is_app
                .then(|| {
                    view! {
                        <TextField
                            label="Server address"
                            value=server
                            kind="text"
                            hint="For example video.example.com or http://192.168.1.10:8000"
                            required=true
                        />
                    }
                })}
            <Show when=move || joining.get() && !first.get()>
                <TextField label="Invitation" value=invite_code required=true />
            </Show>
            <Show when=move || registering.get()>
                <TextField label="Your name" value=name autocomplete="name" required=true />
            </Show>
            <TextField label="Email" value=email kind="email" autocomplete="username" required=true />
            <label class="field">
                <span>"Password"</span>
                <input
                    type="password"
                    autocomplete=move || {
                        if registering.get() { "new-password" } else { "current-password" }
                    }
                    required
                    minlength=move || registering.get().then_some("10")
                    prop:value=password
                    on:input=move |ev| password.set(event_target_value(&ev))
                />
                <Show when=move || registering.get()>
                    <small>"At least 10 characters"</small>
                </Show>
            </label>
            <p class="form-error" role="alert">{error}</p>
            <button class="button primary" type="submit" disabled=busy>
                {move || if busy.get() { "One moment…" } else { title() }}
            </button>
            <Show when=move || !first.get()>
                <button
                    type="button"
                    class="button quiet"
                    on:click=move |_| joining.update(|j| *j = !*j)
                >
                    {move || {
                        if joining.get() { "I already have an account" } else { "I have an invitation" }
                    }}
                </button>
            </Show>
        </form>
    }
}

#[component]
pub fn Home() -> impl IntoView {
    let app = expect_context::<App>();
    let toasts = expect_context::<Toasts>();
    let creating = RwSignal::new(false);
    let connecting = RwSignal::new(false);
    let settings = RwSignal::new(false);
    let inviting = RwSignal::new(false);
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
                <button class="button quiet" on:click=move |_| inviting.set(true)>
                    <IconView icon=Icon::People />
                    "Invite"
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
                <span class="muted account-name">
                    {move || app.account.get().map(|a| a.user.name)}
                </span>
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
        <AssistantSettings open=settings />
        <InvitePeople open=inviting />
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
        </section>
        <Dialog open=confirming title="Delete project?">
            <p>
                "“"{move || doomed.get().map(|p| p.name)}
                "” and all its media will be deleted for everybody. This cannot be undone."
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

/// The desktop app talks to the language model directly.
#[component]
pub fn AssistantSettings(open: RwSignal<bool>) -> impl IntoView {
    let toasts = expect_context::<Toasts>();
    let (address, model, key) = (
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
    );
    Effect::new(move |_| {
        if open.get() {
            spawn_local(async move {
                if let Ok(s) = desktop::llm_settings().await {
                    address.set(s.base_url);
                    model.set(s.model);
                    key.set(s.api_key);
                }
            });
        }
    });
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let settings = LlmSettings {
            base_url: address.get_untracked().trim().to_string(),
            model: model.get_untracked().trim().to_string(),
            api_key: key.get_untracked().trim().to_string(),
        };
        spawn_local(async move {
            match desktop::save_llm_settings(&settings).await {
                Ok(()) => open.set(false),
                Err(e) => toasts.error(e),
            }
        });
    };
    view! {
        <Dialog open title="Assistant settings">
            <form class="stack" on:submit=save>
                <p class="muted">
                    "Works with every server that offers the OpenAI chat format, including OpenAI, OpenRouter and Ollama."
                </p>
                <TextField
                    label="Server address"
                    value=address
                    hint="https://api.openai.com/v1, or http://localhost:11434/v1 for Ollama"
                />
                <TextField label="Model" value=model />
                <TextField
                    label="API key"
                    value=key
                    kind="password"
                    autocomplete="off"
                    hint="Stored in your user profile on this computer. Leave empty for Ollama."
                />
                <button class="button primary" type="submit">
                    "Save"
                </button>
            </form>
        </Dialog>
    }
}

#[component]
fn InvitePeople(open: RwSignal<bool>) -> impl IntoView {
    let app = expect_context::<App>();
    let link = RwSignal::new(String::new());
    Effect::new(move |_| {
        let Some(account) = app.account.get_untracked().filter(|_| open.get()) else {
            return;
        };
        link.set(String::new());
        spawn_local(async move {
            let text = crate::editor::share::invite_link(&account, None).await;
            link.try_set(text.unwrap_or_else(|e| e));
        });
    });
    view! {
        <Dialog open title="Invite somebody">
            <p>"Send this link to one person. It works once, within 7 days, and creates an account."</p>
            <crate::editor::share::CopyField label="Invitation link" text=link />
        </Dialog>
    }
}
