//! Adding files to a game folder in a way that can always be undone.
//!
//! The journal is written before the first file is touched, and every copy is
//! atomic. So after a crash each listed file is either still the original or
//! exactly what Uniger wrote, and [`undeploy`] can tell which.

use crate::fsutil::{copy_atomic, remove_empty_parents, safe_relative, sha256_file, slashed, write_atomic};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize, Deserialize)]
struct Journal {
    game_dir: PathBuf,
    entries: Vec<Entry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    path: String,
    /// Hash of the file Uniger puts there.
    deployed: String,
    /// Hash of the file that was there before, whose copy is in `originals`.
    original: Option<String>,
}

fn journal_path(state: &Path) -> PathBuf {
    state.join("journal.json")
}

/// Copies `files` (relative paths under `source`) into the game folder, after
/// undoing whatever was deployed before.
pub fn deploy(state: &Path, source: &Path, files: &[PathBuf], game_dir: &Path) -> Result<Vec<String>> {
    let warnings = undeploy(state)?;
    let originals = state.join("originals");
    let mut entries = Vec::new();
    for rel in files {
        let target = game_dir.join(rel);
        let original = if target.is_file() {
            // Backups are complete before the journal exists to refer to them.
            copy_atomic(&target, &originals.join(rel))?;
            Some(sha256_file(&target)?)
        } else {
            None
        };
        entries.push(Entry { path: slashed(rel), deployed: sha256_file(&source.join(rel))?, original });
    }
    let journal = Journal { game_dir: game_dir.to_path_buf(), entries };
    write_atomic(&journal_path(state), &serde_json::to_vec_pretty(&journal)?)?;
    for rel in files {
        copy_atomic(&source.join(rel), &game_dir.join(rel))?;
    }
    Ok(warnings)
}

/// Puts the game folder back as it was. Safe to call at any time, including
/// after an interrupted [`deploy`] or [`undeploy`]. Returns warnings about files
/// that something else changed in the meantime, which are left alone.
pub fn undeploy(state: &Path) -> Result<Vec<String>> {
    let path = journal_path(state);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let journal: Journal =
        serde_json::from_slice(&bytes).with_context(|| format!("{} is damaged", path.display()))?;
    let originals = state.join("originals");
    let mut warnings = Vec::new();
    let mut keep_originals = false;
    for entry in &journal.entries {
        let rel = safe_relative(&entry.path)?;
        let target = journal.game_dir.join(&rel);
        let current = if target.is_file() { Some(sha256_file(&target)?) } else { None };
        match (&current, &entry.original) {
            (current, original) if current == original => {}
            (Some(hash), _) if *hash != entry.deployed => {
                keep_originals |= entry.original.is_some();
                warnings.push(format!(
                    "{} was changed by another program, so it was left as it is.",
                    target.display()
                ));
            }
            (Some(_), None) => {
                fs::remove_file(&target).with_context(|| format!("removing {}", target.display()))?;
                if let Some(parent) = target.parent() {
                    remove_empty_parents(parent, &journal.game_dir);
                }
            }
            (_, Some(_)) => copy_atomic(&originals.join(&rel), &target)?,
            (None, None) => unreachable!("covered by the first arm"),
        }
    }
    fs::remove_file(&path)?;
    if keep_originals {
        let kept = state.join(format!("originals-kept-{}", crate::fsutil::now_millis()));
        fs::rename(&originals, &kept)?;
        warnings.push(format!("The original files are kept in {}.", kept.display()));
    } else if originals.is_dir() {
        fs::remove_dir_all(&originals)?;
    }
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::walk_files;
    use std::collections::BTreeMap;

    struct Rig {
        _dir: tempfile::TempDir,
        state: PathBuf,
        source: PathBuf,
        game: PathBuf,
    }

    fn rig() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let p = |s: &str| dir.path().join(s);
        let (state, source, game) = (p("state"), p("source"), p("game"));
        for (path, text) in [
            (source.join("winhttp.dll"), "loader"),
            (source.join("sub/new.txt"), "new"),
            (game.join("winhttp.dll"), "game original"),
            (game.join("game.exe"), "exe"),
        ] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        Rig { state, source, game, _dir: dir }
    }

    fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        walk_files(dir).unwrap().into_iter().map(|p| (p.clone(), fs::read(dir.join(p)).unwrap())).collect()
    }

    fn files() -> Vec<PathBuf> {
        vec!["winhttp.dll".into(), "sub/new.txt".into()]
    }

    #[test]
    fn fifty_switches_leave_the_game_unchanged() {
        let r = rig();
        let before = snapshot(&r.game);
        for _ in 0..50 {
            deploy(&r.state, &r.source, &files(), &r.game).unwrap();
            assert_eq!(fs::read_to_string(r.game.join("winhttp.dll")).unwrap(), "loader");
            assert!(undeploy(&r.state).unwrap().is_empty());
            assert_eq!(snapshot(&r.game), before);
        }
        assert!(!r.game.join("sub").exists());
        assert!(snapshot(&r.state).is_empty());
    }

    #[test]
    fn a_deploy_stopped_at_any_file_can_be_undone() {
        for copied in 0..=2 {
            let r = rig();
            let before = snapshot(&r.game);
            deploy(&r.state, &r.source, &files(), &r.game).unwrap();
            // Rebuild the folder as if only the first `copied` files were written.
            if copied < 2 {
                fs::remove_dir_all(r.game.join("sub")).unwrap();
            }
            if copied < 1 {
                fs::write(r.game.join("winhttp.dll"), "game original").unwrap();
            }
            assert!(undeploy(&r.state).unwrap().is_empty());
            assert_eq!(snapshot(&r.game), before, "stopped after {copied}");
        }
    }

    #[test]
    fn deploying_twice_keeps_the_real_original() {
        let r = rig();
        let before = snapshot(&r.game);
        deploy(&r.state, &r.source, &files(), &r.game).unwrap();
        deploy(&r.state, &r.source, &files(), &r.game).unwrap();
        undeploy(&r.state).unwrap();
        assert_eq!(snapshot(&r.game), before);
    }

    #[test]
    fn a_file_changed_by_a_game_update_is_left_alone() {
        let r = rig();
        deploy(&r.state, &r.source, &files(), &r.game).unwrap();
        fs::write(r.game.join("winhttp.dll"), "from an update").unwrap();
        let warnings = undeploy(&r.state).unwrap();
        assert_eq!(warnings.len(), 2);
        assert_eq!(fs::read_to_string(r.game.join("winhttp.dll")).unwrap(), "from an update");
        assert!(snapshot(&r.state).values().any(|v| v == b"game original"));
    }
}
