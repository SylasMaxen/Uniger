//! The supported games and what differs between them.

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GameId {
    EldenRing,
    DarkSouls3,
    RiskOfRain2,
}

pub struct Game {
    pub id: GameId,
    pub name: &'static str,
    pub app_id: u32,
    /// The game's executable, relative to its Steam install folder.
    pub exe: &'static str,
    /// Process names that mean the game is running.
    pub processes: &'static [&'static str],
    /// Set for the FromSoftware games, which load mods through me3.
    pub souls: Option<Souls>,
}

pub struct Souls {
    /// What me3 calls the game.
    pub me3_name: &'static str,
    /// What Nexus Mods calls the game in its addresses.
    pub nexus_name: &'static str,
    /// The save folder's name inside %APPDATA%.
    pub save_dir: &'static str,
    pub save_file: &'static str,
    /// Whether the normal Steam launch runs Easy Anti-Cheat.
    pub has_anti_cheat: bool,
}

pub static GAMES: [Game; 3] = [
    Game {
        id: GameId::EldenRing,
        name: "Elden Ring",
        app_id: 1245620,
        exe: "Game/eldenring.exe",
        processes: &["eldenring.exe", "start_protected_game.exe"],
        souls: Some(Souls {
            me3_name: "eldenring",
            nexus_name: "eldenring",
            save_dir: "EldenRing",
            save_file: "ER0000.sl2",
            has_anti_cheat: true,
        }),
    },
    Game {
        id: GameId::DarkSouls3,
        name: "Dark Souls III",
        app_id: 374320,
        exe: "Game/DarkSoulsIII.exe",
        processes: &["DarkSoulsIII.exe"],
        souls: Some(Souls {
            me3_name: "darksouls3",
            nexus_name: "darksouls3",
            save_dir: "DarkSoulsIII",
            save_file: "DS30000.sl2",
            has_anti_cheat: false,
        }),
    },
    Game {
        id: GameId::RiskOfRain2,
        name: "Risk of Rain 2",
        app_id: 632360,
        exe: "Risk of Rain 2.exe",
        processes: &["Risk of Rain 2.exe"],
        souls: None,
    },
];

impl GameId {
    pub fn info(self) -> &'static Game {
        GAMES.iter().find(|g| g.id == self).expect("every id is in GAMES")
    }

    /// The name used for folders and by the window.
    pub fn slug(self) -> &'static str {
        match self {
            GameId::EldenRing => "elden-ring",
            GameId::DarkSouls3 => "dark-souls3",
            GameId::RiskOfRain2 => "risk-of-rain2",
        }
    }

    pub fn souls(self) -> Result<&'static Souls> {
        match &self.info().souls {
            Some(souls) => Ok(souls),
            None => bail!("{} doesn't use this feature.", self.info().name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_match_the_serialized_ids() {
        for game in &GAMES {
            assert_eq!(serde_json::to_value(game.id).unwrap(), game.id.slug());
        }
    }
}
