//! The file formats Uniger shares with r2modman.
//!
//! * `mods.yml` lists what is installed in a profile.
//! * `.r2z` is a zip with `export.r2x` (the mod list) and settings files.
//! * A profile code is the ID of a base64 `.r2z` stored by Thunderstore.

use crate::archive::{PROFILE_LIMITS, read_zip, write_zip};
use crate::fsutil::{slashed, walk_files, write_atomic};
use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

pub const MODS_FILE: &str = "mods.yml";
const EXPORT_FILE: &str = "export.r2x";
const CODE_PREFIX: &str = "#r2modman";
/// r2modman's own limit for sharing by code.
const MAX_CODE_BYTES: usize = 20 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl FromStr for Version {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        let parts: Vec<u32> = s
            .split('.')
            .map(|p| p.parse().ok())
            .collect::<Option<_>>()
            .with_context(|| format!("{s:?} isn't a version number"))?;
        match parts[..] {
            [major, minor, patch] => Ok(Self { major, minor, patch }),
            _ => bail!("{s:?} isn't a version number"),
        }
    }
}

fn yes() -> bool {
    true
}

/// One entry of `mods.yml`. Keys Uniger doesn't use are kept in `extra`, so
/// r2modman gets back everything it wrote.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledMod {
    #[serde(default = "manifest_version")]
    pub manifest_version: u32,
    /// `Owner-Name`.
    pub name: String,
    #[serde(default)]
    pub author_name: String,
    #[serde(default)]
    pub website_url: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub game_version: String,
    #[serde(default)]
    pub network_mode: String,
    #[serde(default)]
    pub package_type: String,
    #[serde(default)]
    pub install_mode: String,
    #[serde(default)]
    pub installed_at_time: u64,
    #[serde(default)]
    pub loaders: Vec<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default)]
    pub incompatibilities: Vec<String>,
    #[serde(default)]
    pub optional_dependencies: Vec<String>,
    pub version_number: Version,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

fn manifest_version() -> u32 {
    1
}

pub fn read_mods(profile: &Path) -> Result<Vec<InstalledMod>> {
    let path = profile.join(MODS_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_yaml_ng::from_str(&text).with_context(|| format!("{} is damaged", path.display()))
}

pub fn write_mods(profile: &Path, mods: &[InstalledMod]) -> Result<()> {
    write_atomic(&profile.join(MODS_FILE), serde_yaml_ng::to_string(mods)?.as_bytes())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedMod {
    /// `Owner-Name`.
    pub name: String,
    pub version: Version,
    #[serde(default = "yes")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportList {
    profile_name: String,
    #[serde(default)]
    mods: Vec<SharedMod>,
}

/// A profile someone shared. Everything in it is untrusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedProfile {
    pub name: String,
    pub mods: Vec<SharedMod>,
    /// Settings files, at the path inside a profile where they belong.
    pub configs: Vec<(PathBuf, Vec<u8>)>,
}

fn is_settings_file(path: &str) -> bool {
    let lower = path.to_lowercase();
    [".cfg", ".txt", ".json", ".yml", ".yaml", ".ini"].iter().any(|ext| lower.ends_with(ext))
}

/// Files that belong to the mod loader or to the manager. Taking these from a
/// stranger could change which program the game loads, so they never travel.
fn is_internal(path: &str) -> bool {
    let lower = path.to_lowercase();
    let parts: Vec<&str> = lower.split('/').collect();
    matches!(lower.as_str(), "mods.yml" | "export.r2x" | "doorstop_config.ini" | ".doorstop_version")
        || matches!(parts[0], "_state" | "dotnet")
        || lower.starts_with("bepinex/core/")
        || matches!(parts[..], ["bepinex", "plugins", _, "manifest.json"])
}

/// Builds the `.r2z` for a profile folder.
pub fn export_r2z(profile: &Path, name: &str) -> Result<Vec<u8>> {
    let mods = read_mods(profile)?
        .into_iter()
        .map(|m| SharedMod { name: m.name, version: m.version_number, enabled: m.enabled })
        .collect();
    let list = serde_yaml_ng::to_string(&ExportList { profile_name: name.to_string(), mods })?;
    let mut files = vec![(EXPORT_FILE.to_string(), list.into_bytes())];
    for rel in walk_files(profile)? {
        let path = slashed(&rel);
        // r2modman keeps this one folder under a shorter name.
        let (inside, wanted) = match path.strip_prefix("BepInEx/config/") {
            Some(rest) => (format!("config/{rest}"), true),
            None => (path.clone(), is_settings_file(&path) && !is_internal(&path)),
        };
        if wanted {
            files.push((inside, fs::read(profile.join(&rel))?));
        }
    }
    write_zip(files.iter().map(|(n, d)| (n.as_str(), d.as_slice())))
}

pub fn parse_r2z(bytes: &[u8]) -> Result<SharedProfile> {
    let mut list = None;
    let mut configs = Vec::new();
    for (path, data) in read_zip(bytes, PROFILE_LIMITS)? {
        let name = slashed(&path);
        if name == EXPORT_FILE {
            list = Some(
                serde_yaml_ng::from_slice::<ExportList>(&data).context("the shared mod list is damaged")?,
            );
            continue;
        }
        let target = match name.strip_prefix("config/") {
            Some(rest) => format!("BepInEx/config/{rest}"),
            None => name,
        };
        // Config folders may hold any type of file in r2modman. Programs are
        // never settings, so only known text formats are accepted here.
        if is_settings_file(&target) && !is_internal(&target) {
            configs.push((PathBuf::from(target), data));
        }
    }
    let list = list.context("This isn't an r2modman profile.")?;
    Ok(SharedProfile { name: list.profile_name, mods: list.mods, configs })
}

/// The text Thunderstore stores for a profile code.
pub fn encode_code(r2z: &[u8]) -> Result<String> {
    if r2z.len() > MAX_CODE_BYTES {
        bail!("This profile's settings are too large to share by code. Export it to a file instead.");
    }
    Ok(format!("{CODE_PREFIX}\n{}", STANDARD.encode(r2z)))
}

pub fn decode_code(text: &str) -> Result<Vec<u8>> {
    let body = text.trim().strip_prefix(CODE_PREFIX).context("This isn't an r2modman profile code.")?;
    let compact: String = body.split_whitespace().collect();
    STANDARD.decode(compact).context("the shared profile is damaged")
}

/// Splits `Owner-Name-1.2.3`. Owners can contain dashes; names can't.
pub fn split_dependency(text: &str) -> Result<(String, Version)> {
    let (name, version) = text.rsplit_once('-').with_context(|| format!("{text:?} isn't a mod version"))?;
    if !is_mod_name(name) {
        bail!("{text:?} isn't a mod version");
    }
    Ok((name.to_string(), version.parse()?))
}

/// Whether text is an `Owner-Name` that is also safe as a folder name.
pub fn is_mod_name(name: &str) -> bool {
    name.rsplit_once('-').is_some_and(|(owner, short)| !owner.is_empty() && !short.is_empty())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
        && crate::fsutil::is_safe_file_name(name)
        && !name.starts_with('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODS_YML: &str = "- manifestVersion: 1
  name: RiskofThunder-R2API_Core
  authorName: RiskofThunder
  websiteUrl: https://example.com
  displayName: R2API_Core
  description: Core
  gameVersion: '0'
  networkMode: both
  packageType: other
  installMode: managed
  installedAtTime: 1699999999999
  loaders: []
  dependencies:
    - bbepis-BepInExPack-5.4.2113
  incompatibilities: []
  optionalDependencies: []
  versionNumber:
    major: 5
    minor: 1
    patch: 1
  enabled: false
  onlineSource: true
  someFutureKey: kept
";

    #[test]
    fn r2modman_entries_survive_a_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(MODS_FILE), MODS_YML).unwrap();
        let mods = read_mods(dir.path()).unwrap();
        assert_eq!(mods[0].version_number.to_string(), "5.1.1");
        assert!(!mods[0].enabled);
        write_mods(dir.path(), &mods).unwrap();
        let a: serde_yaml_ng::Value = serde_yaml_ng::from_str(MODS_YML).unwrap();
        let b: serde_yaml_ng::Value =
            serde_yaml_ng::from_str(&fs::read_to_string(dir.path().join(MODS_FILE)).unwrap()).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn a_profile_survives_export_code_and_import() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        fs::write(p.join(MODS_FILE), MODS_YML).unwrap();
        for (path, text) in [
            ("BepInEx/config/a/mod.cfg", "setting"),
            ("BepInEx/plugins/X-Y/options.json", "{}"),
            ("BepInEx/plugins/X-Y/manifest.json", "{}"),
            ("BepInEx/plugins/X-Y/mod.dll", "code"),
            ("BepInEx/core/core.txt", "core"),
            ("doorstop_config.ini", "loader"),
        ] {
            fs::create_dir_all(p.join(path).parent().unwrap()).unwrap();
            fs::write(p.join(path), text).unwrap();
        }
        let code = encode_code(&export_r2z(p, "Run").unwrap()).unwrap();
        assert!(code.starts_with("#r2modman\n"));
        let shared = parse_r2z(&decode_code(&code).unwrap()).unwrap();
        assert_eq!(shared.name, "Run");
        assert_eq!(
            shared.mods,
            [SharedMod {
                name: "RiskofThunder-R2API_Core".into(),
                version: "5.1.1".parse().unwrap(),
                enabled: false
            }]
        );
        let paths: Vec<String> = shared.configs.iter().map(|(p, _)| slashed(p)).collect();
        assert_eq!(paths, ["BepInEx/config/a/mod.cfg", "BepInEx/plugins/X-Y/options.json"]);
    }

    #[test]
    fn a_shared_profile_cannot_bring_programs_or_loader_settings() {
        let list = b"profileName: Bad\nmods: []\n".as_slice();
        let zip = write_zip([
            (EXPORT_FILE, list),
            ("config/evil.dll", b"x"),
            ("BepInEx/plugins/evil.dll", b"x"),
            ("Doorstop_Config.ini", b"target=evil"),
            ("mods.yml", b"[]"),
            ("config/ok.cfg", b"x"),
        ])
        .unwrap();
        let shared = parse_r2z(&zip).unwrap();
        assert_eq!(shared.configs.len(), 1);
        let zip = write_zip([(EXPORT_FILE, list), ("config/../../../x.cfg", b"x")]).unwrap();
        assert!(parse_r2z(&zip).is_err());
    }

    #[test]
    fn dependency_strings() {
        let (name, version) = split_dependency("Some-Team-Mod_Name-1.20.3").unwrap();
        assert_eq!((name.as_str(), version.to_string().as_str()), ("Some-Team-Mod_Name", "1.20.3"));
        for bad in ["x", "a-b", "../a-b-1.0.0", "a-b-1.0", "a-b-1.0.x", "-b-1.0.0"] {
            assert!(split_dependency(bad).is_err(), "{bad}");
        }
    }
}
