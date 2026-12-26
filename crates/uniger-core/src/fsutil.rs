//! Small file helpers shared by the other modules.

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_millis() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Writes a file so that a crash leaves either the old or the new content.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("path has no parent folder")?;
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut tmp =
        tempfile::NamedTempFile::new_in(dir).with_context(|| format!("writing in {}", dir.display()))?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

/// Copies a file so that `to` never exists half written.
pub fn copy_atomic(from: &Path, to: &Path) -> Result<()> {
    let dir = to.parent().context("path has no parent folder")?;
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut tmp =
        tempfile::NamedTempFile::new_in(dir).with_context(|| format!("writing in {}", dir.display()))?;
    let mut src = File::open(from).with_context(|| format!("opening {}", from.display()))?;
    std::io::copy(&mut src, &mut tmp).with_context(|| format!("copying {}", from.display()))?;
    tmp.as_file().sync_all()?;
    tmp.persist(to).with_context(|| format!("replacing {}", to.display()))?;
    Ok(())
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

pub fn sha256_bytes(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Every file under `root`, relative to it and sorted. Links are skipped, so a
/// walk can't leave the folder.
pub fn walk_files(root: &Path) -> Result<Vec<PathBuf>> {
    fn visit(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                visit(root, &entry.path(), out)?;
            } else if kind.is_file() {
                out.push(entry.path().strip_prefix(root)?.to_path_buf());
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    if root.is_dir() {
        visit(root, root, &mut out)?;
    }
    out.sort();
    Ok(out)
}

/// A relative path with forward slashes on every platform.
pub fn slashed(path: &Path) -> String {
    path.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

const RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
    "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Whether `name` is a plain file name that Windows accepts as written.
pub fn is_safe_file_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_lowercase();
    !name.is_empty()
        && name.len() <= 255
        && !name.ends_with(['.', ' '])
        && !name.chars().any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
        && !RESERVED.contains(&stem.as_str())
}

/// Turns a path from an archive, share code or state file into a relative path
/// that can't leave the folder it is joined to.
pub fn safe_relative(raw: &str) -> Result<PathBuf> {
    let normal = raw.replace('\\', "/");
    if normal.starts_with('/') {
        bail!("unsafe path in file: {raw:?}");
    }
    let mut out = PathBuf::new();
    for part in normal.split('/').filter(|p| !p.is_empty() && *p != ".") {
        if !is_safe_file_name(part) {
            bail!("unsafe path in file: {raw:?}");
        }
        out.push(part);
    }
    if out.as_os_str().is_empty() || !out.components().all(|c| matches!(c, Component::Normal(_))) {
        bail!("unsafe path in file: {raw:?}");
    }
    Ok(out)
}

/// Removes empty folders from `dir` up to, but not including, `stop`.
pub fn remove_empty_parents(dir: &Path, stop: &Path) {
    let mut current = dir;
    while current != stop && current.starts_with(stop) && fs::remove_dir(current).is_ok() {
        match current.parent() {
            Some(parent) => current = parent,
            None => break,
        }
    }
}

/// Checks a profile name, which also becomes a folder name.
pub fn validate_profile_name(name: &str) -> Result<()> {
    if name.trim() != name || !is_safe_file_name(name) || name.starts_with('.') {
        bail!("That name can't be used. Avoid < > : \" / \\ | ? * and leading or trailing dots and spaces.");
    }
    if name.chars().count() > 60 {
        bail!("Profile names can be at most 60 characters.");
    }
    if name.eq_ignore_ascii_case("vanilla") {
        bail!("\"Vanilla\" is reserved for the unmodded game.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_that_leave_the_folder_are_refused() {
        for bad in [
            "../x",
            "a/../../x",
            "/etc/x",
            "C:\\x",
            "a\\..\\x",
            "\\\\host\\x",
            "",
            "a/con.txt",
            "x:y",
            "a./b",
        ] {
            assert!(safe_relative(bad).is_err(), "{bad}");
        }
        assert_eq!(slashed(&safe_relative("BepInEx\\plugins/./a.dll").unwrap()), "BepInEx/plugins/a.dll");
    }

    #[test]
    fn profile_names() {
        for bad in ["", " a", "a.", "Vanilla", "a/b", "..", "NUL", ".hidden"] {
            assert!(validate_profile_name(bad).is_err(), "{bad}");
        }
        validate_profile_name("Convergence run 2").unwrap();
    }
}
