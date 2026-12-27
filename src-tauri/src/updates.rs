//! Keeping Uniger itself up to date. New versions are downloaded in the
//! background, then installed when the player restarts or closes Uniger.

use crate::{Answer, text};
use serde::Serialize;
use tauri::async_runtime::Mutex;
use tauri::{AppHandle, State};
use tauri_plugin_updater::{Update, UpdaterExt};

/// The downloaded update. Holding the lock while downloading keeps two checks
/// from fetching the same version.
#[derive(Default)]
pub struct Updates(Mutex<Option<(Update, Vec<u8>)>>);

#[derive(Serialize)]
pub struct UpdateStatus {
    current: String,
    /// The version that is downloaded and waiting to be installed.
    ready: Option<String>,
}

/// Looks for a newer version and downloads it.
#[tauri::command]
pub async fn check_for_update(app: AppHandle, updates: State<'_, Updates>) -> Answer<UpdateStatus> {
    let mut ready = updates.0.lock().await;
    if let Some(updater) = updater(&app).map_err(text)?
        && let Some(update) = updater.check().await.map_err(text)?
        && ready.as_ref().is_none_or(|(have, _)| have.version != update.version)
    {
        let installer = update.download(|_, _| {}, || {}).await.map_err(text)?;
        *ready = Some((update, installer));
    }
    Ok(UpdateStatus {
        current: app.package_info().version.to_string(),
        ready: ready.as_ref().map(|(update, _)| update.version.clone()),
    })
}

/// Installs the downloaded update and opens Uniger again.
#[tauri::command]
pub async fn restart_to_update(app: AppHandle, updates: State<'_, Updates>) -> Answer<()> {
    let ready = updates.0.lock().await;
    let (update, installer) = ready.as_ref().ok_or("There is no update to install.")?;
    // On Windows this ends Uniger, and the installer starts the new version.
    update.install(installer).map_err(text)?;
    app.restart()
}

/// Installs the downloaded update as Uniger closes, without opening it again.
pub fn install_on_exit(updates: &Updates) {
    // A check that is still downloading has nothing to install yet.
    if let Ok(mut ready) = updates.0.try_lock()
        && let Some((update, installer)) = ready.take()
    {
        // If it fails, the next start downloads it again.
        let _ = update.restart_after_install(false).install(installer);
    }
}

#[cfg(not(debug_assertions))]
fn updater(app: &AppHandle) -> tauri_plugin_updater::Result<Option<tauri_plugin_updater::Updater>> {
    app.updater().map(Some)
}

/// A development build only updates from an address given for testing.
#[cfg(debug_assertions)]
fn updater(app: &AppHandle) -> tauri_plugin_updater::Result<Option<tauri_plugin_updater::Updater>> {
    let Ok(address) = std::env::var("UNIGER_TEST_UPDATES") else { return Ok(None) };
    app.updater_builder().endpoints(vec![address.parse()?])?.build().map(Some)
}
