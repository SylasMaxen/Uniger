//! What the window calls. Each method is one thing the player can do.

use crate::Progress;
use crate::deploy;
use crate::fsutil::{validate_profile_name, walk_files};
use crate::games::{GAMES, Game, GameId};
use crate::launch::{self, Plan};
use crate::r2modman::{self, InstalledMod, SharedMod, SharedProfile, Version};
use crate::ror2;
use crate::saves::{Backup, SavedFile, Saves};
use crate::settings::Settings;
use crate::souls::{self, SoulsMod, SoulsProfile};
use crate::steam;
use crate::thunderstore::{Client, Hit, Index, Sort};
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

/// Folders Uniger works with. Tests point these at temporary ones.
#[derive(Debug, Clone)]
pub struct Folders {
    /// Uniger's own data.
    pub data: PathBuf,
    /// %APPDATA%, which holds the saves and r2modman.
    pub app_data: PathBuf,
    /// %LOCALAPPDATA%, which holds me3.
    pub local_app_data: PathBuf,
}

pub struct Manager {
    folders: Folders,
    client: Client,
    /// Held for the whole of any operation that changes files.
    settings: Mutex<Settings>,
    index: RwLock<Option<Arc<Index>>>,
    is_running: fn(&Game) -> Result<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    pub games: Vec<GameView>,
    pub steam: Option<PathBuf>,
    pub me3: Option<PathBuf>,
    pub r2modman_folder: Option<PathBuf>,
    pub share_r2modman_folder: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameView {
    pub id: GameId,
    pub name: &'static str,
    pub is_souls: bool,
    pub has_anti_cheat: bool,
    pub path: Option<PathBuf>,
    /// The active profile, or null for vanilla.
    pub active: Option<String>,
    pub profiles: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SoulsView {
    pub save_file: String,
    pub mods: Vec<SoulsMod>,
    pub conflicts: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnityMod {
    pub name: String,
    pub title: String,
    pub owner: String,
    pub description: String,
    pub icon: String,
    pub version: Version,
    pub enabled: bool,
    pub is_loader: bool,
    pub update: Option<Version>,
    /// Installed mods that need this one.
    pub needed_by: Vec<String>,
    /// Required mods that aren't installed.
    pub missing: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavesView {
    pub folder: PathBuf,
    pub vanilla_file: &'static str,
    pub current: Vec<SavedFile>,
    pub backups: Vec<Backup>,
}

#[derive(Debug, Serialize)]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    pub total: usize,
    #[serde(rename = "fetchedAt")]
    pub fetched_at: u64,
}

/// A shared profile, shown to the player before anything is installed.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedView {
    pub name: String,
    pub mods: Vec<SharedMod>,
    /// Mods that Thunderstore doesn't have in that version.
    pub unavailable: Vec<String>,
    pub settings_files: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchResult {
    pub started: bool,
    /// Why a vanilla launch was held back. The player can still go ahead.
    pub concerns: Vec<String>,
    pub notes: Vec<String>,
}

impl Manager {
    pub fn new(folders: Folders) -> Self {
        let client = Client::new(&folders.data.join("cache"));
        Self::with(folders, client, launch::is_running)
    }

    pub fn with(folders: Folders, client: Client, is_running: fn(&Game) -> Result<bool>) -> Self {
        // A damaged settings file is kept aside instead of blocking the app.
        let path = folders.data.join("settings.json");
        let settings = Settings::load(&path).unwrap_or_else(|_| {
            let _ = fs::rename(&path, path.with_extension("damaged.json"));
            Settings::default()
        });
        Self { folders, client, settings: Mutex::new(settings), index: RwLock::new(None), is_running }
    }

    fn lock(&self) -> MutexGuard<'_, Settings> {
        // Files are always left consistent, so a panic elsewhere is no reason to stop.
        self.settings.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn store(&self, settings: &Settings) -> Result<()> {
        settings.save(&self.folders.data.join("settings.json"))
    }

    fn ensure_closed(&self, game: GameId) -> Result<()> {
        if (self.is_running)(game.info())? {
            bail!("{} is running. Close it first.", game.info().name);
        }
        Ok(())
    }

    // ---- Places -------------------------------------------------------------

    fn steam(&self, s: &Settings) -> Option<PathBuf> {
        s.steam_path.clone().or_else(steam::find_steam)
    }

    fn me3(&self, s: &Settings) -> Option<PathBuf> {
        s.me3_path.clone().or_else(|| steam::find_me3(&self.folders.local_app_data))
    }

    fn game_folder(&self, s: &Settings, game: GameId) -> Option<PathBuf> {
        s.game_paths.get(&game).cloned().or_else(|| steam::find_game(&self.steam(s)?, game.info()))
    }

    fn need_game_folder(&self, s: &Settings, game: GameId) -> Result<PathBuf> {
        self.game_folder(s, game)
            .with_context(|| format!("{} wasn't found. Choose its folder in Settings.", game.info().name))
    }

    fn r2modman_profiles(&self) -> PathBuf {
        self.folders.app_data.join("r2modmanPlus-local").join("RiskOfRain2").join("profiles")
    }

    fn profiles_root(&self, s: &Settings, game: GameId) -> PathBuf {
        if game == GameId::RiskOfRain2 && s.share_r2modman_folder {
            self.r2modman_profiles()
        } else {
            self.folders.data.join("profiles").join(game.slug())
        }
    }

    fn profile_names(root: &Path) -> Result<Vec<String>> {
        let mut out = Vec::new();
        if root.is_dir() {
            for entry in fs::read_dir(root)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                // r2modman uses this name while it updates a profile.
                if entry.file_type()?.is_dir()
                    && validate_profile_name(&name).is_ok()
                    && name != "_profile_update"
                {
                    out.push(name);
                }
            }
        }
        out.sort_by_key(|n| n.to_lowercase());
        Ok(out)
    }

    /// The folder of an existing profile.
    fn profile_dir(&self, s: &Settings, game: GameId, name: &str) -> Result<PathBuf> {
        let root = self.profiles_root(s, game);
        if !Self::profile_names(&root)?.iter().any(|n| n == name) {
            bail!("There is no profile called \"{name}\".");
        }
        Ok(root.join(name))
    }

    /// The folder for a profile that doesn't exist yet.
    fn new_profile_dir(&self, s: &Settings, game: GameId, name: &str) -> Result<PathBuf> {
        validate_profile_name(name)?;
        let root = self.profiles_root(s, game);
        fs::create_dir_all(&root)?;
        if Self::profile_names(&root)?.iter().any(|n| n.to_lowercase() == name.to_lowercase()) {
            bail!("There is already a profile called \"{name}\".");
        }
        Ok(root.join(name))
    }

    pub fn overview(&self) -> Result<Overview> {
        let s = self.lock();
        let games = GAMES
            .iter()
            .map(|g| {
                Ok(GameView {
                    id: g.id,
                    name: g.name,
                    is_souls: g.souls.is_some(),
                    has_anti_cheat: g.souls.as_ref().is_some_and(|x| x.has_anti_cheat),
                    path: self.game_folder(&s, g.id),
                    active: s.active(g.id).map(String::from),
                    profiles: Self::profile_names(&self.profiles_root(&s, g.id))?,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Overview {
            games,
            steam: self.steam(&s),
            me3: self.me3(&s),
            r2modman_folder: Some(self.r2modman_profiles()).filter(|p| p.is_dir()),
            share_r2modman_folder: s.share_r2modman_folder,
        })
    }

    /// Sets a game's folder by hand, or goes back to asking Steam.
    pub fn set_game_folder(&self, game: GameId, folder: Option<&Path>) -> Result<()> {
        let mut s = self.lock();
        match folder {
            Some(folder) => {
                let found = steam::normalize_game_folder(folder, game.info()).with_context(|| {
                    format!(
                        "That folder doesn't contain {}.",
                        game.info().exe.rsplit('/').next().unwrap_or("")
                    )
                })?;
                s.game_paths.insert(game, found);
            }
            None => {
                s.game_paths.remove(&game);
            }
        }
        self.store(&s)
    }

    pub fn set_me3(&self, exe: Option<&Path>) -> Result<()> {
        if exe.is_some_and(|e| !e.is_file() || !e.file_stem().is_some_and(|n| n.eq_ignore_ascii_case("me3")))
        {
            bail!("Choose me3.exe.");
        }
        let mut s = self.lock();
        s.me3_path = exe.map(Path::to_path_buf);
        self.store(&s)
    }

    pub fn set_steam(&self, folder: Option<&Path>) -> Result<()> {
        if folder.is_some_and(|f| !f.join("steam.exe").is_file()) {
            bail!("That folder doesn't contain steam.exe.");
        }
        let mut s = self.lock();
        s.steam_path = folder.map(Path::to_path_buf);
        self.store(&s)
    }

    /// Chooses between Uniger's own Risk of Rain 2 profiles and r2modman's.
    pub fn share_r2modman_folder(&self, share: bool) -> Result<Vec<String>> {
        if share && !self.r2modman_profiles().is_dir() {
            bail!("r2modman has no Risk of Rain 2 profiles on this PC yet.");
        }
        let mut s = self.lock();
        // The active profile belongs to the folder being left.
        let notes = if s.active(GameId::RiskOfRain2).is_some() {
            self.apply(&mut s, GameId::RiskOfRain2, None)?
        } else {
            Vec::new()
        };
        s.share_r2modman_folder = share;
        self.store(&s)?;
        Ok(notes)
    }

    // ---- Profiles -----------------------------------------------------------

    pub fn create_profile(&self, game: GameId, name: &str) -> Result<()> {
        let s = self.lock();
        let dir = self.new_profile_dir(&s, game, name)?;
        if game.info().souls.is_some() {
            SoulsProfile::create(&dir, name)?;
        } else {
            fs::create_dir_all(&dir)?;
            r2modman::write_mods(&dir, &[])?;
        }
        Ok(())
    }

    pub fn rename_profile(&self, game: GameId, name: &str, to: &str) -> Result<()> {
        let mut s = self.lock();
        self.ensure_closed(game)?;
        let from = self.profile_dir(&s, game, name)?;
        let target = if name.to_lowercase() == to.to_lowercase() {
            validate_profile_name(to)?;
            self.profiles_root(&s, game).join(to)
        } else {
            self.new_profile_dir(&s, game, to)?
        };
        if game.info().souls.is_some() {
            // The save keeps its file name, so progress stays with the profile.
            let mut profile = SoulsProfile::load(&from)?;
            profile.name = to.to_string();
            profile.save(&from)?;
        }
        fs::rename(&from, &target).context("The profile's folder is in use by another program.")?;
        if s.active(game) == Some(name) {
            s.state.entry(game).or_default().active = Some(to.to_string());
            self.store(&s)?;
        }
        Ok(())
    }

    /// Deletes a profile and its mods. Its save file is kept.
    pub fn delete_profile(&self, game: GameId, name: &str) -> Result<()> {
        let s = self.lock();
        if s.active(game) == Some(name) {
            bail!("This profile is active. Switch to Vanilla or another profile first.");
        }
        let dir = self.profile_dir(&s, game, name)?;
        fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))
    }

    // ---- Switching and starting ----------------------------------------------

    /// Makes `target` the active profile, or vanilla for `None`.
    pub fn switch(&self, game: GameId, target: Option<&str>) -> Result<Vec<String>> {
        let mut s = self.lock();
        self.ensure_closed(game)?;
        self.apply(&mut s, game, target)
    }

    /// Brings files in line with `target` and records it. Doing it again is
    /// harmless, which is how an interrupted switch is repaired.
    fn apply(&self, s: &mut Settings, game: GameId, target: Option<&str>) -> Result<Vec<String>> {
        let mut notes = Vec::new();
        let dir = target.map(|name| self.profile_dir(s, game, name)).transpose()?;
        if game.info().souls.is_some() {
            let backups = self.backups();
            let saves = Saves::new(game, &self.folders.app_data, &backups)?;
            saves.backup(&format!("Before using {}", target.unwrap_or("Vanilla")), true)?;
            let now = saves.vanilla_hashes()?;
            let state = s.state.entry(game).or_default();
            match &dir {
                Some(dir) => {
                    let profile = SoulsProfile::load(dir)?;
                    profile.write_me3(dir, game)?;
                    if saves.seed(&profile.save_file)? > 0 {
                        notes.push("This profile got its own save, copied from your vanilla save.".into());
                    } else if now.is_empty() {
                        notes.push("No vanilla save was found, so the game will start a new one.".into());
                    }
                    if state.vanilla_saves.is_empty() {
                        state.vanilla_saves = now;
                    }
                }
                None => {
                    if state.vanilla_saves.iter().any(|(account, hash)| now.get(account) != Some(hash)) {
                        notes.push(
                            "Your vanilla save changed while a modded profile was active. That's normal if you also played vanilla from Steam. If you didn't, restore a backup in Saves before going online."
                                .into(),
                        );
                    }
                    state.vanilla_saves.clear();
                }
            }
        } else {
            let state = self.folders.data.join("deployed").join(game.slug());
            notes.extend(match &dir {
                Some(dir) => {
                    let files = ror2::loader_files(dir)?;
                    deploy::deploy(&state, dir, &files, &self.need_game_folder(s, game)?)?
                }
                None => deploy::undeploy(&state)?,
            });
        }
        s.state.entry(game).or_default().active = target.map(String::from);
        self.store(s)?;
        Ok(notes)
    }

    /// Starts the game in its current state. A vanilla launch stops and lists
    /// its concerns when mods seem to be left in the game folder.
    pub fn launch(&self, game: GameId, ignore_concerns: bool) -> Result<LaunchResult> {
        let (plan, notes) = {
            let mut s = self.lock();
            self.ensure_closed(game)?;
            let active = s.active(game).map(String::from);
            if active.is_none() && !ignore_concerns {
                let concerns = self.concerns(&s, game)?;
                if !concerns.is_empty() {
                    return Ok(LaunchResult { started: false, concerns, notes: Vec::new() });
                }
            }
            let plan = self.plan(&s, game)?;
            (plan, self.apply(&mut s, game, active.as_deref())?)
        };
        launch::start(&plan, &self.folders.data.join("logs").join(format!("{}.log", game.slug())))?;
        Ok(LaunchResult { started: true, concerns: Vec::new(), notes })
    }

    fn concerns(&self, s: &Settings, game: GameId) -> Result<Vec<String>> {
        let dir = self.need_game_folder(s, game)?;
        if game.info().souls.is_some() {
            return souls::leftovers(game, &dir);
        }
        let mut out = Vec::new();
        if dir.join("BepInEx").is_dir() {
            out.push(
                "There is a \"BepInEx\" folder in the game folder, so mods were installed there by hand."
                    .into(),
            );
        }
        Ok(out)
    }

    /// The command that starts the game in its current state.
    pub fn plan(&self, s: &Settings, game: GameId) -> Result<Plan> {
        let info = game.info();
        let folder = self.need_game_folder(s, game)?;
        let steam = || self.steam(s).context("Steam wasn't found. Choose its folder in Settings.");
        let Some(name) = s.active(game) else {
            // Another manager's loader may still be in the folder. It obeys these.
            let off = ["--doorstop-enabled", "false", "--doorstop-enable", "false"].map(String::from);
            let extra = if info.souls.is_none() { &off[..] } else { &[] };
            return Ok(launch::through_steam(&steam()?, info, extra));
        };
        let dir = self.profile_dir(s, game, name)?;
        match &info.souls {
            Some(souls) => {
                let me3 = self.me3(s).context("me3 isn't installed. Uniger needs it to load mods for this game. Get it from me3.help, or choose me3.exe in Settings.")?;
                let exe = s.game_paths.contains_key(&game).then(|| folder.join(info.exe));
                let file = SoulsProfile::load(&dir)?.write_me3(&dir, game)?;
                Ok(launch::through_me3(&me3, souls, &file, exe.as_deref()))
            }
            None => Ok(launch::through_steam(&steam()?, info, &ror2::launch_args(&dir)?)),
        }
    }

    /// [`Self::plan`] with the current settings.
    pub fn current_plan(&self, game: GameId) -> Result<Plan> {
        self.plan(&self.lock(), game)
    }

    // ---- Elden Ring and Dark Souls III ----------------------------------------

    pub fn souls_view(&self, game: GameId, profile: &str) -> Result<SoulsView> {
        let s = self.lock();
        let dir = self.profile_dir(&s, game, profile)?;
        let p = SoulsProfile::load(&dir)?;
        Ok(SoulsView { conflicts: p.conflicts(&dir)?, save_file: p.save_file, mods: p.mods })
    }

    /// Changes a profile with `change`, while the game is closed.
    pub fn edit_souls<T>(
        &self,
        game: GameId,
        profile: &str,
        change: impl FnOnce(&mut SoulsProfile, &Path) -> Result<T>,
    ) -> Result<T> {
        let s = self.lock();
        game.souls()?;
        self.ensure_closed(game)?;
        let dir = self.profile_dir(&s, game, profile)?;
        change(&mut SoulsProfile::load(&dir)?, &dir)
    }

    fn backups(&self) -> PathBuf {
        self.folders.data.join("save-backups")
    }

    pub fn saves_view(&self, game: GameId) -> Result<SavesView> {
        let _s = self.lock();
        let backups = self.backups();
        let saves = Saves::new(game, &self.folders.app_data, &backups)?;
        Ok(SavesView {
            folder: saves.folder().to_path_buf(),
            vanilla_file: game.souls()?.save_file,
            current: saves.current()?,
            backups: saves.list()?,
        })
    }

    pub fn back_up_saves(&self, game: GameId) -> Result<bool> {
        let _s = self.lock();
        self.ensure_closed(game)?;
        let made = Saves::new(game, &self.folders.app_data, &self.backups())?.backup("Made by you", false)?;
        Ok(made.is_some())
    }

    pub fn restore_save(&self, game: GameId, backup: &str, account: &str, file: &str) -> Result<()> {
        let mut s = self.lock();
        self.ensure_closed(game)?;
        let backups = self.backups();
        let saves = Saves::new(game, &self.folders.app_data, &backups)?;
        saves.restore(backup, account, file)?;
        // The player chose this change, so don't warn about it later.
        let state = s.state.entry(game).or_default();
        if !state.vanilla_saves.is_empty() {
            state.vanilla_saves = saves.vanilla_hashes()?;
            self.store(&s)?;
        }
        Ok(())
    }

    // ---- Risk of Rain 2 --------------------------------------------------------

    fn loaded_index(&self) -> Option<Arc<Index>> {
        if let Some(index) = self.index.read().unwrap_or_else(|e| e.into_inner()).clone() {
            return Some(index);
        }
        let index = Arc::new(self.client.cached_index()?);
        *self.index.write().unwrap_or_else(|e| e.into_inner()) = Some(index.clone());
        Some(index)
    }

    fn need_index(&self, progress: Progress) -> Result<Arc<Index>> {
        match self.loaded_index() {
            Some(index) => Ok(index),
            None => self.refresh_index(progress),
        }
    }

    pub fn refresh_index(&self, progress: Progress) -> Result<Arc<Index>> {
        let index = Arc::new(self.client.fetch_index(progress)?);
        *self.index.write().unwrap_or_else(|e| e.into_inner()) = Some(index.clone());
        Ok(index)
    }

    pub fn search(&self, text: &str, sort: Sort, offset: usize, progress: Progress) -> Result<SearchResult> {
        let index = self.need_index(progress)?;
        let (hits, total) = index.search(text, sort, offset, 40);
        Ok(SearchResult { hits, total, fetched_at: index.fetched_at })
    }

    pub fn unity_view(&self, profile: &str) -> Result<Vec<UnityMod>> {
        let mods = {
            let s = self.lock();
            let dir = self.profile_dir(&s, GameId::RiskOfRain2, profile)?;
            r2modman::read_mods(&dir)?
                .into_iter()
                .map(|m| (ror2::is_loader(&dir, &m.name), m))
                .collect::<Vec<_>>()
        };
        let index = self.loaded_index();
        let list: Vec<InstalledMod> = mods.iter().map(|(_, m)| m.clone()).collect();
        Ok(mods
            .into_iter()
            .map(|(is_loader, m)| {
                let latest = index.as_ref().and_then(|i| i.get(&m.name)?.latest());
                UnityMod {
                    title: crate::thunderstore::title(&m.name),
                    owner: m.name.rsplit_once('-').map(|(o, _)| o.to_string()).unwrap_or_default(),
                    icon: latest.map(|v| v.icon.clone()).unwrap_or_default(),
                    update: latest.map(|v| v.version_number.0).filter(|v| *v > m.version_number),
                    needed_by: ror2::dependents(&list, &m.name),
                    missing: m
                        .dependencies
                        .iter()
                        .filter_map(|d| Some(r2modman::split_dependency(d).ok()?.0))
                        .filter(|d| !list.iter().any(|x| x.name == *d))
                        .collect(),
                    description: m.description,
                    version: m.version_number,
                    enabled: m.enabled,
                    is_loader,
                    name: m.name,
                }
            })
            .collect())
    }

    /// Installs or updates mods to their newest version, with what they need.
    pub fn install(&self, profile: &str, names: &[String], progress: Progress) -> Result<()> {
        let index = self.need_index(progress)?;
        let s = self.lock();
        self.ensure_closed(GameId::RiskOfRain2)?;
        let dir = self.profile_dir(&s, GameId::RiskOfRain2, profile)?;
        let have = r2modman::read_mods(&dir)?;
        let mut wanted = index.resolve(names, &have.iter().map(|m| m.name.clone()).collect())?;
        for m in &mut wanted {
            // An update keeps a mod turned off if it was.
            m.enabled = have.iter().find(|h| h.name == m.name).is_none_or(|h| h.enabled);
        }
        ror2::install(&dir, &wanted, &index, &self.client, progress)
    }

    fn unity_dir(&self, s: &Settings, profile: &str) -> Result<PathBuf> {
        self.ensure_closed(GameId::RiskOfRain2)?;
        self.profile_dir(s, GameId::RiskOfRain2, profile)
    }

    pub fn uninstall(&self, profile: &str, name: &str) -> Result<()> {
        let s = self.lock();
        ror2::uninstall(&self.unity_dir(&s, profile)?, name)
    }

    pub fn set_mod_enabled(&self, profile: &str, name: &str, enabled: bool) -> Result<()> {
        let s = self.lock();
        ror2::set_enabled(&self.unity_dir(&s, profile)?, name, enabled)
    }

    /// Profiles in r2modman's folder, for copying.
    pub fn r2modman_profile_names(&self) -> Result<Vec<String>> {
        Self::profile_names(&self.r2modman_profiles())
    }

    /// Copies one of r2modman's profiles into Uniger. The original isn't touched.
    pub fn copy_from_r2modman(&self, name: &str, to: &str) -> Result<()> {
        let s = self.lock();
        if s.share_r2modman_folder {
            bail!("Uniger is already using r2modman's profiles directly.");
        }
        if !self.r2modman_profile_names()?.iter().any(|n| n == name) {
            bail!("r2modman has no profile called \"{name}\".");
        }
        let source = self.r2modman_profiles().join(name);
        r2modman::read_mods(&source)?;
        self.build_profile(&s, to, |dir| {
            for rel in walk_files(&source)? {
                let target = dir.join(&rel);
                fs::create_dir_all(target.parent().context("file has no folder")?)?;
                fs::copy(source.join(&rel), target)?;
            }
            Ok(())
        })
    }

    /// Fills a new Risk of Rain 2 profile, and removes it again on failure.
    fn build_profile(&self, s: &Settings, name: &str, fill: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
        let dir = self.new_profile_dir(s, GameId::RiskOfRain2, name)?;
        fs::create_dir_all(&dir)?;
        fill(&dir).inspect_err(|_| {
            let _ = fs::remove_dir_all(&dir);
        })
    }

    pub fn export_file(&self, profile: &str) -> Result<Vec<u8>> {
        let s = self.lock();
        r2modman::export_r2z(&self.profile_dir(&s, GameId::RiskOfRain2, profile)?, profile)
    }

    /// Uploads the profile's mod list and settings to Thunderstore and returns
    /// a code that r2modman also accepts.
    pub fn export_code(&self, profile: &str) -> Result<String> {
        self.client.create_code(&r2modman::encode_code(&self.export_file(profile)?)?)
    }

    pub fn open_code(&self, code: &str) -> Result<SharedProfile> {
        r2modman::parse_r2z(&r2modman::decode_code(&self.client.fetch_code(code)?)?)
    }

    pub fn describe_shared(&self, shared: &SharedProfile, progress: Progress) -> Result<SharedView> {
        let mut index = self.need_index(progress)?;
        let missing = |index: &Index| -> Vec<String> {
            shared
                .mods
                .iter()
                .filter(|m| index.version(&m.name, m.version).is_none())
                .map(|m| format!("{} {}", m.name, m.version))
                .collect()
        };
        if !missing(&index).is_empty() {
            index = self.refresh_index(progress)?;
        }
        Ok(SharedView {
            name: shared.name.clone(),
            mods: shared.mods.clone(),
            unavailable: missing(&index),
            settings_files: shared.configs.len(),
        })
    }

    /// Creates a profile from a shared one, leaving out mods that are gone.
    pub fn import_shared(&self, shared: &SharedProfile, name: &str, progress: Progress) -> Result<()> {
        let index = self.need_index(progress)?;
        let s = self.lock();
        let mods: Vec<SharedMod> =
            shared.mods.iter().filter(|m| index.version(&m.name, m.version).is_some()).cloned().collect();
        self.build_profile(&s, name, |dir| {
            r2modman::write_mods(dir, &[])?;
            ror2::install(dir, &mods, &index, &self.client, progress)?;
            ror2::write_configs(dir, &shared.configs)
        })
    }

    /// The folder to show the player for a profile.
    pub fn profile_folder(&self, game: GameId, name: &str) -> Result<PathBuf> {
        self.profile_dir(&self.lock(), game, name)
    }
}
