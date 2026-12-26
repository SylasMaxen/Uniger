//! Finding Steam, the games it installed, and me3.

use crate::games::Game;
use std::fs;
use std::path::{Path, PathBuf};

/// Steam's folder, from the registry.
#[cfg(windows)]
pub fn find_steam() -> Option<PathBuf> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let candidates = [
        (HKEY_CURRENT_USER, "Software\\Valve\\Steam", "SteamPath"),
        (HKEY_LOCAL_MACHINE, "SOFTWARE\\WOW6432Node\\Valve\\Steam", "InstallPath"),
    ];
    candidates.into_iter().find_map(|(hive, key, value)| {
        let path: String = RegKey::predef(hive).open_subkey(key).ok()?.get_value(value).ok()?;
        // SteamPath uses forward slashes.
        let path = PathBuf::from(path.replace('/', "\\"));
        path.join("steam.exe").is_file().then_some(path)
    })
}

/// Uniger runs on Windows. Elsewhere Steam can still be set by hand for tests.
#[cfg(not(windows))]
pub fn find_steam() -> Option<PathBuf> {
    None
}

/// The values of `key` in a Valve KeyValues file. Both files read here put one
/// `"key" "value"` pair on each line, so a line scan is enough.
fn vdf_values(text: &str, key: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.trim().splitn(5, '"');
            parts.next()?;
            let found = parts.next()?;
            parts.next()?;
            let value = parts.next()?;
            found.eq_ignore_ascii_case(key).then(|| value.replace("\\\\", "\\"))
        })
        .collect()
}

/// Where Steam installed a game, if it did.
pub fn find_game(steam: &Path, game: &Game) -> Option<PathBuf> {
    let mut libraries = vec![steam.to_path_buf()];
    if let Ok(text) = fs::read_to_string(steam.join("steamapps/libraryfolders.vdf")) {
        libraries.extend(vdf_values(&text, "path").into_iter().map(PathBuf::from));
    }
    libraries.into_iter().find_map(|library| {
        let apps = library.join("steamapps");
        let manifest = fs::read_to_string(apps.join(format!("appmanifest_{}.acf", game.app_id))).ok()?;
        let dir = vdf_values(&manifest, "installdir").into_iter().next()?;
        let path = apps.join("common").join(dir);
        path.join(game.exe).is_file().then_some(path)
    })
}

/// Accepts the install folder, or the `Game` folder inside it.
pub fn normalize_game_folder(chosen: &Path, game: &Game) -> Option<PathBuf> {
    [Some(chosen), chosen.parent()]
        .into_iter()
        .flatten()
        .find(|p| p.join(game.exe).is_file())
        .map(Path::to_path_buf)
}

/// me3.exe in the places its installer uses, then on PATH.
pub fn find_me3(local_app_data: &Path) -> Option<PathBuf> {
    let installed = ["Programs/garyttierney/me3/bin", "garyttierney/me3/bin"]
        .into_iter()
        .map(|dir| local_app_data.join(dir));
    let on_path =
        std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default();
    installed.chain(on_path).map(|dir| dir.join("me3.exe")).find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::GameId;

    #[test]
    fn a_game_in_a_second_library_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let (steam, lib) = (dir.path().join("steam"), dir.path().join("lib2"));
        fs::create_dir_all(steam.join("steamapps")).unwrap();
        let game_dir = lib.join("steamapps/common/ELDEN RING/Game");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("eldenring.exe"), "").unwrap();
        fs::write(
            steam.join("steamapps/libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}",
                lib.display().to_string().replace('\\', "\\\\")
            ),
        )
        .unwrap();
        fs::write(
            lib.join("steamapps/appmanifest_1245620.acf"),
            "\"AppState\"\n{\n\t\"installdir\"\t\t\"ELDEN RING\"\n}",
        )
        .unwrap();
        let game = GameId::EldenRing.info();
        let found = find_game(&steam, game).unwrap();
        assert_eq!(found, lib.join("steamapps").join("common").join("ELDEN RING"));
        assert_eq!(normalize_game_folder(&game_dir, game).unwrap(), found);
        assert!(find_game(&steam, GameId::DarkSouls3.info()).is_none());
    }
}
