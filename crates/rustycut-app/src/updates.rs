//! New versions of the app from the releases of this project. They are signed, and the app only
//! installs what was signed with the right key.

use tauri::AppHandle;
use tauri_plugin_updater::{Update, UpdaterExt};

async fn newest(app: &AppHandle) -> Result<Option<Update>, String> {
    let updater = app.updater().map_err(|e| e.to_string())?;
    updater.check().await.map_err(|e| e.to_string())
}

/// The number of a newer version, if there is one.
#[tauri::command]
pub async fn find_update(app: AppHandle) -> Result<Option<String>, String> {
    Ok(newest(&app).await?.map(|update| update.version))
}

/// Installs the newest version and starts it. On Windows the installer closes the app.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<(), String> {
    let Some(update) = newest(&app).await? else {
        return Ok(());
    };
    let installed = update.download_and_install(|_, _| {}, || {}).await;
    installed.map_err(|e| e.to_string())?;
    app.restart()
}
