# Uniger

A Windows mod manager for Elden Ring, Dark Souls III and Risk of Rain 2. Each game has profiles, and Vanilla is always one of them.

**Status:** early. It is tested against made-up game folders, not yet against the real games. Back up your saves yourself before trying it.

## What switching does

| | Vanilla | Modded profile |
| --- | --- | --- |
| **Elden Ring** | Started by Steam, with Easy Anti-Cheat and your original save | Started by [me3](https://me3.help/), without anti-cheat, off the official servers, with the profile's own save |
| **Dark Souls III** | Started by Steam with your original save | Started by me3, off the official servers, with the profile's own save |
| **Risk of Rain 2** | Loader files removed from the game folder | Started by Steam with BepInEx pointed at the profile |

If a mod's own `.me3` file sets `disable_arxan`, Uniger passes that on. Such mods change the game's code, and the game can crash at startup if its check for changes is left on.

Dark Souls III has no anti-cheat program to turn on or off. Risk of Rain 2 profiles all share the game's normal save.

## Safety rules

- A modded save is never copied over the vanilla save. A new profile's save starts as a copy of the vanilla one.
- Saves are backed up before every switch and every start.
- There is no option to take modded Elden Ring or Dark Souls III onto the official servers, because that can get an account banned.
- Every file added to a game folder is recorded first, so returning to vanilla works even after a crash.
- Before a vanilla start, Uniger looks for mods installed by hand and warns about them. Before a modded start it looks for older mod loaders, which can crash the game together with me3.

Mods are programs. Uniger can't tell whether one is malicious.

## Making the game folder vanilla

If you put mods into the Elden Ring or Dark Souls III folder yourself, press **Make it vanilla** on the Vanilla page. Uniger moves them to `Uniger set aside`, next to the `Game` folder, and switches to Vanilla. **Put my mods back** returns every file to its place, and also your profile if one was active.

- **What it recognises:** ReShade with its shaders and presets, the anti-cheat toggler, Elden Mod Loader, Mod Engine, Seamless Co-op, and other `.dll` files with names that mods use to get started.
- **Anti-cheat:** if a toggler replaced `start_protected_game.exe`, the original goes back in place. If a game update already brought a newer one, that one stays.
- **What it can't fix:** loose game files such as a `parts` folder, and a modded `regulation.bin` (`Data0.bdt` in Dark Souls III). Use **Verify integrity of game files** in Steam for those.

If a file exists again when you put your mods back, the one in the game folder stays and Uniger tells you.

## Mods you already installed

If mods are already in the Elden Ring or Dark Souls III folder, Uniger offers to move them into a new profile. You can also find this under **Vanilla > Already installed**.

- **What it moves:** mods set up through Elden Mod Loader, Mod Engine or Mod Engine 2, if they are inside the game's folder. The old loader is set aside, because me3 replaces it.
- **What it leaves:** loose game files, because a tool such as UXM may have unpacked them; Seamless Co-op, which has its own launcher and save; and files it doesn't recognise.
- **`regulation.bin` (`Data0.bdt` in Dark Souls III):** Uniger can't tell whether it's modded. If you tick it, the profile gets a copy, and you restore the original with **Verify integrity of game files** in Steam.
- **Settings:** settings in `Game/mods` are copied and also stay there, because some mods only look in that folder.

Saves are backed up and every copy is checked before an original moves. The originals go to a holding folder, and **Undo** puts them back.

## r2modman

- Profile codes and `.r2z` files work in both directions.
- Profiles can be copied from r2modman, or Uniger can use r2modman's folder directly (Settings).
- A shared profile can only bring settings files. Programs and mod loader settings inside one are ignored.

## Nexus Mods

Elden Ring and Dark Souls III profiles have a **Find mods** tab that searches Nexus Mods by name. It opens the mod's page in your browser. Uniger doesn't download from Nexus, so add the downloaded file in the **Mods** tab.

## Playing with friends

One person manages a profile, and the others follow it.

- **Manager:** connect GitHub on the profile's **Share** tab, share the profile and send friends the link. After changing it, press **Publish changes**.
- **Everyone else:** press **Follow a friend's** and paste the link. No account is needed.

Uniger compares the profiles when you open one and before every start. If yours is out of date it says so, and you can still play.

- **Risk of Rain 2:** Uniger installs, updates and removes mods to match. It also replaces settings files that the manager changed; your changes to other files stay.
- **Elden Ring and Dark Souls III:** Uniger lists the new and outdated mods and opens their Nexus pages, because it can't download from there. It sets the load order and options itself, and turns off mods that aren't shared.

The shared profile is a secret GitHub Gist: only the manager can change it, but anyone with the link can read it. It holds the mod list and, for Risk of Rain 2, the settings files. The manager's GitHub token can only change gists and is kept in Windows Credential Manager.

## Using it

1. Download and run [uniger-setup.exe](https://github.com/SylasMaxen/uniger/releases/latest/download/uniger-setup.exe). It has no Windows code signature, so Windows will warn about it.
2. Uniger offers to install [me3](https://me3.help/) when you open Elden Ring or Dark Souls III. It downloads the newest release from me3's GitHub page into its own folder. After a game update, press **Update me3** in Settings if mods stop loading. If you already have me3, Uniger uses that one and leaves updating to you.

Uniger also updates itself. It downloads new versions in the background and installs them when you restart or close it.

Not supported yet: RAR archives (extract them first) and the Epic version of Risk of Rain 2.

## Working on it

- `crates/uniger-core` holds all the logic, with no window code. `deploy.rs` (adding files) and `holding.rs` (moving them out, and back) are the only code that changes game folders, and `saves.rs` the only code that writes saves.
- `src-tauri` connects it to the window, and `ui` is the window: plain HTML, CSS and JavaScript with no build step.

```
cargo test                               # logic, works on any system
npx @tauri-apps/cli@2 build              # Windows installer
```

A debug build uses made-up folders if `UNIGER_TEST_ROOT` is set, and only looks for updates if `UNIGER_TEST_UPDATES` holds the address of a `latest.json`.

### Releases

Every push to `main` is released as version `0.1.<build number>`, and installed copies update to it. Pushes to other branches only build.

Updates are signed with the `TAURI_SIGNING_PRIVATE_KEY` repository secret, and Uniger refuses any that aren't. Keep a copy of that key: without it, installed copies can't be updated any more. Until the secret is set, `main` builds without releasing.
