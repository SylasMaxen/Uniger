//! Elden Ring and Dark Souls III profiles, which are loaded by me3.
//!
//! Mods stay inside the profile's folder. me3 redirects the running game to
//! them, so the game folder is never changed.

use crate::archive::{MOD_LIMITS, extract};
use crate::fsutil::{now_millis, sha256_bytes, sha256_file, slashed, walk_files, write_atomic};
use crate::games::{GameId, Souls};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const PROFILE_FILE: &str = "profile.json";
const ME3_FILE: &str = "uniger.me3";

/// Folders that sit at the top of a FromSoftware asset mod.
pub(crate) const ASSET_FOLDERS: [&str; 25] = [
    "action",
    "adhoc",
    "asset",
    "chr",
    "cutscene",
    "event",
    "expression",
    "facegen",
    "font",
    "map",
    "material",
    "menu",
    "movie",
    "msg",
    "mtd",
    "obj",
    "other",
    "param",
    "parts",
    "remo",
    "script",
    "sd",
    "sfx",
    "shader",
    "sound",
];
/// Data files that sit at the top of one.
const ASSET_FILES: [&str; 2] = ["regulation.bin", "data0.bdt"];
/// Older mod loaders. me3 replaces them, and running both crashes the game.
const OTHER_LOADERS: [&str; 6] = [
    "dinput8.dll",
    "modengine2.dll",
    "modengine2_launcher.exe",
    "winhttp.dll",
    "dxgi.dll",
    "me3_mod_host.dll",
];

/// Windows libraries that programs load from their own folder first, so mods
/// use the names to get started. Neither game comes with any of them.
pub(crate) const PROXY_DLLS: [&str; 12] = [
    "dinput8.dll",
    "winhttp.dll",
    "dxgi.dll",
    "d3d9.dll",
    "d3d11.dll",
    "d3d12.dll",
    "opengl32.dll",
    "version.dll",
    "winmm.dll",
    "wininet.dll",
    "xinput1_3.dll",
    "xinput1_4.dll",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoulsProfile {
    pub name: String,
    /// This profile's own save file.
    pub save_file: String,
    pub mods: Vec<SoulsMod>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoulsMod {
    /// The mod's folder name inside `mods`.
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub parts: Vec<Part>,
    /// Hash of the archive it came from, if it came from one.
    pub archive_sha256: Option<String>,
    /// Hash of its files as they were added, so later edits to its settings
    /// don't make it look like another version.
    #[serde(default)]
    pub content_sha256: Option<String>,
    /// Where it came from on Nexus Mods, if the file name said so.
    #[serde(default)]
    pub nexus: Option<NexusFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NexusFile {
    pub mod_id: u32,
    pub version: String,
}

/// Something inside a mod that me3 can load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    pub kind: PartKind,
    /// Relative to the mod's folder. Empty means the folder itself.
    pub path: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PartKind {
    /// A folder of replacement game files.
    Assets,
    /// A program that runs inside the game.
    Dll,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Me3Profile<'a> {
    profile_version: &'a str,
    savefile: &'a str,
    #[serde(rename = "start_online")]
    start_online: bool,
    #[serde(rename = "disable_arxan", skip_serializing_if = "std::ops::Not::not")]
    disable_arxan: bool,
    supports: Vec<Me3Game<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    packages: Vec<Me3Package>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    natives: Vec<Me3Native>,
}

#[derive(Debug, Serialize)]
struct Me3Game<'a> {
    game: &'a str,
}

#[derive(Debug, Serialize)]
struct Me3Package {
    id: String,
    path: String,
}

#[derive(Debug, Serialize)]
struct Me3Native {
    path: String,
}

/// Works out what in an unpacked mod me3 should load.
fn find_parts(dir: &Path) -> Result<Vec<Part>> {
    let files = walk_files(dir)?;
    let mut assets: Vec<PathBuf> = Vec::new();
    let mut dlls: Vec<&PathBuf> = Vec::new();
    for file in &files {
        let names: Vec<String> =
            file.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
        let Some((name, folders)) = names.split_last() else { continue };
        if OTHER_LOADERS.contains(&name.as_str()) {
            continue;
        }
        if name.ends_with(".dll") {
            dlls.push(file);
            continue;
        }
        // The first game folder on the way down marks where the assets start.
        let depth = folders
            .iter()
            .position(|f| ASSET_FOLDERS.contains(&f.as_str()))
            .or_else(|| ASSET_FILES.contains(&name.as_str()).then_some(folders.len()));
        if let Some(depth) = depth {
            let root: PathBuf = file.components().take(depth).collect();
            if !assets.contains(&root) {
                assets.push(root);
            }
        }
    }
    assets.sort();
    // DLLs deeper down are usually support files of the ones above them.
    let top = dlls.iter().map(|d| d.components().count()).min();
    let mut parts: Vec<Part> = assets
        .iter()
        .enumerate()
        // Several asset folders are nearly always alternatives to choose from.
        .map(|(i, p)| Part { kind: PartKind::Assets, path: slashed(p), enabled: i == 0 })
        .collect();
    parts.extend(dlls.iter().map(|d| Part {
        kind: PartKind::Dll,
        path: slashed(d),
        enabled: Some(d.components().count()) == top,
    }));
    if parts.is_empty() {
        bail!(
            "Nothing in here looks like a mod for this game. Expected game folders such as parts or chr, a regulation.bin, or a .dll."
        );
    }
    Ok(parts)
}

/// Keeps letters and digits, so names are safe in folders, saves and me3 ids.
fn slug(name: &str) -> String {
    let mapped: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let joined = mapped.split('-').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("-");
    let short: String = joined.chars().take(40).collect();
    if short.is_empty() { "mod".into() } else { short.trim_end_matches('-').to_string() }
}

/// Splits off the numbers Nexus Mods adds: `Name-<mod id>-<version>-<timestamp>`.
fn read_name(file: &str) -> (String, Option<NexusFile>) {
    // Browsers add " (1)" when a file is downloaded twice.
    let stem = match file.rsplit_once(" (") {
        Some((stem, n)) if n.strip_suffix(')').is_some_and(|n| n.parse::<u32>().is_ok()) => stem,
        _ => file,
    };
    let parts: Vec<&str> = stem.split('-').collect();
    let is_number = |s: &&str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let stamped = parts.last().is_some_and(|l| is_number(l) && l.len() == 10);
    match parts.iter().skip(1).position(is_number) {
        Some(i) if stamped => {
            let version = parts.get(i + 2..parts.len() - 1).unwrap_or_default().join(".");
            // With only one number, it's the time and not a mod.
            let mod_id = parts[i + 1].parse().ok().filter(|_| i + 2 < parts.len());
            let nexus = mod_id.map(|mod_id| NexusFile { mod_id, version });
            (parts[..=i].join("-").trim().to_string(), nexus)
        }
        _ => (file.to_string(), None),
    }
}

/// Hash of a mod's files, whichever folder they are wrapped in.
fn content_hash(dir: &Path) -> Result<String> {
    let mut files = Vec::new();
    for file in walk_files(dir)? {
        let name = file.file_name().context("file has no name")?.to_string_lossy().to_lowercase();
        files.push(format!("{name} {}", sha256_file(&dir.join(&file))?));
    }
    files.sort();
    Ok(sha256_bytes(files.join("\n").as_bytes()))
}

impl SoulsProfile {
    /// Creates a profile in `dir`, which must not exist yet.
    pub fn create(dir: &Path, name: &str) -> Result<Self> {
        fs::create_dir_all(dir.join("mods"))?;
        // The time keeps a new profile from picking up a deleted one's save.
        let save_file = format!("uniger-{}-{:x}.sl2", slug(name), now_millis());
        let profile = Self { name: name.to_string(), save_file, mods: Vec::new() };
        profile.save(dir)?;
        Ok(profile)
    }

    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(PROFILE_FILE);
        let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_slice(&bytes).with_context(|| format!("{} is damaged", path.display()))
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        write_atomic(&dir.join(PROFILE_FILE), &serde_json::to_vec_pretty(self)?)
    }

    fn find(&mut self, id: &str) -> Result<&mut SoulsMod> {
        self.mods.iter_mut().find(|m| m.id == id).context("That mod is no longer in the profile.")
    }

    /// Adds a mod from a .zip, .7z or .dll file, or from a folder.
    pub fn add_mod(&mut self, dir: &Path, source: &Path) -> Result<&SoulsMod> {
        let mods = dir.join("mods");
        fs::create_dir_all(&mods)?;
        let staging = tempfile::Builder::new().prefix(".adding-").tempdir_in(&mods)?;
        let content = staging.path().join("content");
        let is_dll = source.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll"));
        let mut archive_sha256 = None;
        if source.is_dir() {
            for rel in walk_files(source)? {
                let to = content.join(&rel);
                fs::create_dir_all(to.parent().context("file has no folder")?)?;
                fs::copy(source.join(&rel), to)?;
            }
        } else if is_dll {
            fs::create_dir_all(&content)?;
            fs::copy(source, content.join(source.file_name().context("file has no name")?))?;
        } else {
            extract(source, &content, MOD_LIMITS)?;
            archive_sha256 = Some(sha256_file(source)?);
        }
        let parts = find_parts(&content)?;
        let stem = if source.is_dir() { source.file_name() } else { source.file_stem() };
        let (name, nexus) =
            stem.map(|s| read_name(&s.to_string_lossy())).unwrap_or_else(|| ("Mod".into(), None));
        self.adopt(
            dir,
            &content,
            SoulsMod {
                id: String::new(),
                name,
                enabled: true,
                parts,
                archive_sha256,
                content_sha256: None,
                nexus,
            },
        )
    }

    /// Adds a mod that was found in the game folder: `files` in `from`, loaded
    /// the way `parts` says. Each copy is checked. Returns the files' hashes.
    pub fn add_found(
        &mut self,
        dir: &Path,
        from: &Path,
        files: &[PathBuf],
        name: &str,
        parts: Vec<Part>,
        enabled: bool,
    ) -> Result<Vec<String>> {
        let mods = dir.join("mods");
        fs::create_dir_all(&mods)?;
        let staging = tempfile::Builder::new().prefix(".adding-").tempdir_in(&mods)?;
        let content = staging.path().join("content");
        let mut hashes = Vec::new();
        for rel in files {
            let (source, to) = (from.join(rel), content.join(rel));
            fs::create_dir_all(to.parent().context("file has no folder")?)?;
            fs::copy(&source, &to).with_context(|| format!("copying {}", source.display()))?;
            let hash = sha256_file(&source)?;
            if sha256_file(&to)? != hash {
                bail!("{} wasn't copied correctly. Nothing was moved.", source.display());
            }
            hashes.push(hash);
        }
        self.adopt(
            dir,
            &content,
            SoulsMod {
                id: String::new(),
                name: name.to_string(),
                enabled,
                parts,
                archive_sha256: None,
                content_sha256: None,
                nexus: None,
            },
        )?;
        Ok(hashes)
    }

    /// Moves a mod's finished files into the profile and lists it.
    fn adopt(&mut self, dir: &Path, content: &Path, mut item: SoulsMod) -> Result<&SoulsMod> {
        let mods = dir.join("mods");
        item.content_sha256 = Some(content_hash(content)?);
        let base = slug(&item.name);
        item.id = std::iter::once(base.clone())
            .chain((2..).map(|n| format!("{base}-{n}")))
            .find(|id| !mods.join(id).exists())
            .expect("there is always a free number");
        fs::rename(content, mods.join(&item.id))?;
        self.mods.push(item);
        self.save(dir)?;
        Ok(self.mods.last().expect("just added"))
    }

    pub fn remove_mod(&mut self, dir: &Path, id: &str) -> Result<()> {
        let id = self.find(id)?.id.clone();
        self.mods.retain(|m| m.id != id);
        self.save(dir)?;
        let folder = dir.join("mods").join(crate::fsutil::safe_relative(&id)?);
        if folder.is_dir() {
            fs::remove_dir_all(folder)?;
        }
        Ok(())
    }

    pub fn set_enabled(&mut self, dir: &Path, id: &str, enabled: bool) -> Result<()> {
        self.find(id)?.enabled = enabled;
        self.save(dir)
    }

    pub fn set_part_enabled(&mut self, dir: &Path, id: &str, path: &str, enabled: bool) -> Result<()> {
        let part = self.find(id)?.parts.iter_mut().find(|p| p.path == path);
        part.context("That part is no longer in the mod.")?.enabled = enabled;
        self.save(dir)
    }

    /// Moves a mod to `index` in the load order.
    pub fn move_mod(&mut self, dir: &Path, id: &str, index: usize) -> Result<()> {
        let from =
            self.mods.iter().position(|m| m.id == id).context("That mod is no longer in the profile.")?;
        let item = self.mods.remove(from);
        self.mods.insert(index.min(self.mods.len()), item);
        self.save(dir)
    }

    fn enabled_parts(&self, kind: PartKind) -> impl Iterator<Item = (&SoulsMod, &Part)> {
        self.mods
            .iter()
            .filter(|m| m.enabled)
            .flat_map(|m| m.parts.iter().map(move |p| (m, p)))
            .filter(move |(_, p)| p.enabled && p.kind == kind)
    }

    /// Game files that more than one enabled mod replaces, with the mods' names.
    pub fn conflicts(&self, dir: &Path) -> Result<BTreeMap<String, Vec<String>>> {
        let mut owners: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
        for (m, part) in self.enabled_parts(PartKind::Assets) {
            for file in walk_files(&dir.join("mods").join(&m.id).join(&part.path))? {
                let path = slashed(&file).to_lowercase();
                let first = path.split('/').next().unwrap_or("");
                // Readmes and pictures beside the assets don't reach the game.
                if ASSET_FOLDERS.contains(&first) || ASSET_FILES.contains(&path.as_str()) {
                    owners.entry(path).or_default().insert(&m.name);
                }
            }
        }
        Ok(owners
            .into_iter()
            .filter(|(_, mods)| mods.len() > 1)
            .map(|(path, mods)| (path, mods.into_iter().map(String::from).collect()))
            .collect())
    }

    /// Whether an enabled mod comes with a .me3 file that turns off Arxan, the
    /// game's check for changes to its own code. Without this the game can crash
    /// at startup once such a mod has changed that code. It isn't anti-cheat,
    /// which me3 never starts. The rest of a mod's .me3 file is ignored, above
    /// all `start_online`.
    fn needs_arxan_off(&self, dir: &Path) -> Result<bool> {
        #[derive(Deserialize)]
        struct Shipped {
            #[serde(default)]
            disable_arxan: bool,
        }
        for m in self.mods.iter().filter(|m| m.enabled && m.parts.iter().any(|p| p.enabled)) {
            let folder = dir.join("mods").join(&m.id);
            for file in walk_files(&folder)? {
                if file.extension().is_some_and(|e| e.eq_ignore_ascii_case("me3"))
                    && let Ok(text) = fs::read_to_string(folder.join(&file))
                    && toml::from_str::<Shipped>(text.trim_start_matches('\u{feff}'))
                        .is_ok_and(|s| s.disable_arxan)
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn me3_profile<'a>(&'a self, souls: &'a Souls, disable_arxan: bool) -> Me3Profile<'a> {
        let path = |m: &SoulsMod, p: &Part| format!("mods/{}/{}", m.id, p.path);
        Me3Profile {
            profile_version: "v1",
            savefile: &self.save_file,
            // Uniger has no setting for this on purpose: modded saves must not
            // reach the official servers.
            start_online: false,
            disable_arxan,
            supports: vec![Me3Game { game: souls.me3_name }],
            packages: self
                .enabled_parts(PartKind::Assets)
                .map(|(m, p)| Me3Package {
                    id: if p.path.is_empty() { m.id.clone() } else { format!("{}-{}", m.id, slug(&p.path)) },
                    path: path(m, p),
                })
                .collect(),
            natives: self.enabled_parts(PartKind::Dll).map(|(m, p)| Me3Native { path: path(m, p) }).collect(),
        }
    }

    /// Writes the file me3 is started with and returns its path.
    pub fn write_me3(&self, dir: &Path, game: GameId) -> Result<PathBuf> {
        let souls = game.souls()?;
        if self.save_file.eq_ignore_ascii_case(souls.save_file) {
            bail!("This profile points at the vanilla save, so it won't be started.");
        }
        let path = dir.join(ME3_FILE);
        write_atomic(
            &path,
            toml::to_string(&self.me3_profile(souls, self.needs_arxan_off(dir)?))?.as_bytes(),
        )?;
        Ok(path)
    }
}

/// Loaders in the game folder that also start when me3 starts the game.
pub fn clashing_loaders(install: &Path) -> Vec<String> {
    ["dinput8.dll", "winhttp.dll"]
        .iter()
        .filter(|name| install.join("Game").join(name).is_file())
        .map(|name| format!("{name} is in the game folder. It usually belongs to an older mod loader."))
        .collect()
}

fn has_loose_dll(dir: &Path) -> Result<bool> {
    if !dir.is_dir() {
        return Ok(false);
    }
    for entry in fs::read_dir(dir)? {
        if entry?.path().extension().is_some_and(|e| e.eq_ignore_ascii_case("dll")) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Starts Easy Anti-Cheat and then the game.
pub(crate) const GUARD: &str = "start_protected_game.exe";

/// Whether `file` is something that turns anti-cheat off when it takes the
/// place of [`GUARD`]: a copy of the game itself, or of the anti-cheat toggler.
pub(crate) fn is_fake_guard(game: GameId, install: &Path, file: &Path) -> Result<bool> {
    let size = fs::metadata(file)?.len();
    // The real one is about 4 MB, and the game more than 80.
    if size > 30_000_000 {
        return Ok(true);
    }
    let dir = install.join("Game");
    let others = [install.join(game.info().exe), dir.join("toggle_anti_cheat.exe")];
    for other in others.into_iter().chain([dir.join("start_game_in_offline_mode.exe")]) {
        if fs::metadata(&other).is_ok_and(|m| m.len() == size) && sha256_file(&other)? == sha256_file(file)? {
            return Ok(true);
        }
    }
    // Another version of the toggler. Its programs carry the project's name.
    let bytes = fs::read(file)?;
    Ok(bytes.windows(10).any(|w| w == b"EacToggler"))
}

/// Signs of mods installed by hand in the game folder, which would still be
/// active in vanilla.
pub fn leftovers(game: GameId, install: &Path) -> Result<Vec<String>> {
    let souls = game.souls()?;
    let dir = install.join("Game");
    let mut found = Vec::new();
    let names: BTreeSet<&str> = OTHER_LOADERS
        .into_iter()
        .chain(PROXY_DLLS)
        .chain(["modengine.ini", "config_eldenring.toml", "config_darksouls3.toml"])
        .collect();
    for name in names {
        if dir.join(name).is_file() {
            found.push(format!("{name} is in the game folder. It usually belongs to a mod loader."));
        }
    }
    // Settings can stay in "mods" after its mods were moved to a profile.
    if has_loose_dll(&dir.join("mods"))? {
        found.push("There are mods in the \"mods\" folder in the game folder.".into());
    }
    for name in ["mod", "SeamlessCoop"].iter().chain(&ASSET_FOLDERS) {
        if dir.join(name).is_dir() && !STOCK_FOLDERS.contains(name) {
            found.push(format!(
                "There is a \"{name}\" folder in the game folder. It usually belongs to a mod."
            ));
        }
    }
    if souls.has_anti_cheat {
        let guard = dir.join(GUARD);
        if !guard.is_file() {
            found.push("start_protected_game.exe is missing, so anti-cheat can't start.".into());
        } else if is_fake_guard(game, install, &guard)? {
            found.push("start_protected_game.exe was replaced, which turns anti-cheat off.".into());
        }
    }
    Ok(found)
}

/// Asset folders that an untouched install also has.
pub(crate) const STOCK_FOLDERS: [&str; 4] = ["movie", "sd", "sound", "adhoc"];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::write_zip;

    fn profile() -> (tempfile::TempDir, PathBuf, SoulsProfile) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("My Run");
        let p = SoulsProfile::create(&dir, "My Run").unwrap();
        (tmp, dir, p)
    }

    fn zip(tmp: &tempfile::TempDir, name: &str, files: &[&str]) -> PathBuf {
        let bytes = write_zip(files.iter().map(|f| (*f, b"x".as_slice()))).unwrap();
        let path = tmp.path().join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    fn part(kind: PartKind, path: &str, enabled: bool) -> Part {
        Part { kind, path: path.into(), enabled }
    }

    #[test]
    fn mods_are_recognised_however_they_are_packed() {
        use PartKind::*;
        let (tmp, dir, mut p) = profile();
        let cases: [(&[&str], Vec<Part>); 5] = [
            (&["parts/a.dcx", "readme.txt"], vec![part(Assets, "", true)]),
            (
                &["Big Mod/mod/regulation.bin", "Big Mod/mod/chr/c.dcx"],
                vec![part(Assets, "Big Mod/mod", true)],
            ),
            (
                &["Red/parts/a.dcx", "Blue/parts/a.dcx"],
                vec![part(Assets, "Blue", true), part(Assets, "Red", false)],
            ),
            (
                &["SeamlessCoop/ersc.dll", "SeamlessCoop/ersc_settings.ini", "SeamlessCoop/lib/x.dll"],
                vec![part(Dll, "SeamlessCoop/ersc.dll", true), part(Dll, "SeamlessCoop/lib/x.dll", false)],
            ),
            (&["dinput8.dll", "mod/msg/m.dcx"], vec![part(Assets, "mod", true)]),
        ];
        for (i, (files, expected)) in cases.into_iter().enumerate() {
            let path = zip(&tmp, &format!("m{i}.zip"), files);
            assert_eq!(p.add_mod(&dir, &path).unwrap().parts, expected, "{files:?}");
        }
        assert!(p.add_mod(&dir, &zip(&tmp, "bad.zip", &["readme.txt"])).is_err());
        let left: Vec<_> = fs::read_dir(dir.join("mods")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left.len(), 5, "a failed add leaves nothing behind: {left:?}");
    }

    #[test]
    fn the_me3_file_is_offline_with_its_own_save() {
        let (tmp, dir, mut p) = profile();
        p.add_mod(
            &dir,
            &zip(&tmp, "Cool Mod v1.2.zip", &["Red/parts/a.dcx", "Blue/parts/a.dcx", "tweak.dll"]),
        )
        .unwrap();
        p.add_mod(&dir, &zip(&tmp, "off.zip", &["parts/z.dcx"])).unwrap();
        p.set_enabled(&dir, "off", false).unwrap();
        p.set_part_enabled(&dir, "cool-mod-v1-2", "Red", true).unwrap();
        let path = p.write_me3(&dir, GameId::EldenRing).unwrap();
        let text = fs::read_to_string(path).unwrap();
        let expected = format!(
            r#"profileVersion = "v1"
savefile = "{}"
start_online = false

[[supports]]
game = "eldenring"

[[packages]]
id = "cool-mod-v1-2-blue"
path = "mods/cool-mod-v1-2/Blue"

[[packages]]
id = "cool-mod-v1-2-red"
path = "mods/cool-mod-v1-2/Red"

[[natives]]
path = "mods/cool-mod-v1-2/tweak.dll"
"#,
            p.save_file
        );
        assert_eq!(text, expected);
        p.save_file = "ER0000.sl2".into();
        assert!(p.write_me3(&dir, GameId::EldenRing).is_err());
    }

    #[test]
    fn nexus_numbers_are_read_from_names() {
        let read = |file: &str| {
            let (name, nexus) = read_name(file);
            (name, nexus.map(|n| (n.mod_id, n.version)))
        };
        let full = ("Clever's Moveset".to_string(), Some((1928, "25.1".to_string())));
        assert_eq!(read("Clever's Moveset-1928-25-1-1718000000"), full);
        assert_eq!(read("Clever's Moveset-1928-25-1-1718000000 (1)"), full);
        assert_eq!(read("Semi-Auto-77-v2-1718000000"), ("Semi-Auto".into(), Some((77, "v2".into()))));
        assert_eq!(read("Mod-1718000000"), ("Mod".into(), None));
        assert_eq!(read("Mod-2-final"), ("Mod-2-final".into(), None));
    }

    #[test]
    fn mods_that_replace_the_same_file_are_reported() {
        let (tmp, dir, mut p) = profile();
        p.add_mod(&dir, &zip(&tmp, "one.zip", &["regulation.bin", "readme.txt"])).unwrap();
        p.add_mod(&dir, &zip(&tmp, "two.zip", &["Regulation.bin", "readme.txt"])).unwrap();
        let conflicts = p.conflicts(&dir).unwrap();
        assert_eq!(
            conflicts.into_iter().collect::<Vec<_>>(),
            [("regulation.bin".to_string(), vec!["one".to_string(), "two".into()])]
        );
        p.set_enabled(&dir, "one", false).unwrap();
        assert!(p.conflicts(&dir).unwrap().is_empty());
    }

    #[test]
    fn hand_installed_mods_are_noticed_before_vanilla() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path().join("Game");
        fs::create_dir_all(game.join("movie")).unwrap();
        fs::write(game.join("eldenring.exe"), "game").unwrap();
        fs::write(game.join("start_protected_game.exe"), "guard").unwrap();
        assert!(leftovers(GameId::EldenRing, tmp.path()).unwrap().is_empty());
        fs::write(game.join("start_protected_game.exe"), "game").unwrap();
        fs::write(game.join("dinput8.dll"), "").unwrap();
        fs::create_dir(game.join("parts")).unwrap();
        assert_eq!(leftovers(GameId::EldenRing, tmp.path()).unwrap().len(), 3);
    }

    #[test]
    fn a_mod_can_ask_for_arxan_to_be_turned_off_but_not_for_going_online() {
        let (tmp, dir, mut p) = profile();
        let me3 = "\u{feff}profileVersion = \"v1\"\ndisable_arxan = true\nstart_online = true\n";
        let files = [("Mod/mod.me3", me3.as_bytes()), ("Mod/mod.dll", b"x"), ("Mod/mod/parts/a.dcx", b"x")];
        let archive = tmp.path().join("Mod.zip");
        fs::write(&archive, write_zip(files).unwrap()).unwrap();
        let id = p.add_mod(&dir, &archive).unwrap().id.clone();
        let written =
            |p: &SoulsProfile| fs::read_to_string(p.write_me3(&dir, GameId::EldenRing).unwrap()).unwrap();
        assert!(written(&p).contains("disable_arxan = true") && written(&p).contains("start_online = false"));
        p.set_enabled(&dir, &id, false).unwrap();
        assert!(!written(&p).contains("disable_arxan"));
    }
}
