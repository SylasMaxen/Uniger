//! Moving files out of a game folder in a way that can be undone.
//!
//! The record is written before the first file moves. So after a crash each
//! listed file is still in the game folder, in the holding folder, or in both
//! with the same content, and [`put_back`] can tell which.

use crate::fsutil::{
    copy_atomic, is_safe_file_name, remove_empty_parents, safe_relative, sha256_file, slashed, write_atomic,
};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const RECORD: &str = "record.json";

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    created: u64,
    /// The profile that got copies of the mods.
    profile: String,
    game_dir: PathBuf,
    files: Vec<Entry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    path: String,
    sha256: String,
}

/// Files that were moved out together, as shown to the player.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Held {
    pub id: String,
    pub created: u64,
    pub profile: String,
    pub files: usize,
}

fn read(dir: &Path) -> Result<Record> {
    let path = dir.join(RECORD);
    let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("{} is damaged", path.display()))
}

/// Newest first.
pub fn list(root: &Path) -> Result<Vec<Held>> {
    let mut out = Vec::new();
    if root.is_dir() {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            if let Ok(r) = read(&entry.path()) {
                let id = entry.file_name().to_string_lossy().into_owned();
                out.push(Held { id, created: r.created, profile: r.profile, files: r.files.len() });
            }
        }
    }
    out.sort_by(|a, b| (b.created, &b.id).cmp(&(a.created, &a.id)));
    Ok(out)
}

/// The folder of something [`list`] returned.
fn find(root: &Path, id: &str) -> Result<PathBuf> {
    let dir = root.join(id);
    if !is_safe_file_name(id) || !dir.join(RECORD).is_file() {
        bail!("Those files are no longer in the holding folder.");
    }
    Ok(dir)
}

fn move_file(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to.parent().context("file has no folder")?)?;
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    // The game is often on another drive.
    copy_atomic(from, to)?;
    if sha256_file(from)? != sha256_file(to)? {
        bail!("{} changed while it was being moved.", from.display());
    }
    fs::remove_file(from).with_context(|| format!("removing {}", from.display()))
}

/// Moves `files` (relative paths and their hashes) from the game folder to a
/// new folder in `root`. If that fails partway, everything is put back.
pub fn take_out(
    root: &Path,
    created: u64,
    profile: &str,
    game_dir: &Path,
    files: &[(PathBuf, String)],
) -> Result<()> {
    let dir = (0..)
        .map(|n| root.join(format!("{created}-{n}")))
        .find(|d| !d.exists())
        .expect("there is always a free number");
    let record = Record {
        created,
        profile: profile.to_string(),
        game_dir: game_dir.to_path_buf(),
        files: files.iter().map(|(p, h)| Entry { path: slashed(p), sha256: h.clone() }).collect(),
    };
    write_atomic(&dir.join(RECORD), &serde_json::to_vec_pretty(&record)?)?;
    for (rel, _) in files {
        if let Err(e) = move_file(&game_dir.join(rel), &dir.join("files").join(rel)) {
            let e = e.context(format!("moving {}", game_dir.join(rel).display()));
            return match restore(&dir) {
                Ok(_) => Err(e),
                Err(undo) => Err(e.context(format!("The moved files are in {}: {undo:#}", dir.display()))),
            };
        }
    }
    for (rel, _) in files {
        if let Some(parent) = game_dir.join(rel).parent() {
            remove_empty_parents(parent, game_dir);
        }
    }
    Ok(())
}

/// Moves files back where they were. A file that has been replaced in the
/// meantime is left alone and its original stays held. Returns warnings.
pub fn put_back(root: &Path, id: &str) -> Result<Vec<String>> {
    restore(&find(root, id)?)
}

fn restore(dir: &Path) -> Result<Vec<String>> {
    let record = read(dir)?;
    if !record.game_dir.is_dir() {
        bail!("{} no longer exists. The files are in {}.", record.game_dir.display(), dir.display());
    }
    let mut warnings = Vec::new();
    let mut keep = false;
    for entry in &record.files {
        let rel = safe_relative(&entry.path)?;
        let (held, target) = (dir.join("files").join(&rel), record.game_dir.join(&rel));
        match (held.is_file(), target.exists()) {
            (true, false) => move_file(&held, &target)?,
            (true, true) if target.is_file() && sha256_file(&target)? == entry.sha256 => {}
            (true, true) => {
                keep = true;
                warnings
                    .push(format!("{} exists again with other content, so it was kept.", target.display()));
            }
            (false, true) => {}
            (false, false) => warnings.push(format!("{} is missing.", held.display())),
        }
    }
    if keep {
        warnings.push(format!("The originals of those files are still in {}.", dir.display()));
    } else {
        fs::remove_dir_all(dir)?;
    }
    Ok(warnings)
}

/// Deletes held files for good.
pub fn discard(root: &Path, id: &str) -> Result<()> {
    let dir = find(root, id)?;
    fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::sha256_bytes;

    fn rig() -> (tempfile::TempDir, PathBuf, PathBuf, Vec<(PathBuf, String)>) {
        let tmp = tempfile::tempdir().unwrap();
        let (game, root) = (tmp.path().join("game"), tmp.path().join("held"));
        fs::create_dir_all(game.join("mod/parts")).unwrap();
        fs::write(game.join("game.exe"), "game").unwrap();
        let files = ["mod/parts/a.dcx", "loader.dll"].map(|p| {
            fs::write(game.join(p), p).unwrap();
            (PathBuf::from(p), sha256_bytes(p.as_bytes()))
        });
        (tmp, game, root, files.to_vec())
    }

    #[test]
    fn files_go_out_and_come_back() {
        let (_tmp, game, root, files) = rig();
        take_out(&root, 1, "Run", &game, &files).unwrap();
        assert!(!game.join("mod").exists() && !game.join("loader.dll").exists());
        assert!(game.join("game.exe").is_file());
        let held = list(&root).unwrap();
        assert_eq!((held.len(), held[0].files), (1, 2));
        assert!(put_back(&root, &held[0].id).unwrap().is_empty());
        assert_eq!(fs::read_to_string(game.join("mod/parts/a.dcx")).unwrap(), "mod/parts/a.dcx");
        assert!(list(&root).unwrap().is_empty());
        assert!(put_back(&root, "../held").is_err());
    }

    #[test]
    fn a_failed_move_puts_everything_back() {
        let (_tmp, game, root, mut files) = rig();
        files.push(("gone.dll".into(), String::new()));
        assert!(take_out(&root, 1, "Run", &game, &files).is_err());
        assert!(game.join("mod/parts/a.dcx").is_file() && game.join("loader.dll").is_file());
    }

    #[test]
    fn an_interrupted_move_can_be_undone() {
        let (_tmp, game, root, files) = rig();
        take_out(&root, 1, "Run", &game, &files).unwrap();
        // As if it stopped after copying a file but before deleting the original.
        fs::write(game.join("loader.dll"), "loader.dll").unwrap();
        assert!(put_back(&root, "1-0").unwrap().is_empty());
        assert!(game.join("mod/parts/a.dcx").is_file() && list(&root).unwrap().is_empty());
    }

    #[test]
    fn a_newer_file_is_never_overwritten() {
        let (_tmp, game, root, files) = rig();
        take_out(&root, 1, "Run", &game, &files).unwrap();
        fs::write(game.join("loader.dll"), "newer").unwrap();
        assert_eq!(put_back(&root, "1-0").unwrap().len(), 2);
        assert_eq!(fs::read_to_string(game.join("loader.dll")).unwrap(), "newer");
        assert_eq!(fs::read_to_string(root.join("1-0/files/loader.dll")).unwrap(), "loader.dll");
        discard(&root, "1-0").unwrap();
        assert!(list(&root).unwrap().is_empty());
    }
}
