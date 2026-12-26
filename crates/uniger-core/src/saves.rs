//! FromSoftware saves: one file per profile, plus backups.
//!
//! Files are only ever copied from the vanilla save to a modded one. Nothing
//! here can write a modded save over the vanilla save, because a backup is
//! always restored to the name it was taken from.

use crate::fsutil::{copy_atomic, is_safe_file_name, now_millis, sha256_file, write_atomic};
use crate::games::{GameId, Souls};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Automatic backups kept per game. Ones made by hand are never removed.
const KEEP_AUTOMATIC: usize = 30;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedFile {
    /// The Steam account folder the save belongs to.
    pub account: String,
    pub name: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Backup {
    pub id: String,
    pub created: u64,
    pub reason: String,
    pub automatic: bool,
    pub files: Vec<SavedFile>,
}

pub struct Saves<'a> {
    game: GameId,
    souls: &'static Souls,
    /// The game's save folder, which holds one folder per Steam account.
    root: PathBuf,
    backups: &'a Path,
}

impl<'a> Saves<'a> {
    pub fn new(game: GameId, app_data: &Path, backups: &'a Path) -> Result<Self> {
        let souls = game.souls()?;
        Ok(Self { game, souls, root: app_data.join(souls.save_dir), backups })
    }

    pub fn folder(&self) -> &Path {
        &self.root
    }

    fn accounts(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        if !self.root.is_dir() {
            return Ok(out);
        }
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            // Elden Ring names the folder with a decimal Steam ID, Dark Souls III in hex.
            if entry.file_type()?.is_dir() && name.len() >= 8 && name.bytes().all(|b| b.is_ascii_hexdigit()) {
                out.push(name);
            }
        }
        out.sort();
        Ok(out)
    }

    /// Every save file, including those of other tools such as Seamless Co-op.
    pub fn current(&self) -> Result<Vec<SavedFile>> {
        let mut out = Vec::new();
        for account in self.accounts()? {
            for entry in fs::read_dir(self.root.join(&account))? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                let lower = name.to_lowercase();
                let kind = lower.strip_suffix(".bak").unwrap_or(&lower);
                if entry.file_type()?.is_file() && (kind.ends_with(".sl2") || kind.ends_with(".co2")) {
                    let sha256 = sha256_file(&entry.path())?;
                    out.push(SavedFile { account: account.clone(), name, sha256 });
                }
            }
        }
        out.sort_by(|a, b| (&a.account, &a.name).cmp(&(&b.account, &b.name)));
        Ok(out)
    }

    /// The hash of each account's vanilla save.
    pub fn vanilla_hashes(&self) -> Result<BTreeMap<String, String>> {
        Ok(self
            .current()?
            .into_iter()
            .filter(|f| f.name.eq_ignore_ascii_case(self.souls.save_file))
            .map(|f| (f.account, f.sha256))
            .collect())
    }

    /// Gives a profile its own save, starting as a copy of the vanilla one.
    /// An existing modded save is never touched. Returns how many were made.
    pub fn seed(&self, save_file: &str) -> Result<usize> {
        if !is_safe_file_name(save_file) || save_file.eq_ignore_ascii_case(self.souls.save_file) {
            bail!("A modded profile can't use the vanilla save.");
        }
        let mut made = 0;
        for account in self.accounts()? {
            let dir = self.root.join(account);
            let (vanilla, modded) = (dir.join(self.souls.save_file), dir.join(save_file));
            if vanilla.is_file() && !modded.exists() {
                copy_atomic(&vanilla, &modded)?;
                made += 1;
            }
        }
        Ok(made)
    }

    fn dir(&self) -> PathBuf {
        self.backups.join(self.game.slug())
    }

    /// Newest first.
    pub fn list(&self) -> Result<Vec<Backup>> {
        let mut out = Vec::new();
        if self.dir().is_dir() {
            for entry in fs::read_dir(self.dir())? {
                // A folder without a readable list is an unfinished backup.
                if let Ok(bytes) = fs::read(entry?.path().join("backup.json"))
                    && let Ok(backup) = serde_json::from_slice::<Backup>(&bytes)
                {
                    out.push(backup);
                }
            }
        }
        out.sort_by(|a, b| (b.created, &b.id).cmp(&(a.created, &a.id)));
        Ok(out)
    }

    /// Copies all saves aside. An automatic backup is skipped when nothing has
    /// changed since the newest one.
    pub fn backup(&self, reason: &str, automatic: bool) -> Result<Option<Backup>> {
        let files = self.current()?;
        let existing = self.list()?;
        if files.is_empty() || (automatic && existing.first().is_some_and(|b| b.files == files)) {
            return Ok(None);
        }
        let created = now_millis();
        let id = (0..)
            .map(|n| format!("{created}-{n}"))
            .find(|id| !self.dir().join(id).exists())
            .expect("there is always a free number");
        let dir = self.dir().join(&id);
        for file in &files {
            let to = dir.join(&file.account).join(&file.name);
            copy_atomic(&self.root.join(&file.account).join(&file.name), &to)?;
            if sha256_file(&to)? != file.sha256 {
                bail!("A save changed while it was being backed up. Close the game and try again.");
            }
        }
        let backup = Backup { id, created, reason: reason.to_string(), automatic, files };
        // Written last, so a half-finished backup is never offered.
        write_atomic(&dir.join("backup.json"), &serde_json::to_vec_pretty(&backup)?)?;
        for old in existing.iter().filter(|b| b.automatic).skip(KEEP_AUTOMATIC - 1) {
            if is_safe_file_name(&old.id) {
                let _ = fs::remove_dir_all(self.dir().join(&old.id));
            }
        }
        Ok(Some(backup))
    }

    /// Puts one file from a backup back where it came from, after backing up
    /// what is there now.
    pub fn restore(&self, id: &str, account: &str, name: &str) -> Result<()> {
        let backup =
            self.list()?.into_iter().find(|b| b.id == id).context("That backup no longer exists.")?;
        let file = backup
            .files
            .iter()
            .find(|f| f.account == account && f.name == name)
            .context("That save isn't in the backup.")?;
        if !is_safe_file_name(id) || !is_safe_file_name(account) || !is_safe_file_name(name) {
            bail!("The backup's file list is damaged.");
        }
        let from = self.dir().join(id).join(account).join(name);
        if sha256_file(&from)? != file.sha256 {
            bail!("This backup is damaged, so nothing was restored.");
        }
        self.backup("Before restoring a backup", true)?;
        copy_atomic(&from, &self.root.join(account).join(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCOUNT: &str = "76561198000000001";

    fn rig() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let account = dir.path().join("appdata/EldenRing").join(ACCOUNT);
        fs::create_dir_all(&account).unwrap();
        fs::write(account.join("ER0000.sl2"), "vanilla").unwrap();
        let backups = dir.path().join("backups");
        (dir, account, backups)
    }

    fn saves<'a>(dir: &tempfile::TempDir, backups: &'a Path) -> Saves<'a> {
        Saves::new(GameId::EldenRing, &dir.path().join("appdata"), backups).unwrap()
    }

    #[test]
    fn seeding_copies_once_and_only_away_from_vanilla() {
        let (dir, account, backups) = rig();
        let s = saves(&dir, &backups);
        assert_eq!(s.seed("run.sl2").unwrap(), 1);
        fs::write(account.join("run.sl2"), "modded progress").unwrap();
        assert_eq!(s.seed("run.sl2").unwrap(), 0);
        assert_eq!(fs::read_to_string(account.join("run.sl2")).unwrap(), "modded progress");
        assert_eq!(fs::read_to_string(account.join("ER0000.sl2")).unwrap(), "vanilla");
        for bad in ["ER0000.sl2", "er0000.SL2", "../x.sl2"] {
            assert!(s.seed(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn restoring_puts_a_file_back_under_its_own_name() {
        let (dir, account, backups) = rig();
        let s = saves(&dir, &backups);
        s.seed("run.sl2").unwrap();
        let first = s.backup("test", true).unwrap().unwrap();
        assert!(s.backup("test", true).unwrap().is_none(), "nothing changed");
        assert!(s.backup("by hand", false).unwrap().is_some());

        fs::write(account.join("ER0000.sl2"), "broken").unwrap();
        fs::write(account.join("run.sl2"), "modded").unwrap();
        s.restore(&first.id, ACCOUNT, "ER0000.sl2").unwrap();
        assert_eq!(fs::read_to_string(account.join("ER0000.sl2")).unwrap(), "vanilla");
        assert_eq!(fs::read_to_string(account.join("run.sl2")).unwrap(), "modded");

        // What was replaced can itself be recovered.
        let safety = &s.list().unwrap()[0];
        s.restore(&safety.id.clone(), ACCOUNT, "ER0000.sl2").unwrap();
        assert_eq!(fs::read_to_string(account.join("ER0000.sl2")).unwrap(), "broken");
    }

    #[test]
    fn a_damaged_backup_is_not_restored() {
        let (dir, account, backups) = rig();
        let s = saves(&dir, &backups);
        let b = s.backup("test", true).unwrap().unwrap();
        fs::write(backups.join("elden-ring").join(&b.id).join(ACCOUNT).join("ER0000.sl2"), "rot").unwrap();
        assert!(s.restore(&b.id, ACCOUNT, "ER0000.sl2").is_err());
        assert_eq!(fs::read_to_string(account.join("ER0000.sl2")).unwrap(), "vanilla");
    }

    #[test]
    fn old_automatic_backups_are_pruned_but_not_manual_ones() {
        let (dir, account, backups) = rig();
        let s = saves(&dir, &backups);
        s.backup("by hand", false).unwrap();
        for i in 0..KEEP_AUTOMATIC + 5 {
            fs::write(account.join("ER0000.sl2"), format!("{i}")).unwrap();
            s.backup("auto", true).unwrap();
        }
        let list = s.list().unwrap();
        assert_eq!(list.iter().filter(|b| b.automatic).count(), KEEP_AUTOMATIC);
        assert_eq!(list.iter().filter(|b| !b.automatic).count(), 1);
    }
}
