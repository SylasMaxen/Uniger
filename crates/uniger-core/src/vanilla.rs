//! Works out what has to leave an Elden Ring or Dark Souls III folder to make
//! the game vanilla. This only looks; [`crate::holding`] does the moving.
//!
//! Nothing has to be understood well enough to load it elsewhere, unlike in
//! [`crate::installed`], because everything goes back the way it was.

use crate::fsutil::slashed;
use crate::games::GameId;
use crate::installed::{FoundKind, Scan, has_dll_ending, key, look, lower};
use crate::souls::{GUARD, PROXY_DLLS, is_fake_guard};
use anyhow::Result;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

/// Files that belong together, as shown to the player.
#[derive(Debug, Serialize)]
pub struct Group {
    pub name: String,
    pub files: usize,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub groups: Vec<Group>,
    /// Relative to the install folder, like all paths here.
    pub files: Vec<PathBuf>,
    /// The game's own file under the name a mod gave it, and its real name.
    pub stand_in: Option<(PathBuf, PathBuf)>,
}

/// Where the files go. It is beside the `Game` folder and so on the same drive,
/// where moving even a large mod takes no time or space.
pub fn set_aside(install: &Path) -> PathBuf {
    install.join("Uniger set aside")
}

impl Plan {
    /// Adds the files that aren't in the plan yet.
    fn add(&mut self, scan: &mut Scan, name: &str, files: Vec<PathBuf>) {
        let new: Vec<_> =
            files.into_iter().filter(|f| scan.is_file(f) && scan.claimed.insert(key(f))).collect();
        if !new.is_empty() {
            self.groups.push(Group { name: name.into(), files: new.len() });
            self.files.extend(new);
        }
    }
}

/// The files among `entries` that `wanted` picks by lowercase name, and all
/// files in the folders it picks.
fn pick(scan: &Scan, entries: &[PathBuf], wanted: impl Fn(&str) -> bool) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for path in entries.iter().filter(|p| wanted(&lower(p))) {
        if scan.is_dir(path) {
            out.extend(scan.walk(path)?);
        } else {
            out.push(path.clone());
        }
    }
    Ok(out)
}

/// The anti-cheat toggler turns mods off by putting "_" before their names.
fn is_proxy(name: &str) -> bool {
    PROXY_DLLS.contains(&name.strip_prefix('_').unwrap_or(name))
}

/// Whether a library names ReShade's author, as its version details do.
fn is_reshade(file: &Path) -> bool {
    let name: Vec<u8> = "crosire".encode_utf16().flat_map(u16::to_le_bytes).collect();
    fs::read(file).is_ok_and(|bytes| bytes.windows(name.len()).any(|w| w == name))
}

/// Looks through the game's install folder.
pub fn plan(game: GameId, install: &Path) -> Result<Plan> {
    let mut plan = Plan::default();
    let mut scan = look(game, install)?;
    for found in std::mem::take(&mut scan.out.found) {
        // The game needs its data file, and Uniger can't tell whether it's modded.
        if found.kind != FoundKind::GameData {
            for file in &found.files {
                scan.claimed.remove(&key(file));
            }
            plan.add(&mut scan, &found.name, [found.files, found.stay].concat());
        }
    }
    let dir = Path::new("Game");
    let entries = scan.entries(dir);

    let mut reshade: Vec<PathBuf> = entries
        .iter()
        .filter(|p| is_proxy(&lower(p)) && scan.is_file(p) && is_reshade(&install.join(p)))
        .cloned()
        .collect();
    reshade.extend(pick(&scan, &entries, |n| n.starts_with("reshade"))?);
    if !reshade.is_empty() {
        // Presets can have any name, but always list their effects.
        let is_preset = |p: &&PathBuf| {
            lower(p).ends_with(".ini")
                && scan.is_file(p)
                && scan.text(p).is_some_and(|t| t.lines().any(|l| l.starts_with("Techniques=")))
        };
        reshade.extend(entries.iter().filter(is_preset).cloned());
        reshade.extend(pick(&scan, &entries, |n| n.ends_with(".addon") || n.ends_with(".addon64"))?);
    }
    plan.add(&mut scan, "ReShade", reshade);

    let mut toggler = pick(&scan, &entries, |n| {
        n.starts_with("anti_cheat_toggler_")
            || ["toggle_anti_cheat.exe", "start_game_in_offline_mode.exe"].contains(&n)
    })?;
    if !toggler.is_empty() {
        toggler.extend(pick(&scan, &entries, |n| {
            ["winhttp.dll", "steam_appid.txt"].contains(&n.strip_prefix('_').unwrap_or(n))
        })?);
    }
    if game.souls()?.has_anti_cheat {
        let (guard, original) = (dir.join(GUARD), dir.join(format!("{GUARD}.original")));
        let fake = |p: &Path| is_fake_guard(game, install, &install.join(p));
        let guard_is_real = scan.is_file(&guard) && !fake(&guard)?;
        if scan.is_file(&original) {
            if guard_is_real {
                // Left over from before a game update, which brought a newer one.
                toggler.push(original);
            } else if !fake(&original)? {
                toggler.extend([guard.clone(), original.clone()]);
                plan.stand_in = Some((original, guard));
            }
        }
    }
    plan.add(&mut scan, "Anti-cheat toggler", toggler);

    let seamless = pick(&scan, &entries, |n| n.contains("seamlesscoop") || n.starts_with("ersc"))?;
    plan.add(&mut scan, "Seamless Co-op", seamless);

    let mut other = pick(&scan, &entries, |n| {
        is_proxy(n)
            || n.starts_with("modengine")
            || ["mod", "config_eldenring.toml", "config_darksouls3.toml", "me3_mod_host.dll"].contains(&n)
    })?;
    let mods = dir.join("mods");
    if scan.is_dir(&mods) {
        other.extend(scan.entries(&mods).into_iter().filter(|p| has_dll_ending(p)));
    }
    other.retain(|p| !scan.claimed.contains(&key(p)));
    // These are unknown, so their names say more than a common one would.
    let names: Vec<String> =
        other.iter().take(3).map(|p| slashed(p.strip_prefix(dir).unwrap_or(p))).collect();
    let more = if other.len() > names.len() { " and more" } else { "" };
    plan.add(&mut scan, &format!("Other mod files ({}{more})", names.join(", ")), other);
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install(files: &[(&str, &str)]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = tmp.path().join("Game").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        tmp
    }

    const OWN: [(&str, &str); 6] = [
        ("eldenring.exe", "the game"),
        ("regulation.bin", "data"),
        ("steam_api64.dll", "steam"),
        ("oo2core_6_win64.dll", "oodle"),
        ("movie/a.bk2", "film"),
        ("EasyAntiCheat/settings.json", "{}"),
    ];

    fn names(plan: &Plan) -> Vec<&str> {
        plan.groups.iter().map(|g| g.name.as_str()).collect()
    }

    #[test]
    fn the_games_own_files_stay() {
        let tmp = install(&[&OWN[..], &[(GUARD, "guard"), ("chr/c.dcx", "unpacked")]].concat());
        let plan = plan(GameId::EldenRing, tmp.path()).unwrap();
        assert!(plan.files.is_empty() && plan.groups.is_empty());
    }

    #[test]
    fn an_outdated_original_never_replaces_a_newer_guard() {
        let mods = [(GUARD, "newer guard"), ("start_protected_game.exe.original", "guard")];
        let tmp = install(&[&OWN[..], &mods].concat());
        let plan = plan(GameId::EldenRing, tmp.path()).unwrap();
        assert!(plan.stand_in.is_none());
        assert_eq!(plan.files, [Path::new("Game/start_protected_game.exe.original")]);
    }

    #[test]
    fn the_original_guard_returns_when_the_current_one_is_fake() {
        for fake in ["the game", "toggler", "older EldenRingEacToggler build"] {
            let mods = [
                (GUARD, fake),
                ("start_protected_game.exe.original", "guard"),
                ("toggle_anti_cheat.exe", "toggler"),
            ];
            let tmp = install(&[&OWN[..], &mods].concat());
            let plan = plan(GameId::EldenRing, tmp.path()).unwrap();
            assert!(plan.stand_in.is_some() && plan.files.len() == 3, "{fake}");
        }
        // Without a real one to go back to, nothing is touched.
        let mods = [(GUARD, "the game"), ("start_protected_game.exe.original", "the game")];
        let tmp = install(&[&OWN[..], &mods].concat());
        let plan = plan(GameId::EldenRing, tmp.path()).unwrap();
        assert!(plan.files.is_empty() && plan.stand_in.is_none());
    }

    #[test]
    fn other_setups_are_found_too() {
        let mods = [
            (GUARD, "guard"),
            ("dinput8.dll", "loader"),
            ("mod_loader_config.ini", "[loadorder]\n"),
            ("mods/Pause.dll", "x"),
            ("mods/Pause/keys.ini", "x"),
            ("SeamlessCoop/ersc.dll", "x"),
            ("ersc_launcher.exe", "x"),
            ("_version.dll", "turned off"),
            ("mod/parts/a.dcx", "x"),
        ];
        let tmp = install(&[&OWN[..], &mods].concat());
        let plan = plan(GameId::EldenRing, tmp.path()).unwrap();
        let other = "Other mod files (_version.dll, mod/parts/a.dcx)";
        assert_eq!(names(&plan), ["Pause", "Elden Mod Loader", "Seamless Co-op", other]);
        assert_eq!(plan.files.len(), mods.len() - 1);
    }
}
