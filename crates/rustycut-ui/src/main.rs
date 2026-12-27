mod account;
mod api;
mod desktop;
mod editor;
mod home;
mod language_model;
mod session;
mod setup;
mod ui;
mod work;

use api::Account;
use leptos::prelude::*;
use leptos::task::spawn_local;
use rustycut::Font;
use session::Source;
use ui::{ToastList, Toasts};
use work::Work;

/// What the address shows. Addresses work the same on the website and in the apps.
#[derive(Clone, Debug, PartialEq)]
pub enum Route {
    Home,
    /// A project folder on this computer.
    Local(String),
    /// A project on the server.
    Cloud(String),
    /// An invitation.
    Join(String),
    /// Choosing a new password.
    Reset(String),
}

impl Route {
    fn current() -> Route {
        let hash = window().location().hash().unwrap_or_default();
        let decode = |text: &str| {
            js_sys::decode_uri_component(text)
                .map(String::from)
                .unwrap_or_default()
        };
        let parts: Vec<&str> = hash.trim_start_matches('#').splitn(3, '/').collect();
        match parts[..] {
            ["", "folder", path] => Route::Local(decode(path)),
            ["", "project", id] => Route::Cloud(decode(id)),
            ["", "join", token] => Route::Join(decode(token)),
            ["", "reset", token] => Route::Reset(decode(token)),
            _ => Route::Home,
        }
    }

    pub fn hash(&self) -> String {
        let encode = |text: &str| String::from(js_sys::encode_uri_component(text));
        match self {
            Route::Home => "#/".into(),
            Route::Local(path) => format!("#/folder/{}", encode(path)),
            Route::Cloud(id) => format!("#/project/{}", encode(id)),
            Route::Join(token) => format!("#/join/{}", encode(token)),
            Route::Reset(token) => format!("#/reset/{}", encode(token)),
        }
    }

    pub fn go(&self) {
        let _ = window().location().set_hash(&self.hash());
    }
}

/// State that outlives the open project.
#[derive(Clone, Copy)]
pub struct App {
    pub account: RwSignal<Option<Account>>,
    /// Whether projects can be stored on this device.
    pub local: RwSignal<bool>,
    /// Models that are made ready for the assistant and for captions. This can take so long that
    /// people do something else meanwhile.
    pub language_model: Work,
    pub speech_model: Work,
}

impl App {
    pub fn set_account(self, account: Option<Account>) {
        Account::save(account.as_ref());
        self.account.set(account);
    }
}

#[component]
fn Root() -> impl IntoView {
    provide_context(Toasts::new());
    let app = App {
        account: RwSignal::new(Account::load()),
        local: RwSignal::new(false),
        language_model: Work::new(),
        speech_model: Work::new(),
    };
    provide_context(app);
    spawn_local(async move { app.local.set(desktop::has_local_projects().await) });

    let route = RwSignal::new(Route::current());
    window_event_listener(leptos::ev::hashchange, move |_| route.set(Route::current()));

    let screen = move || match (route.get(), app.account.get()) {
        (Route::Local(path), _) => {
            view! { <editor::Editor source=Source::Local(path) /> }.into_any()
        }
        (Route::Cloud(id), Some(account)) => {
            view! { <editor::Editor source=Source::Cloud { id, account } /> }.into_any()
        }
        (Route::Join(invite), None) => {
            view! { <account::Welcome invite after=Route::Home /> }.into_any()
        }
        (Route::Reset(token), _) => view! { <account::ResetPassword token /> }.into_any(),
        (Route::Cloud(id), None) => {
            view! { <account::Welcome after=Route::Cloud(id) /> }.into_any()
        }
        (Route::Home, None) if !desktop::is_app() => {
            view! { <account::Welcome after=Route::Home /> }.into_any()
        }
        _ => view! { <home::Home /> }.into_any(),
    };
    view! {
        {screen}
        <ToastList />
    }
}

/// Makes the fonts for text on the video available under the same names the exporter uses. They
/// are part of the editing library, so preview and export share one copy.
fn load_fonts() {
    for font in Font::ALL {
        let descriptors = web_sys::FontFaceDescriptors::new();
        descriptors.set_weight(&font.weight().to_string());
        let data = font.data().to_vec();
        let face = web_sys::FontFace::new_with_u8_array_and_descriptors(
            font.family(),
            &data,
            &descriptors,
        );
        if let Ok(face) = face {
            let _ = face.load();
            let _ = document().fonts().add(&face);
        }
    }
}

fn main() {
    console_error_panic_hook::set_once();
    load_fonts();
    mount_to_body(Root);
}
