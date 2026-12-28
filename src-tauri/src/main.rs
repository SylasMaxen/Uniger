//! The window. Commands hand over to `uniger_core`, mostly to its `manager`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod updates;

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager as _, RunEvent, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;
use uniger_core::games::GameId;
use uniger_core::manager::{
    Folders, InstalledView, LaunchResult, Manager, Overview, SavesView, SearchResult, SharedView, SoulsView,
    SyncPreview, SyncView, UnityMod, VanillaView,
};
use uniger_core::nexus::{self, Nexus, NexusResult, NexusSort};
use uniger_core::r2modman::{SharedProfile, is_mod_name, parse_r2z};
use uniger_core::thunderstore::Sort;

type Answer<T> = Result<T, String>;

/// The shared profile the player is looking at, before they accept it.
#[derive(Default)]
struct Pending(Mutex<Option<SharedProfile>>);

fn text(e: impl Into<anyhow::Error>) -> String {
    format!("{:#}", e.into())
}

#[derive(Clone, Serialize)]
struct ProgressEvent<'a> {
    message: &'a str,
    done: usize,
    total: usize,
}

fn progress(app: &AppHandle) -> impl Fn(&str, usize, usize) + Sync {
    let app = app.clone();
    move |message, done, total| {
        let _ = app.emit("progress", ProgressEvent { message, done, total });
    }
}

fn pick_folder(app: &AppHandle, title: &str) -> Answer<Option<PathBuf>> {
    let picked = app.dialog().file().set_title(title).blocking_pick_folder();
    picked.map(|p| p.into_path().map_err(text)).transpose()
}

fn pick_file(app: &AppHandle, title: &str, kind: &str, extensions: &[&str]) -> Answer<Option<PathBuf>> {
    let picked = app.dialog().file().set_title(title).add_filter(kind, extensions).blocking_pick_file();
    picked.map(|p| p.into_path().map_err(text)).transpose()
}

#[tauri::command(async)]
fn overview(m: State<Manager>) -> Answer<Overview> {
    m.overview().map_err(text)
}

// ---- Settings ---------------------------------------------------------------

#[tauri::command(async)]
fn choose_game_folder(app: AppHandle, m: State<Manager>, game: GameId) -> Answer<()> {
    match pick_folder(&app, &format!("Choose the {} folder", game.info().name))? {
        Some(dir) => m.set_game_folder(game, Some(&dir)).map_err(text),
        None => Ok(()),
    }
}

#[tauri::command(async)]
fn choose_me3(app: AppHandle, m: State<Manager>) -> Answer<()> {
    match pick_file(&app, "Choose me3.exe", "me3", &["exe"])? {
        Some(exe) => m.set_me3(Some(&exe)).map_err(text),
        None => Ok(()),
    }
}

#[tauri::command(async)]
fn install_me3(app: AppHandle, m: State<Manager>) -> Answer<()> {
    m.install_me3(&progress(&app)).map_err(text)
}

#[tauri::command(async)]
fn choose_steam(app: AppHandle, m: State<Manager>) -> Answer<()> {
    match pick_folder(&app, "Choose the Steam folder")? {
        Some(dir) => m.set_steam(Some(&dir)).map_err(text),
        None => Ok(()),
    }
}

/// Forgets every folder chosen by hand.
#[tauri::command(async)]
fn detect_again(m: State<Manager>) -> Answer<()> {
    for game in &uniger_core::games::GAMES {
        m.set_game_folder(game.id, None).map_err(text)?;
    }
    m.set_me3(None).map_err(text)?;
    m.set_steam(None).map_err(text)
}

#[tauri::command(async)]
fn share_r2modman_folder(m: State<Manager>, share: bool) -> Answer<Vec<String>> {
    m.share_r2modman_folder(share).map_err(text)
}

// ---- Profiles ---------------------------------------------------------------

#[tauri::command(async)]
fn create_profile(m: State<Manager>, game: GameId, name: String) -> Answer<()> {
    m.create_profile(game, &name).map_err(text)
}

#[tauri::command(async)]
fn rename_profile(m: State<Manager>, game: GameId, name: String, to: String) -> Answer<()> {
    m.rename_profile(game, &name, &to).map_err(text)
}

#[tauri::command(async)]
fn delete_profile(m: State<Manager>, game: GameId, name: String) -> Answer<()> {
    m.delete_profile(game, &name).map_err(text)
}

#[tauri::command(async)]
fn switch_profile(m: State<Manager>, game: GameId, name: Option<String>) -> Answer<Vec<String>> {
    m.switch(game, name.as_deref()).map_err(text)
}

#[tauri::command(async)]
fn launch(m: State<Manager>, game: GameId, ignore_concerns: bool) -> Answer<LaunchResult> {
    m.launch(game, ignore_concerns).map_err(text)
}

#[tauri::command(async)]
fn open_profile_folder(app: AppHandle, m: State<Manager>, game: GameId, name: String) -> Answer<()> {
    open_folder(&app, &m.profile_folder(game, &name).map_err(text)?)
}

fn open_folder(app: &AppHandle, path: &Path) -> Answer<()> {
    app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(text)
}

// ---- Elden Ring and Dark Souls III --------------------------------------------

#[tauri::command(async)]
fn souls_view(m: State<Manager>, game: GameId, profile: String) -> Answer<SoulsView> {
    m.souls_view(game, &profile).map_err(text)
}

fn add(app: &AppHandle, m: &Manager, game: GameId, profile: &str, paths: &[PathBuf]) -> Answer<()> {
    let report = progress(app);
    for (i, path) in paths.iter().enumerate() {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        report(&format!("Adding {name}"), i, paths.len());
        m.edit_souls(game, profile, |p, dir| p.add_mod(dir, path).map(|_| ()))
            .map_err(|e| format!("{name}: {}", text(e)))?;
    }
    Ok(())
}

#[tauri::command(async)]
fn choose_mod_files(app: AppHandle, m: State<Manager>, game: GameId, profile: String) -> Answer<()> {
    let picked = app
        .dialog()
        .file()
        .set_title("Add mods")
        .add_filter("Mods", &["zip", "7z", "dll"])
        .blocking_pick_files()
        .unwrap_or_default();
    let paths = picked.into_iter().map(|p| p.into_path().map_err(text)).collect::<Answer<Vec<_>>>()?;
    add(&app, &m, game, &profile, &paths)
}

#[tauri::command(async)]
fn choose_mod_folder(app: AppHandle, m: State<Manager>, game: GameId, profile: String) -> Answer<()> {
    match pick_folder(&app, "Add a mod folder")? {
        Some(dir) => add(&app, &m, game, &profile, &[dir]),
        None => Ok(()),
    }
}

/// Files dropped on the window.
#[tauri::command(async)]
fn add_dropped(
    app: AppHandle,
    m: State<Manager>,
    game: GameId,
    profile: String,
    paths: Vec<PathBuf>,
) -> Answer<()> {
    add(&app, &m, game, &profile, &paths)
}

#[tauri::command(async)]
fn search_nexus(
    nexus: State<Nexus>,
    game: GameId,
    query: String,
    sort: NexusSort,
    offset: usize,
) -> Answer<NexusResult> {
    nexus.search(game, &query, sort, offset).map_err(text)
}

#[tauri::command(async)]
fn remove_mod(m: State<Manager>, game: GameId, profile: String, id: String) -> Answer<()> {
    m.edit_souls(game, &profile, |p, dir| p.remove_mod(dir, &id)).map_err(text)
}

#[tauri::command(async)]
fn toggle_mod(m: State<Manager>, game: GameId, profile: String, id: String, enabled: bool) -> Answer<()> {
    m.edit_souls(game, &profile, |p, dir| p.set_enabled(dir, &id, enabled)).map_err(text)
}

#[tauri::command(async)]
fn toggle_part(
    m: State<Manager>,
    game: GameId,
    profile: String,
    id: String,
    path: String,
    enabled: bool,
) -> Answer<()> {
    m.edit_souls(game, &profile, |p, dir| p.set_part_enabled(dir, &id, &path, enabled)).map_err(text)
}

#[tauri::command(async)]
fn move_mod(m: State<Manager>, game: GameId, profile: String, id: String, index: usize) -> Answer<()> {
    m.edit_souls(game, &profile, |p, dir| p.move_mod(dir, &id, index)).map_err(text)
}

#[tauri::command(async)]
fn installed_mods(m: State<Manager>, game: GameId) -> Answer<InstalledView> {
    m.installed_mods(game).map_err(text)
}

#[tauri::command(async)]
fn import_installed(
    app: AppHandle,
    m: State<Manager>,
    game: GameId,
    name: String,
    ids: Vec<String>,
) -> Answer<Vec<String>> {
    m.import_installed(game, &name, &ids, &progress(&app)).map_err(text)
}

#[tauri::command(async)]
fn put_back(m: State<Manager>, game: GameId, id: String) -> Answer<Vec<String>> {
    m.put_back(game, &id).map_err(text)
}

#[tauri::command(async)]
fn discard_held(m: State<Manager>, game: GameId, id: String) -> Answer<()> {
    m.discard_held(game, &id).map_err(text)
}

#[tauri::command(async)]
fn vanilla_view(m: State<Manager>, game: GameId) -> Answer<VanillaView> {
    m.vanilla_view(game).map_err(text)
}

#[tauri::command(async)]
fn make_vanilla(app: AppHandle, m: State<Manager>, game: GameId) -> Answer<Vec<String>> {
    m.make_vanilla(game, &progress(&app)).map_err(text)
}

#[tauri::command(async)]
fn undo_vanilla(m: State<Manager>, game: GameId) -> Answer<Vec<String>> {
    m.undo_vanilla(game).map_err(text)
}

#[tauri::command(async)]
fn saves_view(m: State<Manager>, game: GameId) -> Answer<SavesView> {
    m.saves_view(game).map_err(text)
}

#[tauri::command(async)]
fn back_up_saves(m: State<Manager>, game: GameId) -> Answer<bool> {
    m.back_up_saves(game).map_err(text)
}

#[tauri::command(async)]
fn restore_save(
    m: State<Manager>,
    game: GameId,
    backup: String,
    account: String,
    file: String,
) -> Answer<()> {
    m.restore_save(game, &backup, &account, &file).map_err(text)
}

#[tauri::command(async)]
fn open_saves_folder(app: AppHandle, m: State<Manager>, game: GameId) -> Answer<()> {
    open_folder(&app, &m.saves_view(game).map_err(text)?.folder)
}

// ---- Risk of Rain 2 -------------------------------------------------------------

#[tauri::command(async)]
fn unity_view(m: State<Manager>, profile: String) -> Answer<Vec<UnityMod>> {
    m.unity_view(&profile).map_err(text)
}

#[tauri::command(async)]
fn search(
    app: AppHandle,
    m: State<Manager>,
    query: String,
    sort: Sort,
    offset: usize,
) -> Answer<SearchResult> {
    m.search(&query, sort, offset, &progress(&app)).map_err(text)
}

#[tauri::command(async)]
fn refresh_index(app: AppHandle, m: State<Manager>) -> Answer<()> {
    m.refresh_index(&progress(&app)).map(|_| ()).map_err(text)
}

#[tauri::command(async)]
fn install(app: AppHandle, m: State<Manager>, profile: String, names: Vec<String>) -> Answer<()> {
    m.install(&profile, &names, &progress(&app)).map_err(text)
}

#[tauri::command(async)]
fn uninstall(m: State<Manager>, profile: String, name: String) -> Answer<()> {
    m.uninstall(&profile, &name).map_err(text)
}

#[tauri::command(async)]
fn toggle_unity_mod(m: State<Manager>, profile: String, name: String, enabled: bool) -> Answer<()> {
    m.set_mod_enabled(&profile, &name, enabled).map_err(text)
}

#[tauri::command(async)]
fn r2modman_profiles(m: State<Manager>) -> Answer<Vec<String>> {
    m.r2modman_profile_names().map_err(text)
}

#[tauri::command(async)]
fn copy_from_r2modman(m: State<Manager>, name: String, to: String) -> Answer<()> {
    m.copy_from_r2modman(&name, &to).map_err(text)
}

#[tauri::command(async)]
fn export_code(m: State<Manager>, profile: String) -> Answer<String> {
    m.export_code(&profile).map_err(text)
}

/// Returns whether a file was written; the player can cancel.
#[tauri::command(async)]
fn export_file(app: AppHandle, m: State<Manager>, profile: String) -> Answer<bool> {
    let bytes = m.export_file(&profile).map_err(text)?;
    let picked = app
        .dialog()
        .file()
        .set_title("Export profile")
        .set_file_name(format!("{profile}.r2z"))
        .add_filter("r2modman profile", &["r2z"])
        .blocking_save_file();
    let Some(path) = picked else { return Ok(false) };
    std::fs::write(path.into_path().map_err(text)?, bytes).map_err(text)?;
    Ok(true)
}

fn describe(app: &AppHandle, m: &Manager, pending: &Pending, shared: SharedProfile) -> Answer<SharedView> {
    let view = m.describe_shared(&shared, &progress(app)).map_err(text)?;
    *pending.0.lock().map_err(|e| e.to_string())? = Some(shared);
    Ok(view)
}

#[tauri::command(async)]
fn open_code(app: AppHandle, m: State<Manager>, pending: State<Pending>, code: String) -> Answer<SharedView> {
    let shared = m.open_code(&code).map_err(text)?;
    describe(&app, &m, &pending, shared)
}

#[tauri::command(async)]
fn open_shared_file(
    app: AppHandle,
    m: State<Manager>,
    pending: State<Pending>,
) -> Answer<Option<SharedView>> {
    let Some(path) = pick_file(&app, "Import a profile", "r2modman profile", &["r2z"])? else {
        return Ok(None);
    };
    let shared = parse_r2z(&std::fs::read(path).map_err(text)?).map_err(text)?;
    describe(&app, &m, &pending, shared).map(Some)
}

/// Installs the profile that `open_code` or `open_shared_file` last showed.
#[tauri::command(async)]
fn import_shared(app: AppHandle, m: State<Manager>, pending: State<Pending>, name: String) -> Answer<()> {
    let shared =
        pending.0.lock().map_err(|e| e.to_string())?.clone().ok_or("Open a shared profile first.")?;
    m.import_shared(&shared, &name, &progress(&app)).map_err(text)
}

// ---- Keeping profiles the same as a friend's ----------------------------------------

#[tauri::command(async)]
fn connect_github(m: State<Manager>, token: String) -> Answer<()> {
    m.connect_github(&token).map_err(text)
}

#[tauri::command(async)]
fn disconnect_github(m: State<Manager>) -> Answer<()> {
    m.disconnect_github().map_err(text)
}

#[tauri::command(async)]
fn sync_status(m: State<Manager>, game: GameId, profile: String, fresh: bool) -> Answer<Option<SyncView>> {
    m.sync_status(game, &profile, fresh).map_err(text)
}

#[tauri::command(async)]
fn publish(m: State<Manager>, game: GameId, profile: String) -> Answer<String> {
    m.publish(game, &profile).map_err(text)
}

#[tauri::command(async)]
fn stop_sync(m: State<Manager>, game: GameId, profile: String) -> Answer<()> {
    m.stop_sync(game, &profile).map_err(text)
}

#[tauri::command(async)]
fn preview_sync(m: State<Manager>, link: String) -> Answer<SyncPreview> {
    m.preview_sync(&link).map_err(text)
}

#[tauri::command(async)]
fn join_sync(app: AppHandle, m: State<Manager>, link: String, name: String) -> Answer<()> {
    m.join_sync(&link, &name, &progress(&app)).map_err(text)
}

#[tauri::command(async)]
fn update_from_shared(
    app: AppHandle,
    m: State<Manager>,
    game: GameId,
    profile: String,
) -> Answer<Vec<String>> {
    m.update_from_shared(game, &profile, &progress(&app)).map_err(text)
}

// ---- Links ------------------------------------------------------------------------

/// The window can only open these sites, never an address it makes up.
#[tauri::command(async)]
fn open_link(app: AppHandle, target: String) -> Answer<()> {
    let url = match target.as_str() {
        "me3" => "https://me3.help/".to_string(),
        // Opens GitHub's form with everything filled in. The token can only change gists.
        "github-token" => "https://github.com/settings/personal-access-tokens/new?name=Uniger&description=Shares+mod+profiles+with+friends&expires_in=366&gists=write".to_string(),
        name if is_mod_name(name) => {
            let (owner, short) = name.rsplit_once('-').ok_or("unknown link")?;
            format!("https://thunderstore.io/c/riskofrain2/p/{owner}/{short}/")
        }
        _ => return Err("unknown link".into()),
    };
    app.opener().open_url(url, None::<&str>).map_err(text)
}

#[tauri::command(async)]
fn open_nexus_mod(app: AppHandle, game: GameId, id: u64) -> Answer<()> {
    app.opener().open_url(nexus::mod_page(game, id).map_err(text)?, None::<&str>).map_err(text)
}

#[tauri::command(async)]
fn open_nexus_search(app: AppHandle, game: GameId, query: String) -> Answer<()> {
    app.opener().open_url(nexus::search_page(game, &query).map_err(text)?, None::<&str>).map_err(text)
}

fn folders(app: &AppHandle) -> tauri::Result<Folders> {
    // Lets a development build run against made-up folders.
    #[cfg(debug_assertions)]
    if let Some(root) = std::env::var_os("UNIGER_TEST_ROOT").map(PathBuf::from) {
        return Ok(Folders {
            data: root.join("uniger"),
            app_data: root.join("roaming"),
            local_app_data: root.join("local"),
        });
    }
    let paths = app.path();
    Ok(Folders {
        data: paths.app_local_data_dir()?,
        app_data: paths.data_dir()?,
        local_app_data: paths.local_data_dir()?,
    })
}

fn main() {
    tauri::Builder::default()
        // Two copies could switch the same game at once.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updates::Updates::default())
        .manage(Pending::default())
        .manage(Nexus::default())
        .setup(|app| {
            app.manage(Manager::new(folders(app.handle())?));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            updates::check_for_update,
            updates::restart_to_update,
            overview,
            choose_game_folder,
            choose_me3,
            install_me3,
            choose_steam,
            detect_again,
            share_r2modman_folder,
            create_profile,
            rename_profile,
            delete_profile,
            switch_profile,
            launch,
            open_profile_folder,
            souls_view,
            choose_mod_files,
            choose_mod_folder,
            add_dropped,
            search_nexus,
            remove_mod,
            toggle_mod,
            toggle_part,
            move_mod,
            installed_mods,
            import_installed,
            vanilla_view,
            make_vanilla,
            undo_vanilla,
            put_back,
            discard_held,
            saves_view,
            back_up_saves,
            restore_save,
            open_saves_folder,
            unity_view,
            search,
            refresh_index,
            install,
            uninstall,
            toggle_unity_mod,
            r2modman_profiles,
            copy_from_r2modman,
            export_code,
            export_file,
            open_code,
            open_shared_file,
            import_shared,
            connect_github,
            disconnect_github,
            sync_status,
            publish,
            stop_sync,
            preview_sync,
            join_sync,
            update_from_shared,
            open_link,
            open_nexus_mod,
            open_nexus_search,
        ])
        .build(tauri::generate_context!())
        .expect("the window could not be opened")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                updates::install_on_exit(&app.state::<updates::Updates>());
            }
        });
}
