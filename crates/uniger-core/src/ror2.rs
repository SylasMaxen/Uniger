//! Risk of Rain 2 profiles, laid out exactly as r2modman lays them out.
//!
//! The install rules are the ones Thunderstore publishes for the game and
//! r2modman follows, so either program can open the other's profiles.

use crate::Progress;
use crate::archive::{MOD_LIMITS, extract};
use crate::fsutil::{now_millis, remove_empty_parents, safe_relative, slashed, walk_files, write_atomic};
use crate::r2modman::{InstalledMod, SharedMod, is_mod_name, read_mods, write_mods};
use crate::thunderstore::{Client, Index, title};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

/// Folders that hold one subfolder per mod.
const MOD_FOLDERS: [&str; 4] = ["plugins", "core", "patchers", "monomod"];
const LOADER_FOLDER: &str = "BepInExPack";
/// The files the game folder needs so that BepInEx can start.
const LOADER_FILES: [&str; 3] = ["winhttp.dll", "doorstop_config.ini", ".doorstop_version"];

/// r2modman's record of what a mod loader installed.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tracker {
    mod_name: String,
    files: Vec<(String, String)>,
}

fn tracker_path(profile: &Path, name: &str) -> PathBuf {
    profile.join("_state").join(format!("{name}-state.yml"))
}

/// Where one file of a normal mod goes, relative to the profile.
fn route(name: &str, file: &Path) -> PathBuf {
    let parts: Vec<_> = file.components().map(|c| c.as_os_str()).collect();
    let (file_name, folders) = parts.split_last().expect("a file has a name");
    // The first folder with a special name decides, wherever it is.
    for (i, folder) in folders.iter().enumerate() {
        let rest: PathBuf = parts[i + 1..].iter().collect();
        if folder.eq_ignore_ascii_case("config") {
            return Path::new("BepInEx/config").join(rest);
        }
        if let Some(known) = MOD_FOLDERS.iter().find(|k| folder.eq_ignore_ascii_case(k)) {
            return Path::new("BepInEx").join(known).join(name).join(rest);
        }
    }
    let known = if file_name.to_string_lossy().ends_with(".mm.dll") { "monomod" } else { "plugins" };
    Path::new("BepInEx").join(known).join(name).join(file_name)
}

/// Plans an unpacked package: (source, destination in profile), and whether it
/// is the mod loader itself.
fn plan(name: &str, unpacked: &Path) -> Result<(Vec<(PathBuf, PathBuf)>, bool)> {
    let files = walk_files(unpacked)?;
    let loader = files.iter().any(|f| f == &Path::new(LOADER_FOLDER).join("winhttp.dll"));
    let mut out: BTreeMap<PathBuf, PathBuf> = BTreeMap::new();
    for file in files {
        let to = if loader {
            match file.strip_prefix(LOADER_FOLDER) {
                Ok(rest) => rest.to_path_buf(),
                Err(_) => continue,
            }
        } else {
            route(name, &file)
        };
        // Flattening can give two files one name. Like r2modman, the last wins.
        out.insert(to, file);
    }
    Ok((out.into_iter().map(|(to, from)| (from, to)).collect(), loader))
}

fn place(profile: &Path, name: &str, unpacked: &Path) -> Result<()> {
    let (files, loader) = plan(name, unpacked)?;
    remove_files(profile, name)?;
    let mut tracked = Vec::new();
    for (from, to) in files {
        let target = profile.join(&to);
        // Settings the player already has win over a mod's defaults.
        if to.starts_with("BepInEx/config") && target.exists() {
            continue;
        }
        fs::create_dir_all(target.parent().context("file has no folder")?)?;
        fs::copy(unpacked.join(&from), &target)
            .with_context(|| format!("installing {}", target.display()))?;
        if loader && !to.starts_with("BepInEx/config") {
            tracked.push((slashed(&from), slashed(&to)));
        }
    }
    if loader {
        let tracker = Tracker { mod_name: name.to_string(), files: tracked };
        write_atomic(&tracker_path(profile, name), serde_yaml_ng::to_string(&tracker)?.as_bytes())?;
    }
    Ok(())
}

/// Deletes a mod's files. Settings in `BepInEx/config` stay.
fn remove_files(profile: &Path, name: &str) -> Result<()> {
    if !is_mod_name(name) {
        bail!("{name:?} isn't a mod name");
    }
    for folder in MOD_FOLDERS {
        let dir = profile.join("BepInEx").join(folder).join(name);
        if dir.is_dir() {
            fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))?;
        }
    }
    let tracker = tracker_path(profile, name);
    if tracker.is_file() {
        let state: Tracker = serde_yaml_ng::from_str(&fs::read_to_string(&tracker)?)
            .with_context(|| format!("{} is damaged", tracker.display()))?;
        for (_, installed) in &state.files {
            let target = profile.join(safe_relative(installed)?);
            if target.is_file() {
                fs::remove_file(&target)?;
                remove_empty_parents(target.parent().context("file has no folder")?, profile);
            }
        }
        fs::remove_file(&tracker)?;
    }
    Ok(())
}

/// Adds or drops the `.old` ending r2modman uses for disabled mods.
fn rename_files(profile: &Path, name: &str, enabled: bool) -> Result<()> {
    for folder in MOD_FOLDERS {
        let dir = profile.join("BepInEx").join(folder).join(name);
        for rel in walk_files(&dir)? {
            let path = dir.join(rel);
            let is_old = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("old"));
            if enabled && is_old {
                fs::rename(&path, path.with_extension(""))?;
            } else if !enabled && !is_old {
                let mut to: OsString = path.clone().into();
                to.push(".old");
                fs::rename(&path, to)?;
            }
        }
    }
    Ok(())
}

pub fn is_loader(profile: &Path, name: &str) -> bool {
    tracker_path(profile, name).is_file() || name.ends_with("-BepInExPack")
}

/// Installs exactly these versions, in order. Everything is downloaded and
/// unpacked before the profile is changed.
pub fn install(
    profile: &Path,
    mods: &[SharedMod],
    index: &Index,
    client: &Client,
    progress: Progress,
) -> Result<()> {
    fs::create_dir_all(profile)?;
    let staging = tempfile::Builder::new().prefix(".uniger-").tempdir_in(profile)?;
    let mut ready = Vec::new();
    for (i, m) in mods.iter().enumerate() {
        progress(&format!("Downloading {}", title(&m.name)), i, mods.len());
        let known = index
            .version(&m.name, m.version)
            .with_context(|| format!("{} {} isn't on Thunderstore anymore.", m.name, m.version))?;
        let zip = client.download(&m.name, m.version, Some(known.file_size))?;
        let dir = staging.path().join(i.to_string());
        if let Err(e) = extract(&zip, &dir, MOD_LIMITS) {
            // Don't keep offering a bad file from the cache.
            let _ = fs::remove_file(&zip);
            return Err(e.context(format!("unpacking {}", m.name)));
        }
        ready.push((m, known, dir));
    }
    let mut installed = read_mods(profile)?;
    for (i, (m, known, dir)) in ready.iter().enumerate() {
        progress(&format!("Installing {}", title(&m.name)), i, mods.len());
        place(profile, &m.name, dir)?;
        let enabled = m.enabled || is_loader(profile, &m.name);
        rename_files(profile, &m.name, enabled)?;
        let entry = InstalledMod {
            manifest_version: 1,
            name: m.name.clone(),
            author_name: m.name.rsplit_once('-').map(|(o, _)| o.to_string()).unwrap_or_default(),
            website_url: known.website_url.clone().unwrap_or_default(),
            display_name: m.name.rsplit('-').next().unwrap_or(&m.name).to_string(),
            description: known.description.clone(),
            game_version: "0".into(),
            network_mode: "both".into(),
            package_type: "other".into(),
            install_mode: "managed".into(),
            installed_at_time: now_millis(),
            loaders: Vec::new(),
            dependencies: known.dependencies.clone(),
            incompatibilities: Vec::new(),
            optional_dependencies: Vec::new(),
            version_number: m.version,
            enabled,
            extra: BTreeMap::new(),
        };
        match installed.iter_mut().find(|e| e.name == m.name) {
            Some(old) => *old = entry,
            None => installed.push(entry),
        }
        // Saved after each mod, so the list matches the files if this stops.
        write_mods(profile, &installed)?;
    }
    progress("Done", mods.len(), mods.len());
    Ok(())
}

pub fn set_enabled(profile: &Path, name: &str, enabled: bool) -> Result<()> {
    if is_loader(profile, name) {
        bail!("BepInEx loads the other mods, so it can't be turned off. Switch to Vanilla instead.");
    }
    let mut mods = read_mods(profile)?;
    let entry = mods.iter_mut().find(|m| m.name == name).context("That mod is no longer in the profile.")?;
    if !is_mod_name(name) {
        bail!("{name:?} isn't a mod name");
    }
    rename_files(profile, name, enabled)?;
    entry.enabled = enabled;
    write_mods(profile, &mods)
}

pub fn uninstall(profile: &Path, name: &str) -> Result<()> {
    remove_files(profile, name)?;
    let mut mods = read_mods(profile)?;
    mods.retain(|m| m.name != name);
    write_mods(profile, &mods)
}

/// Installed mods that list `name` as a requirement.
pub fn dependents(mods: &[InstalledMod], name: &str) -> Vec<String> {
    mods.iter()
        .filter(|m| m.dependencies.iter().any(|d| d.rsplit_once('-').is_some_and(|(n, _)| n == name)))
        .map(|m| m.name.clone())
        .collect()
}

pub fn write_configs(profile: &Path, configs: &[(PathBuf, Vec<u8>)]) -> Result<()> {
    configs.iter().try_for_each(|(path, data)| write_atomic(&profile.join(path), data))
}

/// The loader files to put in the game folder for this profile.
pub fn loader_files(profile: &Path) -> Result<Vec<PathBuf>> {
    let files: Vec<PathBuf> =
        LOADER_FILES.iter().map(PathBuf::from).filter(|f| profile.join(f).is_file()).collect();
    if !files.iter().any(|f| f == Path::new("winhttp.dll")) || preloader(profile).is_none() {
        bail!("This profile doesn't have BepInExPack, which loads the mods. Install it from Get mods first.");
    }
    Ok(files)
}

fn preloader(profile: &Path) -> Option<PathBuf> {
    ["BepInEx.Preloader.dll", "BepInEx.Unity.Mono.Preloader.dll"]
        .iter()
        .map(|f| profile.join("BepInEx").join("core").join(f))
        .find(|p| p.is_file())
}

/// Arguments that point the game at this profile. The two generations of the
/// loader spell them differently.
pub fn launch_args(profile: &Path) -> Result<Vec<String>> {
    let target =
        preloader(profile).context("BepInEx is missing from this profile. Reinstall BepInExPack.")?;
    let (enable, assembly) = if doorstop_major(profile) >= 4 {
        ("--doorstop-enabled", "--doorstop-target-assembly")
    } else {
        ("--doorstop-enable", "--doorstop-target")
    };
    Ok(vec![enable.into(), "true".into(), assembly.into(), target.to_string_lossy().into_owned()])
}

fn doorstop_major(profile: &Path) -> u32 {
    let marker = fs::read_to_string(profile.join(".doorstop_version")).ok();
    if let Some(major) = marker.and_then(|t| t.trim().split('.').next()?.parse().ok()) {
        return major;
    }
    // Without the marker, the settings file shows the version: only 4 has this key.
    let config = fs::read_to_string(profile.join("doorstop_config.ini")).unwrap_or_default();
    if config.lines().any(|l| l.trim_start().starts_with("target_assembly")) { 4 } else { 3 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_go_where_r2modman_puts_them() {
        for (from, to) in [
            ("README.md", "BepInEx/plugins/A-M/README.md"),
            ("nested/file.txt", "BepInEx/plugins/A-M/file.txt"),
            ("plugins/nested/file.txt", "BepInEx/plugins/A-M/nested/file.txt"),
            ("BepInEx/plugins/file.dll", "BepInEx/plugins/A-M/file.dll"),
            ("Plugins/x.dll", "BepInEx/plugins/A-M/x.dll"),
            ("config/settings.json", "BepInEx/config/settings.json"),
            ("BepInEx/config/sub/my.cfg", "BepInEx/config/sub/my.cfg"),
            ("patchers/p.dll", "BepInEx/patchers/A-M/p.dll"),
            ("core/c.dll", "BepInEx/core/A-M/c.dll"),
            ("nested/patch.mm.dll", "BepInEx/monomod/A-M/patch.mm.dll"),
            ("monomod/nested/p.dll", "BepInEx/monomod/A-M/nested/p.dll"),
        ] {
            assert_eq!(slashed(&route("A-M", Path::new(from))), to, "{from}");
        }
    }

    #[test]
    fn loader_flags_follow_the_doorstop_version() {
        let dir = tempfile::tempdir().unwrap();
        let core = dir.path().join("BepInEx/core");
        fs::create_dir_all(&core).unwrap();
        assert!(launch_args(dir.path()).is_err());
        fs::write(core.join("BepInEx.Preloader.dll"), "").unwrap();
        let first = || launch_args(dir.path()).unwrap()[0].clone();
        assert_eq!(first(), "--doorstop-enable");
        fs::write(dir.path().join("doorstop_config.ini"), "[General]\nenabled = true\ntarget_assembly=x")
            .unwrap();
        assert_eq!(first(), "--doorstop-enabled");
        fs::write(dir.path().join(".doorstop_version"), "3.4.0").unwrap();
        assert_eq!(first(), "--doorstop-enable");
        fs::write(dir.path().join(".doorstop_version"), "4.0.0\n").unwrap();
        assert_eq!(first(), "--doorstop-enabled");
    }
}
