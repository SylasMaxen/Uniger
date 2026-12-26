//! Finding and downloading Risk of Rain 2 mods on Thunderstore.

use crate::Progress;
use crate::fsutil::{now_millis, write_atomic};
use crate::r2modman::{SharedMod, Version, is_mod_name, split_dependency};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const SITE: &str = "https://thunderstore.io";
const COMMUNITY: &str = "riskofrain2";
const MAX_INDEX_PART: u64 = 512 << 20;
const MAX_PACKAGE: u64 = 2 << 30;
const MAX_CODE: u64 = 64 << 20;

/// The part of Thunderstore's mod list that Uniger uses.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Package {
    /// `Owner-Name`.
    #[serde(rename = "full_name")]
    pub name: String,
    pub owner: String,
    #[serde(default)]
    pub rating_score: i64,
    #[serde(default)]
    pub is_pinned: bool,
    #[serde(default)]
    pub is_deprecated: bool,
    #[serde(default)]
    pub has_nsfw_content: bool,
    #[serde(default)]
    pub date_updated: String,
    #[serde(default)]
    pub categories: Vec<String>,
    /// Newest first, as Thunderstore sends them.
    pub versions: Vec<PackageVersion>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageVersion {
    pub version_number: Version2,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default)]
    pub downloads: u64,
    #[serde(default)]
    pub website_url: Option<String>,
    #[serde(default)]
    pub file_size: u64,
}

/// A version Thunderstore writes as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version2(pub Version);

impl Serialize for Version2 {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Version2 {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?.parse().map(Version2).map_err(serde::de::Error::custom)
    }
}

impl Package {
    pub fn latest(&self) -> Option<&PackageVersion> {
        self.versions.iter().max_by_key(|v| v.version_number.0)
    }

    fn downloads(&self) -> u64 {
        self.versions.iter().map(|v| v.downloads).sum()
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Index {
    pub fetched_at: u64,
    pub packages: Vec<Package>,
    #[serde(skip)]
    by_name: HashMap<String, usize>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Sort {
    #[default]
    Downloads,
    Rating,
    Updated,
}

/// A search result.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub name: String,
    pub title: String,
    pub owner: String,
    pub version: String,
    pub description: String,
    pub icon: String,
    pub downloads: u64,
    pub rating: i64,
    pub updated: String,
}

impl Index {
    pub fn new(fetched_at: u64, packages: Vec<Package>) -> Self {
        let mut index = Self { fetched_at, packages, by_name: HashMap::new() };
        index.link();
        index
    }

    fn link(&mut self) {
        // Names become folder names and URLs, so odd ones are dropped here once.
        self.packages.retain(|p| is_mod_name(&p.name) && !p.versions.is_empty());
        self.by_name = self.packages.iter().enumerate().map(|(i, p)| (p.name.clone(), i)).collect();
    }

    pub fn get(&self, name: &str) -> Option<&Package> {
        self.by_name.get(name).map(|i| &self.packages[*i])
    }

    pub fn version(&self, name: &str, version: Version) -> Option<&PackageVersion> {
        self.get(name)?.versions.iter().find(|v| v.version_number.0 == version)
    }

    /// Mods matching every word, and how many there are in total.
    pub fn search(&self, text: &str, sort: Sort, offset: usize, limit: usize) -> (Vec<Hit>, usize) {
        let words: Vec<String> = text.to_lowercase().split_whitespace().map(String::from).collect();
        let mut found: Vec<(&Package, &PackageVersion)> = self
            .packages
            .iter()
            .filter(|p| !p.is_deprecated && !p.has_nsfw_content && p.name != "ebkr-r2modman")
            .filter_map(|p| Some((p, p.latest()?)))
            .filter(|(p, v)| {
                let text = format!("{} {}", p.name.replace('_', " "), v.description).to_lowercase();
                words.iter().all(|w| text.contains(w) || p.name.to_lowercase().contains(w))
            })
            .collect();
        match sort {
            Sort::Downloads => found.sort_by_key(|(p, _)| std::cmp::Reverse(p.downloads())),
            Sort::Rating => found.sort_by_key(|(p, _)| std::cmp::Reverse(p.rating_score)),
            // ISO dates sort as text.
            Sort::Updated => found.sort_by(|a, b| b.0.date_updated.cmp(&a.0.date_updated)),
        }
        let total = found.len();
        let hits = found
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|(p, v)| Hit {
                name: p.name.clone(),
                title: title(&p.name),
                owner: p.owner.clone(),
                version: v.version_number.0.to_string(),
                description: v.description.clone(),
                icon: v.icon.clone(),
                downloads: p.downloads(),
                rating: p.rating_score,
                updated: p.date_updated.clone(),
            })
            .collect();
        (hits, total)
    }

    /// The newest version of `names` plus everything they need, dependencies
    /// first. Mods in `installed` are only added again if named directly.
    pub fn resolve(&self, names: &[String], installed: &HashSet<String>) -> Result<Vec<SharedMod>> {
        fn visit(
            index: &Index,
            name: &str,
            seen: &mut HashSet<String>,
            out: &mut Vec<SharedMod>,
        ) -> Result<()> {
            if !seen.insert(name.to_string()) {
                return Ok(());
            }
            let latest = index
                .get(name)
                .and_then(Package::latest)
                .with_context(|| format!("{name} isn't on Thunderstore. Try refreshing the mod list."))?;
            for dependency in &latest.dependencies {
                visit(index, &split_dependency(dependency)?.0, seen, out)?;
            }
            out.push(SharedMod { name: name.to_string(), version: latest.version_number.0, enabled: true });
            Ok(())
        }
        let mut seen: HashSet<String> = installed.iter().filter(|n| !names.contains(n)).cloned().collect();
        let mut out = Vec::new();
        for name in names {
            visit(self, name, &mut seen, &mut out)?;
        }
        Ok(out)
    }
}

/// The readable part of `Owner-Name`.
pub fn title(name: &str) -> String {
    name.rsplit('-').next().unwrap_or(name).replace('_', " ")
}

pub struct Client {
    agent: ureq::Agent,
    site: String,
    cache: PathBuf,
}

impl Client {
    pub fn new(cache: &Path) -> Self {
        Self::for_site(cache, SITE)
    }

    /// Tests point this at a local server.
    pub fn for_site(cache: &Path, site: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .https_only(site.starts_with("https:"))
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .user_agent(concat!("Uniger/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self { agent, site: site.to_string(), cache: cache.to_path_buf() }
    }

    fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
        let mut response = self.agent.get(url).call().with_context(|| format!("downloading {url}"))?;
        let bytes = response.body_mut().with_config().limit(limit).read_to_vec();
        bytes.with_context(|| format!("downloading {url}"))
    }

    /// Thunderstore's list parts are gzip files. Depending on headers they
    /// arrive already unpacked, so look at the content.
    fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T> {
        let bytes = self.get(url, MAX_INDEX_PART)?;
        let parsed = if bytes.starts_with(&[0x1f, 0x8b]) {
            let mut plain = Vec::new();
            flate2::read::GzDecoder::new(&bytes[..]).take(MAX_INDEX_PART).read_to_end(&mut plain)?;
            serde_json::from_slice(&plain)
        } else {
            serde_json::from_slice(&bytes)
        };
        parsed.with_context(|| format!("reading the answer from {url}"))
    }

    fn index_file(&self) -> PathBuf {
        self.cache.join("thunderstore-index.json")
    }

    /// The list saved last time, if there is a readable one.
    pub fn cached_index(&self) -> Option<Index> {
        let mut index: Index = serde_json::from_slice(&fs::read(self.index_file()).ok()?).ok()?;
        index.link();
        Some(index)
    }

    pub fn fetch_index(&self, progress: Progress) -> Result<Index> {
        progress("Getting the Thunderstore mod list", 0, 1);
        let parts: Vec<String> =
            self.get_json(&format!("{}/c/{COMMUNITY}/api/v1/package-listing-index/", self.site))?;
        if parts.is_empty() {
            bail!("Thunderstore sent an empty mod list. Try again later.");
        }
        for url in &parts {
            if !self.is_thunderstore(url) {
                bail!("Thunderstore's mod list points to an unexpected address: {url}");
            }
        }
        let next = AtomicUsize::new(0);
        let done = AtomicUsize::new(0);
        let results: Mutex<Vec<Result<Vec<Package>>>> = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while let Some(url) = parts.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let result = self.get_json::<Vec<serde_json::Value>>(url).map(|items| {
                            // One odd entry shouldn't hide every other mod.
                            items.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect()
                        });
                        results.lock().expect("no panics while held").push(result);
                        let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                        progress("Getting the Thunderstore mod list", n, parts.len());
                    }
                });
            }
        });
        let mut packages = Vec::new();
        for result in results.into_inner().expect("no panics while held") {
            packages.extend(result?);
        }
        let index = Index::new(now_millis(), packages);
        write_atomic(&self.index_file(), &serde_json::to_vec(&index)?)?;
        Ok(index)
    }

    fn is_thunderstore(&self, url: &str) -> bool {
        if url.starts_with(&format!("{}/", self.site)) {
            return true;
        }
        let host = url.strip_prefix("https://").and_then(|r| r.split('/').next()).unwrap_or("");
        host == "thunderstore.io" || host.ends_with(".thunderstore.io")
    }

    /// Downloads a mod version, or reuses the copy from last time.
    pub fn download(&self, name: &str, version: Version, expected_size: Option<u64>) -> Result<PathBuf> {
        if !is_mod_name(name) {
            bail!("{name:?} isn't a mod name");
        }
        let file = self.cache.join("packages").join(format!("{name}-{version}.zip"));
        let right_size = |size: u64| expected_size.is_none_or(|e| e == 0 || e == size);
        if fs::metadata(&file).is_ok_and(|m| right_size(m.len())) {
            return Ok(file);
        }
        let (owner, short) = name.rsplit_once('-').expect("checked by is_mod_name");
        let bytes =
            self.get(&format!("{}/package/download/{owner}/{short}/{version}/", self.site), MAX_PACKAGE)?;
        if !right_size(bytes.len() as u64) {
            bail!("The download of {name} is incomplete. Try again.");
        }
        write_atomic(&file, &bytes)?;
        Ok(file)
    }

    pub fn create_code(&self, text: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct Created {
            key: String,
        }
        let created: Created = self
            .agent
            .post(format!("{}/api/experimental/legacyprofile/create/", self.site))
            .content_type("application/octet-stream")
            .send(text)
            .context("Thunderstore didn't accept the profile")?
            .body_mut()
            .read_json()
            .context("Thunderstore didn't return a code")?;
        Ok(created.key)
    }

    pub fn fetch_code(&self, code: &str) -> Result<String> {
        let code = code.trim();
        if !(8..=64).contains(&code.len()) || !code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            bail!("That doesn't look like a profile code.");
        }
        let bytes = self
            .get(&format!("{}/api/experimental/legacyprofile/get/{code}/", self.site), MAX_CODE)
            .context(
                "That code couldn't be opened. Codes stop working after a while, so ask for a new one.",
            )?;
        String::from_utf8(bytes).context("the shared profile is damaged")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn package(name: &str, versions: &[(&str, &[&str])]) -> Package {
        let versions: Vec<_> = versions
            .iter()
            .map(|(v, deps)| serde_json::json!({"version_number": v, "dependencies": deps, "description": format!("about {name}"), "downloads": 5}))
            .collect();
        let owner = name.rsplit_once('-').unwrap().0;
        serde_json::from_value(serde_json::json!({"full_name": name, "owner": owner, "versions": versions}))
            .unwrap()
    }

    #[test]
    fn dependencies_come_first_and_loops_end() {
        let index = Index::new(
            0,
            vec![
                package("A-Top", &[("2.0.0", &["B-Mid-1.0.0", "L-Loader-1.0.0"]), ("1.0.0", &[])]),
                package(
                    "B-Mid",
                    &[
                        ("1.0.0", &["L-Loader-1.0.0", "A-Top-1.0.0"]),
                        ("1.10.0", &["L-Loader-1.0.0", "A-Top-1.0.0"]),
                        ("1.9.0", &[]),
                    ],
                ),
                package("L-Loader", &[("3.0.0", &[])]),
            ],
        );
        let names = |installed: &[&str]| -> Vec<String> {
            let installed = installed.iter().map(|s| s.to_string()).collect();
            index
                .resolve(&["A-Top".into()], &installed)
                .unwrap()
                .into_iter()
                .map(|m| format!("{}-{}", m.name, m.version))
                .collect()
        };
        assert_eq!(names(&[]), ["L-Loader-3.0.0", "B-Mid-1.10.0", "A-Top-2.0.0"]);
        assert_eq!(names(&["L-Loader", "A-Top"]), ["B-Mid-1.10.0", "A-Top-2.0.0"]);
        assert!(index.resolve(&["No-Such".into()], &HashSet::new()).is_err());
    }

    #[test]
    fn search_matches_all_words() {
        let index = Index::new(
            0,
            vec![
                package("X-Better_UI", &[("1.0.0", &[])]),
                package("Y-Other", &[("1.0.0", &[])]),
                package("../evil-Mod", &[("1.0.0", &[])]),
            ],
        );
        assert_eq!(index.packages.len(), 2);
        assert_eq!(index.search("better ui", Sort::Downloads, 0, 10).0[0].name, "X-Better_UI");
        assert_eq!(index.search("about", Sort::Rating, 1, 10).1, 2);
        assert_eq!(index.search("nothing", Sort::Updated, 0, 10).1, 0);
    }
}
