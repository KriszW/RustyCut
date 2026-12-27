//! Projects in folders on this computer.

use rustycut::assistant;
use rustycut::folder::Folder;
use rustycut::job::{Job, Report};
use rustycut::llm::LlmConfig;
use rustycut::media::{Cancel, Error};
use rustycut::render::{self, ExportOptions, Rendered};
use rustycut::setup;
use rustycut::versions::Version;
use rustycut::workspace::Workspace;
use rustycut::{
    Asset, AssetKind, Command, Project, ProjectKind, git, publish as server, skills, templates,
    transcribe,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

const MAX_RECENT: usize = 24;

type Reply<T> = Result<T, String>;

#[derive(Default)]
pub struct State {
    /// The project that is open in the window.
    workspace: Mutex<Option<Workspace>>,
    /// The newest work of each kind, such as "assistant" or "export".
    running: Mutex<HashMap<String, Running>>,
    /// Assets whose preview copy is being made or could not be made.
    busy: Mutex<HashSet<String>>,
    failed: Mutex<HashSet<String>>,
    /// Preview copies are made one at a time, so the computer stays usable.
    proxies: Mutex<()>,
}

/// Work that the window can ask about.
#[derive(Clone, Default)]
struct Running {
    cancel: Cancel,
    progress: Arc<Mutex<Progress>>,
}

#[derive(Clone, Default, Serialize)]
pub struct Progress {
    /// From 0 to 1.
    progress: f64,
    step: Option<String>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl State {
    fn with<T>(&self, f: impl FnOnce(&mut Workspace) -> Result<T, Error>) -> Reply<T> {
        match lock(&self.workspace).as_mut() {
            Some(ws) => f(ws).map_err(text),
            None => Err("no project is open".into()),
        }
    }

    /// Starts work of this kind. Nobody waits any more for the result of the one before.
    fn begin(&self, kind: &str) -> Job {
        let running = Running::default();
        let progress = running.progress.clone();
        let mut job = Job::new(move |report| match report {
            Report::Step(step) => lock(&progress).step = Some(step),
            Report::Progress(share) => lock(&progress).progress = share,
        });
        job.cancel = running.cancel.clone();
        if let Some(before) = lock(&self.running).insert(kind.into(), running) {
            before.cancel.cancel();
        }
        job
    }

    /// A copy for work that takes long, so that editing can go on meanwhile.
    fn copy(&self) -> Reply<Workspace> {
        self.with(|ws| {
            ws.reload_if_changed()?;
            Ok(ws.scratch())
        })
    }
}

impl State {
    /// Makes files that a tool wrote part of the open project. The window hears about them with
    /// the next check for changes.
    fn add_assets(&self, from: &Workspace, assets: &[Asset]) -> Reply<()> {
        self.with(|open| {
            if open.folder.root() == from.folder.root() {
                open.add_assets(assets)?;
            }
            Ok(())
        })
    }
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Runs something slow without blocking the window.
async fn in_background<T: Send + 'static>(
    app: AppHandle,
    work: impl FnOnce(&AppHandle, &State) -> Reply<T> + Send + 'static,
) -> Reply<T> {
    tauri::async_runtime::spawn_blocking(move || work(&app, &app.state::<State>()))
        .await
        .map_err(text)?
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    llm: LlmConfig,
    recent: Vec<Recent>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Recent {
    path: String,
    name: String,
    kind: ProjectKind,
}

impl Settings {
    fn file(app: &AppHandle) -> Reply<PathBuf> {
        let dir = app.path().app_config_dir().map_err(text)?;
        std::fs::create_dir_all(&dir).map_err(text)?;
        Ok(dir.join("settings.json"))
    }

    fn load(app: &AppHandle) -> Settings {
        Self::file(app)
            .ok()
            .and_then(|f| std::fs::read(f).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn change(app: &AppHandle, change: impl FnOnce(&mut Settings)) -> Reply<()> {
        static LOCK: Mutex<()> = Mutex::new(());
        let _guard = lock(&LOCK);
        let mut settings = Self::load(app);
        change(&mut settings);
        let json = serde_json::to_vec_pretty(&settings).map_err(text)?;
        write_private(&Self::file(app)?, &json).map_err(text)
    }

    /// The environment is used where nothing was entered in the app.
    fn llm(app: &AppHandle) -> LlmConfig {
        let own = Self::load(app).llm;
        if own.is_complete() {
            own
        } else {
            LlmConfig::from_env()
        }
    }
}

/// The settings can contain an API key, so other users must not be able to read them.
fn write_private(file: &Path, content: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let temp = file.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&temp)?.write_all(content)?;
    std::fs::rename(temp, file)
}

#[tauri::command]
pub fn recent_projects(app: AppHandle) -> Vec<Recent> {
    let mut recent = Settings::load(&app).recent;
    recent.retain(|r| {
        Path::new(&r.path)
            .join(rustycut::folder::PROJECT_FILE)
            .is_file()
    });
    recent
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle) -> Reply<Option<String>> {
    in_background(app, |app, _| {
        let picked = app.dialog().file().blocking_pick_folder();
        let path = picked.map(|p| p.into_path().map_err(text)).transpose()?;
        Ok(path.map(|p| p.to_string_lossy().into_owned()))
    })
    .await
}

/// A folder name that is valid on every system.
fn folder_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean = clean.trim().trim_matches('.').trim();
    if clean.is_empty() {
        "Project".into()
    } else {
        clean.into()
    }
}

#[tauri::command]
pub async fn create_project(
    app: AppHandle,
    parent: String,
    name: String,
    kind: ProjectKind,
    template: Option<String>,
) -> Reply<String> {
    in_background(app, move |_, _| {
        let path = Path::new(&parent).join(folder_name(&name));
        let mut ws = Workspace::create(&path, &name, kind).map_err(text)?;
        if let Some(template) = template.as_deref().and_then(templates::find) {
            let filled = ws.project().change_into(&template.project(&name));
            ws.apply(filled).map_err(text)?;
        }
        Ok(path.to_string_lossy().into_owned())
    })
    .await
}

#[tauri::command]
pub async fn open_project(app: AppHandle, path: String) -> Reply<Project> {
    in_background(app, move |app, state| {
        let mut ws = Workspace::open(Path::new(&path)).map_err(text)?;
        // Only the media of opened projects can be shown.
        app.asset_protocol_scope()
            .allow_directory(ws.folder.root(), true)
            .map_err(text)?;
        // The window gets the current state now, so there is nothing left to report.
        ws.take_changed_outside();
        let project = ws.project().clone();
        lock(&state.failed).clear();
        *lock(&state.workspace) = Some(ws);
        let entry = Recent {
            path,
            name: project.name.clone(),
            kind: project.kind,
        };
        Settings::change(app, |s| {
            s.recent.retain(|r| r.path != entry.path);
            s.recent.insert(0, entry);
            s.recent.truncate(MAX_RECENT);
        })?;
        Ok(project)
    })
    .await
}

#[tauri::command]
pub async fn apply(app: AppHandle, path: String, command: Command) -> Reply<()> {
    in_background(app, move |_, state| {
        if let Some(open) = &mut *lock(&state.workspace)
            && Folder::at(Path::new(&path)).is_ok_and(|f| f.root() == open.folder.root())
        {
            return open.apply(command).map(|_| ()).map_err(text);
        }
        // The user already went on to another project.
        let mut ws = Workspace::open(Path::new(&path)).map_err(text)?;
        ws.apply(command).map(|_| ()).map_err(text)
    })
    .await
}

#[tauri::command]
pub async fn versions(app: AppHandle) -> Reply<Vec<Version>> {
    in_background(app, |_, state| state.with(|ws| ws.folder.versions())).await
}

#[tauri::command]
pub async fn version(app: AppHandle, id: String) -> Reply<Project> {
    in_background(app, move |_, state| state.with(|ws| ws.folder.version(&id))).await
}

/// Keeps the open project as it is now as a version.
#[tauri::command]
pub async fn keep_version(app: AppHandle, name: Option<String>) -> Reply<()> {
    in_background(app, move |_, state| {
        state.with(|ws| ws.keep_version(name.as_deref()))
    })
    .await
}

/// Whether the open project is in a Git repository. Nobody else has to hear about Git.
#[tauri::command]
pub async fn is_in_git(app: AppHandle) -> Reply<bool> {
    in_background(app, |_, state| {
        state.with(|ws| Ok(git::is_in_repository(ws.folder.root())))
    })
    .await
}

/// Prepares the open project for Git and returns what is still missing.
#[tauri::command]
pub async fn use_git(app: AppHandle) -> Reply<Vec<String>> {
    in_background(app, |_, state| {
        let program = git::this_program().map_err(text)?;
        git::set_up(state.copy()?.folder.root(), &program).map_err(text)
    })
    .await
}

/// The project, if files were added to the folder or another program edited it.
#[tauri::command]
pub async fn changes(app: AppHandle) -> Reply<Option<Project>> {
    in_background(app, |_, state| {
        state.with(|ws| {
            ws.rescan()?;
            Ok(ws.take_changed_outside().then(|| ws.project().clone()))
        })
    })
    .await
}

#[tauri::command]
pub async fn import_media(app: AppHandle) -> Reply<()> {
    in_background(app, |app, state| {
        let files = app
            .dialog()
            .file()
            .add_filter("Video, audio and images", rustycut::media::EXTENSIONS)
            .blocking_pick_files()
            .unwrap_or_default();
        let files: Vec<PathBuf> = files
            .into_iter()
            .map(|f| f.into_path().map_err(text))
            .collect::<Reply<_>>()?;
        // The next check for changes finds the new files.
        state.copy()?.folder.import(&files).map_err(text)
    })
    .await
}

#[derive(Serialize)]
pub struct Media {
    thumbnail: Option<PathBuf>,
    waveform: Option<PathBuf>,
    playable: PathBuf,
    ready: bool,
}

/// Where to load an asset from. The original is used until the preview copy is finished.
#[tauri::command]
pub async fn media(app: AppHandle, asset_id: String) -> Reply<Media> {
    in_background(app, move |app, state| {
        let ws = state.copy()?;
        let asset: Asset = ws
            .project()
            .asset(&asset_id)
            .cloned()
            .ok_or("this file is not part of the project")?;
        let original = ws.folder.asset_path(&asset).map_err(text)?;
        let thumbnail = match asset.kind {
            AssetKind::Audio | AssetKind::Lut => None,
            _ => ws
                .folder
                .thumbnail(&asset, (asset.duration_ms / 10).min(1000))
                .ok(),
        };
        if let Some(playable) = ws.folder.existing_proxy(&asset) {
            return Ok(Media {
                thumbnail,
                waveform: asset
                    .has_audio
                    .then(|| ws.folder.waveform(&asset).ok())
                    .flatten(),
                playable,
                ready: true,
            });
        }
        let failed = lock(&state.failed).contains(&asset_id);
        if !failed && lock(&state.busy).insert(asset_id.clone()) {
            let app = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let state = app.state::<State>();
                let _one_at_a_time = lock(&state.proxies);
                if ws.folder.proxy(&asset, &Cancel::default()).is_err() {
                    lock(&state.failed).insert(asset_id.clone());
                }
                lock(&state.busy).remove(&asset_id);
            });
        }
        Ok(Media {
            thumbnail,
            waveform: None,
            playable: original,
            ready: failed,
        })
    })
    .await
}

/// The result has to be applied by the interface, which makes it part of its undo history.
#[tauri::command]
pub async fn run(app: AppHandle, kind: String, options: Value) -> Reply<Value> {
    fn parse<T: serde::de::DeserializeOwned>(options: Value) -> Reply<T> {
        serde_json::from_value(options).map_err(text)
    }
    in_background(app, move |app, state| {
        let mut ws = state.copy()?;
        ws.llm = Settings::llm(app);
        ws.folder.job = state.begin(&kind);
        match kind.as_str() {
            "assistant" => {
                let reply = assistant::run(&ws, &ws.llm, &parse(options)?).map_err(text)?;
                state.add_assets(&ws, &reply.assets)?;
                Ok(json!(reply))
            }
            "clip_tool" => {
                let (assets, command) = ws.clip_tool(&parse(options)?).map_err(text)?;
                state.add_assets(&ws, &assets)?;
                Ok(json!({ "assets": assets, "command": command }))
            }
            "smart_edit" => {
                let command = ws.smart_edit(&parse(options)?).map_err(text)?;
                Ok(json!({ "command": command }))
            }
            "reels" => {
                let command = ws.reels(&parse(options)?).map_err(text)?;
                Ok(json!({ "command": command }))
            }
            _ => Err(format!("unknown job: {kind}")),
        }
    })
    .await
}

/// A finished video and how it was made.
#[derive(Serialize)]
pub struct Exported {
    file: String,
    #[serde(flatten)]
    how: Rendered,
}

/// Asks where to save the video and renders it. Returns nothing if the user changed their mind.
#[tauri::command]
pub async fn export(
    app: AppHandle,
    sequence_id: String,
    options: ExportOptions,
) -> Reply<Option<Exported>> {
    in_background(app, move |app, state| {
        let ws = state.copy()?;
        let sequence = ws.sequence(&sequence_id).map_err(text)?;
        let ending = options.format.extension();
        let picked = app
            .dialog()
            .file()
            .set_file_name(format!("{}.{ending}", folder_name(&ws.project().name)))
            .add_filter(ending.to_uppercase(), &[ending])
            .blocking_save_file();
        let Some(target) = picked else {
            return Ok(None);
        };
        let target = target.into_path().map_err(text)?;
        let job = state.begin("export");
        let how = render::export(
            &ws.folder,
            ws.project(),
            sequence,
            &options,
            &target,
            &job.cancel,
            |p| job.progress(p),
        )
        .map_err(text)?;
        Ok(Some(Exported {
            file: target.to_string_lossy().into_owned(),
            how,
        }))
    })
    .await
}

/// Stores a voice recording in the project folder.
#[tauri::command]
pub async fn save_recording(app: AppHandle, name: String, data: Vec<u8>) -> Reply<Asset> {
    in_background(app, move |_, state| {
        let ws = state.copy()?;
        let temp = ws.folder.temp_dir().map_err(text)?;
        let file = temp.path().join("recording");
        std::fs::write(&file, data).map_err(text)?;
        let name = folder_name(&name);
        let asset = ws.folder.adopt(ws.project(), &file, &name).map_err(text)?;
        state.add_assets(&ws, std::slice::from_ref(&asset))?;
        Ok(asset)
    })
    .await
}

#[tauri::command]
pub fn progress(state: tauri::State<State>, kind: String) -> Progress {
    let running = lock(&state.running);
    running
        .get(&kind)
        .map(|r| lock(&r.progress).clone())
        .unwrap_or_default()
}

#[tauri::command]
pub fn cancel(state: tauri::State<State>, kind: String) {
    if let Some(running) = lock(&state.running).get(&kind) {
        running.cancel.cancel();
    }
}

#[tauri::command]
pub async fn installed(app: AppHandle) -> Reply<Value> {
    in_background(app, |app, _| {
        Ok(json!({
            "skills": skills::installed(),
            "assistant": Settings::llm(app).is_complete(),
            "speech_model": transcribe::installed_model().is_some(),
        }))
    })
    .await
}

#[tauri::command]
pub async fn ffmpeg(app: AppHandle) -> Reply<setup::Ffmpeg> {
    in_background(app, |_, _| Ok(setup::ffmpeg())).await
}

#[tauri::command]
pub async fn install_ffmpeg(app: AppHandle) -> Reply<()> {
    in_background(app, |_, state| {
        setup::install_ffmpeg(&state.begin("ffmpeg")).map_err(text)
    })
    .await
}

#[tauri::command]
pub async fn speech_models(app: AppHandle) -> Reply<Value> {
    in_background(app, |_, _| Ok(json!(transcribe::models()))).await
}

#[tauri::command]
pub async fn choose_speech_model(app: AppHandle, model: String) -> Reply<()> {
    in_background(app, move |_, state| {
        let job = state.begin("speech_model");
        transcribe::choose_model(&model, &job)
            .map(|_| ())
            .map_err(text)
    })
    .await
}

#[tauri::command]
pub fn llm_settings(app: AppHandle) -> LlmConfig {
    Settings::load(&app).llm
}

#[tauri::command]
pub fn save_llm_settings(app: AppHandle, settings: LlmConfig) -> Reply<()> {
    let web = |url: &str| url.starts_with("https://") || url.starts_with("http://");
    if !settings.base_url.is_empty() && !web(&settings.base_url) {
        return Err("the server address must start with https:// or http://".into());
    }
    Settings::change(&app, |s| s.llm = settings)
}

/// Asks the model for a short answer, and repairs the address if only its end is missing.
#[tauri::command]
pub async fn check_llm(app: AppHandle) -> Reply<()> {
    in_background(app, |app, state| {
        let used = Settings::llm(app);
        let found = assistant::check(&used, &state.begin("model").cancel).map_err(text)?;
        if found.base_url == used.base_url {
            return Ok(());
        }
        Settings::change(app, |s| {
            // They can come from the environment, or be different by now.
            if s.llm.base_url == used.base_url {
                s.llm.base_url = found.base_url;
            }
        })
    })
    .await
}

/// What the server with this address offers. Nothing is stored.
#[tauri::command]
pub async fn llm_models(app: AppHandle, settings: LlmConfig) -> Reply<Vec<String>> {
    in_background(app, move |_, _| settings.models().map_err(text)).await
}

/// The language models of this computer.
#[tauri::command]
pub async fn local_models(app: AppHandle) -> Reply<Vec<setup::LocalModel>> {
    in_background(app, |_, _| Ok(setup::local_models())).await
}

/// Gets a model of this computer ready and uses it from now on.
#[tauri::command]
pub async fn use_local_model(app: AppHandle, program: setup::Program, name: String) -> Reply<()> {
    in_background(app, move |app, state| {
        let job = state.begin("model");
        let llm = setup::use_local_model(program, &name, &job).map_err(text)?;
        Settings::change(app, |s| s.llm = llm)
    })
    .await
}

#[tauri::command]
pub async fn publish(app: AppHandle, server: String, token: String) -> Reply<String> {
    in_background(app, move |_, state| {
        let mut ws = state.copy()?;
        ws.folder.job = state.begin("publish");
        server::publish(&ws.folder, ws.project(), &server, &token).map_err(text)
    })
    .await
}
