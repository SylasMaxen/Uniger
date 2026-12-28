//! What the window calls. Each method is one thing the player can do.

use crate::Progress;
use crate::deploy;
use crate::fsutil::{now_millis, sha256_file, slashed, validate_profile_name, walk_files};
use crate::games::{GAMES, Game, GameId};
use crate::gist::{self, Gists, Tokens};
use crate::holding::{self, Held, StandIn};
use crate::installed::{self, Found, FoundKind, Left};
use crate::launch::{self, Plan};
use crate::me3;
use crate::r2modman::{self, InstalledMod, SharedMod, SharedProfile, Version};
use crate::ror2;
use crate::saves::{Backup, SavedFile, Saves};
use crate::settings::Settings;
use crate::souls::{self, SoulsMod, SoulsProfile};
use crate::steam;
use crate::sync::{self, Change, Content, LINK_FILE, Link, Pack, PackMod, Role};
use crate::thunderstore::{Client, Hit, Index, Sort};
use crate::vanilla;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::Duration;

/// How long a shared profile counts as fresh while the player looks around.
/// Starting the game always checks again.
const RECHECK: Duration = Duration::from_secs(5 * 60);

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
    gists: Gists,
    /// The last look at each shared profile, by gist.
    checks: Mutex<BTreeMap<String, Check>>,
    /// Held for the whole of any operation that changes files.
    settings: Mutex<Settings>,
    index: RwLock<Option<Arc<Index>>>,
    is_running: fn(&Game) -> Result<bool>,
    /// Where me3 is downloaded from. Tests point this at a local server.
    pub me3_url: String,
}

#[derive(Clone)]
struct Check {
    at: u64,
    result: Result<Arc<Pack>, String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    pub games: Vec<GameView>,
    pub steam: Option<PathBuf>,
    pub me3: Option<PathBuf>,
    /// Whether that is the copy Uniger installed, which only Uniger updates.
    pub me3_is_own: bool,
    pub r2modman_folder: Option<PathBuf>,
    pub share_r2modman_folder: bool,
    /// The connected GitHub account.
    pub github: Option<String>,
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

/// Mods that were installed in the game folder by hand.
#[derive(Debug, Default, Serialize)]
pub struct InstalledView {
    pub found: Vec<Found>,
    pub left: Vec<Left>,
    /// Files moved out earlier, which can be put back.
    pub held: Vec<Held>,
}

/// What the vanilla switch would move out of the game folder, or has moved.
#[derive(Debug, Default, Serialize)]
pub struct VanillaView {
    pub groups: Vec<vanilla::Group>,
    pub held: Vec<Held>,
    /// Signs of mods that the switch can't deal with.
    pub left: Vec<String>,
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
    /// Mods in the game folder that shouldn't be there. The player can still go ahead.
    pub concerns: Vec<String>,
    pub notes: Vec<String>,
    /// Set when the launch was held back because the profile is out of date.
    pub sync: Option<SyncView>,
}

/// How a profile compares to the shared one it is linked to.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncView {
    pub role: Role,
    pub link: String,
    pub checked_at: u64,
    /// Why the shared profile couldn't be read.
    pub error: Option<String>,
    /// For the manager: whether there is something to publish.
    pub unpublished: bool,
    /// For everyone else: what differs from the shared profile.
    pub changes: Vec<Change>,
    /// Settings files that the manager changed.
    pub settings_files: usize,
}

impl SyncView {
    pub fn is_outdated(&self) -> bool {
        !self.changes.is_empty() || self.settings_files > 0
    }
}

/// A profile to follow, shown to the player before they join.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPreview {
    pub game: GameId,
    pub name: String,
    pub mods: Vec<String>,
    pub settings_files: usize,
}

impl Manager {
    pub fn new(folders: Folders) -> Self {
        let client = Client::new(&folders.data.join("cache"));
        Self::with(folders, client, Gists::new(Tokens::System), launch::is_running)
    }

    pub fn with(
        folders: Folders,
        client: Client,
        gists: Gists,
        is_running: fn(&Game) -> Result<bool>,
    ) -> Self {
        // A damaged settings file is kept aside instead of blocking the app.
        let path = folders.data.join("settings.json");
        let settings = Settings::load(&path).unwrap_or_else(|_| {
            let _ = fs::rename(&path, path.with_extension("damaged.json"));
            Settings::default()
        });
        Self {
            folders,
            client,
            gists,
            checks: Mutex::default(),
            settings: Mutex::new(settings),
            index: RwLock::new(None),
            is_running,
            me3_url: me3::DOWNLOAD.into(),
        }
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
        // A copy chosen by hand may have been removed since.
        let chosen = s.me3_path.clone().filter(|p| p.is_file());
        chosen.or_else(|| me3::find(&self.folders.local_app_data, &self.folders.data))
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
        let me3 = self.me3(&s);
        Ok(Overview {
            games,
            steam: self.steam(&s),
            me3_is_own: me3.as_deref() == Some(&me3::own_exe(&self.folders.data)),
            me3,
            r2modman_folder: Some(self.r2modman_profiles()).filter(|p| p.is_dir()),
            share_r2modman_folder: s.share_r2modman_folder,
            github: s.github.clone(),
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

    /// Installs Uniger's own copy of me3, or updates it to the newest release.
    pub fn install_me3(&self, progress: Progress) -> Result<()> {
        let _s = self.lock();
        for game in GAMES.iter().filter(|g| g.souls.is_some()) {
            self.ensure_closed(game.id)?;
        }
        me3::install(&self.me3_url, &self.folders.data, progress).map(|_| ())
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
        if Link::load(&dir).is_ok_and(|l| l.is_some_and(|l| l.role == Role::Manager)) {
            bail!("You share this profile with others. Stop sharing it first, on its Share page.");
        }
        fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))
    }

    // ---- Switching and starting ----------------------------------------------

    /// Makes `target` the active profile, or vanilla for `None`.
    pub fn switch(&self, game: GameId, target: Option<&str>) -> Result<Vec<String>> {
        let mut s = self.lock();
        self.ensure_closed(game)?;
        s.state.entry(game).or_default().return_to = None;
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

    /// Starts the game in its current state. It stops and lists its concerns when
    /// mods in the game folder would get in the way. A launch with an outdated
    /// shared profile stops and lists what differs.
    pub fn launch(&self, game: GameId, ignore_concerns: bool) -> Result<LaunchResult> {
        self.ensure_closed(game)?;
        let active = self.lock().active(game).map(String::from);
        let mut sync_note = None;
        if let Some(profile) = active.filter(|_| !ignore_concerns) {
            // Not being able to check is never a reason not to play.
            let failed = |e: &str| Some(format!("Couldn't check whether this profile is up to date. {e}"));
            match self.sync_status(game, &profile, true) {
                Ok(Some(view)) if view.is_outdated() => {
                    return Ok(LaunchResult {
                        started: false,
                        concerns: self.concerns(&self.lock(), game, true)?,
                        notes: Vec::new(),
                        sync: Some(view),
                    });
                }
                Ok(Some(SyncView { error: Some(error), .. })) => sync_note = failed(&error),
                Ok(Some(SyncView { unpublished: true, .. })) => {
                    sync_note =
                        Some("Your friends don't have your latest changes to this profile yet.".into());
                }
                Ok(_) => {}
                Err(error) => sync_note = failed(&format!("{error:#}")),
            }
        }
        let (plan, mut notes) = {
            let mut s = self.lock();
            self.ensure_closed(game)?;
            let active = s.active(game).map(String::from);
            if !ignore_concerns {
                let concerns = self.concerns(&s, game, active.is_some())?;
                if !concerns.is_empty() {
                    return Ok(LaunchResult { started: false, concerns, notes: Vec::new(), sync: None });
                }
            }
            let plan = self.plan(&s, game)?;
            (plan, self.apply(&mut s, game, active.as_deref())?)
        };
        launch::start(&plan, &self.folders.data.join("logs").join(format!("{}.log", game.slug())))?;
        notes.extend(sync_note);
        Ok(LaunchResult { started: true, concerns: Vec::new(), notes, sync: None })
    }

    fn concerns(&self, s: &Settings, game: GameId, modded: bool) -> Result<Vec<String>> {
        let dir = self.need_game_folder(s, game)?;
        if game.info().souls.is_some() {
            return if modded { Ok(souls::clashing_loaders(&dir)) } else { souls::leftovers(game, &dir) };
        }
        let mut out = Vec::new();
        if !modded && dir.join("BepInEx").is_dir() {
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
                let me3 = self.me3(s).context("me3 isn't installed. Uniger needs it to load mods for this game. Install it in Settings.")?;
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

    fn holding(&self, game: GameId) -> PathBuf {
        self.folders.data.join("holding").join(game.slug())
    }

    /// Looks for mods that were installed in the game folder by hand.
    pub fn installed_mods(&self, game: GameId) -> Result<InstalledView> {
        let s = self.lock();
        game.souls()?;
        let mut held = holding::list(&self.holding(game))?;
        let Some(dir) = self.game_folder(&s, game) else {
            return Ok(InstalledView { held, ..Default::default() });
        };
        held.extend(holding::list(&vanilla::set_aside(&dir))?);
        let scan = installed::scan(game, &dir)?;
        Ok(InstalledView { found: scan.found, left: scan.left, held })
    }

    /// Turns mods from the game folder into a new profile. They are copied and
    /// checked first, and the originals are then moved to a holding folder.
    /// Returns what the player still has to do.
    pub fn import_installed(
        &self,
        game: GameId,
        name: &str,
        ids: &[String],
        progress: Progress,
    ) -> Result<Vec<String>> {
        let s = self.lock();
        game.souls()?;
        self.ensure_closed(game)?;
        let install = self.need_game_folder(&s, game)?;
        let mut chosen = installed::scan(game, &install)?.found;
        chosen.retain(|f| ids.contains(&f.id));
        if chosen.len() != ids.len() {
            bail!("The game folder has changed. Look through the list again.");
        }
        if !chosen.iter().any(|f| f.kind != FoundKind::Loader) {
            bail!("Choose at least one mod.");
        }
        let target = self.new_profile_dir(&s, game, name)?;
        Saves::new(game, &self.folders.app_data, &self.backups())?
            .backup("Before moving mods out of the game folder", false)?;

        let staging = tempfile::Builder::new()
            .prefix(".importing-")
            .tempdir_in(target.parent().context("profile has no folder")?)?;
        let dir = staging.path().join("profile");
        let mut profile = SoulsProfile::create(&dir, name)?;
        let mut out = Vec::new();
        for (i, item) in chosen.iter().enumerate() {
            progress(&format!("Copying {}", item.name), i, chosen.len());
            if item.kind == FoundKind::Loader {
                for file in &item.files {
                    out.push((file.clone(), sha256_file(&install.join(file))?));
                }
                continue;
            }
            let files = item
                .files
                .iter()
                .chain(&item.stay)
                .map(|f| Ok(f.strip_prefix(&item.base)?.to_path_buf()))
                .collect::<Result<Vec<_>>>()?;
            let from = install.join(&item.base);
            let hashes =
                profile.add_found(&dir, &from, &files, &item.name, item.parts.clone(), item.enabled)?;
            // `files` come first, so the ones that stay fall off the end.
            out.extend(item.files.iter().cloned().zip(hashes));
        }
        fs::rename(&dir, &target).context("The new profile's folder couldn't be created.")?;
        progress("Moving the originals", chosen.len(), chosen.len());
        if !out.is_empty()
            && let Err(e) =
                holding::take_out(&self.holding(game), now_millis(), Some(name), &install, &out, None)
        {
            let _ = fs::remove_dir_all(&target);
            return Err(e);
        }
        let mut notes = Vec::new();
        if let Some(data) = chosen.iter().find(|f| f.kind == FoundKind::GameData) {
            notes.push(format!(
                "The modded {} is still in the game folder. In Steam, use Verify integrity of game files to get the original back.",
                data.name
            ));
        }
        Ok(notes)
    }

    /// The folder that holds `id`: Uniger's own, or the one beside the game.
    fn holder_of(&self, s: &Settings, game: GameId, id: &str) -> Result<PathBuf> {
        if let Some(dir) = self.game_folder(s, game) {
            let beside = vanilla::set_aside(&dir);
            if holding::list(&beside)?.iter().any(|h| h.id == id) {
                return Ok(beside);
            }
        }
        Ok(self.holding(game))
    }

    /// Moves files that were taken out back into the game folder.
    pub fn put_back(&self, game: GameId, id: &str) -> Result<Vec<String>> {
        let s = self.lock();
        self.ensure_closed(game)?;
        holding::put_back(&self.holder_of(&s, game, id)?, id)
    }

    /// Deletes files that were taken out.
    pub fn discard_held(&self, game: GameId, id: &str) -> Result<()> {
        let s = self.lock();
        holding::discard(&self.holder_of(&s, game, id)?, id)
    }

    // ---- The vanilla switch ----------------------------------------------------

    pub fn vanilla_view(&self, game: GameId) -> Result<VanillaView> {
        let s = self.lock();
        game.souls()?;
        let Some(dir) = self.game_folder(&s, game) else { return Ok(VanillaView::default()) };
        let groups = vanilla::plan(game, &dir)?.groups;
        // What the switch will deal with isn't worth a warning.
        let left = if groups.is_empty() { souls::leftovers(game, &dir)? } else { Vec::new() };
        Ok(VanillaView { groups, held: holding::list(&vanilla::set_aside(&dir))?, left })
    }

    /// Moves everything that isn't the game's own out of the game folder and
    /// switches to vanilla. Returns notes for the player.
    pub fn make_vanilla(&self, game: GameId, progress: Progress) -> Result<Vec<String>> {
        let mut s = self.lock();
        game.souls()?;
        self.ensure_closed(game)?;
        let install = self.need_game_folder(&s, game)?;
        let plan = vanilla::plan(game, &install)?;
        let mut files = Vec::new();
        for (i, file) in plan.files.iter().enumerate() {
            progress("Checking your mods", i, plan.files.len());
            files.push((file.clone(), sha256_file(&install.join(file))?));
        }
        let stand_in = plan.stand_in.map(|(from, to)| {
            let sha256 = files.iter().find(|(f, _)| *f == from).map(|(_, h)| h.clone()).unwrap_or_default();
            StandIn { from: slashed(&from), to: slashed(&to), sha256 }
        });
        // This also backs up the saves.
        let before = s.active(game).map(String::from);
        let mut notes = self.apply(&mut s, game, None)?;
        if before.is_some() {
            s.state.entry(game).or_default().return_to = before;
            self.store(&s)?;
        }
        if !files.is_empty() {
            progress("Setting your mods aside", files.len(), files.len());
            holding::take_out(&vanilla::set_aside(&install), now_millis(), None, &install, &files, stand_in)?;
        }
        notes.extend(souls::leftovers(game, &install)?);
        Ok(notes)
    }

    /// Undoes [`Self::make_vanilla`], including the switch to vanilla.
    pub fn undo_vanilla(&self, game: GameId) -> Result<Vec<String>> {
        let mut s = self.lock();
        self.ensure_closed(game)?;
        let root = vanilla::set_aside(&self.need_game_folder(&s, game)?);
        Saves::new(game, &self.folders.app_data, &self.backups())?
            .backup("Before putting mods back", true)?;
        let mut notes = Vec::new();
        // Newest first, so a file that was set aside twice comes back as it last was.
        for held in holding::list(&root)? {
            notes.extend(holding::put_back(&root, &held.id)?);
        }
        let back = s.state.entry(game).or_default().return_to.take();
        let profiles = Self::profile_names(&self.profiles_root(&s, game))?;
        match back.filter(|b| s.active(game).is_none() && profiles.contains(b)) {
            Some(back) => notes.extend(self.apply(&mut s, game, Some(&back))?),
            None => self.store(&s)?,
        }
        Ok(notes)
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
            // A copy is a separate profile, so it doesn't follow a shared one.
            for rel in walk_files(&source)?.into_iter().filter(|f| f != Path::new(LINK_FILE)) {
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

    /// The mod list, refreshed if it lacks any of these versions, and the mods
    /// that are missing even then.
    fn index_for(&self, mods: &[SharedMod], progress: Progress) -> Result<(Arc<Index>, Vec<String>)> {
        let missing = |index: &Index| -> Vec<String> {
            mods.iter()
                .filter(|m| index.version(&m.name, m.version).is_none())
                .map(|m| format!("{} {}", m.name, m.version))
                .collect()
        };
        let mut index = self.need_index(progress)?;
        if !missing(&index).is_empty() {
            index = self.refresh_index(progress)?;
        }
        let gone = missing(&index);
        Ok((index, gone))
    }

    pub fn describe_shared(&self, shared: &SharedProfile, progress: Progress) -> Result<SharedView> {
        let (_, unavailable) = self.index_for(&shared.mods, progress)?;
        Ok(SharedView {
            name: shared.name.clone(),
            mods: shared.mods.clone(),
            unavailable,
            settings_files: shared.configs.len(),
        })
    }

    /// Creates a profile from a shared one, leaving out mods that are gone.
    pub fn import_shared(&self, shared: &SharedProfile, name: &str, progress: Progress) -> Result<()> {
        self.import(shared, name, None, progress)
    }

    fn import(
        &self,
        shared: &SharedProfile,
        name: &str,
        link: Option<&Link>,
        progress: Progress,
    ) -> Result<()> {
        let (index, _) = self.index_for(&shared.mods, progress)?;
        let s = self.lock();
        let mods: Vec<SharedMod> =
            shared.mods.iter().filter(|m| index.version(&m.name, m.version).is_some()).cloned().collect();
        self.build_profile(&s, name, |dir| {
            r2modman::write_mods(dir, &[])?;
            ror2::install(dir, &mods, &index, &self.client, progress)?;
            ror2::write_configs(dir, &shared.configs)?;
            link.map_or(Ok(()), |link| link.save(dir))
        })
    }

    // ---- Keeping profiles the same as a friend's ---------------------------------

    /// Connects the GitHub account that shared profiles are stored under.
    pub fn connect_github(&self, token: &str) -> Result<()> {
        let login = self.gists.connect(token)?;
        let mut s = self.lock();
        s.github = Some(login);
        self.store(&s)
    }

    pub fn disconnect_github(&self) -> Result<()> {
        self.gists.disconnect()?;
        let mut s = self.lock();
        s.github = None;
        self.store(&s)
    }

    fn remember(&self, gist: &str, result: Result<Arc<Pack>, String>) -> Check {
        let check = Check { at: now_millis(), result };
        self.checks.lock().unwrap_or_else(|e| e.into_inner()).insert(gist.to_string(), check.clone());
        check
    }

    /// The shared profile, from memory if it was read recently.
    fn check(&self, gist: &str, fresh: bool) -> Check {
        let known = self.checks.lock().unwrap_or_else(|e| e.into_inner()).get(gist).cloned();
        if let Some(known) = known
            && !fresh
            && now_millis().saturating_sub(known.at) < RECHECK.as_millis() as u64
        {
            return known;
        }
        let pack = self.gists.fetch(gist).and_then(|text| sync::decode(&text));
        self.remember(gist, pack.map(Arc::new).map_err(|e| format!("{e:#}")))
    }

    fn linked(&self, s: &Settings, game: GameId, profile: &str) -> Result<(PathBuf, Option<Link>)> {
        let dir = self.profile_dir(s, game, profile)?;
        let link = Link::load(&dir)?;
        Ok((dir, link))
    }

    /// What publishing this profile would store.
    fn pack_text(dir: &Path, game: GameId, profile: &str) -> Result<String> {
        if game.info().souls.is_some() {
            let mods = SoulsProfile::load(dir)?.mods.into_iter().map(PackMod::from).collect();
            sync::encode_souls(game, profile, mods)
        } else {
            sync::encode_unity(game, profile, &r2modman::export_r2z(dir, profile)?)
        }
    }

    /// How a profile compares to the shared one, or `None` if it isn't linked.
    pub fn sync_status(&self, game: GameId, profile: &str, fresh: bool) -> Result<Option<SyncView>> {
        // The download happens before taking the lock, so it can't hold up the window.
        let Some(link) = self.linked(&self.lock(), game, profile)?.1 else { return Ok(None) };
        let check = self.check(&link.gist, fresh);
        let s = self.lock();
        let (dir, Some(link)) = self.linked(&s, game, profile)? else { return Ok(None) };
        let mut view = SyncView {
            role: link.role,
            link: gist::link(&link.gist),
            checked_at: check.at,
            error: None,
            unpublished: false,
            changes: Vec::new(),
            settings_files: 0,
        };
        let pack = match check.result {
            Ok(pack) if pack.game == game => pack,
            Ok(_) => {
                view.error = Some("The shared profile is now for another game.".into());
                return Ok(Some(view));
            }
            Err(error) => {
                view.error = Some(error);
                return Ok(Some(view));
            }
        };
        if link.role == Role::Manager {
            let mine = sync::decode(&Self::pack_text(&dir, game, profile)?)?;
            view.unpublished = match (&mine.content, &pack.content) {
                // The name can change without anyone needing an update.
                (Content::Unity(a), Content::Unity(b)) => (&a.mods, &a.configs) != (&b.mods, &b.configs),
                (a, b) => a != b,
            };
            return Ok(Some(view));
        }
        match &pack.content {
            Content::Unity(shared) => {
                let mine = r2modman::read_mods(&dir)?;
                view.changes = sync::compare_unity(shared, &mine, |name| ror2::is_loader(&dir, name));
                view.settings_files = sync::changed_settings(shared, &link).len();
            }
            Content::Souls(mods) => view.changes = sync::compare_souls(mods, &SoulsProfile::load(&dir)?.mods),
        }
        Ok(Some(view))
    }

    /// Shares a profile for the first time, or publishes its changes, and
    /// returns the link for friends.
    pub fn publish(&self, game: GameId, profile: &str) -> Result<String> {
        // Held throughout, so the profile can't change or be published twice meanwhile.
        let s = self.lock();
        let (dir, link) = self.linked(&s, game, profile)?;
        let text = Self::pack_text(&dir, game, profile)?;
        let gist = match link {
            Some(link) if link.role == Role::Member => {
                bail!("This profile follows someone else's. Stop syncing it before sharing it yourself.")
            }
            Some(link) => {
                self.gists.update(&link.gist, &text)?;
                link.gist
            }
            None => {
                let gist = self.gists.create(&text)?;
                Link { gist: gist.clone(), role: Role::Manager, settings: BTreeMap::new() }.save(&dir)?;
                gist
            }
        };
        self.remember(&gist, Ok(Arc::new(sync::decode(&text)?)));
        Ok(gist::link(&gist))
    }

    /// Stops following a shared profile, or stops sharing it, which deletes it
    /// from GitHub. The profile itself stays as it is.
    pub fn stop_sync(&self, game: GameId, profile: &str) -> Result<()> {
        let s = self.lock();
        let (dir, Some(link)) = self.linked(&s, game, profile)? else { return Ok(()) };
        if link.role == Role::Manager {
            self.gists.delete(&link.gist)?;
        }
        Link::remove(&dir)
    }

    pub fn preview_sync(&self, link: &str) -> Result<SyncPreview> {
        let pack = self.check(&gist::parse_link(link)?, true).result.map_err(anyhow::Error::msg)?;
        let off = |on: bool| if on { "" } else { " (off)" };
        let (mods, settings_files) = match &pack.content {
            Content::Unity(p) => (
                p.mods.iter().map(|m| format!("{} {}{}", m.name, m.version, off(m.enabled))).collect(),
                p.configs.len(),
            ),
            Content::Souls(mods) => {
                (mods.iter().map(|m| format!("{}{}", m.name, off(m.enabled))).collect(), 0)
            }
        };
        Ok(SyncPreview { game: pack.game, name: pack.name.clone(), mods, settings_files })
    }

    /// Creates a profile that follows the one [`Self::preview_sync`] showed.
    pub fn join_sync(&self, link: &str, name: &str, progress: Progress) -> Result<()> {
        let gist = gist::parse_link(link)?;
        let pack = self.check(&gist, false).result.map_err(anyhow::Error::msg)?;
        let mut link = Link { gist, role: Role::Member, settings: BTreeMap::new() };
        match &pack.content {
            Content::Unity(shared) => {
                link.settings = sync::settings_hashes(shared);
                self.import(shared, name, Some(&link), progress)
            }
            Content::Souls(_) => {
                self.create_profile(pack.game, name)?;
                link.save(&self.profile_folder(pack.game, name)?)
            }
        }
    }

    /// Makes a profile match the shared one, as far as that works without
    /// downloads from Nexus Mods. Returns what the player should know.
    pub fn update_from_shared(&self, game: GameId, profile: &str, progress: Progress) -> Result<Vec<String>> {
        let (_, Some(link)) = self.linked(&self.lock(), game, profile)? else {
            bail!("This profile isn't synced with anyone.");
        };
        if link.role == Role::Manager {
            bail!("You manage this profile, so there is nothing to update it from.");
        }
        let pack = self.check(&link.gist, false).result.map_err(anyhow::Error::msg)?;
        if pack.game != game {
            bail!("The shared profile is now for another game.");
        }
        let shared = match &pack.content {
            Content::Souls(mods) => {
                self.edit_souls(game, profile, |p, dir| {
                    sync::apply_souls(mods, p);
                    p.save(dir)
                })?;
                return Ok(Vec::new());
            }
            Content::Unity(shared) => shared,
        };
        let (index, gone) = self.index_for(&shared.mods, progress)?;
        let s = self.lock();
        self.ensure_closed(game)?;
        let (dir, Some(mut link)) = self.linked(&s, game, profile)? else {
            bail!("This profile isn't synced with anyone.");
        };
        let mine = r2modman::read_mods(&dir)?;
        let installed: Vec<SharedMod> = shared
            .mods
            .iter()
            .filter(|w| !mine.iter().any(|m| m.name == w.name && m.version_number == w.version))
            .filter(|w| index.version(&w.name, w.version).is_some())
            .cloned()
            .collect();
        ror2::install(&dir, &installed, &index, &self.client, progress)?;
        for have in &mine {
            match shared.mods.iter().find(|w| w.name == have.name) {
                None => ror2::uninstall(&dir, &have.name)?,
                Some(want)
                    if want.version == have.version_number
                        && want.enabled != have.enabled
                        && !ror2::is_loader(&dir, &have.name) =>
                {
                    ror2::set_enabled(&dir, &have.name, want.enabled)?
                }
                Some(_) => {}
            }
        }
        let mut settings = sync::changed_settings(shared, &link);
        if !installed.is_empty() {
            // Installing a mod resets the settings files in its own folder.
            settings.extend(
                shared.configs.iter().filter(|(path, _)| !path.starts_with("BepInEx/config")).cloned(),
            );
        }
        ror2::write_configs(&dir, &settings)?;
        link.settings = sync::settings_hashes(shared);
        link.save(&dir)?;
        Ok(if gone.is_empty() {
            Vec::new()
        } else {
            vec![format!(
                "Not on Thunderstore anymore, so ask the manager to replace them: {}",
                gone.join(", ")
            )]
        })
    }

    /// The folder to show the player for a profile.
    pub fn profile_folder(&self, game: GameId, name: &str) -> Result<PathBuf> {
        self.profile_dir(&self.lock(), game, name)
    }
}
