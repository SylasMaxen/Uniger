//! Keeping a profile the same as one that someone else manages.
//!
//! The manager publishes a [`Pack`]. Everyone else's profile holds a [`Link`]
//! to it, and [`compare_unity`] and [`compare_souls`] say what differs.

use crate::fsutil::{sha256_bytes, slashed, write_atomic};
use crate::games::GameId;
use crate::r2modman::{InstalledMod, SharedProfile, parse_r2z};
use crate::souls::{NexusFile, Part, SoulsMod, SoulsProfile};
use crate::thunderstore::title;
use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Kept in the profile's folder. Without a settings file's ending, neither
/// Uniger nor r2modman puts it in an exported profile.
pub const LINK_FILE: &str = "uniger.sync";
const FORMAT: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    /// Publishes this profile.
    Manager,
    /// Follows someone else's.
    Member,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub gist: String,
    pub role: Role,
    /// Hashes of the shared settings files this profile last received. A
    /// player's own changes stay until the manager changes the same file.
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
}

impl Link {
    pub fn load(profile: &Path) -> Result<Option<Self>> {
        let path = profile.join(LINK_FILE);
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .with_context(|| format!("{} is damaged", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn save(&self, profile: &Path) -> Result<()> {
        write_atomic(&profile.join(LINK_FILE), &serde_json::to_vec_pretty(self)?)
    }

    pub fn remove(profile: &Path) -> Result<()> {
        match fs::remove_file(profile.join(LINK_FILE)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).context("removing the sync link"),
            _ => Ok(()),
        }
    }
}

/// One Elden Ring or Dark Souls III mod in a shared profile. The mod itself is
/// never shared, only how to recognise it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackMod {
    pub name: String,
    pub enabled: bool,
    #[serde(default)]
    pub parts: Vec<Part>,
    #[serde(default)]
    pub archive_sha256: Option<String>,
    #[serde(default)]
    pub content_sha256: Option<String>,
    #[serde(default)]
    pub nexus: Option<NexusFile>,
}

impl From<SoulsMod> for PackMod {
    fn from(m: SoulsMod) -> Self {
        Self {
            name: m.name,
            enabled: m.enabled,
            parts: m.parts,
            archive_sha256: m.archive_sha256,
            content_sha256: m.content_sha256,
            nexus: m.nexus,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    Unity(SharedProfile),
    Souls(Vec<PackMod>),
}

/// A published profile. Everything in it is untrusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pack {
    pub game: GameId,
    pub name: String,
    pub content: Content,
}

/// How a [`Pack`] is stored.
#[derive(Serialize, Deserialize)]
struct Stored {
    format: u32,
    game: GameId,
    name: String,
    /// A base64 `.r2z`, for Risk of Rain 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    r2z: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mods: Option<Vec<PackMod>>,
}

pub fn encode_unity(game: GameId, name: &str, r2z: &[u8]) -> Result<String> {
    encode(game, name, Some(STANDARD.encode(r2z)), None)
}

pub fn encode_souls(game: GameId, name: &str, mods: Vec<PackMod>) -> Result<String> {
    encode(game, name, None, Some(mods))
}

fn encode(game: GameId, name: &str, r2z: Option<String>, mods: Option<Vec<PackMod>>) -> Result<String> {
    let stored = Stored { format: FORMAT, game, name: name.to_string(), r2z, mods };
    Ok(serde_json::to_string_pretty(&stored)?)
}

pub fn decode(text: &str) -> Result<Pack> {
    #[derive(Deserialize)]
    struct Header {
        format: u32,
    }
    let header: Header = serde_json::from_str(text).context("the shared profile is damaged")?;
    if header.format > FORMAT {
        bail!("This profile was shared with a newer version of Uniger. Update Uniger to use it.");
    }
    let stored: Stored = serde_json::from_str(text).context("the shared profile is damaged")?;
    let content = match (stored.game.info().souls.is_some(), stored.r2z, stored.mods) {
        (false, Some(r2z), _) => {
            let mut shared =
                parse_r2z(&STANDARD.decode(r2z.trim()).context("the shared profile is damaged")?)?;
            let mut seen = HashSet::new();
            shared.mods.retain(|m| seen.insert(m.name.clone()));
            Content::Unity(shared)
        }
        (true, _, Some(mods)) => Content::Souls(mods),
        _ => bail!("the shared profile is damaged"),
    };
    Ok(Pack { game: stored.game, name: stored.name, content })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    New,
    /// Another version than the shared one.
    Outdated,
    /// Not in the shared profile, or no longer.
    Removed,
    /// The same mod, turned on or off or ordered differently.
    Setup,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub kind: Kind,
    pub name: String,
    pub detail: String,
    /// Whether the player has to download something themselves.
    pub by_hand: bool,
    pub nexus_mod: Option<u32>,
}

impl Change {
    fn new(kind: Kind, name: &str, detail: impl Into<String>) -> Self {
        Self { kind, name: name.to_string(), detail: detail.into(), by_hand: false, nexus_mod: None }
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "Should be on" } else { "Should be off" }
}

/// Hashes of a shared profile's settings files.
pub fn settings_hashes(shared: &SharedProfile) -> BTreeMap<String, String> {
    shared.configs.iter().map(|(path, data)| (slashed(path), sha256_bytes(data))).collect()
}

/// Settings files the manager changed since this profile last got them.
pub fn changed_settings(shared: &SharedProfile, link: &Link) -> Vec<(PathBuf, Vec<u8>)> {
    let changed = |path: &Path, data: &[u8]| link.settings.get(&slashed(path)) != Some(&sha256_bytes(data));
    shared.configs.iter().filter(|(path, data)| changed(path, data)).cloned().collect()
}

/// What to change so that `mine` becomes `shared`. The loader can't be turned
/// off, so its switch is ignored.
pub fn compare_unity(
    shared: &SharedProfile,
    mine: &[InstalledMod],
    is_loader: impl Fn(&str) -> bool,
) -> Vec<Change> {
    let mut out = Vec::new();
    for want in &shared.mods {
        let name = title(&want.name);
        match mine.iter().find(|m| m.name == want.name) {
            None => out.push(Change::new(Kind::New, &name, format!("Version {}", want.version))),
            Some(have) if have.version_number != want.version => out.push(Change::new(
                Kind::Outdated,
                &name,
                format!("You have {}, the shared profile has {}", have.version_number, want.version),
            )),
            Some(have) if have.enabled != want.enabled && !is_loader(&want.name) => {
                out.push(Change::new(Kind::Setup, &name, on_off(want.enabled)))
            }
            Some(_) => {}
        }
    }
    for have in mine.iter().filter(|m| !shared.mods.iter().any(|w| w.name == m.name)) {
        out.push(Change::new(Kind::Removed, &title(&have.name), "Not in the shared profile"));
    }
    out
}

/// Whether two mods are the same files, or `None` if that can't be told.
fn same_files(want: &PackMod, have: &SoulsMod) -> Option<bool> {
    let pairs = [(&want.content_sha256, &have.content_sha256), (&want.archive_sha256, &have.archive_sha256)];
    let hashes = pairs.into_iter().find_map(|(a, b)| Some(a.as_ref()? == b.as_ref()?));
    hashes.or_else(|| Some(want.nexus.as_ref()?.version == have.nexus.as_ref()?.version))
}

type Rule<'a> = &'a dyn Fn(&PackMod, &SoulsMod) -> bool;

/// Finds the player's copy of each shared mod: first by content, then by
/// Nexus page and name, then by either alone.
fn pair(shared: &[PackMod], mine: &[SoulsMod]) -> Vec<Option<usize>> {
    let page = |w: &PackMod, h: &SoulsMod| matches!((&w.nexus, &h.nexus), (Some(a), Some(b)) if a.mod_id == b.mod_id);
    let named = |w: &PackMod, h: &SoulsMod| w.name.to_lowercase() == h.name.to_lowercase();
    let rules: [Rule; 4] = [
        &|w, h| w.content_sha256.is_some() && w.content_sha256 == h.content_sha256,
        &|w, h| page(w, h) && named(w, h),
        &page,
        &named,
    ];
    let mut found = vec![None; shared.len()];
    let mut taken = HashSet::new();
    for rule in rules {
        for (i, want) in shared.iter().enumerate().filter(|(i, _)| found[*i].is_none()).collect::<Vec<_>>() {
            let hit = mine.iter().enumerate().position(|(j, have)| !taken.contains(&j) && rule(want, have));
            if let Some(j) = hit {
                taken.insert(j);
                found[i] = Some(j);
            }
        }
    }
    found
}

/// Whether the choices inside a mod match, such as which color it uses.
fn same_parts(want: &PackMod, have: &SoulsMod) -> bool {
    want.parts
        .iter()
        .all(|w| !have.parts.iter().any(|h| h.kind == w.kind && h.path == w.path && h.enabled != w.enabled))
}

/// What to change so that `mine` loads the same mods as `shared`. Mods that are
/// turned off on both sides don't matter.
pub fn compare_souls(shared: &[PackMod], mine: &[SoulsMod]) -> Vec<Change> {
    let pairs = pair(shared, mine);
    let mut out = Vec::new();
    for (want, at) in shared.iter().zip(&pairs) {
        let have = at.map(|j| &mine[j]);
        let version = |n: &Option<NexusFile>| n.as_ref().map(|n| n.version.clone()).filter(|v| !v.is_empty());
        let by_hand = |kind, detail: String| Change {
            by_hand: true,
            nexus_mod: want.nexus.as_ref().map(|n| n.mod_id),
            ..Change::new(kind, &want.name, detail)
        };
        match have {
            None if want.enabled => {
                let detail = version(&want.nexus).map(|v| format!("Version {v}")).unwrap_or_default();
                out.push(by_hand(Kind::New, detail));
            }
            Some(have) if want.enabled && same_files(want, have) == Some(false) => {
                let detail = match (version(&have.nexus), version(&want.nexus)) {
                    (Some(a), Some(b)) if a != b => format!("You have {a}, the shared profile has {b}"),
                    (_, Some(b)) => format!("Your files differ from the shared version {b}"),
                    _ => "Your files differ from the shared ones".into(),
                };
                out.push(by_hand(Kind::Outdated, detail));
            }
            Some(have) if have.enabled != want.enabled => {
                out.push(Change::new(Kind::Setup, &want.name, on_off(want.enabled)))
            }
            Some(have) if want.enabled && !same_parts(want, have) => {
                out.push(Change::new(Kind::Setup, &want.name, "Uses different options"))
            }
            _ => {}
        }
    }
    for (j, have) in mine.iter().enumerate() {
        if have.enabled && !pairs.contains(&Some(j)) {
            out.push(Change::new(
                Kind::Removed,
                &have.name,
                "Not in the shared profile, so it gets turned off",
            ));
        }
    }
    let order: Vec<usize> = pairs.iter().flatten().copied().collect();
    if !order.is_sorted() {
        out.push(Change::new(Kind::Setup, "Load order", "Mods load in a different order"));
    }
    out
}

/// Does what [`compare_souls`] lists, except for downloads. Mods that aren't
/// shared are turned off, not deleted, because they were downloaded by hand.
pub fn apply_souls(shared: &[PackMod], profile: &mut SoulsProfile) {
    let pairs = pair(shared, &profile.mods);
    let mut left: Vec<Option<SoulsMod>> = std::mem::take(&mut profile.mods).into_iter().map(Some).collect();
    for (want, at) in shared.iter().zip(pairs) {
        let Some(mut have) = at.and_then(|j| left[j].take()) else { continue };
        have.enabled = want.enabled;
        for part in &mut have.parts {
            if let Some(w) = want.parts.iter().find(|w| w.kind == part.kind && w.path == part.path) {
                part.enabled = w.enabled;
            }
        }
        profile.mods.push(have);
    }
    for mut extra in left.into_iter().flatten() {
        extra.enabled = false;
        profile.mods.push(extra);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::souls::PartKind;

    fn local(name: &str, nexus: Option<(u32, &str)>, content: &str) -> SoulsMod {
        SoulsMod {
            id: name.to_lowercase(),
            name: name.into(),
            enabled: true,
            parts: vec![Part { kind: PartKind::Assets, path: "".into(), enabled: true }],
            archive_sha256: None,
            content_sha256: Some(content.into()),
            nexus: nexus.map(|(mod_id, version)| NexusFile { mod_id, version: version.into() }),
        }
    }

    fn kinds(shared: &[PackMod], mine: &[SoulsMod]) -> Vec<(Kind, String, bool)> {
        compare_souls(shared, mine).into_iter().map(|c| (c.kind, c.name, c.by_hand)).collect()
    }

    #[test]
    fn souls_changes_are_listed_and_the_rest_is_applied() {
        let theirs = [
            local("Moveset", Some((7, "2.0")), "m2"),
            local("Armor", Some((8, "1.0")), "a"),
            local("Boss", None, "b"),
        ];
        let shared: Vec<PackMod> = theirs.iter().cloned().map(PackMod::from).collect();
        assert!(compare_souls(&shared, &theirs).is_empty());

        // A renamed copy is still the same mod.
        let mut armor = local("My armor", None, "a");
        armor.enabled = false;
        let mine = vec![armor, local("Moveset", Some((7, "1.0")), "m1"), local("Extra", None, "e")];
        assert_eq!(
            kinds(&shared, &mine),
            [
                (Kind::Outdated, "Moveset".to_string(), true),
                (Kind::Setup, "Armor".into(), false),
                (Kind::New, "Boss".into(), true),
                (Kind::Removed, "Extra".into(), false),
                (Kind::Setup, "Load order".into(), false),
            ]
        );
        let mut profile = SoulsProfile { name: "P".into(), save_file: "s".into(), mods: mine };
        apply_souls(&shared, &mut profile);
        let state: Vec<_> = profile.mods.iter().map(|m| (m.name.as_str(), m.enabled)).collect();
        assert_eq!(state, [("Moveset", true), ("My armor", true), ("Extra", false)]);
        assert!(compare_souls(&shared, &profile.mods).iter().all(|c| c.by_hand));

        // Adding the new version leaves the old one as an extra to turn off.
        profile.mods.push(local("Moveset", Some((7, "2.0")), "m2"));
        profile.mods.push(local("Boss", None, "b"));
        assert!(kinds(&shared, &profile.mods).contains(&(Kind::Removed, "Moveset".into(), false)));
        apply_souls(&shared, &mut profile);
        assert!(compare_souls(&shared, &profile.mods).is_empty());
    }

    #[test]
    fn several_files_from_one_nexus_page_are_told_apart() {
        let theirs = [local("Main", Some((7, "2")), "x2"), local("Optional", Some((7, "2")), "y2")];
        let shared: Vec<PackMod> = theirs.iter().cloned().map(PackMod::from).collect();
        let mine = [local("Optional", Some((7, "2")), "y2")];
        assert_eq!(kinds(&shared, &mine), [(Kind::New, "Main".to_string(), true)]);
    }

    #[test]
    fn packs_from_the_future_or_for_the_wrong_kind_of_game_are_refused() {
        let text = encode_souls(GameId::EldenRing, "P", vec![]).unwrap();
        assert_eq!(decode(&text).unwrap().content, Content::Souls(vec![]));
        let newer = text.replace("\"format\": 1", "\"format\": 2, \"other\": {}");
        assert!(decode(&newer).unwrap_err().to_string().contains("newer version"));
        assert!(decode(&text.replace("elden-ring", "risk-of-rain2")).is_err());
        assert!(decode("{}").is_err());
    }
}
