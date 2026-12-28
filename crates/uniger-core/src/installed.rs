//! Finds mods that were installed by hand in an Elden Ring or Dark Souls III
//! folder. This only looks; [`crate::holding`] does the moving.
//!
//! Only setups whose files can be told apart from the game's own are offered.
//! Everything else is listed with the reason it stays.

use crate::fsutil::{safe_relative, slashed, walk_files};
use crate::games::GameId;
use crate::souls::{ASSET_FOLDERS, Part, PartKind, STOCK_FOLDERS};
use anyhow::Result;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FoundKind {
    /// A folder of replacement game files.
    Assets,
    /// A program that runs inside the game.
    Dll,
    /// An old mod loader. It is moved out but not added to the profile.
    Loader,
    /// A game file that may have been replaced. It is copied, never moved.
    GameData,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub id: String,
    pub name: String,
    pub kind: FoundKind,
    pub detail: String,
    pub bytes: u64,
    /// Whether to suggest moving it.
    pub ticked: bool,
    /// Whether the old loader had it turned on.
    #[serde(skip)]
    pub enabled: bool,
    /// The folder that becomes the mod's folder. All paths here are relative to
    /// the game's install folder.
    #[serde(skip)]
    pub base: PathBuf,
    /// Files to copy into the profile and then move out.
    #[serde(skip)]
    pub files: Vec<PathBuf>,
    /// Files to copy into the profile that also stay where they are.
    #[serde(skip)]
    pub stay: Vec<PathBuf>,
    #[serde(skip)]
    pub parts: Vec<Part>,
}

/// Something that stays in the game folder, and why.
#[derive(Debug, Clone, Serialize)]
pub struct Left {
    pub what: String,
    pub why: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Installed {
    pub found: Vec<Found>,
    pub left: Vec<Left>,
}

pub(crate) struct Scan<'a> {
    install: &'a Path,
    pub(crate) out: Installed,
    /// Lowercase paths that already belong to something found.
    pub(crate) claimed: BTreeSet<String>,
}

pub(crate) fn key(path: &Path) -> String {
    slashed(path).to_lowercase()
}

pub(crate) fn lower(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}

pub(crate) fn has_dll_ending(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll"))
}

/// Seamless Co-op keeps its own launcher and save.
fn is_seamless(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str().eq_ignore_ascii_case("SeamlessCoop"))
        || lower(path).starts_with("ersc")
}

/// `key = value` lines, with lowercase keys. Sections don't matter for the
/// few keys that are read.
fn ini(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.starts_with([';', '#', '[']))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().trim_matches('"').to_string()))
        .collect()
}

fn ini_value<'a>(ini: &'a [(String, String)], key: &str) -> Option<&'a str> {
    ini.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

impl Scan<'_> {
    pub(crate) fn text(&self, rel: &Path) -> Option<String> {
        let bytes = fs::read(self.install.join(rel)).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        Some(text.trim_start_matches('\u{feff}').to_string())
    }

    pub(crate) fn is_file(&self, rel: &Path) -> bool {
        fs::symlink_metadata(self.install.join(rel)).is_ok_and(|m| m.is_file())
    }

    /// Whether this is a folder that isn't reached through a link, which could
    /// lead out of the game folder.
    pub(crate) fn is_dir(&self, rel: &Path) -> bool {
        rel.ancestors()
            .filter(|a| !a.as_os_str().is_empty())
            .all(|a| fs::symlink_metadata(self.install.join(a)).is_ok_and(|m| m.is_dir()))
    }

    /// The files and folders directly in `rel`, sorted.
    pub(crate) fn entries(&self, rel: &Path) -> Vec<PathBuf> {
        let Ok(dir) = fs::read_dir(self.install.join(rel)) else { return Vec::new() };
        let mut out: Vec<_> = dir.flatten().map(|e| rel.join(e.file_name())).collect();
        out.sort_by_key(|p| key(p));
        out
    }

    pub(crate) fn walk(&self, rel: &Path) -> Result<Vec<PathBuf>> {
        Ok(walk_files(&self.install.join(rel))?.into_iter().map(|f| rel.join(f)).collect())
    }

    fn leave(&mut self, what: impl Into<String>, why: &str) {
        self.out.left.push(Left { what: what.into(), why: why.into() });
    }

    fn add(&mut self, mut item: Found) {
        item.files.retain(|f| self.claimed.insert(key(f)));
        if item.files.is_empty() && item.stay.is_empty() {
            return;
        }
        let size = |f: &PathBuf| fs::metadata(self.install.join(f)).map(|m| m.len()).unwrap_or(0);
        item.bytes = item.files.iter().chain(&item.stay).map(size).sum();
        self.out.found.push(item);
    }

    /// Resolves a path from a loader's settings to one inside the game folder.
    fn resolve(&self, root: &Path, raw: &str) -> Option<PathBuf> {
        let (raw, install) = (raw.replace('\\', "/"), slashed_raw(self.install));
        let inside = raw.get(..install.len()).is_some_and(|p| p.eq_ignore_ascii_case(&install));
        match raw[if inside { install.len() } else { 0 }..].strip_prefix('/') {
            Some(rest) if inside => safe_relative(rest).ok(),
            _ => Some(root.join(safe_relative(&raw).ok()?)),
        }
    }

    /// Adds a folder that a loader reads replacement game files from.
    fn add_assets(&mut self, root: &Path, raw: &str, name: &str, enabled: bool, loader: &str) -> Result<()> {
        let Some(dir) = self.resolve(root, raw) else {
            self.leave(
                raw,
                &format!(
                    "{loader} loads this from outside the game folder. Use Add a folder in a profile instead."
                ),
            );
            return Ok(());
        };
        let names: Vec<String> =
            dir.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
        // Never take the game folder itself, or a folder the game may own.
        let is_game = names[0] == "game" && names.get(1).is_none_or(|n| ASSET_FOLDERS.contains(&n.as_str()));
        if is_game {
            self.leave(slashed(&dir), &format!("{loader} loads this, but it may hold the game's own files."));
            return Ok(());
        }
        if !self.is_dir(&dir) {
            return Ok(());
        }
        let folder = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let name = if name.is_empty() || name.eq_ignore_ascii_case("default") { &folder } else { name };
        self.add(Found {
            id: slashed(&dir),
            name: name.to_string(),
            kind: FoundKind::Assets,
            detail: format!("Game files from {}", slashed(&dir)),
            bytes: 0,
            ticked: true,
            enabled,
            files: self.walk(&dir)?,
            stay: Vec::new(),
            parts: vec![Part { kind: PartKind::Assets, path: String::new(), enabled: true }],
            base: dir,
        });
        Ok(())
    }

    fn add_dll(&mut self, dll: PathBuf, files: Vec<PathBuf>, stay: Vec<PathBuf>) {
        let name = dll.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut detail = format!("Runs code: {}", slashed(&dll));
        if !stay.is_empty() {
            detail += ". Its settings also stay in Game/mods, because some mods only look there.";
        }
        self.add(Found {
            id: slashed(&dll),
            name: dll.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
            kind: FoundKind::Dll,
            detail,
            bytes: 0,
            ticked: true,
            enabled: true,
            base: dll.parent().unwrap_or(Path::new("")).to_path_buf(),
            files,
            stay,
            parts: vec![Part { kind: PartKind::Dll, path: name, enabled: true }],
        });
    }

    fn add_loader(&mut self, name: &str, ticked: bool, detail: &str, files: Vec<PathBuf>) {
        self.add(Found {
            id: format!("loader: {name}"),
            name: name.into(),
            kind: FoundKind::Loader,
            detail: detail.into(),
            bytes: 0,
            ticked,
            enabled: false,
            base: PathBuf::new(),
            files: files.into_iter().filter(|f| self.is_file(f)).collect(),
            stay: Vec::new(),
            parts: Vec::new(),
        });
    }

    /// Files beside a .dll that carry its name: `x.ini`, or anything in `x/`.
    fn companions(&self, dll: &Path) -> Result<Vec<PathBuf>> {
        let stem = dll.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
        let mut out = Vec::new();
        for path in self.entries(dll.parent().unwrap_or(Path::new(""))) {
            if self.is_dir(&path) && lower(&path) == stem {
                out.extend(self.walk(&path)?);
            } else if self.is_file(&path)
                && !has_dll_ending(&path)
                && lower(&path).strip_prefix(&stem).is_some_and(|rest| rest.starts_with('.'))
            {
                out.push(path);
            }
        }
        Ok(out)
    }

    /// Elden Mod Loader starts every .dll directly in `Game/mods`.
    fn elden_mod_loader(&mut self) -> Result<()> {
        let folder = Path::new("Game/mods");
        let config = self.text(Path::new("Game/mod_loader_config.ini")).map(|t| ini(&t)).unwrap_or_default();
        let dlls = if self.is_dir(folder) { self.entries(folder) } else { Vec::new() };
        let mut order = Vec::new();
        for dll in dlls.into_iter().filter(|p| has_dll_ending(p) && self.is_file(p)) {
            if is_seamless(&dll) {
                continue;
            }
            let stem = dll.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
            let number = |text: &str| text.trim().parse::<i64>().ok();
            let position = ini_value(&config, &stem)
                .or_else(|| ini_value(&config, &format!("{stem}.dll")))
                .and_then(number)
                .or_else(|| number(self.text(&dll.with_extension("").join("load.txt"))?.lines().next()?));
            order.push((position.unwrap_or(i64::MAX), dll));
        }
        // Mods without a number load last, and the list is already in name order.
        order.sort_by_key(|(position, _)| *position);
        let used = !order.is_empty() || !config.is_empty();
        for (_, dll) in order {
            let stay = self.companions(&dll)?;
            self.add_dll(dll.clone(), vec![dll], stay);
        }
        if used && !self.is_file(Path::new("Game/modengine.ini")) {
            let files = ["dinput8.dll", "_dinput8.dll", "mod_loader_config.ini", "mod_loader_log.txt"];
            self.add_loader(
                "Elden Mod Loader",
                true,
                "Old mod loader. me3 replaces it, and running both can crash the game.",
                files.map(|f| Path::new("Game").join(f)).to_vec(),
            );
        }
        Ok(())
    }

    /// The first Mod Engine, for Dark Souls III.
    fn mod_engine_1(&mut self) -> Result<()> {
        let game = Path::new("Game");
        let Some(text) = self.text(&game.join("modengine.ini")) else { return Ok(()) };
        let config = ini(&text);
        if let Some(dir) = ini_value(&config, "modoverridedirectory") {
            let enabled = ini_value(&config, "usemodoverridedirectory") != Some("0");
            self.add_assets(game, dir.trim_start_matches(['\\', '/']), "", enabled, "Mod Engine")?;
        }
        if let Some(chained) = ini_value(&config, "chaindinput8dllpath").filter(|p| !p.is_empty()) {
            self.leave(chained, "Mod Engine started this as another loader. me3 can't do that.");
        }
        self.add_loader(
            "Mod Engine",
            true,
            "Old mod loader, which me3 replaces. It usually kept its own modded save. That save stays where it is, but the new profile starts from your normal one.",
            vec![game.join("dinput8.dll"), game.join("modengine.ini")],
        );
        Ok(())
    }

    /// Mod Engine 2 runs from any folder, so look in the likely ones.
    fn mod_engine_2(&mut self, me3_name: &str) -> Result<()> {
        let mut roots = vec![PathBuf::new(), PathBuf::from("Game")];
        for parent in [Path::new(""), Path::new("Game")] {
            roots.extend(
                self.entries(parent).into_iter().filter(|p| p != Path::new("Game") && self.is_dir(p)),
            );
        }
        for root in roots {
            let file = root.join(format!("config_{me3_name}.toml"));
            let Some(text) = self.text(&file) else { continue };
            let Ok(config) = text.parse::<toml::Table>() else {
                self.leave(
                    slashed(&file),
                    "This Mod Engine 2 file has a mistake in it, so its mods can't be read.",
                );
                continue;
            };
            let loader = config.get("extension").and_then(|e| e.get("mod_loader"));
            let on = |t: Option<&toml::Value>| {
                t.and_then(|t| t.get("enabled")).and_then(|e| e.as_bool()).unwrap_or(true)
            };
            let mods = loader.and_then(|l| l.get("mods")).and_then(|m| m.as_array());
            // Mod Engine 2 uses the first match for a file, and me3 the last.
            for entry in mods.into_iter().flatten().rev() {
                let text = |k: &str| entry.get(k).and_then(|v| v.as_str()).unwrap_or("");
                let enabled = on(loader) && on(Some(entry));
                self.add_assets(&root, text("path"), text("name"), enabled, "Mod Engine 2")?;
            }
            let mut seamless = false;
            let dlls =
                config.get("modengine").and_then(|m| m.get("external_dlls")).and_then(|d| d.as_array());
            for raw in dlls.into_iter().flatten().filter_map(|d| d.as_str()) {
                match self.resolve(&root, raw) {
                    _ if is_seamless(Path::new(&raw.replace('\\', "/"))) => seamless = true,
                    Some(dll) => self.mod_engine_2_dll(&root, dll)?,
                    None => self.leave(
                        raw,
                        "Mod Engine 2 loads this from outside the game folder. Use Add files in a profile instead.",
                    ),
                }
            }
            let mut files = vec![root.join("modengine2_launcher.exe"), file];
            files.extend(
                self.entries(&root)
                    .into_iter()
                    .filter(|p| lower(p).starts_with("launchmod_") && lower(p).ends_with(".bat")),
            );
            if self.is_dir(&root.join("modengine2")) {
                files.extend(self.walk(&root.join("modengine2"))?);
            }
            let detail = if seamless {
                "Old mod loader. It also starts Seamless Co-op, so it stays unless you tick it."
            } else {
                "Old mod loader. me3 replaces it."
            };
            let place =
                if root.as_os_str().is_empty() { "the install folder".into() } else { slashed(&root) };
            self.add_loader(&format!("Mod Engine 2 in {place}"), !seamless, detail, files);
        }
        Ok(())
    }

    fn mod_engine_2_dll(&mut self, root: &Path, dll: PathBuf) -> Result<()> {
        if !self.is_file(&dll) || !has_dll_ending(&dll) || !self.is_dir(dll.parent().unwrap_or(root)) {
            return Ok(());
        }
        if self.claimed.contains(&key(&dll)) {
            // It sits in a folder that is already being taken, so load it from there.
            if let Some((item, path)) = self
                .out
                .found
                .iter_mut()
                .filter(|f| f.kind == FoundKind::Assets)
                .find_map(|f| dll.strip_prefix(&f.base).ok().map(slashed).map(|p| (f, p)))
            {
                item.parts.push(Part { kind: PartKind::Dll, path, enabled: true });
            }
            return Ok(());
        }
        let parent = dll.parent().unwrap_or(Path::new("")).to_path_buf();
        let dlls = self.entries(&parent).iter().filter(|p| has_dll_ending(p)).count();
        // A .dll with a folder to itself owns the folder.
        let shared = [root, Path::new("Game"), Path::new("Game/mods")].iter().any(|r| key(r) == key(&parent));
        let mut files = vec![dll.clone()];
        if dlls == 1 && !shared {
            files.extend(self.walk(&parent)?.into_iter().filter(|f| *f != dll));
        } else {
            files.extend(self.companions(&dll)?);
        }
        self.add_dll(dll, files, Vec::new());
        Ok(())
    }

    fn everything_else(&mut self, game: GameId) {
        let dir = Path::new("Game");
        let entries = self.entries(dir);
        let loose: Vec<String> = entries
            .iter()
            .filter(|p| self.install.join(p).is_dir())
            .map(|p| lower(p))
            .filter(|n| ASSET_FOLDERS.contains(&n.as_str()) && !STOCK_FOLDERS.contains(&n.as_str()))
            .collect();
        if !loose.is_empty() {
            self.leave(
                format!("Loose game files in {}", loose.join(", ")),
                "These can be mods or the game's own files unpacked by a tool such as UXM. If you used UXM, press Restore in it.",
            );
        }
        for path in &entries {
            let name = lower(path);
            if name == "seamlesscoop" {
                self.leave("Seamless Co-op", "It has its own launcher and save. Keep using those.");
            } else if ["dinput8.dll", "winhttp.dll", "dxgi.dll"].contains(&name.as_str())
                && !self.claimed.contains(&key(path))
            {
                let why = if name == "dxgi.dll" {
                    "This often belongs to ReShade, which Uniger doesn't manage."
                } else {
                    "Uniger can't tell which mod this belongs to. It can crash the game together with me3."
                };
                self.leave(slashed(path), why);
            }
        }
        let data = if game == GameId::DarkSouls3 { "data0.bdt" } else { "regulation.bin" };
        if let Some(path) = entries.into_iter().find(|p| lower(p) == data && self.is_file(p)) {
            self.add(Found {
                id: slashed(&path),
                name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                kind: FoundKind::GameData,
                detail: "Every install has this file. Tick it only if you replaced it with a modded one."
                    .into(),
                bytes: 0,
                ticked: false,
                enabled: true,
                base: dir.to_path_buf(),
                files: Vec::new(),
                stay: vec![path],
                parts: vec![Part { kind: PartKind::Assets, path: String::new(), enabled: true }],
            });
        }
    }
}

fn slashed_raw(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_string()
}

/// Looks through the game's install folder.
pub fn scan(game: GameId, install: &Path) -> Result<Installed> {
    Ok(look(game, install)?.out)
}

pub(crate) fn look(game: GameId, install: &Path) -> Result<Scan<'_>> {
    let souls = game.souls()?;
    let mut scan = Scan { install, out: Installed::default(), claimed: BTreeSet::new() };
    scan.elden_mod_loader()?;
    scan.mod_engine_1()?;
    scan.mod_engine_2(souls.me3_name)?;
    scan.everything_else(game);
    Ok(scan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use GameId::{DarkSouls3, EldenRing};

    fn install(files: &[(&str, &str)]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = tmp.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        tmp
    }

    fn summary(s: &Installed) -> Vec<(&str, FoundKind, bool)> {
        s.found.iter().map(|f| (f.name.as_str(), f.kind, f.ticked)).collect()
    }

    #[test]
    fn an_untouched_game_offers_nothing() {
        let tmp = install(&[
            ("Game/eldenring.exe", ""),
            ("Game/regulation.bin", ""),
            ("Game/movie/a.bk2", ""),
            ("Game/sd/b.bdt", ""),
        ]);
        let s = scan(EldenRing, tmp.path()).unwrap();
        assert_eq!(summary(&s), [("regulation.bin", FoundKind::GameData, false)]);
        assert!(s.left.is_empty());
    }

    #[test]
    fn elden_mod_loader_mods_keep_their_order_and_settings() {
        let tmp = install(&[
            ("Game/dinput8.dll", ""),
            ("Game/mod_loader_config.ini", "[modloader]\nload_delay=5\n[loadorder]\nZoom.dll = 1\n"),
            ("Game/mods/Alpha.dll", ""),
            ("Game/mods/Pause.dll", ""),
            ("Game/mods/Pause/pause_keybinds.ini", ""),
            ("Game/mods/Pause/load.txt", "2"),
            ("Game/mods/Zoom.dll", ""),
            ("Game/mods/ersc.dll", ""),
        ]);
        let s = scan(EldenRing, tmp.path()).unwrap();
        let names: Vec<_> = s.found.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Zoom", "Pause", "Alpha", "Elden Mod Loader"]);
        assert_eq!(s.found[1].files, [Path::new("Game/mods/Pause.dll")]);
        assert_eq!(s.found[1].stay.len(), 2);
    }

    #[test]
    fn mod_engine_2_is_read_from_its_settings() {
        let toml = r#"
            [modengine]
            external_dlls = ["dlls\\one\\one.dll", "dlls\\two.dll", "SeamlessCoop\\ersc.dll", "D:\\far\\x.dll", "mod\\in.dll"]
            [extension.mod_loader]
            mods = [
                { enabled = true, name = "default", path = "mod" },
                { enabled = false, name = "Armor", path = "armor" },
                { enabled = true, name = "bad", path = "../parts" },
                { enabled = true, name = "missing", path = "nothing" },
            ]"#;
        let tmp = install(&[
            ("Game/ME2/config_eldenring.toml", toml),
            ("Game/ME2/modengine2_launcher.exe", ""),
            ("Game/ME2/launchmod_eldenring.bat", ""),
            ("Game/ME2/modengine2/bin/modengine2.dll", ""),
            ("Game/ME2/mod/parts/a.dcx", ""),
            ("Game/ME2/mod/in.dll", ""),
            ("Game/ME2/armor/parts/a.dcx", ""),
            ("Game/ME2/dlls/one/one.dll", ""),
            ("Game/ME2/dlls/one/any.txt", ""),
            ("Game/ME2/dlls/two.dll", ""),
            ("Game/ME2/dlls/two.ini", ""),
            ("Game/ME2/SeamlessCoop/ersc.dll", ""),
            ("Game/parts/a.dcx", ""),
        ]);
        let s = scan(EldenRing, tmp.path()).unwrap();
        use FoundKind::*;
        assert_eq!(
            summary(&s),
            [
                // Reversed, because me3 lets the last one win.
                ("Armor", Assets, true),
                ("mod", Assets, true),
                ("one", Dll, true),
                ("two", Dll, true),
                ("Mod Engine 2 in Game/ME2", Loader, false),
            ]
        );
        assert!(!s.found[0].enabled && s.found[1].enabled);
        assert_eq!(s.found[1].parts[1].path, "in.dll");
        assert_eq!((s.found[2].files.len(), s.found[3].files.len()), (2, 2));
        assert_eq!(s.found[4].files.len(), 4);
        let left: Vec<_> = s.left.iter().map(|l| l.what.as_str()).collect();
        assert_eq!(left, ["../parts", "D:\\far\\x.dll", "Loose game files in parts"]);
    }

    #[test]
    fn the_games_own_folders_are_never_taken() {
        for path in ["Game", "Game/chr", "game/PARTS/x"] {
            let toml = format!("[extension.mod_loader]\nmods = [{{ path = \"{path}\" }}]");
            let tmp = install(&[
                ("config_eldenring.toml", toml.as_str()),
                ("Game/eldenring.exe", ""),
                ("Game/chr/c.dcx", ""),
            ]);
            let s = scan(EldenRing, tmp.path()).unwrap();
            assert!(s.found.iter().all(|f| f.kind == FoundKind::Loader), "{path}: {:?}", s.found);
        }
    }

    #[test]
    fn the_first_mod_engine_is_read_for_dark_souls_3() {
        let ini = "\u{feff}; comment\r\n[files]\r\nuseModOverrideDirectory=1\r\nmodOverrideDirectory=\"\\cinders\"\r\n[misc]\r\nchainDInput8DLLPath=\"\\other.dll\"\r\n";
        let tmp = install(&[
            ("Game/dinput8.dll", ""),
            ("Game/modengine.ini", ini),
            ("Game/cinders/Data0.bdt", ""),
            ("Game/cinders/chr/c.dcx", ""),
            ("Game/Data0.bdt", ""),
        ]);
        let s = scan(DarkSouls3, tmp.path()).unwrap();
        use FoundKind::*;
        let expected =
            [("cinders", Assets, true), ("Mod Engine", Loader, true), ("Data0.bdt", GameData, false)];
        assert_eq!(summary(&s), expected);
        assert_eq!(s.left.len(), 1);
    }

    #[test]
    fn an_absolute_path_into_the_game_folder_is_understood() {
        let tmp = install(&[("Game/mod/parts/a.dcx", "")]);
        let path = slashed_raw(&tmp.path().join("Game/mod"));
        let toml = format!("[extension.mod_loader]\nmods = [{{ name = \"M\", path = '{path}' }}]");
        fs::write(tmp.path().join("Game/config_eldenring.toml"), toml).unwrap();
        assert_eq!(scan(EldenRing, tmp.path()).unwrap().found[0].id, "Game/mod");
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed_out_of_the_game_folder() {
        let tmp = install(&[
            ("elsewhere/parts/a.dcx", ""),
            ("er/Game/config_eldenring.toml", "[extension.mod_loader]\nmods = [{ path = \"mod\" }]"),
        ]);
        std::os::unix::fs::symlink(tmp.path().join("elsewhere"), tmp.path().join("er/Game/mod")).unwrap();
        let s = scan(EldenRing, &tmp.path().join("er")).unwrap();
        assert!(s.found.iter().all(|f| f.kind == FoundKind::Loader));
    }
}
