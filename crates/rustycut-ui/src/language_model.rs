//! Choosing the language model behind the assistant.

use crate::App;
use crate::api::Account;
use crate::desktop::{self, LlmSettings, LocalModel};
use crate::editor::share::CopyField;
use crate::ui::*;
use crate::work::{CANCELLED, Running};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(PartialEq, Eq)]
struct Service {
    id: &'static str,
    name: &'static str,
    address: &'static str,
    /// Where people get their key.
    keys: &'static str,
    /// The model that is suggested, if the service still has it.
    usual: &'static str,
    hint: &'static str,
}

static SERVICES: [Service; 3] = [
    Service {
        id: "openai",
        name: "OpenAI",
        address: "https://api.openai.com/v1",
        keys: "https://platform.openai.com/api-keys",
        usual: "",
        hint: "The newest are at the top. Those called “mini” cost less.",
    },
    Service {
        id: "google",
        name: "Google Gemini",
        address: "https://generativelanguage.googleapis.com/v1beta/openai",
        keys: "https://aistudio.google.com/apikey",
        usual: "gemini-flash-latest",
        hint: "Those called “flash” are fast and cost less.",
    },
    Service {
        id: "openrouter",
        name: "OpenRouter",
        address: "https://openrouter.ai/api/v1",
        keys: "https://openrouter.ai/keys",
        usual: "openrouter/auto",
        hint: "“openrouter/auto” chooses a model for every message.",
    },
];

/// Where a language model runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// On this computer, or on the one that runs the server.
    Here,
    Service(&'static Service),
    Other,
}

impl Place {
    fn id(self) -> &'static str {
        match self {
            Place::Here => "here",
            Place::Service(service) => service.id,
            Place::Other => "other",
        }
    }

    fn from_id(id: &str) -> Place {
        let service = SERVICES.iter().find(|s| s.id == id);
        match service {
            Some(service) => Place::Service(service),
            None if id == "here" => Place::Here,
            None => Place::Other,
        }
    }

    fn of(settings: &LlmSettings) -> Place {
        let address = settings.base_url.trim_end_matches('/');
        let host = address.split('/').nth(2).unwrap_or_default();
        let (host, port) = host.rsplit_once(':').unwrap_or((host, ""));
        let is_here = ["localhost", "127.0.0.1", "host.docker.internal"].contains(&host);
        if address.is_empty()
            || settings.model.starts_with(PREPARED)
            || is_here && ["11434", "1234"].contains(&port)
        {
            return Place::Here;
        }
        let service = SERVICES.iter().find(|s| s.address == address);
        service.map_or(Place::Other, Place::Service)
    }
}

/// In front of the names of models that were prepared for RustyCut.
const PREPARED: &str = "rustycut/";

#[derive(Clone, Default, Deserialize)]
struct Stored {
    #[serde(flatten)]
    settings: LlmSettings,
    /// Servers never tell the key itself.
    #[serde(default)]
    has_key: bool,
}

/// Where the settings are kept: on a server, or on this computer without an account.
#[derive(Clone)]
struct Keeper(Option<Account>);

impl Keeper {
    /// An empty field keeps the key that is already there.
    fn body(settings: &LlmSettings) -> Value {
        let mut body = json!(settings);
        if settings.api_key.is_empty() {
            body["api_key"] = Value::Null;
        }
        body
    }

    async fn stored(&self) -> Result<Stored, String> {
        match &self.0 {
            Some(account) => account.get("/settings/assistant").await,
            None => desktop::llm_settings().await.map(|settings| Stored {
                settings,
                has_key: false,
            }),
        }
    }

    async fn store(&self, settings: &LlmSettings) -> Result<(), String> {
        match &self.0 {
            Some(account) => {
                let body = Self::body(settings);
                account.put("/settings/assistant", body).await
            }
            None => desktop::save_llm_settings(settings).await,
        }
    }

    async fn check(&self) -> Result<(), String> {
        match &self.0 {
            Some(account) => account.post("/settings/assistant/check", json!({})).await,
            None => desktop::check_llm().await,
        }
    }

    async fn models(&self, settings: &LlmSettings) -> Result<Vec<String>, String> {
        match &self.0 {
            Some(account) => {
                let body = Self::body(settings);
                account.post("/settings/assistant/models", body).await
            }
            None => desktop::llm_models(settings).await,
        }
    }

    async fn local_models(&self) -> Result<Vec<LocalModel>, String> {
        match &self.0 {
            Some(account) => account.get("/settings/assistant/local").await,
            None => desktop::local_models().await,
        }
    }

    async fn use_local_model(&self, model: &LocalModel) -> Result<(), String> {
        match &self.0 {
            Some(account) => {
                account
                    .post("/settings/assistant/local", json!(model))
                    .await
            }
            None => desktop::use_local_model(model).await,
        }
    }
}

const READY: &str = "The assistant is ready.";

/// The language model behind the assistant: of a server, or of this computer without an account.
#[component]
pub fn AssistantSettings(open: RwSignal<bool>, account: Option<Account>) -> impl IntoView {
    let toasts = expect_context::<Toasts>();
    let on_server = account.is_some();
    let keeper = StoredValue::new(Keeper(account));
    let stored = RwSignal::new(None::<Stored>);
    let place = RwSignal::new(Place::Here);
    Effect::new(move |_| {
        if !open.get() {
            return;
        }
        stored.set(None);
        spawn_local(async move {
            match keeper.get_value().stored().await {
                Ok(now) => {
                    place.try_set(Place::of(&now.settings));
                    stored.try_set(Some(now));
                }
                Err(e) => {
                    toasts.error(e);
                    open.try_set(false);
                }
            }
        });
    });
    let switch_off = move |_| {
        spawn_local(async move {
            let result = keeper.get_value().store(&LlmSettings::default()).await;
            match result {
                Ok(()) => {
                    open.try_set(false);
                    toasts.info("The assistant is switched off.");
                }
                Err(e) => toasts.error(e),
            }
        });
    };
    let places = move || {
        let here = if on_server {
            "The computer that runs this server (free)"
        } else {
            "This computer (free and private)"
        };
        let services = SERVICES.iter().map(|s| (Place::Service(s), s.name));
        std::iter::once((Place::Here, here))
            .chain(services)
            .chain([(Place::Other, "Another server")])
            .map(|(p, name)| {
                view! {
                    <option value=p.id() selected=move || place.get() == p>
                        {name}
                    </option>
                }
            })
            .collect_view()
    };
    view! {
        <Dialog open title="Assistant settings">
            {move || {
                let now = stored.get()?;
                let model = now.settings.model.trim_start_matches(PREPARED).to_string();
                let used = !model.is_empty() && !now.settings.base_url.is_empty();
                Some(view! {
                    <div class="stack">
                        <p class="muted">
                            "The assistant thinks with a language model. Choose where it runs."
                            {on_server.then_some(" It is used for everybody on this server.")}
                        </p>
                        {used
                            .then(|| {
                                view! {
                                    <div class="model-used">
                                        <span>"Used now: " <strong>{model}</strong></span>
                                        <button type="button" class="button small" on:click=switch_off>
                                            "Switch off"
                                        </button>
                                    </div>
                                }
                            })}
                        <label class="field">
                            <span>"Where it runs"</span>
                            <select on:change=move |ev| {
                                place.set(Place::from_id(&event_target_value(&ev)))
                            }>{places}</select>
                        </label>
                        {move || match place.get() {
                            Place::Here => {
                                view! { <OnThisComputer keeper stored=now.clone() open /> }.into_any()
                            }
                            there => {
                                view! { <Elsewhere place=there keeper stored=now.clone() open /> }
                                    .into_any()
                            }
                        }}
                    </div>
                })
            }}
        </Dialog>
    }
}

/// Models of Ollama and LM Studio.
#[component]
fn OnThisComputer(
    keeper: StoredValue<Keeper>,
    stored: Stored,
    open: RwSignal<bool>,
) -> impl IntoView {
    let toasts = expect_context::<Toasts>();
    let work = expect_context::<App>().language_model;
    let on_server = keeper.with_value(|k| k.0.is_some());
    let used = StoredValue::new(stored.settings.model);
    // Nothing until they were looked for.
    let models = RwSignal::new(None::<Vec<LocalModel>>);
    let chosen = RwSignal::new(0);
    let look = move |asked: bool| {
        models.set(None);
        spawn_local(async move {
            let found = keeper.get_value().local_models().await;
            let found = found.unwrap_or_else(|e| {
                toasts.error(e);
                Vec::new()
            });
            if asked && found.is_empty() {
                toasts.info("Nothing was found yet. Is Ollama running?");
            }
            let used = used.try_get_value().unwrap_or_default();
            let used = used.trim_start_matches(PREPARED);
            let is_used = |m: &LocalModel| m.name == used || m.name.replace('/', "-") == used;
            let best = found.iter().position(is_used);
            let best = best.or_else(|| found.iter().position(|m| m.recommended));
            chosen.try_set(best.unwrap_or(0));
            models.try_set(Some(found));
        });
    };
    look(false);
    let use_it = move |model: LocalModel| {
        work.begin("Preparing the language model");
        spawn_local(async move {
            let keeper = keeper.get_value();
            let task = keeper.use_local_model(&model);
            let result = if on_server {
                task.await
            } else {
                // It goes on if the user does something else meanwhile.
                desktop::watch("model", work, || true, task).await
            };
            work.end();
            match result {
                Ok(()) => {
                    open.try_set(false);
                    toasts.info(READY);
                }
                Err(e) if e == CANCELLED => toasts.info("The language model was not changed."),
                Err(e) => toasts.error(e),
            }
        });
    };
    let nothing = move || {
        view! {
            <div class="hint" role="status">
                <strong>"One free program is missing: Ollama"</strong>
                <p>
                    {if on_server {
                        "It runs language models on the computer of this server, so nothing is sent to anybody else. Install it there and start it. If it is already running, it may only listen to its own computer. The README explains how to change that."
                    } else {
                        "It runs language models on this computer, so nothing you write or say leaves it. Install it, start it and come back. RustyCut does the rest."
                    }}
                </p>
                <button type="button" class="button primary small" on:click=move |_| look(true)>
                    "Check again"
                </button>
                <WebLink href="https://ollama.com/download" text="Get Ollama" />
                <small>"LM Studio works as well, if its server is running."</small>
            </div>
        }
    };
    let choice = move |list: Vec<LocalModel>| {
        // Nobody could follow a download on a server, so it is done there.
        let (there, missing): (Vec<_>, Vec<_>) = list
            .iter()
            .cloned()
            .enumerate()
            .partition(|(_, m)| !on_server || m.gigabytes.is_none());
        let command = missing.first().map(|(_, m)| {
            let command = RwSignal::new(format!("ollama pull {}", m.name));
            view! {
                <div class="hint">
                    <p>"This adds the recommended model on the computer of the server:"</p>
                    <CopyField label="Command" text=command />
                    <button type="button" class="button small" on:click=move |_| look(true)>
                        "Check again"
                    </button>
                </div>
            }
        });
        if there.iter().all(|(at, _)| *at != chosen.get_untracked()) {
            chosen.set(there.first().map_or(0, |(at, _)| *at));
        }
        let options = there
            .iter()
            .map(|(at, model)| {
                let at = *at;
                view! {
                    <option value=at.to_string() selected=move || chosen.get() == at>
                        {describe(model)}
                    </option>
                }
            })
            .collect_view();
        let is_empty = there.is_empty();
        let list = StoredValue::new(list);
        let model = move || list.with_value(|l| l.get(chosen.get()).cloned());
        let form = (!is_empty).then(|| {
            view! {
                <label class="field">
                    <span>"Model"</span>
                    <select
                        disabled=move || work.is_running()
                        on:change=move |ev| {
                            chosen.set(event_target_value(&ev).parse().unwrap_or(0))
                        }
                    >
                        {options}
                    </select>
                    <small>
                        {move || {
                            if model().is_some_and(|m| m.recommended) {
                                "Tested with 12 GB of graphics memory. With less it takes longer."
                            } else {
                                "Not every model edits well. The recommended one was tested."
                            }
                        }}
                    </small>
                </label>
                <Show when=move || !on_server>
                    <Running work />
                </Show>
                <button
                    type="button"
                    class="button primary"
                    disabled=move || work.is_running()
                    on:click=move |_| {
                        if let Some(model) = model() {
                            use_it(model);
                        }
                    }
                >
                    {move || match model() {
                        _ if work.is_running() => "Preparing…",
                        Some(LocalModel { gigabytes: Some(_), .. }) => "Download and use it",
                        _ => "Use this model",
                    }}
                </button>
            }
        });
        view! {
            {form}
            {command}
        }
    };
    move || match models.get() {
        None => view! {
            <p class="muted" role="status">
                "Looking for Ollama and LM Studio…"
            </p>
        }
        .into_any(),
        Some(list) if list.is_empty() => nothing().into_any(),
        Some(list) => choice(list).into_any(),
    }
}

fn describe(model: &LocalModel) -> String {
    let mut text = model.name.clone();
    if model.program == "lm_studio" {
        text += " (LM Studio)";
    }
    if model.recommended {
        text += ", recommended";
    }
    if let Some(size) = model.gigabytes {
        text += &format!(", {size} GB to download");
    }
    text
}

/// People leave out the beginning of an address. Servers at home have no certificate.
fn complete(address: &str) -> String {
    if address.is_empty() || address.contains("://") {
        return address.into();
    }
    let host = address.split(['/', ':']).next().unwrap_or_default();
    // Containers call their computer host.docker.internal.
    let is_at_home = !host.contains('.')
        || [".local", ".internal", ".lan", ".home.arpa"]
            .iter()
            .any(|end| host.ends_with(end))
        || host.chars().all(|c| c.is_ascii_digit() || c == '.');
    let scheme = if is_at_home { "http" } else { "https" };
    format!("{scheme}://{address}")
}

/// A model of a service, or of any other server.
#[component]
fn Elsewhere(
    place: Place,
    keeper: StoredValue<Keeper>,
    stored: Stored,
    open: RwSignal<bool>,
) -> impl IntoView {
    let toasts = expect_context::<Toasts>();
    let on_server = keeper.with_value(|k| k.0.is_some());
    let service = match place {
        Place::Service(service) => Some(service),
        _ => None,
    };
    let kept = if Place::of(&stored.settings) == place {
        stored
    } else {
        Stored::default()
    };
    let usual_address = service.map_or("", |s| s.address).to_string();
    let kept_address = kept.settings.base_url.clone();
    let address = RwSignal::new(if kept_address.is_empty() {
        usual_address
    } else {
        kept_address.clone()
    });
    let key = RwSignal::new(kept.settings.api_key);
    let model = RwSignal::new(kept.settings.model);
    let pictures = RwSignal::new(kept.settings.pictures);
    // A key is only kept for the address it was entered for.
    let has_key = Memo::new(move |_| kept.has_key && address.get().trim() == kept_address);
    let models = RwSignal::new(Vec::<String>::new());
    let problem = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let entered = move || LlmSettings {
        base_url: complete(address.get_untracked().trim()),
        api_key: key.get_untracked().trim().to_string(),
        model: model.get_untracked().trim().to_string(),
        pictures: pictures.get_untracked(),
    };
    let list = move || {
        let settings = entered();
        let has_no_key = settings.api_key.is_empty() && !has_key.get_untracked();
        if settings.base_url.is_empty() || service.is_some() && has_no_key {
            return;
        }
        let asked = (address.get_untracked(), key.get_untracked());
        spawn_local(async move {
            let found = keeper.get_value().models(&settings).await;
            let now = address.try_get_untracked().zip(key.try_get_untracked());
            if now != Some(asked) {
                return;
            }
            problem.set(found.as_ref().err().cloned());
            let found = found.unwrap_or_default();
            let usual = service.map_or("", |s| s.usual);
            if model.with_untracked(String::is_empty) && found.iter().any(|m| m == usual) {
                model.set(usual.into());
            }
            if models.with_untracked(|m| *m != found) {
                models.set(found);
            }
        });
    };
    list();
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let settings = entered();
        busy.set(true);
        spawn_local(async move {
            let keeper = keeper.get_value();
            let saved = keeper.store(&settings).await;
            let checked = match saved {
                Ok(()) => keeper.check().await,
                Err(_) => Ok(()),
            };
            busy.try_set(false);
            match (saved, checked) {
                (Err(e), _) => toasts.error(e),
                (_, Err(e)) => toasts.error(format!("Saved, but a test failed: {e}")),
                _ => {
                    open.try_set(false);
                    toasts.info(READY);
                }
            }
        });
    };
    let key_hint = move || match (on_server, has_key.get()) {
        (true, true) => "A key is stored. Leave this empty to keep it.",
        (true, false) => "Stored on the server and never shown again.",
        _ => "Stored in your user profile on this computer.",
    };
    let model_field = move || {
        let names = models.get();
        if names.is_empty() {
            return view! { <TextField label="Model" value=model required=true /> }.into_any();
        }
        let current = model.get_untracked();
        let unknown = !current.is_empty() && !names.contains(&current);
        let options = unknown
            .then_some(current)
            .into_iter()
            .chain(names)
            .map(|name| {
                let value = name.clone();
                view! {
                    <option value=value.clone() selected=move || model.with(|m| *m == value)>
                        {name}
                    </option>
                }
            })
            .collect_view();
        view! {
            <label class="field">
                <span>"Model"</span>
                <select required on:change=move |ev| model.set(event_target_value(&ev))>
                    <option value="" selected=move || model.with(String::is_empty)>
                        "Choose one"
                    </option>
                    {options}
                </select>
                {service.map(|s| view! { <small>{s.hint}</small> })}
            </label>
        }
        .into_any()
    };
    view! {
        <form class="stack" on:submit=save>
            // Changes of the fields in here arrive when they are left.
            <div class="stack" on:change=move |_| list()>
                {service
                    .is_none()
                    .then(|| {
                        view! {
                            <TextField
                                label="Server address"
                                value=address
                                required=true
                                hint="Every server with the OpenAI chat format works. The address usually ends in /v1."
                            />
                        }
                    })}
                <label class="field">
                    <span>
                        {if service.is_some() { "API key" } else { "API key, if it needs one" }}
                    </span>
                    <input
                        type="password"
                        autocomplete="off"
                        required=move || service.is_some() && !has_key.get()
                        prop:value=key
                        on:input=move |ev| key.set(event_target_value(&ev))
                    />
                    <small>{key_hint}</small>
                </label>
                {service
                    .map(|s| {
                        view! {
                            <p>
                                <WebLink href=s.keys text="Get a key" />
                                {format!(" from {}, like a password for programs.", s.name)}
                            </p>
                        }
                    })}
            </div>
            <Show when=move || problem.with(Option::is_some)>
                <p class="form-error" role="status">
                    {move || {
                        let e = problem.get().unwrap_or_default();
                        format!("The models could not be listed: {e}")
                    }}
                </p>
            </Show>
            {model_field}
            <label class="check">
                <input
                    type="checkbox"
                    prop:checked=pictures
                    on:change=move |ev| pictures.set(event_target_checked(&ev))
                />
                "Let the assistant look at pictures from the video"
            </label>
            <p class="muted">
                {match service {
                    Some(s) => {
                        format!(
                            "{} gets what you write, the names of your files, what is said in them, and single pictures if you allow it. It usually charges for that.",
                            s.name,
                        )
                    }
                    None => {
                        "The server gets what you write, the names of your files, what is said in them, and single pictures if you allow it."
                            .into()
                    }
                }}
            </p>
            <button class="button primary" type="submit" disabled=busy>
                {move || if busy.get() { "Testing…" } else { "Save and test" }}
            </button>
        </form>
    }
}
