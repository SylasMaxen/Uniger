//! Starting games. Anti-cheat is never patched or bypassed: vanilla goes
//! through Steam, which starts it, and modded FromSoftware games are started by
//! me3, which runs the game without it and keeps it off the official servers.

use crate::games::{Game, Souls};
use anyhow::{Context, Result, bail};
use std::ffi::OsString;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

pub fn through_steam(steam: &Path, game: &Game, extra: &[String]) -> Plan {
    let mut args: Vec<OsString> = vec!["-applaunch".into(), game.app_id.to_string().into()];
    args.extend(extra.iter().map(OsString::from));
    Plan { program: steam.join("steam.exe"), args }
}

/// `exe` is only given when the player picked the game folder by hand, because
/// me3 finds Steam games itself.
pub fn through_me3(me3: &Path, souls: &Souls, profile: &Path, exe: Option<&Path>) -> Plan {
    let mut args: Vec<OsString> =
        vec!["launch".into(), "--game".into(), souls.me3_name.into(), "--profile".into(), profile.into()];
    if let Some(exe) = exe {
        args.extend(["--exe".into(), exe.into()]);
    }
    Plan { program: me3.to_path_buf(), args }
}

/// Starts the program and watches it briefly, so an immediate failure is
/// reported with the program's own message.
pub fn start(plan: &Plan, log: &Path) -> Result<()> {
    if let Some(dir) = log.parent() {
        fs::create_dir_all(dir)?;
    }
    let out = File::create(log)?;
    let mut command = Command::new(&plan.program);
    command.args(&plan.args).stdin(Stdio::null()).stderr(out.try_clone()?).stdout(out);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().with_context(|| format!("starting {}", plan.program.display()))?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            if status.success() {
                return Ok(());
            }
            let text = String::from_utf8_lossy(&fs::read(log)?).into_owned();
            let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            let tail = lines[lines.len().saturating_sub(6)..].join("\n");
            bail!("The game didn't start ({status}).\n{tail}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // Reap it when it ends, however long the game runs.
    std::thread::spawn(move || child.wait());
    Ok(())
}

pub fn is_running(game: &Game) -> Result<bool> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new().context("checking whether the game is running")?;
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    Ok(system.processes().values().any(|p| {
        let name = p.name().to_string_lossy();
        game.processes.iter().any(|g| name.eq_ignore_ascii_case(g))
    }))
}
