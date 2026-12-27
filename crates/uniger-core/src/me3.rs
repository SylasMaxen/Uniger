//! Finding me3, and installing Uniger's own copy of it.
//!
//! Uniger unpacks me3's portable release instead of running its installer. The
//! installer asks questions, changes PATH and the Start menu, and turns crash
//! reports on unless the player unticks them.

use crate::Progress;
use crate::archive::{Limits, extract};
use anyhow::{Context, Result, bail};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Always the newest release, because game updates often need a new me3.
pub const DOWNLOAD: &str =
    "https://github.com/garyttierney/me3/releases/latest/download/me3-windows-amd64.zip";
const MAX_DOWNLOAD: u64 = 200 << 20;
const LIMITS: Limits = Limits { entries: 1_000, total_bytes: 1 << 30 };
/// me3 can't start a game without all of these.
const NEEDED: [&str; 3] = ["me3.exe", "me3-launcher.exe", "me3_mod_host.dll"];

/// Where Uniger's own copy lives inside its data folder.
pub fn own_exe(data: &Path) -> PathBuf {
    data.join("me3").join("bin").join("me3.exe")
}

/// me3.exe where its installer puts it, on PATH, or in Uniger's own copy.
pub fn find(local_app_data: &Path, data: &Path) -> Option<PathBuf> {
    let installed = ["Programs/garyttierney/me3/bin", "garyttierney/me3/bin"]
        .into_iter()
        .map(|dir| local_app_data.join(dir));
    let on_path =
        std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default();
    installed.chain(on_path).map(|dir| dir.join("me3.exe")).chain([own_exe(data)]).find(|p| p.is_file())
}

/// Downloads me3 from `url` into Uniger's data folder, replacing the copy there.
/// A failure leaves the old copy in place.
pub fn install(url: &str, data: &Path, progress: Progress) -> Result<PathBuf> {
    progress("Downloading me3", 0, 0);
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(url.starts_with("https:"))
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .user_agent(concat!("Uniger/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let bytes = agent
        .get(url)
        .call()
        .and_then(|mut r| r.body_mut().with_config().limit(MAX_DOWNLOAD).read_to_vec())
        .context("me3 couldn't be downloaded from GitHub. Check your connection and try again.")?;

    progress("Installing me3", 0, 0);
    fs::create_dir_all(data)?;
    // In the data folder, so the finished copy can be moved instead of copied.
    let staging = tempfile::Builder::new().prefix(".me3-").tempdir_in(data)?;
    let archive = staging.path().join("me3.zip");
    fs::File::create_new(&archive)?.write_all(&bytes)?;
    let (new, old) = (staging.path().join("new"), staging.path().join("old"));
    extract(&archive, &new, LIMITS).context("the me3 download is damaged. Try again.")?;
    if let Some(name) = NEEDED.iter().find(|name| !new.join("bin").join(name).is_file()) {
        bail!("{name} is missing from the me3 download. Your antivirus may have removed it.");
    }

    let home = data.join("me3");
    let replaces = home.exists();
    if replaces {
        fs::rename(&home, &old).context("The old me3 couldn't be replaced. Close me3 and try again.")?;
    }
    if let Err(e) = fs::rename(&new, &home) {
        if replaces {
            let _ = fs::rename(&old, &home);
        }
        return Err(e).context("me3 couldn't be put in Uniger's folder");
    }
    Ok(own_exe(data))
}
