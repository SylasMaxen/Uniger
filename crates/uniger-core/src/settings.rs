//! Uniger's own settings and the record of which profile each game is on.

use crate::fsutil::write_atomic;
use crate::games::GameId;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// Folders chosen by hand, used instead of what Steam reports.
    pub game_paths: BTreeMap<GameId, PathBuf>,
    pub me3_path: Option<PathBuf>,
    pub steam_path: Option<PathBuf>,
    /// Work directly in r2modman's profile folder instead of Uniger's own.
    pub share_r2modman_folder: bool,
    /// The connected GitHub account, for sharing profiles. Its token is kept elsewhere.
    pub github: Option<String>,
    pub state: BTreeMap<GameId, GameState>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GameState {
    /// The active profile, or `None` for vanilla.
    pub active: Option<String>,
    /// The profile to go back to when the mods in the game folder are put back.
    pub return_to: Option<String>,
    /// Hash of each account's vanilla save when modded play last began.
    pub vanilla_saves: BTreeMap<String, String>,
}

impl Settings {
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).with_context(|| format!("{} is damaged", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_atomic(path, &serde_json::to_vec_pretty(self)?)
    }

    pub fn active(&self, game: GameId) -> Option<&str> {
        self.state.get(&game)?.active.as_deref()
    }
}
