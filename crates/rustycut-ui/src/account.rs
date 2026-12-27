//! Signing in, the own account, the people on a server and the language model.

use crate::api::{self, Account, User};
use crate::desktop::{self, LlmSettings};
use crate::editor::share::CopyField;
use crate::ui::*;
use crate::{App, Route};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use serde_json::json;

/// `new` is for choosing a password instead of entering the one that exists.
#[component]
fn PasswordField(
    #[prop(into)] label: String,
    value: RwSignal<String>,
    #[prop(into)] new: Signal<bool>,
) -> impl IntoView {
    view! {
        <label class="field">
            <span>{label}</span>
            <input
                type="password"
                autocomplete=move || if new.get() { "new-password" } else { "current-password" }
                required
                minlength=move || new.get().then_some("10")
                prop:value=value
                on:input=move |ev| value.set(event_target_value(&ev))
            />
            <Show when=move || new.get()>
                <small>"At least 10 characters"</small>
            </Show>
        </label>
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
pub fn SignIn(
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
            <PasswordField label="Password" value=password new=registering />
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

/// Chooses a new password with a link from the administrator.
#[component]
pub fn ResetPassword(token: String) -> impl IntoView {
    let app = expect_context::<App>();
    let token = StoredValue::new(token);
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        spawn_local(async move {
            let body = json!({"token": token.get_value(), "password": password.get_untracked()});
            // The link belongs to the server that shows this page.
            let result = api::sign_in("", "/auth/reset", body).await;
            busy.try_set(false);
            match result {
                Ok(account) => {
                    app.set_account(Some(account));
                    Route::Home.go();
                }
                Err(e) => {
                    error.try_set(e);
                }
            }
        });
    };
    view! {
        <main class="welcome">
            <div class="welcome-card">
                <h1>"RustyCut"</h1>
                <form class="stack" on:submit=submit>
                    <h2>"Choose a new password"</h2>
                    <PasswordField label="New password" value=password new=true />
                    <p class="form-error" role="alert">{error}</p>
                    <button class="button primary" type="submit" disabled=busy>
                        "Save and sign in"
                    </button>
                </form>
            </div>
        </main>
    }
}

#[component]
pub fn AccountSettings(open: RwSignal<bool>) -> impl IntoView {
    let app = expect_context::<App>();
    let toasts = expect_context::<Toasts>();
    let (current, password) = (RwSignal::new(String::new()), RwSignal::new(String::new()));
    let error = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    Effect::new(move |_| {
        open.track();
        current.set(String::new());
        password.set(String::new());
        error.set(String::new());
    });
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let Some(account) = app.account.get_untracked() else {
            return;
        };
        busy.set(true);
        spawn_local(async move {
            let body =
                json!({"current": current.get_untracked(), "password": password.get_untracked()});
            let result = account.post::<()>("/auth/password", body).await;
            busy.try_set(false);
            match result {
                Ok(()) => {
                    open.set(false);
                    toasts.info("Your password was changed. Other devices were signed out.");
                }
                Err(e) => {
                    error.try_set(e);
                }
            }
        });
    };
    view! {
        <Dialog open title="Your account">
            <p>
                <strong>{move || app.account.get().map(|a| a.user.name)}</strong>
                <br />
                <span class="muted">{move || app.account.get().map(|a| a.user.email)}</span>
            </p>
            <form class="stack" on:submit=submit>
                <h3>"Change your password"</h3>
                <PasswordField label="Current password" value=current new=false />
                <PasswordField label="New password" value=password new=true />
                <p class="form-error" role="alert">{error}</p>
                <button class="button primary" type="submit" disabled=busy>
                    "Change password"
                </button>
            </form>
        </Dialog>
    }
}

/// For the administrator: everybody with an account, and links for new people.
#[component]
pub fn People(open: RwSignal<bool>) -> impl IntoView {
    let app = expect_context::<App>();
    let toasts = expect_context::<Toasts>();
    let people = RwSignal::new(Vec::<User>::new());
    // What the link is for, and the link.
    let made = RwSignal::new(None::<String>);
    let link = RwSignal::new(String::new());
    Effect::new(move |_| {
        let Some(account) = app.account.get_untracked().filter(|_| open.get()) else {
            return;
        };
        made.set(None);
        spawn_local(async move {
            match account.get("/users").await {
                Ok(list) => {
                    people.try_set(list);
                }
                Err(e) => toasts.error(e),
            }
        });
    });
    let create = move |person: Option<User>| {
        let Some(account) = app.account.get_untracked() else {
            return;
        };
        spawn_local(async move {
            let (text, result) = match person {
                Some(p) => (
                    format!(
                        "Send this link to {}. It sets a new password once, within 24 hours.",
                        p.name
                    ),
                    account.reset_link(&p.id).await,
                ),
                None => (
                    "Send this link to one person. It creates an account once, within 7 days."
                        .to_string(),
                    account.invite_link(None).await,
                ),
            };
            match result {
                Ok(address) => {
                    link.try_set(address);
                    made.try_set(Some(text));
                }
                Err(e) => toasts.error(e),
            }
        });
    };
    view! {
        <Dialog open title="People">
            <ul class="people">
                <For each=move || people.get() key=|p| p.id.clone() let:person>
                    {
                        let forgotten = person.clone();
                        let label = format!("New password for {}", person.name);
                        view! {
                            <li>
                                <span>
                                    <strong>{person.name.clone()}</strong>
                                    <small>{person.email.clone()}</small>
                                </span>
                                {person
                                    .is_admin
                                    .then(|| view! { <span class="muted">"Administrator"</span> })}
                                <button
                                    type="button"
                                    class="button quiet"
                                    aria-label=label
                                    on:click=move |_| create(Some(forgotten.clone()))
                                >
                                    "New password"
                                </button>
                            </li>
                        }
                    }
                </For>
            </ul>
            <Show when=move || made.get().is_some()>
                <p role="status">{made}</p>
                <CopyField label="Link" text=link />
            </Show>
            <button type="button" class="button primary wide" on:click=move |_| create(None)>
                <IconView icon=Icon::Link />
                "Invite somebody"
            </button>
        </Dialog>
    }
}

/// The language model behind the assistant: of a server, or of this computer without an account.
#[component]
pub fn AssistantSettings(open: RwSignal<bool>, account: Option<Account>) -> impl IntoView {
    #[derive(Deserialize)]
    struct Current {
        base_url: String,
        model: String,
        pictures: bool,
        has_key: bool,
    }
    let toasts = expect_context::<Toasts>();
    let (address, model, key) = (
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
    );
    let pictures = RwSignal::new(false);
    let has_key = RwSignal::new(false);
    let busy = RwSignal::new(false);
    // Nothing can be entered until then, or the stored settings would replace it.
    let loaded = RwSignal::new(false);
    let on_server = account.is_some();
    let account = StoredValue::new(account);
    Effect::new(move |_| {
        if !open.get() {
            return;
        }
        loaded.set(false);
        spawn_local(async move {
            let current = match account.get_value() {
                Some(account) => account.get::<Current>("/settings/assistant").await,
                None => desktop::llm_settings().await.map(|s| {
                    key.set(s.api_key);
                    Current {
                        base_url: s.base_url,
                        model: s.model,
                        pictures: s.pictures,
                        has_key: false,
                    }
                }),
            };
            match current {
                Ok(s) => {
                    address.try_set(s.base_url);
                    model.try_set(s.model);
                    pictures.try_set(s.pictures);
                    has_key.try_set(s.has_key);
                    if on_server {
                        key.try_set(String::new());
                    }
                }
                Err(e) => toasts.error(e),
            }
            loaded.try_set(true);
        });
    });
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let settings = LlmSettings {
            base_url: address.get_untracked().trim().to_string(),
            model: model.get_untracked().trim().to_string(),
            api_key: key.get_untracked().trim().to_string(),
            pictures: pictures.get_untracked(),
        };
        let removed = settings.base_url.is_empty() || settings.model.is_empty();
        busy.set(true);
        spawn_local(async move {
            let account = account.get_value();
            let saved = match &account {
                Some(account) => {
                    // An empty field keeps the key that is already there.
                    let mut body = json!(settings);
                    if settings.api_key.is_empty() {
                        body["api_key"] = serde_json::Value::Null;
                    }
                    account.put("/settings/assistant", body).await
                }
                None => desktop::save_llm_settings(&settings).await,
            };
            let checked = match (&saved, &account) {
                (Err(_), _) => Ok(()),
                (Ok(()), _) if removed => Ok(()),
                (Ok(()), Some(account)) => {
                    account.post("/settings/assistant/check", json!({})).await
                }
                (Ok(()), None) => desktop::check_llm().await,
            };
            busy.try_set(false);
            match (saved, checked) {
                (Err(e), _) => toasts.error(e),
                (_, Err(e)) => toasts.error(format!("Saved, but a test failed: {e}")),
                _ => {
                    open.try_set(false);
                    toasts.info(if removed {
                        "The assistant is switched off."
                    } else {
                        "The assistant is ready."
                    });
                }
            }
        });
    };
    let key_hint = move || match (on_server, has_key.get()) {
        (true, true) => "A key is stored. Leave this empty to keep it.",
        (true, false) => "Stored on the server and never shown again. Leave empty for Ollama.",
        _ => "Stored in your user profile on this computer. Leave empty for Ollama.",
    };
    view! {
        <Dialog open title="Assistant settings">
            <form on:submit=save>
                <fieldset class="stack" disabled=move || !loaded.get()>
                    <p class="muted">
                        "Works with every server that offers the OpenAI chat format, including OpenAI, OpenRouter and Ollama."
                        {on_server.then_some(" It is used for everybody on this server.")}
                    </p>
                    <TextField
                        label="Server address"
                        value=address
                        hint=if on_server {
                            "https://api.openai.com/v1, or http://host.docker.internal:11434/v1 for Ollama on the computer that runs the server"
                        } else {
                            "https://api.openai.com/v1, or http://localhost:11434/v1 for Ollama"
                        }
                    />
                    <TextField label="Model" value=model />
                    <label class="field">
                        <span>"API key"</span>
                        <input
                            type="password"
                            autocomplete="off"
                            prop:value=key
                            on:input=move |ev| key.set(event_target_value(&ev))
                        />
                        <small>{key_hint}</small>
                    </label>
                    <label class="check">
                        <input
                            type="checkbox"
                            prop:checked=pictures
                            on:change=move |ev| pictures.set(event_target_checked(&ev))
                        />
                        "Let the assistant look at pictures from the video"
                    </label>
                    <p class="muted">
                        "It then sees what it changes. Single pictures are sent to the model, which has to understand them. Otherwise it only gets names, texts and what is said."
                    </p>
                    <button class="button primary" type="submit" disabled=busy>
                        {move || if busy.get() { "Testing…" } else { "Save and test" }}
                    </button>
                </fieldset>
            </form>
        </Dialog>
    }
}
