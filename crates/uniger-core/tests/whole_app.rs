//! Drives the app the way the window does, against made-up game folders and a
//! local stand-in for Thunderstore. No real game or network is involved.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use uniger_core::archive::write_zip;
use uniger_core::fsutil::{slashed, walk_files};
use uniger_core::games::GameId::{self, *};
use uniger_core::gist::{Gists, Tokens};
use uniger_core::manager::{Folders, Manager};
use uniger_core::r2modman;
use uniger_core::sync::Kind;
use uniger_core::thunderstore::{Client, Sort};

const ACCOUNT: &str = "76561198000000001";
const DS3_ACCOUNT: &str = "0110000102345678";
const GIST: &str = "0123456789abcdef0123456789abcdef";
const QUIET: &(dyn Fn(&str, usize, usize) + Sync) = &|_, _, _| {};

type Pages = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;

/// Serves `pages` by path. A POST stores its body as profile code "test-code-1",
/// and gists can be created, changed and deleted.
fn serve(pages: Pages) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut length = 0;
            let mut authorized = false;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
                authorized |= line.to_lowercase().starts_with("authorization: bearer test_token");
                if line.trim().is_empty() {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let path = first.split(' ').nth(1).unwrap_or("").to_string();
            let mut pages = pages.lock().unwrap();
            let verb = first.split(' ').next().unwrap_or("");
            if path.starts_with("/gists") && verb != "GET" {
                assert!(authorized, "changing a gist needs the token");
                let page = format!("/gists/{GIST}");
                if verb == "DELETE" {
                    pages.remove(&page);
                } else {
                    let mut gist: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    gist["id"] = GIST.into();
                    let gist = serde_json::to_vec(&gist).unwrap();
                    pages.insert(page, gist.clone());
                    pages.insert("/gists".into(), gist);
                }
            } else if verb == "POST" {
                pages.insert("/api/experimental/legacyprofile/get/test-code-1/".into(), body);
                pages.insert(path.clone(), br#"{"key":"test-code-1"}"#.to_vec());
            }
            let (status, content) = match pages.get(&path) {
                Some(content) => ("200 OK", content.clone()),
                None => ("404 Not Found", Vec::new()),
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                content.len()
            )
            .unwrap();
            stream.write_all(&content).unwrap();
        }
    });
    address
}

struct Rig {
    dir: tempfile::TempDir,
    app: Manager,
    pages: Pages,
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    walk_files(dir).unwrap().iter().map(|p| (slashed(p), fs::read(dir.join(p)).unwrap())).collect()
}

fn package(name: &str, version: &str, deps: &[&str], zip: &[u8]) -> serde_json::Value {
    serde_json::json!({
        "full_name": name, "owner": name.rsplit_once('-').unwrap().0, "date_updated": "2026-01-01",
        "versions": [{ "version_number": version, "description": "d", "icon": "", "dependencies": deps,
                       "downloads": 1, "website_url": null, "file_size": zip.len() }],
    })
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let at = |p: &str| dir.path().join(p);
        let common = at("steam/steamapps/common");
        write(&at("steam/steam.exe"), "");
        for (id, folder, exe) in [
            (1245620, "ELDEN RING", "Game/eldenring.exe"),
            (374320, "DARK SOULS III", "Game/DarkSoulsIII.exe"),
            (632360, "Risk of Rain 2", "Risk of Rain 2.exe"),
        ] {
            write(&common.join(folder).join(exe), "game");
            write(
                &at(&format!("steam/steamapps/appmanifest_{id}.acf")),
                &format!("\"installdir\"\t\"{folder}\""),
            );
        }
        write(&common.join("ELDEN RING/Game/start_protected_game.exe"), "anti-cheat");
        write(&at("roaming/EldenRing").join(ACCOUNT).join("ER0000.sl2"), "vanilla ER");
        write(&at("roaming/DarkSoulsIII").join(DS3_ACCOUNT).join("DS30000.sl2"), "vanilla DS3");
        write(&at("local/garyttierney/me3/bin/me3.exe"), "");

        let pages: Pages = Default::default();
        let site = serve(pages.clone());
        let folders = Folders { data: at("uniger"), app_data: at("roaming"), local_app_data: at("local") };
        let client = Client::for_site(&at("uniger/cache"), &site);
        let gists = Gists::for_site(&site, &site, Tokens::memory());
        let mut app = Manager::with(folders, client, gists, |_| Ok(false));
        app.me3_url = format!("{site}/me3.zip");
        app.set_steam(Some(&at("steam"))).unwrap();

        let loader = write_zip([
            ("manifest.json", b"{}".as_slice()),
            ("BepInExPack/winhttp.dll", b"loader"),
            ("BepInExPack/doorstop_config.ini", b"[General]\ntarget_assembly=x"),
            ("BepInExPack/BepInEx/core/BepInEx.Preloader.dll", b"core"),
            ("BepInExPack/BepInEx/config/BepInEx.cfg", b"default"),
        ])
        .unwrap();
        let item = write_zip([("plugins/Items.dll", b"items".as_slice()), ("config/items.cfg", b"default")])
            .unwrap();
        let list = serde_json::to_vec(&serde_json::json!([
            package("bbepis-BepInExPack", "5.4.2122", &[], &loader),
            package("Some-Team-Items", "1.2.3", &["bbepis-BepInExPack-5.4.2100"], &item),
        ]))
        .unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&list).unwrap();
        {
            let mut p = pages.lock().unwrap();
            p.insert(
                "/c/riskofrain2/api/v1/package-listing-index/".into(),
                format!("[\"{site}/part\"]").into_bytes(),
            );
            p.insert("/part".into(), gz.finish().unwrap());
            p.insert("/package/download/bbepis/BepInExPack/5.4.2122/".into(), loader);
            p.insert("/package/download/Some-Team/Items/1.2.3/".into(), item);
        }
        Rig { app, pages, dir }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn game(&self, folder: &str) -> PathBuf {
        self.at("steam/steamapps/common").join(folder)
    }

    fn args(&self, game: GameId) -> String {
        let plan = self.app.current_plan(game).unwrap();
        let args: Vec<_> = plan.args.iter().map(|a| a.to_string_lossy()).collect();
        format!("{} {}", plan.program.file_name().unwrap().to_string_lossy(), args.join(" "))
    }
}

fn souls_round_trip(game: GameId, folder: &str, save: &str, me3_name: &str, app_id: &str) {
    let r = Rig::new();
    let untouched = snapshot(&r.game(folder));
    let save = r.at(save);
    let vanilla = fs::read(&save).unwrap();
    assert_eq!(r.args(game), format!("steam.exe -applaunch {app_id}"));

    let archive = r.at("Mod.zip");
    fs::write(&archive, write_zip([("parts/a.dcx", b"x".as_slice())]).unwrap()).unwrap();
    r.app.create_profile(game, "Run").unwrap();
    r.app.edit_souls(game, "Run", |p, dir| p.add_mod(dir, &archive).map(|_| ())).unwrap();
    r.app.switch(game, Some("Run")).unwrap();

    let args = r.args(game);
    assert!(args.starts_with(&format!("me3.exe launch --game {me3_name} --profile ")), "{args}");
    assert!(!args.contains("--online") && !args.contains("--exe"), "{args}");
    let me3 = fs::read_to_string(r.at("uniger/profiles").join(game.slug()).join("Run/uniger.me3")).unwrap();
    assert!(me3.contains("start_online = false"));

    let modded = save.with_file_name(r.app.souls_view(game, "Run").unwrap().save_file);
    assert_eq!(fs::read(&modded).unwrap(), vanilla);
    fs::write(&modded, "modded progress").unwrap();
    for _ in 0..10 {
        assert!(r.app.switch(game, None).unwrap().is_empty());
        assert_eq!(r.args(game), format!("steam.exe -applaunch {app_id}"));
        r.app.switch(game, Some("Run")).unwrap();
    }
    r.app.switch(game, None).unwrap();
    assert_eq!(fs::read(&save).unwrap(), vanilla);
    assert_eq!(fs::read(&modded).unwrap(), b"modded progress");
    assert_eq!(snapshot(&r.game(folder)), untouched);
}

#[test]
fn elden_ring_switches_save_and_anti_cheat_together() {
    let save = format!("roaming/EldenRing/{ACCOUNT}/ER0000.sl2");
    souls_round_trip(EldenRing, "ELDEN RING", &save, "eldenring", "1245620");
}

#[test]
fn dark_souls_3_switches_save_and_stays_offline() {
    let save = format!("roaming/DarkSoulsIII/{DS3_ACCOUNT}/DS30000.sl2");
    souls_round_trip(DarkSouls3, "DARK SOULS III", &save, "darksouls3", "374320");
}

#[test]
fn a_changed_vanilla_save_is_pointed_out_and_can_be_restored() {
    let r = Rig::new();
    let save = r.at("roaming/EldenRing").join(ACCOUNT).join("ER0000.sl2");
    r.app.create_profile(EldenRing, "Run").unwrap();
    r.app.switch(EldenRing, Some("Run")).unwrap();
    fs::write(&save, "overwritten").unwrap();
    assert_eq!(r.app.switch(EldenRing, None).unwrap().len(), 1);
    let oldest = r.app.saves_view(EldenRing).unwrap().backups.pop().unwrap();
    r.app.restore_save(EldenRing, &oldest.id, ACCOUNT, "ER0000.sl2").unwrap();
    assert_eq!(fs::read_to_string(&save).unwrap(), "vanilla ER");
}

#[test]
fn vanilla_is_held_back_when_mods_are_left_in_the_game_folder() {
    let r = Rig::new();
    write(&r.game("ELDEN RING").join("Game/dinput8.dll"), "loader");
    let result = r.app.launch(EldenRing, false).unwrap();
    assert!(!result.started);
    assert_eq!(result.concerns.len(), 1);
}

#[test]
fn hand_installed_mods_become_a_profile_and_can_be_put_back() {
    let r = Rig::new();
    let game = r.game("ELDEN RING");
    let clean = snapshot(&game);
    let toml = "[extension.mod_loader]\nmods = [{ name = \"Armor\", path = \"mod\" }]";
    for (path, text) in [
        ("Game/dinput8.dll", "loader"),
        ("Game/mods/Pause.dll", "pause"),
        ("Game/mods/Pause/keys.ini", "keys"),
        ("Game/ME2/config_eldenring.toml", toml),
        ("Game/ME2/mod/parts/a.dcx", "armor"),
        ("Game/regulation.bin", "modded"),
    ] {
        write(&game.join(path), text);
    }
    let before = snapshot(&game);
    let save = r.at("roaming/EldenRing").join(ACCOUNT).join("ER0000.sl2");
    r.app.create_profile(EldenRing, "Other").unwrap();
    r.app.switch(EldenRing, Some("Other")).unwrap();
    assert_eq!(r.app.launch(EldenRing, false).unwrap().concerns.len(), 1, "a modded start is held back too");
    r.app.switch(EldenRing, None).unwrap();

    let view = r.app.installed_mods(EldenRing).unwrap();
    let mut ids: Vec<String> = view.found.iter().map(|f| f.id.clone()).collect();
    assert_eq!(ids.len(), 5);
    let import = |name: &str, ids: &[String]| r.app.import_installed(EldenRing, name, ids, QUIET);
    assert!(import("Other", &ids).is_err(), "the name is taken");
    assert!(import("Old", &["Game/eldenring.exe".into()]).is_err());
    assert!(import("Old", &["loader: Elden Mod Loader".into()]).is_err(), "no mods");
    assert_eq!(snapshot(&game), before);
    assert_eq!(r.app.overview().unwrap().games[0].profiles, ["Other"]);

    assert_eq!(import("Old", &ids).unwrap().len(), 1, "the modded regulation.bin still needs Steam");
    let mut expected = clean.clone();
    expected.insert("Game/mods/Pause/keys.ini".into(), b"keys".to_vec());
    expected.insert("Game/regulation.bin".into(), b"modded".to_vec());
    assert_eq!(snapshot(&game), expected);
    assert_eq!(fs::read_to_string(&save).unwrap(), "vanilla ER");
    let mods = r.at("uniger/profiles/elden-ring/Old/mods");
    let files: Vec<String> = snapshot(&mods).into_keys().collect();
    assert_eq!(
        files,
        ["armor/parts/a.dcx", "pause/Pause.dll", "pause/Pause/keys.ini", "regulation-bin/regulation.bin"]
    );
    r.app.switch(EldenRing, Some("Old")).unwrap();
    let me3 = fs::read_to_string(r.at("uniger/profiles/elden-ring/Old/uniger.me3")).unwrap();
    assert!(
        me3.contains("path = \"mods/pause/Pause.dll\"") && me3.contains("path = \"mods/armor/\""),
        "{me3}"
    );
    r.app.switch(EldenRing, None).unwrap();
    let mut view = r.app.installed_mods(EldenRing).unwrap();
    assert_eq!((view.found.len(), view.held.len()), (1, 1), "only regulation.bin is left to offer");

    let held = view.held.remove(0);
    assert_eq!((held.profile.as_deref(), held.files), (Some("Old"), 4));
    assert!(r.app.put_back(EldenRing, &held.id).unwrap().is_empty());
    assert_eq!(snapshot(&game), before);

    ids.retain(|id| id != "Game/regulation.bin");
    assert!(import("Again", &ids).unwrap().is_empty());
    let id = r.app.installed_mods(EldenRing).unwrap().held[0].id.clone();
    r.app.discard_held(EldenRing, &id).unwrap();
    assert!(r.app.put_back(EldenRing, &id).is_err());
}

/// The same names as in a real folder with ReShade and the anti-cheat toggler.
fn add_reshade_and_toggler(game: &Path) {
    let crosire: String = "crosire".chars().flat_map(|c| [c, '\0']).collect();
    for (path, text) in [
        ("amd_ags_x64.dll", "stock"),
        ("regulation.bin", "stock"),
        ("steam_api64.dll", "stock"),
        ("movie/a.bk2", "stock"),
        ("crashdumps/metadata", "stock"),
        ("dxgi.dll", crosire.as_str()),
        ("ReShade.ini", "[GENERAL]\nPresetPath=.\\REVENANT_Lush.ini"),
        ("ReShade.log", "log"),
        ("ReShadePreset.ini", ""),
        ("REVENANT_Lush.ini", "PreprocessorDefinitions=A=1\nTechniques=Border@Border.fx"),
        ("reshade-shaders/Shaders/PD80/a.fx", "a"),
        ("reshade-shaders/Textures/lut.png", "b"),
        ("anti_cheat_toggler_config.ini", "[anti_cheat_toggler]"),
        ("anti_cheat_toggler_log.txt", "log"),
        ("anti_cheat_toggler_mod_list.txt", "dxgi.dll"),
        ("start_game_in_offline_mode.exe", "offline"),
        ("toggle_anti_cheat.exe", "toggler"),
        ("winhttp.dll", "safeguard"),
        ("steam_appid.txt", "1245620"),
        ("start_protected_game.exe.original", "older anti-cheat"),
    ] {
        write(&game.join("Game").join(path), text);
    }
}

#[test]
fn one_press_makes_the_game_vanilla_and_one_puts_the_mods_back() {
    let r = Rig::new();
    let game = r.game("ELDEN RING");
    add_reshade_and_toggler(&game);
    let before = snapshot(&game);
    r.app.create_profile(EldenRing, "Run").unwrap();
    r.app.switch(EldenRing, Some("Run")).unwrap();
    let view = r.app.vanilla_view(EldenRing).unwrap();
    let groups: Vec<_> = view.groups.iter().map(|g| (g.name.as_str(), g.files)).collect();
    assert_eq!(groups, [("ReShade", 7), ("Anti-cheat toggler", 8)]);

    for _ in 0..3 {
        assert!(r.app.make_vanilla(EldenRing, QUIET).unwrap().is_empty());
        let files = snapshot(&game.join("Game"));
        let names: Vec<_> = files.keys().map(String::as_str).collect();
        let own = [
            "amd_ags_x64.dll",
            "crashdumps/metadata",
            "eldenring.exe",
            "movie/a.bk2",
            "regulation.bin",
            "start_protected_game.exe",
            "steam_api64.dll",
        ];
        assert_eq!(names, own);
        assert_eq!(files["start_protected_game.exe"], b"anti-cheat");
        assert!(!game.join("Game/reshade-shaders").exists());
        assert_eq!(r.args(EldenRing), "steam.exe -applaunch 1245620");
        let view = r.app.vanilla_view(EldenRing).unwrap();
        assert!(view.groups.is_empty() && view.left.is_empty() && view.held.len() == 1);

        assert!(r.app.undo_vanilla(EldenRing).unwrap().is_empty());
        assert_eq!(snapshot(&game), before);
        assert!(!game.join("Uniger set aside").exists());
        assert!(r.args(EldenRing).starts_with("me3.exe"), "the profile is active again");
    }
}

#[test]
fn the_vanilla_switch_undoes_a_turned_off_anti_cheat() {
    let r = Rig::new();
    let game = r.game("ELDEN RING");
    add_reshade_and_toggler(&game);
    let guard = game.join("Game/start_protected_game.exe");
    write(&guard, "toggler");
    let before = snapshot(&game);
    assert!(r.app.make_vanilla(EldenRing, QUIET).unwrap().is_empty());
    assert_eq!(fs::read_to_string(&guard).unwrap(), "older anti-cheat");
    assert!(r.app.undo_vanilla(EldenRing).unwrap().is_empty());
    assert_eq!(snapshot(&game), before);
}

#[test]
fn mods_added_while_vanilla_are_set_aside_and_come_back_too() {
    let r = Rig::new();
    let game = r.game("ELDEN RING");
    add_reshade_and_toggler(&game);
    let before = snapshot(&game);
    r.app.make_vanilla(EldenRing, QUIET).unwrap();
    write(&game.join("Game/dxgi.dll"), "newer");
    r.app.make_vanilla(EldenRing, QUIET).unwrap();
    assert_eq!(r.app.vanilla_view(EldenRing).unwrap().held.len(), 2);
    assert_eq!(r.app.undo_vanilla(EldenRing).unwrap().len(), 2, "the older dxgi.dll is kept and named");
    assert_eq!(fs::read_to_string(game.join("Game/dxgi.dll")).unwrap(), "newer");
    let held = r.app.installed_mods(EldenRing).unwrap().held;
    assert_eq!(held.len(), 1);
    r.app.discard_held(EldenRing, &held[0].id).unwrap();
    let mut after = snapshot(&game);
    after.insert("Game/dxgi.dll".into(), before["Game/dxgi.dll"].clone());
    assert_eq!(after, before);
}

#[test]
fn me3_is_installed_updated_and_kept_when_an_update_fails() {
    let mut r = Rig::new();
    let own = r.at("uniger/me3/bin/me3.exe");
    r.app.set_me3(Some(&r.at("local/garyttierney/me3/bin/me3.exe"))).unwrap();
    assert!(!r.app.overview().unwrap().me3_is_own);
    fs::remove_dir_all(r.at("local/garyttierney")).unwrap();
    r.app.create_profile(EldenRing, "Run").unwrap();
    r.app.switch(EldenRing, Some("Run")).unwrap();
    assert_eq!(r.app.overview().unwrap().me3, None, "a copy that was removed doesn't count");
    assert!(r.app.current_plan(EldenRing).is_err());
    assert!(r.app.install_me3(QUIET).is_err(), "nothing to download yet");

    let release = |version: &'static [u8], files: &[&'static str]| {
        write_zip(files.iter().map(|f| (*f, version))).unwrap()
    };
    let all = ["bin/me3.exe", "bin/me3-launcher.exe", "bin/me3_mod_host.dll"];
    let offer = |r: &Rig, zip: Vec<u8>| r.pages.lock().unwrap().insert("/me3.zip".into(), zip);
    for version in [b"one".as_slice(), b"two"] {
        offer(&r, release(version, &all));
        r.app.install_me3(QUIET).unwrap();
        assert_eq!(fs::read(&own).unwrap(), version);
        let view = r.app.overview().unwrap();
        assert!(view.me3_is_own && view.me3.as_deref() == Some(&own));
        assert_eq!(r.app.current_plan(EldenRing).unwrap().program, own);
    }
    for broken in [release(b"three", &all[..2]), b"<html>".to_vec()] {
        offer(&r, broken);
        assert!(r.app.install_me3(QUIET).is_err());
        assert_eq!(fs::read(&own).unwrap(), b"two");
    }
    let left: Vec<_> = fs::read_dir(r.at("uniger"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(!left.iter().any(|n| n.starts_with(".me3-")), "{left:?}");

    r.app.me3_url = "http://127.0.0.1:1/me3.zip".into();
    assert!(r.app.install_me3(QUIET).unwrap_err().to_string().contains("downloaded"));
}

#[test]
fn nothing_changes_while_the_game_runs() {
    let r = Rig::new();
    r.app.create_profile(EldenRing, "Run").unwrap();
    let folders = Folders { data: r.at("uniger"), app_data: r.at("roaming"), local_app_data: r.at("local") };
    let busy =
        Manager::with(folders, Client::new(&r.at("cache")), Gists::new(Tokens::memory()), |_| Ok(true));
    assert!(busy.switch(EldenRing, Some("Run")).unwrap_err().to_string().contains("is running"));
    assert!(busy.launch(EldenRing, true).is_err());
    assert!(busy.install_me3(QUIET).unwrap_err().to_string().contains("is running"));
    assert!(busy.overview().unwrap().games[0].active.is_none());
}

#[test]
fn risk_of_rain_installs_switches_and_returns_to_vanilla() {
    let r = Rig::new();
    let game = r.game("Risk of Rain 2");
    let untouched = snapshot(&game);
    r.app.create_profile(RiskOfRain2, "Friends").unwrap();
    assert!(r.app.switch(RiskOfRain2, Some("Friends")).is_err(), "no loader yet");
    assert!(r.app.overview().unwrap().games[2].active.is_none());

    assert_eq!(r.app.search("items", Sort::Downloads, 0, QUIET).unwrap().total, 1);
    r.app.install("Friends", &["Some-Team-Items".into()], QUIET).unwrap();
    let profile = r.at("uniger/profiles/risk-of-rain2/Friends");
    let files: Vec<String> = snapshot(&profile).into_keys().collect();
    assert_eq!(
        files,
        [
            "BepInEx/config/BepInEx.cfg",
            "BepInEx/config/items.cfg",
            "BepInEx/core/BepInEx.Preloader.dll",
            "BepInEx/plugins/Some-Team-Items/Items.dll",
            "_state/bbepis-BepInExPack-state.yml",
            "doorstop_config.ini",
            "mods.yml",
            "winhttp.dll",
        ]
    );

    for _ in 0..50 {
        r.app.switch(RiskOfRain2, Some("Friends")).unwrap();
        assert_eq!(fs::read_to_string(game.join("winhttp.dll")).unwrap(), "loader");
        r.app.switch(RiskOfRain2, None).unwrap();
        assert_eq!(snapshot(&game), untouched);
    }
    r.app.switch(RiskOfRain2, Some("Friends")).unwrap();
    let args = r.args(RiskOfRain2);
    assert!(
        args.starts_with("steam.exe -applaunch 632360 --doorstop-enabled true --doorstop-target-assembly "),
        "{args}"
    );
    assert!(args.ends_with("BepInEx.Preloader.dll"), "{args}");
    assert!(r.app.delete_profile(RiskOfRain2, "Friends").is_err(), "active");
    r.app.rename_profile(RiskOfRain2, "Friends", "Pals").unwrap();
    assert!(r.args(RiskOfRain2).contains("Pals"));
}

#[test]
fn toggling_updating_and_removing_risk_of_rain_mods() {
    let r = Rig::new();
    r.app.create_profile(RiskOfRain2, "P").unwrap();
    r.app.install("P", &["Some-Team-Items".into()], QUIET).unwrap();
    let plugins = r.at("uniger/profiles/risk-of-rain2/P/BepInEx/plugins/Some-Team-Items");
    let config = r.at("uniger/profiles/risk-of-rain2/P/BepInEx/config/items.cfg");
    fs::write(&config, "mine").unwrap();

    r.app.set_mod_enabled("P", "Some-Team-Items", false).unwrap();
    assert!(plugins.join("Items.dll.old").is_file() && !plugins.join("Items.dll").exists());
    // Installing again keeps it off and keeps the player's settings.
    r.app.install("P", &["Some-Team-Items".into()], QUIET).unwrap();
    assert!(plugins.join("Items.dll.old").is_file() && !plugins.join("Items.dll").exists());
    assert_eq!(fs::read_to_string(&config).unwrap(), "mine");
    r.app.set_mod_enabled("P", "Some-Team-Items", true).unwrap();
    assert!(plugins.join("Items.dll").is_file());

    assert!(r.app.set_mod_enabled("P", "bbepis-BepInExPack", false).is_err());
    let view = r.app.unity_view("P").unwrap();
    assert_eq!(view[0].needed_by, ["Some-Team-Items"]);
    r.app.uninstall("P", "Some-Team-Items").unwrap();
    r.app.uninstall("P", "bbepis-BepInExPack").unwrap();
    let left: Vec<String> = snapshot(&r.at("uniger/profiles/risk-of-rain2/P")).into_keys().collect();
    assert_eq!(left, ["BepInEx/config/BepInEx.cfg", "BepInEx/config/items.cfg", "mods.yml"]);
}

#[test]
fn a_profile_code_recreates_the_profile() {
    let r = Rig::new();
    r.app.create_profile(RiskOfRain2, "Mine").unwrap();
    r.app.install("Mine", &["Some-Team-Items".into()], QUIET).unwrap();
    r.app.set_mod_enabled("Mine", "Some-Team-Items", false).unwrap();
    write(&r.at("uniger/profiles/risk-of-rain2/Mine/BepInEx/config/items.cfg"), "tuned");
    let code = r.app.export_code("Mine").unwrap();
    assert_eq!(code, "test-code-1");

    let shared = r.app.open_code(&code).unwrap();
    let view = r.app.describe_shared(&shared, QUIET).unwrap();
    assert_eq!((view.mods.len(), view.unavailable.len()), (2, 0));
    r.app.import_shared(&shared, "Copy", QUIET).unwrap();
    let (mut a, mut b) = (
        snapshot(&r.at("uniger/profiles/risk-of-rain2/Mine")),
        snapshot(&r.at("uniger/profiles/risk-of-rain2/Copy")),
    );
    // The lists differ only in install times.
    a.remove("mods.yml");
    b.remove("mods.yml");
    assert_eq!(a, b);
    assert!(r.app.open_code("not a code!").is_err());

    // A failed import leaves no half-made profile.
    r.pages.lock().unwrap().remove("/package/download/Some-Team/Items/1.2.3/");
    fs::remove_dir_all(r.at("uniger/cache/packages")).unwrap();
    assert!(r.app.import_shared(&shared, "Broken", QUIET).is_err());
    assert_eq!(r.app.overview().unwrap().games[2].profiles, ["Copy", "Mine"]);
}

#[test]
fn r2modman_profiles_can_be_copied_or_used_in_place() {
    let r = Rig::new();
    r.app.create_profile(RiskOfRain2, "Seed").unwrap();
    r.app.install("Seed", &["Some-Team-Items".into()], QUIET).unwrap();
    let theirs = r.at("roaming/r2modmanPlus-local/RiskOfRain2/profiles");
    assert!(r.app.share_r2modman_folder(true).is_err(), "r2modman isn't there");
    for (path, data) in snapshot(&r.at("uniger/profiles/risk-of-rain2/Seed")) {
        let to = theirs.join("Default").join(path);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::write(to, data).unwrap();
    }
    let before = snapshot(&theirs);
    r.app.copy_from_r2modman("Default", "From r2modman").unwrap();
    assert_eq!(r.app.unity_view("From r2modman").unwrap().len(), 2);
    assert_eq!(snapshot(&theirs), before);

    r.app.switch(RiskOfRain2, Some("Seed")).unwrap();
    r.app.share_r2modman_folder(true).unwrap();
    let game = &r.app.overview().unwrap().games[2];
    assert_eq!(
        (game.active.as_deref(), game.profiles.as_slice()),
        (None, ["Default".to_string()].as_slice())
    );
    assert!(!r.game("Risk of Rain 2").join("winhttp.dll").exists());
    r.app.set_mod_enabled("Default", "Some-Team-Items", false).unwrap();
    assert!(!r2modman::read_mods(&theirs.join("Default")).unwrap()[1].enabled);
}

#[test]
fn a_7z_mod_can_be_added() {
    let r = Rig::new();
    write(&r.at("src/Pack/parts/a.dcx"), "armor");
    sevenz_rust2::compress_to_path(r.at("src"), r.at("Armor.7z")).unwrap();
    r.app.create_profile(DarkSouls3, "Run").unwrap();
    r.app.edit_souls(DarkSouls3, "Run", |p, dir| p.add_mod(dir, &r.at("Armor.7z")).map(|_| ())).unwrap();
    let view = r.app.souls_view(DarkSouls3, "Run").unwrap();
    assert_eq!(view.mods[0].parts[0].path, "Pack");
    assert_eq!(
        fs::read_to_string(r.at("uniger/profiles/dark-souls3/Run/mods/armor/Pack/parts/a.dcx")).unwrap(),
        "armor"
    );
}

/// Publishes a newer Items mod on the stand-in Thunderstore.
fn release_items(r: &Rig, version: &str) {
    let zip = write_zip([("plugins/Items.dll", version.as_bytes())]).unwrap();
    let mut pages = r.pages.lock().unwrap();
    let mut gz = Vec::new();
    flate2::read::GzDecoder::new(&pages["/part"][..]).read_to_end(&mut gz).unwrap();
    let mut list: serde_json::Value = serde_json::from_slice(&gz).unwrap();
    let new = package("Some-Team-Items", version, &["bbepis-BepInExPack-5.4.2100"], &zip);
    list[1]["versions"].as_array_mut().unwrap().insert(0, new["versions"][0].clone());
    pages.insert("/part".into(), serde_json::to_vec(&list).unwrap());
    pages.insert(format!("/package/download/Some-Team/Items/{version}/"), zip);
}

fn connect(r: &Rig) {
    r.pages.lock().unwrap().insert("/user".into(), br#"{"login":"Boss"}"#.to_vec());
    r.app.connect_github("test_token").unwrap();
    assert_eq!(r.app.overview().unwrap().github.as_deref(), Some("Boss"));
}

#[test]
fn a_synced_risk_of_rain_profile_warns_and_updates_itself() {
    let r = Rig::new();
    let items = ["Some-Team-Items".to_string()];
    r.app.create_profile(RiskOfRain2, "Mine").unwrap();
    r.app.install("Mine", &items, QUIET).unwrap();
    assert!(r.app.publish(RiskOfRain2, "Mine").is_err(), "GitHub isn't connected");
    assert!(r.app.sync_status(RiskOfRain2, "Mine", true).unwrap().is_none());
    connect(&r);
    let link = r.app.publish(RiskOfRain2, "Mine").unwrap();
    assert!(!r.app.sync_status(RiskOfRain2, "Mine", true).unwrap().unwrap().unpublished);
    assert!(r.app.delete_profile(RiskOfRain2, "Mine").is_err(), "still shared");

    let preview = r.app.preview_sync(&link).unwrap();
    assert_eq!((preview.name.as_str(), preview.mods.len(), preview.settings_files), ("Mine", 2, 2));
    r.app.join_sync(&link, "Ours", QUIET).unwrap();
    let status = |fresh| r.app.sync_status(RiskOfRain2, "Ours", fresh).unwrap().unwrap();
    assert!(!status(true).is_outdated());

    // The player tunes one file, and the manager later changes the other.
    let folder = |name: &str| r.at("uniger/profiles/risk-of-rain2").join(name);
    write(&folder("Ours").join("BepInEx/config/items.cfg"), "my own");
    write(&folder("Mine").join("BepInEx/config/BepInEx.cfg"), "from the manager");
    release_items(&r, "1.3.0");
    r.app.refresh_index(QUIET).unwrap();
    r.app.install("Mine", &items, QUIET).unwrap();
    assert!(r.app.sync_status(RiskOfRain2, "Mine", true).unwrap().unwrap().unpublished);
    assert!(!status(true).is_outdated(), "not published yet");
    assert_eq!(r.app.publish(RiskOfRain2, "Mine").unwrap(), link);

    r.app.switch(RiskOfRain2, Some("Ours")).unwrap();
    let held = r.app.launch(RiskOfRain2, false).unwrap();
    assert!(!held.started);
    let view = held.sync.unwrap();
    assert_eq!((view.changes.len(), view.changes[0].kind, view.settings_files), (1, Kind::Outdated, 1));

    assert!(r.app.update_from_shared(RiskOfRain2, "Ours", QUIET).unwrap().is_empty());
    assert!(!status(true).is_outdated());
    let read = |path: &str| fs::read_to_string(folder("Ours").join(path)).unwrap();
    assert_eq!(read("BepInEx/plugins/Some-Team-Items/Items.dll"), "1.3.0");
    assert_eq!(read("BepInEx/config/BepInEx.cfg"), "from the manager");
    assert_eq!(read("BepInEx/config/items.cfg"), "my own");

    // Turned off, then removed.
    r.app.set_mod_enabled("Mine", &items[0], false).unwrap();
    r.app.publish(RiskOfRain2, "Mine").unwrap();
    assert_eq!(status(true).changes[0].kind, Kind::Setup);
    r.app.update_from_shared(RiskOfRain2, "Ours", QUIET).unwrap();
    assert!(!status(true).is_outdated());
    r.app.uninstall("Mine", &items[0]).unwrap();
    r.app.publish(RiskOfRain2, "Mine").unwrap();
    assert_eq!(status(true).changes[0].kind, Kind::Removed);
    r.app.update_from_shared(RiskOfRain2, "Ours", QUIET).unwrap();
    assert!(!status(true).is_outdated());
    assert!(!folder("Ours").join("BepInEx/plugins/Some-Team-Items").exists());

    // Without the shared profile there is an error to show, but nothing to hold a launch.
    r.app.stop_sync(RiskOfRain2, "Mine").unwrap();
    let view = status(true);
    assert!(view.error.is_some() && !view.is_outdated());
    r.app.stop_sync(RiskOfRain2, "Ours").unwrap();
    assert!(r.app.sync_status(RiskOfRain2, "Ours", true).unwrap().is_none());
}

#[test]
fn a_synced_elden_ring_profile_lists_what_to_download() {
    let r = Rig::new();
    let add = |profile: &str, file: &str, content: &[u8]| {
        let archive = r.at(file);
        fs::write(&archive, write_zip([("parts/a.dcx", content)]).unwrap()).unwrap();
        r.app.edit_souls(EldenRing, profile, |p, dir| p.add_mod(dir, &archive).map(|_| ())).unwrap();
    };
    r.app.create_profile(EldenRing, "Mine").unwrap();
    add("Mine", "Armor-42-1-0-1718000000.zip", b"v1");
    connect(&r);
    let link = r.app.publish(EldenRing, "Mine").unwrap();
    r.app.join_sync(&link, "Ours", QUIET).unwrap();
    let changes = || r.app.sync_status(EldenRing, "Ours", true).unwrap().unwrap().changes;
    let missing = changes();
    assert_eq!((missing[0].kind, missing[0].nexus_mod, missing[0].by_hand), (Kind::New, Some(42), true));
    add("Ours", "Armor-42-1-0-1718000000 (1).zip", b"v1");
    assert!(changes().is_empty());

    add("Mine", "Armor-42-1-1-1719000000.zip", b"v2");
    r.app.edit_souls(EldenRing, "Mine", |p, dir| p.remove_mod(dir, "armor")).unwrap();
    r.app.publish(EldenRing, "Mine").unwrap();
    assert_eq!(changes()[0].detail, "You have 1.0, the shared profile has 1.1");
    r.app.switch(EldenRing, Some("Ours")).unwrap();
    assert!(!r.app.launch(EldenRing, false).unwrap().started);

    add("Ours", "Armor-42-1-1-1719000000.zip", b"v2");
    assert_eq!(changes()[0].kind, Kind::Removed);
    r.app.update_from_shared(EldenRing, "Ours", QUIET).unwrap();
    assert!(changes().is_empty());
    assert!(r.app.publish(EldenRing, "Ours").is_err(), "only the manager publishes");
}
