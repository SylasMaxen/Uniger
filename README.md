# Uniger

A Windows mod manager for Elden Ring, Dark Souls III and Risk of Rain 2. Each game has profiles, and Vanilla is always one of them.

**Status:** early. It is tested against made-up game folders, not yet against the real games. Back up your saves yourself before trying it.

## What switching does

| | Vanilla | Modded profile |
| --- | --- | --- |
| **Elden Ring** | Started by Steam, with Easy Anti-Cheat and your original save | Started by [me3](https://me3.help/), without anti-cheat, off the official servers, with the profile's own save |
| **Dark Souls III** | Started by Steam with your original save | Started by me3, off the official servers, with the profile's own save |
| **Risk of Rain 2** | Loader files removed from the game folder | Started by Steam with BepInEx pointed at the profile |

Dark Souls III has no anti-cheat program to turn on or off. Risk of Rain 2 profiles all share the game's normal save.

## Safety rules

- A modded save is never copied over the vanilla save. A new profile's save starts as a copy of the vanilla one.
- Saves are backed up before every switch and every start.
- There is no option to take modded Elden Ring or Dark Souls III onto the official servers, because that can get an account banned.
- Every file added to a game folder is recorded first, so returning to vanilla works even after a crash.
- Before a vanilla start, Uniger looks for mods installed by hand and warns about them.

Mods are programs. Uniger can't tell whether one is malicious.

## r2modman

- Profile codes and `.r2z` files work in both directions.
- Profiles can be copied from r2modman, or Uniger can use r2modman's folder directly (Settings).
- A shared profile can only bring settings files. Programs and mod loader settings inside one are ignored.

## Using it

1. Install [me3](https://me3.help/) if you want to mod Elden Ring or Dark Souls III.
2. Download and run [uniger-setup.exe](https://github.com/SylasMaxen/uniger/releases/latest/download/uniger-setup.exe). It has no Windows code signature, so Windows will warn about it.

After that Uniger updates itself. It downloads new versions in the background and installs them when you restart or close it.

Not supported yet: RAR archives (extract them first), the Epic version of Risk of Rain 2, and sharing Elden Ring or Dark Souls III profiles.

## Working on it

- `crates/uniger-core` holds all the logic, with no window code. `deploy.rs` is the only code that changes game folders, and `saves.rs` the only code that writes saves.
- `src-tauri` connects it to the window, and `ui` is the window: plain HTML, CSS and JavaScript with no build step.

```
cargo test                               # logic, works on any system
npx @tauri-apps/cli@2 build              # Windows installer
```

A debug build uses made-up folders if `UNIGER_TEST_ROOT` is set, and only looks for updates if `UNIGER_TEST_UPDATES` holds the address of a `latest.json`.

### Releases

Every push to `main` is released as version `0.1.<build number>`, and installed copies update to it. Pushes to other branches only build.

Updates are signed with the `TAURI_SIGNING_PRIVATE_KEY` repository secret, and Uniger refuses any that aren't. Keep a copy of that key: without it, installed copies can't be updated any more. Until the secret is set, `main` builds without releasing.
