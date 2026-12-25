//! The app around the interface. On computers it opens project folders with the shared editing
//! library. On phones it connects to a server, like the website does.

#[cfg(desktop)]
mod local;
#[cfg(desktop)]
mod updates;

use tauri_plugin_opener::OpenerExt;

/// Whether projects can be stored on this device.
#[tauri::command]
fn has_local_projects() -> bool {
    cfg!(desktop)
}

/// Opens a download in the browser, because web views on phones cannot save files.
#[tauri::command]
fn open_link(app: tauri::AppHandle, url: String) -> Result<(), String> {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return Err("only web addresses can be opened".into());
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default().plugin(tauri_plugin_opener::init());
    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(local::State::default())
        .invoke_handler(tauri::generate_handler![
            has_local_projects,
            open_link,
            local::recent_projects,
            local::pick_folder,
            local::create_project,
            local::open_project,
            local::apply,
            local::versions,
            local::version,
            local::keep_version,
            local::changes,
            local::import_media,
            local::media,
            local::run,
            local::export,
            local::save_recording,
            local::progress,
            local::cancel_export,
            local::installed,
            local::speech_models,
            local::choose_speech_model,
            local::llm_settings,
            local::save_llm_settings,
            local::check_llm,
            local::publish,
            updates::find_update,
            updates::install_update,
        ]);
    #[cfg(mobile)]
    let builder = builder.invoke_handler(tauri::generate_handler![has_local_projects, open_link]);
    builder
        .run(tauri::generate_context!())
        .expect("the app could not start");
}
