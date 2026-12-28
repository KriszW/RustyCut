//! Editing with natural language, and the skills that guide it.

use crate::App;
use crate::api::{self, Account};
use crate::desktop;
use crate::language_model::AssistantSettings;
use crate::session::Session;
use crate::ui::*;
use crate::work::{CANCELLED, Running, Work};
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use rustycut::Command;
use rustycut::skills::{self, Skill};
use serde_json::{Value, json};
use web_sys::KeyboardEvent;

#[derive(Clone, Default, PartialEq)]
struct Turn {
    id: usize,
    from_user: bool,
    text: String,
    /// What is really different now, measured by the app.
    changes: Vec<String>,
    /// What the model did. It gets it back with the next message.
    steps: Vec<Value>,
    /// Whether the model had to stop before it was done.
    unfinished: bool,
    /// Whether the speech model was missing for it.
    needs_speech_model: bool,
}

#[component]
pub fn Assistant() -> impl IntoView {
    let session = expect_context::<Session>();
    let toasts = expect_context::<Toasts>();
    let turns = RwSignal::new(Vec::<Turn>::new());
    let draft = RwSignal::new(String::new());
    let work = Work::new();
    let managing = RwSignal::new(false);
    let settings = RwSignal::new(false);
    let input = NodeRef::<html::Textarea>::new();
    let log = NodeRef::<html::Div>::new();

    let all_skills = Memo::new(move |_| {
        let project = session.project.get();
        session
            .installed
            .with(|i| skills::available(&project, &i.skills))
    });
    // Typing a slash at the start lists the skills that match.
    let matching = Memo::new(move |_| {
        let text = draft.get();
        let Some(typed) = text
            .strip_prefix('/')
            .filter(|t| !t.contains(char::is_whitespace))
        else {
            return Vec::new();
        };
        let mut found = all_skills.get();
        found.retain(|s| s.name.contains(typed));
        found
    });
    let marked = RwSignal::new(0usize);
    Effect::new(move |_| {
        matching.track();
        marked.set(0);
    });
    let choose = move |name: &str| {
        let rest = draft.with_untracked(|d| {
            let (_, rest) = d.strip_prefix('/').map_or(("", d.as_str()), |t| {
                t.split_once(char::is_whitespace).unwrap_or((t, ""))
            });
            rest.trim_start().to_string()
        });
        draft.set(format!("/{name} {rest}"));
        if let Some(input) = input.get_untracked() {
            let _ = input.focus();
        }
    };
    Effect::new(move |_| {
        turns.track();
        if let Some(log) = log.get_untracked() {
            request_animation_frame(move || log.set_scroll_top(log.scroll_height()));
        }
    });

    let send = move |message: String| {
        let message = message.trim().to_string();
        if message.is_empty() || work.running().is_some() {
            return;
        }
        let history: Vec<_> = turns.with_untracked(|t| {
            let role = |t: &Turn| if t.from_user { "user" } else { "assistant" };
            t.iter()
                .map(|t| json!({"role": role(t), "content": t.text, "steps": t.steps}))
                .collect()
        });
        let add = move |mut turn: Turn| {
            turns.try_update(|t| {
                turn.id = t.len();
                t.push(turn);
            });
        };
        add(Turn {
            from_user: true,
            text: message.clone(),
            ..Default::default()
        });
        draft.set(String::new());
        let request = json!({
            "message": message,
            "history": history,
            "sequence_id": session.sequence.with_untracked(|s| s.id.clone()),
            "playhead_ms": session.playhead.get_untracked(),
            "clip_id": session.selected.get_untracked(),
        });
        work.begin("Thinking");
        spawn_local(async move {
            let answer = session.run_job("assistant", request, work).await;
            match answer {
                Ok(answer) => {
                    let done = session.apply_result(&answer).await;
                    if !done && !answer["command"].is_null() {
                        add(Turn {
                            text: "These changes do not fit any more, because the project was changed in the meantime. Please ask again.".into(),
                            ..Default::default()
                        });
                        return;
                    }
                    if let Some(id) = answer["sequence_id"].as_str().filter(|_| done) {
                        session.select_sequence(id);
                    }
                    let list = |name: &str| answer[name].as_array().cloned().unwrap_or_default();
                    let changes = list("changes").into_iter();
                    add(Turn {
                        text: answer["reply"].as_str().unwrap_or("Done.").to_string(),
                        changes: changes.filter_map(|c| Some(c.as_str()?.into())).collect(),
                        steps: list("steps"),
                        unfinished: answer["unfinished"] == true,
                        needs_speech_model: answer["needs_speech_model"] == true,
                        ..Default::default()
                    });
                }
                Err(e) => {
                    // Keep the message so it can be sent again.
                    turns.try_update(Vec::pop);
                    draft.try_update(|d| {
                        if d.trim().is_empty() {
                            *d = message;
                        }
                    });
                    if e == CANCELLED {
                        toasts.info("Stopped. Nothing was changed.");
                    } else {
                        session.explain_failure("Assistant", &e);
                    }
                }
            }
        });
    };
    let last_was = move |what: fn(&Turn) -> bool| {
        !work.is_running() && turns.with(|t| t.last().is_some_and(what))
    };
    let can_listen = move || session.installed.with(|i| i.speech_model);
    // Without the old answer, which says that it is not possible.
    let again = move |_| {
        let question = turns.try_update(|t| {
            let asked = t.iter().rposition(|t| t.from_user)?;
            t.drain(asked..).next()
        });
        if let Some(question) = question.flatten() {
            send(question.text);
        }
    };
    let keys = move |ev: KeyboardEvent| {
        let options = matching.get_untracked();
        match ev.key().as_str() {
            "ArrowDown" if !options.is_empty() => marked.update(|m| *m = (*m + 1) % options.len()),
            "ArrowUp" if !options.is_empty() => {
                marked.update(|m| *m = (*m + options.len() - 1) % options.len());
            }
            "Enter" | "Tab" if !options.is_empty() => {
                if let Some(skill) = options.get(marked.get_untracked()) {
                    choose(&skill.name);
                }
            }
            // Not while an input method is composing a character.
            "Enter" if !ev.shift_key() && !ev.is_composing() => send(draft.get_untracked()),
            _ => return,
        }
        ev.prevent_default();
    };
    let not_set_up = move || session.installed.with(|i| !i.assistant);
    // Projects on this computer have their own settings.
    let account = session.account().map(|(_, account)| account);
    let may_set_up = account.as_ref().is_none_or(|a| a.user.is_admin);
    view! {
        <div class="chat">
            <div class="panel-title">
                <h2>"Assistant"</h2>
                <button
                    type="button"
                    class="button quiet small"
                    on:click=move |_| managing.set(true)
                >
                    <IconView icon=Icon::Skill />
                    "Skills"
                </button>
            </div>
            <div class="chat-log" node_ref=log aria-live="polite">
                <Show when=move || turns.with(Vec::is_empty)>
                    <p class="muted">
                        "Say what you want to change, for example “make the first clip black and white” or “add captions”. Type / to use a skill."
                    </p>
                    <div class="chips">
                        <For each=move || all_skills.get() key=|s| s.clone() let:skill>
                            <SkillChip skill choose=Callback::new(move |n: String| choose(&n)) />
                        </For>
                    </div>
                </Show>
                <For each=move || turns.get() key=|t| t.id let:turn>
                    <div class="turn" class:mine=turn.from_user>
                        <p>{turn.text.clone()}</p>
                        {(!turn.from_user).then(|| view! { <Changes list=turn.changes.clone() /> })}
                    </div>
                </For>
                <Show when=move || last_was(|t| t.unfinished)>
                    <button
                        type="button"
                        class="button small go-on"
                        on:click=move |_| send("Go on with the rest.".into())
                    >
                        "Go on"
                    </button>
                </Show>
                <Show when=move || last_was(|t| t.needs_speech_model) && can_listen()>
                    <button type="button" class="button small go-on" on:click=again>
                        "Try again"
                    </button>
                </Show>
            </div>
            <Show when=move || last_was(|t| t.needs_speech_model) && !can_listen()>
                <SpeechModel />
            </Show>
            <Running work />
            <Show when=not_set_up>
                <div class="hint">
                    <p>
                        {if may_set_up {
                            "Choose a language model to use the assistant."
                        } else {
                            "No language model is set up on this server yet. The administrator can choose one on the start page."
                        }}
                    </p>
                    {may_set_up
                        .then(|| {
                            view! {
                                <button
                                    type="button"
                                    class="button small"
                                    on:click=move |_| settings.set(true)
                                >
                                    "Set up"
                                </button>
                            }
                        })}
                </div>
            </Show>
            <Show when=move || !matching.with(Vec::is_empty)>
                <ul class="skill-menu" role="listbox" id="skill-menu" aria-label="Skills">
                    <For
                        each=move || { matching.get().into_iter().enumerate().collect::<Vec<_>>() }
                        key=|(i, s)| (*i, s.name.clone())
                        let:item
                    >
                        {
                            let (index, skill) = item;
                            let name = skill.name.clone();
                            view! {
                                <li
                                    role="option"
                                    aria-selected=move || (marked.get() == index).to_string()
                                    on:pointerdown=move |ev| {
                                        ev.prevent_default();
                                        choose(&name);
                                    }
                                >
                                    <strong>"/"{skill.name}</strong>
                                    <small>{skill.description}</small>
                                </li>
                            }
                        }
                    </For>
                </ul>
            </Show>
            <form
                class="chat-form"
                on:submit=move |ev| {
                    ev.prevent_default();
                    send(draft.get_untracked());
                }
            >
                <textarea
                    node_ref=input
                    rows="2"
                    aria-label="Message to the assistant"
                    aria-controls="skill-menu"
                    placeholder="What should change?"
                    disabled=move || not_set_up() || !session.can_edit.get()
                    prop:value=draft
                    on:input=move |ev| draft.set(event_target_value(&ev))
                    on:keydown=keys
                ></textarea>
                <button
                    type="submit"
                    class="button primary"
                    aria-label="Send"
                    title="Send"
                    disabled=move || {
                        work.is_running() || draft.with(|d| d.trim().is_empty())
                    }
                >
                    <IconView icon=Icon::Send />
                </button>
            </form>
        </div>
        <Skills open=managing all_skills />
        {may_set_up.then(|| view! { <Settings open=settings account=account.clone() /> })}
    }
}

/// What an answer really changed. Models also claim things that they did not do.
#[component]
fn Changes(list: Vec<String>) -> impl IntoView {
    if list.is_empty() {
        return view! { <small class="unchanged">"Nothing was changed."</small> }.into_any();
    }
    view! {
        <div class="changes">
            <small>
                <IconView icon=Icon::Check />
                "Changed:"
            </small>
            <ul>{list.into_iter().map(|c| view! { <li>{c}</li> }).collect_view()}</ul>
            <small class="unchanged">"Undo takes it back in one step."</small>
        </div>
    }
    .into_any()
}

#[component]
fn Settings(open: RwSignal<bool>, account: Option<Account>) -> impl IntoView {
    let session = expect_context::<Session>();
    Effect::new(move |was_open: Option<bool>| {
        if was_open == Some(true) && !open.get() {
            session.refresh_installed();
        }
        open.get()
    });
    view! { <AssistantSettings open account /> }
}

#[component]
fn SkillChip(skill: Skill, choose: Callback<String>) -> impl IntoView {
    let name = skill.name.clone();
    view! {
        <button
            type="button"
            class="chip"
            title=skill.description
            on:click=move |_| choose.run(name.clone())
        >
            "/"
            {skill.name.clone()}
        </button>
    }
}

/// Shows all skills. Those stored in the project can be changed; the others can be copied into it.
#[component]
fn Skills(open: RwSignal<bool>, all_skills: Memo<Vec<Skill>>) -> impl IntoView {
    let session = expect_context::<Session>();
    let toasts = expect_context::<Toasts>();
    // The skill that is being written, or nothing while the list is shown.
    let editing = RwSignal::new(false);
    let (name, description, instructions) = (
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
    );
    let picker = NodeRef::<html::Input>::new();
    let edit = move |skill: Skill| {
        name.set(skill.name);
        description.set(skill.description);
        instructions.set(skill.instructions);
        editing.set(true);
    };
    let blank = move |_| {
        edit(Skill {
            name: String::new(),
            description: String::new(),
            instructions: String::new(),
        });
    };
    let in_project = move |n: &str| {
        session
            .project
            .with(|p| p.skills.iter().any(|s| s.name == n))
    };
    let installed = move |n: &str| {
        session
            .installed
            .with(|i| i.skills.iter().any(|s| s.name == n))
    };
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let skill = Skill {
            // Spaces are what people type; the format wants hyphens.
            name: name
                .get_untracked()
                .trim()
                .to_lowercase()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join("-"),
            description: description.get_untracked().trim().to_string(),
            instructions: instructions.get_untracked().trim().to_string(),
        };
        if session.apply(Command::SaveSkill { skill }) {
            editing.set(false);
        }
    };
    let import = move |ev: leptos::ev::Event| {
        let input: web_sys::HtmlInputElement = event_target(&ev);
        let file = input.files().and_then(|f| f.get(0));
        input.set_value("");
        let Some(file) = file else { return };
        spawn_local(async move {
            let text = wasm_bindgen_futures::JsFuture::from(file.text()).await;
            let text = text.ok().and_then(|t| t.as_string()).unwrap_or_default();
            match Skill::parse(&text) {
                // Shown before it is stored, because a skill can change what the assistant does.
                Ok(skill) => edit(skill),
                Err(e) => toasts.error(e.to_string()),
            }
        });
    };
    let title = Signal::derive(move || {
        String::from(if editing.get() {
            "Edit skill"
        } else {
            "Skills"
        })
    });
    Effect::new(move |_| {
        if !open.get() {
            editing.set(false);
        }
    });
    let list = move || {
        view! {
            <p class="muted">
                "Skills are instructions for the assistant. It picks a fitting one by its description, or you call one with /name. Skills saved here belong to the project and everybody working on it."
            </p>
            <div class="button-row">
                <button
                    type="button"
                    class="button primary"
                    on:click=blank
                    disabled=move || !session.can_edit.get()
                >
                    <IconView icon=Icon::Add />
                    "New skill"
                </button>
                <button
                    type="button"
                    class="button"
                    disabled=move || !session.can_edit.get()
                    on:click=move |_| {
                        if let Some(picker) = picker.get_untracked() {
                            picker.click();
                        }
                    }
                >
                    <IconView icon=Icon::Upload />
                    "Import SKILL.md"
                </button>
                <input
                    node_ref=picker
                    type="file"
                    accept=".md,text/markdown"
                    hidden
                    on:change=import
                />
            </div>
            <ul class="skill-list">
                <For each=move || all_skills.get() key=|s| s.clone() let:skill>
                    {
                        let n = skill.name.clone();
                        let own = in_project(&n);
                        let source = if own {
                            "This project"
                        } else if installed(&n) {
                            if session.account().is_some() { "This server" } else { "This computer" }
                        } else {
                            "Built in"
                        };
                        let (verb, icon) = if own {
                            ("Edit", Icon::Edit)
                        } else {
                            ("Copy to this project and edit", Icon::Copy)
                        };
                        let copy = skill.clone();
                        view! {
                            <li>
                                <div>
                                    <strong>"/"{n.clone()}</strong>
                                    <span class="badge plain">{source}</span>
                                    <p>{skill.description.clone()}</p>
                                </div>
                                <IconButton
                                    icon
                                    label=format!("{verb}: {n}")
                                    on_press=move |()| edit(copy.clone())
                                    disabled=Signal::derive(move || !session.can_edit.get())
                                />
                                {own
                                    .then(|| {
                                        let label = format!("Delete {n}");
                                        let n = n.clone();
                                        view! {
                                            <IconButton
                                                icon=Icon::Delete
                                                label
                                                on_press=move |()| {
                                                    session.apply(Command::RemoveSkill { name: n.clone() });
                                                }
                                                disabled=Signal::derive(move || {
                                                    !session.can_edit.get()
                                                })
                                            />
                                        }
                                    })}
                            </li>
                        }
                    }
                </For>
            </ul>
        }
    };
    let form = move || {
        view! {
            <form class="stack" on:submit=save>
                <TextField
                    label="Name"
                    value=name
                    hint="Lowercase words, for example brand-titles"
                    required=true
                />
                <TextField
                    label="When to use it"
                    value=description
                    hint="What it does and for which requests. The assistant decides by this text."
                    required=true
                />
                <label class="field">
                    <span>"Instructions"</span>
                    <textarea
                        rows="12"
                        required
                        prop:value=instructions
                        on:input=move |ev| instructions.set(event_target_value(&ev))
                    ></textarea>
                </label>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| editing.set(false)>
                        "Cancel"
                    </button>
                    <button type="submit" class="button primary">
                        "Save in this project"
                    </button>
                </div>
            </form>
        }
    };
    view! {
        <Dialog open title>
            {move || if editing.get() { form().into_any() } else { list().into_any() }}
        </Dialog>
    }
}

/// What to expect from a speech model.
fn describe(model: &api::SpeechModel) -> String {
    let text = match model.id.as_str() {
        "base" => "Fast, for English",
        "small" => "Balanced",
        "large-v3-turbo" => "Most accurate",
        other => other,
    };
    if model.installed {
        text.to_string()
    } else {
        format!("{text} ({} MB)", model.megabytes)
    }
}

/// Offers to download a speech model where there is none, and lets people change it later.
#[component]
pub fn SpeechModel() -> impl IntoView {
    let session = expect_context::<Session>();
    let toasts = expect_context::<Toasts>();
    // The same everywhere, because this is shown in several places.
    let work = expect_context::<App>().speech_model;
    let on_server = session.account().is_some();
    let models = RwSignal::new(Vec::<api::SpeechModel>::new());
    let chosen = RwSignal::new("small".to_string());
    let is_admin = session.account().is_none_or(|(_, a)| a.user.is_admin);
    let missing = move || session.installed.with(|i| !i.speech_model);
    let load = move || {
        spawn_local(async move {
            let list = match session.account() {
                Some((_, account)) => account.get("/speech-models").await,
                None => desktop::speech_models().await,
            };
            let Ok(list): Result<Vec<api::SpeechModel>, _> = list else {
                return;
            };
            if let Some(used) = list.iter().find(|m| m.used) {
                chosen.try_set(used.id.clone());
            }
            models.try_set(list);
        });
    };
    if is_admin {
        load();
    }
    let used = move || models.with(|m| m.iter().find(|m| m.used).map(|m| m.id.clone()));
    let use_it = move |_| {
        work.begin("Downloading the speech model");
        let model = chosen.get_untracked();
        spawn_local(async move {
            let result = match session.account() {
                Some((_, account)) => {
                    let body = json!({ "model": model });
                    account.post::<()>("/speech-model", body).await
                }
                // It goes on if the user does something else meanwhile.
                None => {
                    let task = desktop::choose_speech_model(&model);
                    desktop::watch("speech_model", work, || true, task).await
                }
            };
            work.end();
            match result {
                Ok(()) => {
                    // The project can be closed by now.
                    if models.try_get_untracked().is_some() {
                        load();
                    }
                    toasts.info("The speech model is ready.");
                }
                Err(e) if e == CANCELLED => toasts.info("The speech model was not changed."),
                Err(e) => toasts.error(e),
            }
        });
    };
    let choice = move || {
        view! {
            <label class="field">
                <span>"Speech model"</span>
                <select
                    on:change=move |ev| chosen.set(event_target_value(&ev))
                    disabled=move || work.is_running()
                >
                    <For each=move || models.get() key=|m| m.clone() let:model>
                        <option
                            value=model.id.clone()
                            selected={
                                let id = model.id.clone();
                                move || chosen.with(|c| *c == id)
                            }
                        >
                            {describe(&model)}
                        </option>
                    </For>
                </select>
                <small>
                    "The more accurate it is, the longer it takes. The fast one is only good at English."
                </small>
            </label>
            <Show when=move || !on_server>
                <Running work />
            </Show>
            <Show when=move || work.is_running() || used() != Some(chosen.get())>
                <button
                    type="button"
                    class="button small"
                    disabled=move || work.is_running()
                    on:click=use_it
                >
                    <IconView icon=Icon::Download />
                    {move || {
                        let there = models
                            .with(|m| m.iter().any(|m| m.installed && m.id == chosen.get()));
                        match (work.is_running(), there) {
                            (true, _) => "Downloading…",
                            (_, true) => "Use it",
                            _ => "Download",
                        }
                    }}
                </button>
            </Show>
        }
    };
    view! {
        <Show when=missing>
            <div class="hint">
                <p>
                    {if is_admin {
                        "Captions need a speech model. It runs locally, so nothing you say leaves this system."
                    } else {
                        "Captions need a speech model. Ask the administrator to download it."
                    }}
                </p>
                <Show when=move || !models.with(Vec::is_empty)>{choice}</Show>
            </div>
        </Show>
        <Show when=move || !missing() && !models.with(Vec::is_empty)>
            <details class="speech-model">
                <summary>"Speech model"</summary>
                <div class="stack">{choice}</div>
            </details>
        </Show>
    }
}
