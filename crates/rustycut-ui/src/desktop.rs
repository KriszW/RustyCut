//! Talks to the desktop app. In the browser and on phones there are no local projects, so nothing
//! here is used.

use crate::api::{Installed, SpeechModel};
use crate::work::Work;
use futures::future::{Either, select};
use futures::pin_mut;
use gloo_timers::future::TimeoutFuture;
use rustycut::versions::Version;
use rustycut::{Asset, Command, Project, ProjectKind};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

fn tauri_core() -> Option<JsValue> {
    let get = |object: &JsValue, key: &str| {
        js_sys::Reflect::get(object, &key.into())
            .ok()
            .filter(|v| !v.is_undefined() && !v.is_null())
    };
    get(&get(&web_sys::window()?.into(), "__TAURI__")?, "core")
}

/// Whether this is an app rather than a website. Apps have to be told where the server is.
pub fn is_app() -> bool {
    tauri_core().is_some()
}

fn method(name: &str) -> Option<(JsValue, js_sys::Function)> {
    let core = tauri_core()?;
    let function = js_sys::Reflect::get(&core, &name.into()).ok()?;
    Some((core, function.dyn_into().ok()?))
}

async fn invoke<T: DeserializeOwned>(command: &str, args: Value) -> Result<T, String> {
    let (core, function) = method("invoke").ok_or("this needs the desktop app")?;
    let args = args
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .map_err(|e| e.to_string())?;
    let text = |e: JsValue| e.as_string().unwrap_or_else(|| format!("{e:?}"));
    let promise: js_sys::Promise = function
        .call2(&core, &command.into(), &args)
        .map_err(text)?
        .dyn_into()
        .map_err(text)?;
    let value = JsFuture::from(promise).await.map_err(text)?;
    serde_wasm_bindgen::from_value(value).map_err(|e| e.to_string())
}

/// Address under which the app can show a file from the disk.
pub fn file_url(path: &str) -> String {
    method("convertFileSrc")
        .and_then(|(core, f)| f.call1(&core, &path.into()).ok()?.as_string())
        .unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct RecentProject {
    pub path: String,
    pub name: String,
    pub kind: ProjectKind,
}

/// The language model behind the assistant.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmSettings {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub pictures: bool,
}

/// A language model of Ollama or LM Studio.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalModel {
    pub program: String,
    pub name: String,
    pub recommended: bool,
    /// How much has to be downloaded first.
    pub gigabytes: Option<f32>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LocalMedia {
    pub thumbnail: Option<String>,
    pub waveform: Option<String>,
    pub playable: String,
    /// Whether `playable` is the small preview copy rather than the original.
    pub ready: bool,
}

/// Whether projects can be stored on this device.
pub async fn has_local_projects() -> bool {
    is_app()
        && invoke("has_local_projects", json!({}))
            .await
            .unwrap_or(false)
}

pub async fn recent_projects() -> Result<Vec<RecentProject>, String> {
    invoke("recent_projects", json!({})).await
}

pub async fn pick_folder() -> Result<Option<String>, String> {
    invoke("pick_folder", json!({})).await
}

/// Creates a folder for the project inside `parent` and returns its path.
pub async fn create_project(
    parent: &str,
    name: &str,
    kind: ProjectKind,
    template: Option<&str>,
) -> Result<String, String> {
    invoke(
        "create_project",
        json!({"parent": parent, "name": name, "kind": kind, "template": template}),
    )
    .await
}

pub async fn open_project(path: &str) -> Result<Project, String> {
    invoke("open_project", json!({ "path": path })).await
}

/// The path makes sure that a late edit cannot end up in the project that was opened next.
pub async fn apply(path: &str, command: &Command) -> Result<(), String> {
    invoke("apply", json!({"path": path, "command": command})).await
}

pub async fn versions() -> Result<Vec<Version>, String> {
    invoke("versions", json!({})).await
}

pub async fn version(id: &str) -> Result<Project, String> {
    invoke("version", json!({ "id": id })).await
}

pub async fn keep_version(name: Option<&str>) -> Result<(), String> {
    invoke("keep_version", json!({ "name": name })).await
}

/// Whether the project folder is in a Git repository.
pub async fn is_in_git() -> Result<bool, String> {
    invoke("is_in_git", json!({})).await
}

/// Prepares the project folder for Git and returns what is still missing.
pub async fn use_git() -> Result<Vec<String>, String> {
    invoke("use_git", json!({})).await
}

/// The project, if another program changed it or files were added to the folder.
pub async fn changes() -> Result<Option<Project>, String> {
    invoke("changes", json!({})).await
}

/// Lets the user choose files and copies them into the project folder.
pub async fn import_media() -> Result<(), String> {
    invoke("import_media", json!({})).await
}

/// The first call returns the original file and starts making the preview copy.
pub async fn media(asset_id: &str) -> Result<LocalMedia, String> {
    invoke("media", json!({ "assetId": asset_id })).await
}

/// Runs the assistant, a smart edit or reels, and returns the result.
pub async fn run<T: DeserializeOwned>(kind: &str, options: &Value) -> Result<T, String> {
    invoke("run", json!({"kind": kind, "options": options})).await
}

/// A finished video and how it was made.
#[derive(Clone, Deserialize)]
pub struct Exported {
    pub file: String,
    /// Name of the graphics card, or "processor".
    pub renderer: String,
    pub gpu_error: Option<String>,
}

/// Asks where to save and renders. Returns nothing if the user cancelled.
pub async fn export(sequence_id: &str, options: &Value) -> Result<Option<Exported>, String> {
    invoke(
        "export",
        json!({"sequenceId": sequence_id, "options": options}),
    )
    .await
}

/// Stores a voice recording in the project folder.
pub async fn save_recording(name: &str, data: Vec<u8>) -> Result<Asset, String> {
    invoke("save_recording", json!({"name": name, "data": data})).await
}

#[derive(Clone, Debug, Deserialize)]
pub struct Progress {
    /// From 0 to 1.
    pub progress: f64,
    pub step: Option<String>,
}

/// How far the work of this kind is: a job, an export or a copy to a server.
pub async fn progress(kind: &str) -> Result<Progress, String> {
    invoke("progress", json!({ "kind": kind })).await
}

pub async fn cancel(kind: &str) -> Result<(), String> {
    invoke("cancel", json!({ "kind": kind })).await
}

/// Waits for slow work, which only tells about its progress when it is asked. It is stopped if the
/// user wants that or if the result is no longer needed.
pub async fn watch<T>(
    kind: &str,
    work: Work,
    is_needed: impl Fn() -> bool,
    task: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    let watching = async {
        let mut stopped = false;
        loop {
            TimeoutFuture::new(300).await;
            if !stopped && (work.is_stopping() || !is_needed()) {
                stopped = cancel(kind).await.is_ok();
            }
            if let Ok(now) = progress(kind).await {
                work.report(now.step, (now.progress * 100.0) as u32);
            }
        }
    };
    pin_mut!(task, watching);
    match select(task, watching).await {
        Either::Left((result, _)) | Either::Right((result, _)) => result,
    }
}

/// The program that reads and writes media.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Ffmpeg {
    /// "ready", "missing" or "too_old"
    pub state: String,
    /// What to enter in a terminal to install it.
    pub command: String,
    pub can_install: bool,
}

pub async fn ffmpeg() -> Result<Ffmpeg, String> {
    invoke("ffmpeg", json!({})).await
}

pub async fn install_ffmpeg() -> Result<(), String> {
    invoke("install_ffmpeg", json!({})).await
}

pub async fn installed() -> Result<Installed, String> {
    invoke("installed", json!({})).await
}

pub async fn speech_models() -> Result<Vec<SpeechModel>, String> {
    invoke("speech_models", json!({})).await
}

/// Downloads the model if necessary.
pub async fn choose_speech_model(model: &str) -> Result<(), String> {
    invoke("choose_speech_model", json!({ "model": model })).await
}

pub async fn llm_settings() -> Result<LlmSettings, String> {
    invoke("llm_settings", json!({})).await
}

pub async fn save_llm_settings(settings: &LlmSettings) -> Result<(), String> {
    invoke("save_llm_settings", json!({ "settings": settings })).await
}

/// Asks the model for a short answer to find wrong settings.
pub async fn check_llm() -> Result<(), String> {
    invoke("check_llm", json!({})).await
}

/// The models of the server with this address.
pub async fn llm_models(settings: &LlmSettings) -> Result<Vec<String>, String> {
    invoke("llm_models", json!({ "settings": settings })).await
}

/// The language models of this computer.
pub async fn local_models() -> Result<Vec<LocalModel>, String> {
    invoke("local_models", json!({})).await
}

/// Gets it ready, which can include a download, and uses it from now on.
pub async fn use_local_model(model: &LocalModel) -> Result<(), String> {
    invoke("use_local_model", json!(model)).await
}

/// The number of a newer version of the app, if there is one.
pub async fn find_update() -> Result<Option<String>, String> {
    invoke("find_update", json!({})).await
}

/// Installs the newest version. The app starts again afterwards.
pub async fn install_update() -> Result<(), String> {
    invoke("install_update", json!({})).await
}

/// Opens a web address in the browser of the system.
pub async fn open_link(url: &str) -> Result<(), String> {
    invoke("open_link", json!({ "url": url })).await
}

/// Copies the open project to a server and returns its id there.
pub async fn publish(server: &str, token: &str) -> Result<String, String> {
    invoke("publish", json!({"server": server, "token": token})).await
}
