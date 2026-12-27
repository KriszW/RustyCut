//! Small building blocks shared by all screens.

use crate::desktop;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use std::time::Duration;
use wasm_bindgen::prelude::*;

macro_rules! icons {
    ($($name:ident = $file:literal),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon { $($name),* }

        impl Icon {
            fn markup(self) -> &'static str {
                match self { $(Icon::$name => include_str!(concat!("../icons/", $file, ".svg"))),* }
            }
        }
    };
}

icons! {
    Account = "user-circle",
    Add = "plus",
    Adjust = "stack",
    Ai = "sparkle",
    AlignBottom = "align-bottom",
    AlignCenterH = "align-center-horizontal",
    AlignCenterV = "align-center-vertical",
    AlignLeft = "align-left",
    AlignRight = "align-right",
    AlignTop = "align-top",
    Audio = "music-notes",
    Back = "caret-left",
    Check = "check",
    Cameras = "video-camera",
    Close = "x",
    Cloud = "cloud",
    Copy = "copy",
    Delete = "trash",
    Diamond = "diamond",
    Down = "arrow-down",
    Download = "download-simple",
    Edit = "pencil-simple",
    Export = "export",
    FlipH = "flip-horizontal",
    FlipV = "flip-vertical",
    Folder = "folder-open",
    Follow = "crosshair-simple",
    FullScreen = "corners-out",
    Grid = "grid-four",
    Hidden = "eye-slash",
    History = "clock-counter-clockwise",
    Horizontal = "monitor",
    Image = "image",
    Link = "link",
    Lock = "lock-simple",
    Look = "palette",
    Marker = "flag",
    Microphone = "microphone",
    More = "dots-three",
    Magic = "magic-wand",
    Muted = "speaker-slash",
    Pause = "pause",
    People = "users",
    Picker = "eyedropper",
    Play = "play",
    Properties = "sliders-horizontal",
    Rectangle = "rectangle",
    Redo = "arrow-clockwise",
    Scopes = "chart-line",
    Send = "paper-plane-tilt",
    Settings = "gear",
    SignOut = "sign-out",
    Skill = "book-open",
    Sound = "speaker-high",
    Split = "scissors",
    Start = "skip-back",
    Stop = "stop",
    Text = "text-t",
    TrimEnd = "arrow-line-left",
    TrimStart = "arrow-line-right",
    Undo = "arrow-counter-clockwise",
    Unlocked = "lock-simple-open",
    Up = "arrow-up",
    Upload = "upload-simple",
    Vertical = "device-mobile",
    Video = "film-strip",
    Visible = "eye",
    Warning = "warning",
    ZoomIn = "magnifying-glass-plus",
    ZoomOut = "magnifying-glass-minus",
}

/// Decorative. The control around it carries the name.
#[component]
pub fn IconView(#[prop(into)] icon: Signal<Icon>) -> impl IntoView {
    view! { <span class="icon" aria-hidden="true" inner_html=move || icon.get().markup()></span> }
}

/// A button that only shows an icon. The label is its accessible name and tooltip.
#[component]
pub fn IconButton(
    #[prop(into)] icon: Signal<Icon>,
    #[prop(into)] label: Signal<String>,
    #[prop(into)] on_press: Callback<()>,
    #[prop(optional, into)] disabled: Signal<bool>,
    /// For buttons that switch something on and off.
    #[prop(optional, into)]
    pressed: Option<Signal<bool>>,
    #[prop(optional, into)] class: &'static str,
) -> impl IntoView {
    view! {
        <button
            type="button"
            class=format!("icon-button {class}")
            title=label
            aria-label=label
            aria-pressed=move || pressed.map(|p| p.get().to_string())
            disabled=disabled
            on:click=move |ev| {
                ev.stop_propagation();
                on_press.run(());
            }
        >
            <IconView icon />
        </button>
    }
}

/// A link to another website.
#[component]
pub fn WebLink(href: &'static str, text: &'static str) -> impl IntoView {
    let toasts = expect_context::<Toasts>();
    view! {
        <a
            href=href
            target="_blank"
            rel="noopener"
            on:click=move |ev| {
                // Apps would show it in their own window.
                if desktop::is_app() {
                    ev.prevent_default();
                    spawn_local(async move {
                        if let Err(e) = desktop::open_link(href).await {
                            toasts.error(e);
                        }
                    });
                }
            }
        >
            {text}
        </a>
    }
}

/// Marks a feature that works but is still being improved.
#[component]
pub fn PreviewBadge() -> impl IntoView {
    view! { <span class="badge">"Preview"</span> }
}

/// A modal window. The browser keeps the focus inside, closes it with Escape and returns the focus
/// afterwards.
#[component]
pub fn Dialog(
    open: RwSignal<bool>,
    #[prop(into)] title: Signal<String>,
    children: ChildrenFn,
) -> impl IntoView {
    let node = NodeRef::<html::Dialog>::new();
    Effect::new(move |_| {
        let Some(dialog) = node.get() else { return };
        if open.get() && !dialog.open() {
            let _ = dialog.show_modal();
        } else if !open.get() && dialog.open() {
            dialog.close();
        }
    });
    let children = StoredValue::new(children);
    view! {
        <dialog
            node_ref=node
            class="dialog"
            aria-label=title
            on:close=move |_| open.set(false)
            on:keydown=|ev| ev.stop_propagation()
        >
            <header>
                <h2>{title}</h2>
                <IconButton icon=Icon::Close label="Close" on_press=move |()| open.set(false) />
            </header>
            <Show when=move || open.get()>
                <div class="dialog-body">{children.with_value(|c| c())}</div>
            </Show>
        </dialog>
    }
}

/// A labelled text input.
#[component]
pub fn TextField(
    #[prop(into)] label: String,
    value: RwSignal<String>,
    #[prop(default = "text")] kind: &'static str,
    #[prop(optional)] autocomplete: &'static str,
    #[prop(optional, into)] hint: String,
    #[prop(optional)] required: bool,
) -> impl IntoView {
    let hint = (!hint.is_empty()).then(|| view! { <small>{hint}</small> });
    view! {
        <label class="field">
            <span>{label}</span>
            <input
                type=kind
                autocomplete=autocomplete
                autocapitalize=if autocomplete == "name" { "words" } else { "off" }
                required=required
                prop:value=value
                on:input=move |ev| value.set(event_target_value(&ev))
            />
            {hint}
        </label>
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Info,
    Error,
}

#[derive(Clone, PartialEq)]
struct Toast {
    id: u32,
    tone: Tone,
    text: String,
}

/// Short messages at the edge of the screen.
#[derive(Clone, Copy)]
pub struct Toasts {
    list: RwSignal<Vec<Toast>>,
    next: StoredValue<u32>,
}

impl Toasts {
    pub fn new() -> Self {
        Toasts {
            list: RwSignal::new(Vec::new()),
            next: StoredValue::new(0),
        }
    }

    pub fn info(self, text: impl Into<String>) {
        self.show(Tone::Info, text.into());
    }

    pub fn error(self, text: impl Into<String>) {
        self.show(Tone::Error, text.into());
    }

    fn show(self, tone: Tone, text: String) {
        let id = self.next.get_value();
        self.next.set_value(id + 1);
        let text = capitalise(&text);
        self.list.update(|l| {
            l.retain(|t| t.text != text);
            l.push(Toast { id, tone, text });
        });
        let seconds = if tone == Tone::Error { 8 } else { 4 };
        set_timeout(move || self.remove(id), Duration::from_secs(seconds));
    }

    fn remove(self, id: u32) {
        self.list.update(|l| l.retain(|t| t.id != id));
    }
}

/// Makes the field with the focus store what was typed. It only does that when it loses the focus,
/// which is too late if a press moves something or selects something else.
pub fn finish_typing(_: web_sys::PointerEvent) {
    let Some(field) = document().active_element() else {
        return;
    };
    if field.has_type::<web_sys::HtmlInputElement>()
        || field.has_type::<web_sys::HtmlTextAreaElement>()
    {
        let _ = field.unchecked_into::<web_sys::HtmlElement>().blur();
    }
}

/// Messages from the engine start in lower case because they can follow a prefix.
pub fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[component]
pub fn ToastList() -> impl IntoView {
    let toasts = expect_context::<Toasts>();
    let node = NodeRef::<html::Div>::new();
    // Showing it again puts it in front of a dialog that was opened in the meantime.
    Effect::new(move |_| {
        let empty = toasts.list.with(Vec::is_empty);
        if let Some(list) = node.get() {
            let _ = list.hide_popover();
            if !empty {
                let _ = list.show_popover();
            }
        }
    });
    view! {
        <div node_ref=node class="toasts" popover="manual" role="status" aria-live="polite">
            <For each=move || toasts.list.get() key=|t| t.id let:toast>
                <div class="toast" class:error=toast.tone == Tone::Error>
                    <IconView icon=if toast.tone == Tone::Error {
                        Icon::Warning
                    } else {
                        Icon::Check
                    } />
                    <span>{toast.text}</span>
                    <IconButton
                        icon=Icon::Close
                        label="Dismiss"
                        on_press=move |()| toasts.remove(toast.id)
                    />
                </div>
            </For>
        </div>
    }
}

/// Calls a function whenever the size of an element changes, and once at the start.
pub fn observe_size(
    node: NodeRef<html::Div>,
    changed: impl Fn(&web_sys::HtmlElement) + Copy + 'static,
) {
    let observer = StoredValue::new_local(None::<web_sys::ResizeObserver>);
    Effect::new(move |_| {
        let Some(element) = node.get() else { return };
        let target: web_sys::HtmlElement = element.clone().into();
        let call = Closure::<dyn FnMut()>::new(move || changed(&target));
        if let Ok(o) = web_sys::ResizeObserver::new(call.as_ref().unchecked_ref()) {
            o.observe(&element);
            observer.set_value(Some(o));
        }
        call.forget();
    });
    on_cleanup(move || {
        observer.try_with_value(|o| {
            if let Some(o) = o {
                o.disconnect();
            }
        });
    });
}

/// `1:02.5`, for positions and lengths.
pub fn time_text(ms: i64) -> String {
    let tenths = ms.max(0) / 100;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

fn eye_dropper() -> Option<js_sys::Function> {
    let class = js_sys::Reflect::get(&window(), &"EyeDropper".into()).ok()?;
    class.dyn_into().ok()
}

/// Whether the browser can take a colour from anywhere on the screen.
pub fn can_pick_color() -> bool {
    eye_dropper().is_some()
}

/// Lets the user take a colour from the screen. Returns nothing if they change their mind.
pub async fn pick_color() -> Option<String> {
    let get =
        |object: &wasm_bindgen::JsValue, key: &str| js_sys::Reflect::get(object, &key.into()).ok();
    let dropper = js_sys::Reflect::construct(&eye_dropper()?, &js_sys::Array::new()).ok()?;
    let open: js_sys::Function = get(&dropper, "open")?.dyn_into().ok()?;
    let promise: js_sys::Promise = open.call0(&dropper).ok()?.dyn_into().ok()?;
    let result = wasm_bindgen_futures::JsFuture::from(promise).await.ok()?;
    get(&result, "sRGBHex")?.as_string()
}
