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
    /// The profile that got copies of the mods, or none if they were only set
    /// aside to make the game vanilla.
    profile: Option<String>,
    game_dir: PathBuf,
    files: Vec<Entry>,
    #[serde(default)]
    stand_in: Option<StandIn>,
}

/// A held file that is also copied back under another held file's name, because
/// the game needs it there: a mod had renamed the original.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StandIn {
    pub from: String,
    pub to: String,
    pub sha256: String,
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
    /// None if the files were set aside to make the game vanilla.
    pub profile: Option<String>,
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
    profile: Option<&str>,
    game_dir: &Path,
    files: &[(PathBuf, String)],
    stand_in: Option<StandIn>,
) -> Result<()> {
    let dir = (0..)
        .map(|n| root.join(format!("{created}-{n}")))
        .find(|d| !d.exists())
        .expect("there is always a free number");
    let record = Record {
        created,
        profile: profile.map(String::from),
        game_dir: game_dir.to_path_buf(),
        files: files.iter().map(|(p, h)| Entry { path: slashed(p), sha256: h.clone() }).collect(),
        stand_in,
    };
    write_atomic(&dir.join(RECORD), &serde_json::to_vec_pretty(&record)?)?;
    if let Err(e) = move_all(&dir, &record) {
        return match restore(&dir) {
            Ok(_) => Err(e),
            Err(undo) => Err(e.context(format!("The moved files are in {}: {undo:#}", dir.display()))),
        };
    }
    for (rel, _) in files {
        if let Some(parent) = game_dir.join(rel).parent() {
            remove_empty_parents(parent, game_dir);
        }
    }
    Ok(())
}

fn move_all(dir: &Path, record: &Record) -> Result<()> {
    let held = dir.join("files");
    for entry in &record.files {
        let from = record.game_dir.join(&entry.path);
        move_file(&from, &held.join(&entry.path)).with_context(|| format!("moving {}", from.display()))?;
    }
    if let Some(s) = &record.stand_in {
        copy_atomic(&held.join(&s.from), &record.game_dir.join(&s.to))?;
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
    if let Some(s) = &record.stand_in {
        let (from, to) = (safe_relative(&s.from)?, safe_relative(&s.to)?);
        let target = record.game_dir.join(&to);
        let still_kept = |rel: &Path| dir.join("files").join(rel).is_file();
        // Only the copy made here is removed, and only while its original exists.
        // A newer file from a game update stays.
        if still_kept(&to)
            && (still_kept(&from) || record.game_dir.join(&from).is_file())
            && target.is_file()
            && sha256_file(&target)? == s.sha256
        {
            fs::remove_file(&target).with_context(|| format!("removing {}", target.display()))?;
        }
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
        remove_if_empty(dir.parent());
    }
    Ok(warnings)
}

/// Deletes held files for good.
pub fn discard(root: &Path, id: &str) -> Result<()> {
    let dir = find(root, id)?;
    fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))?;
    remove_if_empty(Some(root));
    Ok(())
}

fn remove_if_empty(dir: Option<&Path>) {
    if let Some(dir) = dir {
        let _ = fs::remove_dir(dir);
    }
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
        take_out(&root, 1, Some("Run"), &game, &files, None).unwrap();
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
        assert!(take_out(&root, 1, Some("Run"), &game, &files, None).is_err());
        assert!(game.join("mod/parts/a.dcx").is_file() && game.join("loader.dll").is_file());
    }

    #[test]
    fn an_interrupted_move_can_be_undone() {
        let (_tmp, game, root, files) = rig();
        take_out(&root, 1, Some("Run"), &game, &files, None).unwrap();
        // As if it stopped after copying a file but before deleting the original.
        fs::write(game.join("loader.dll"), "loader.dll").unwrap();
        assert!(put_back(&root, "1-0").unwrap().is_empty());
        assert!(game.join("mod/parts/a.dcx").is_file() && list(&root).unwrap().is_empty());
    }

    #[test]
    fn a_newer_file_is_never_overwritten() {
        let (_tmp, game, root, files) = rig();
        take_out(&root, 1, Some("Run"), &game, &files, None).unwrap();
        fs::write(game.join("loader.dll"), "newer").unwrap();
        assert_eq!(put_back(&root, "1-0").unwrap().len(), 2);
        assert_eq!(fs::read_to_string(game.join("loader.dll")).unwrap(), "newer");
        assert_eq!(fs::read_to_string(root.join("1-0/files/loader.dll")).unwrap(), "loader.dll");
        discard(&root, "1-0").unwrap();
        assert!(list(&root).unwrap().is_empty());
    }

    /// `guard` is a mod's fake, and `guard.original` the game's own file.
    fn swapped() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let (tmp, game, root, _) = rig();
        let files = [("guard", "fake"), ("guard.original", "real")].map(|(p, text)| {
            fs::write(game.join(p), text).unwrap();
            (PathBuf::from(p), sha256_bytes(text.as_bytes()))
        });
        let stand_in =
            StandIn { from: "guard.original".into(), to: "guard".into(), sha256: files[1].1.clone() };
        take_out(&root, 1, None, &game, &files, Some(stand_in)).unwrap();
        assert_eq!(fs::read_to_string(game.join("guard")).unwrap(), "real");
        assert!(!game.join("guard.original").exists());
        (tmp, game, root)
    }

    #[test]
    fn a_renamed_original_goes_back_in_place_and_can_be_undone() {
        let (_tmp, game, root) = swapped();
        assert!(put_back(&root, "1-0").unwrap().is_empty());
        assert_eq!(fs::read_to_string(game.join("guard")).unwrap(), "fake");
        assert_eq!(fs::read_to_string(game.join("guard.original")).unwrap(), "real");
        assert!(!root.exists());
    }

    #[test]
    fn a_game_update_is_kept_instead_of_the_fake() {
        let (_tmp, game, root) = swapped();
        fs::write(game.join("guard"), "updated").unwrap();
        assert_eq!(put_back(&root, "1-0").unwrap().len(), 2);
        assert_eq!(fs::read_to_string(game.join("guard")).unwrap(), "updated");
    }
}
