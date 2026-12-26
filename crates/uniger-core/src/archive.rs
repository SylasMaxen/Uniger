//! Reading zip and 7z files from strangers.

use crate::fsutil::safe_relative;
use anyhow::{Context, Result, bail};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, Write};
use std::path::{Path, PathBuf};

/// Limits that stop a small archive from filling the disk.
#[derive(Clone, Copy)]
pub struct Limits {
    pub entries: usize,
    pub total_bytes: u64,
}

/// Large FromSoftware overhauls really are this big.
pub const MOD_LIMITS: Limits = Limits { entries: 200_000, total_bytes: 40 << 30 };
/// A shared profile only carries settings files.
pub const PROFILE_LIMITS: Limits = Limits { entries: 5_000, total_bytes: 256 << 20 };

/// Applies the limits and refuses names that would overwrite each other on
/// Windows, where case is ignored.
struct Gate {
    limits: Limits,
    seen: HashSet<String>,
    written: u64,
}

impl Gate {
    fn new(limits: Limits) -> Self {
        Self { limits, seen: HashSet::new(), written: 0 }
    }

    fn admit(&mut self, raw: &str) -> Result<PathBuf> {
        let rel = safe_relative(raw)?;
        if !self.seen.insert(rel.to_string_lossy().to_lowercase()) {
            bail!("the archive contains {raw:?} twice");
        }
        if self.seen.len() > self.limits.entries {
            bail!("the archive has too many files");
        }
        Ok(rel)
    }

    /// Copies one entry, counting real bytes because declared sizes can lie.
    fn copy(&mut self, from: &mut dyn Read, to: &mut dyn Write) -> Result<()> {
        let left = self.limits.total_bytes - self.written;
        let n = std::io::copy(&mut from.take(left + 1), to)?;
        if n > left {
            bail!("the archive unpacks to more than the allowed size");
        }
        self.written += n;
        Ok(())
    }
}

/// Unpacks a .zip or .7z into `dest`, which should be a new empty folder.
pub fn extract(path: &Path, dest: &Path, limits: Limits) -> Result<()> {
    let mut magic = [0u8; 6];
    let n = File::open(path).with_context(|| format!("opening {}", path.display()))?.read(&mut magic)?;
    fs::create_dir_all(dest)?;
    match &magic[..n] {
        [b'P', b'K', ..] => extract_zip(File::open(path)?, dest, limits),
        [b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C] => extract_7z(path, dest, limits),
        [b'R', b'a', b'r', b'!', ..] => {
            bail!("RAR files aren't supported. Extract it yourself, then add the folder.")
        }
        _ => bail!("This isn't a .zip or .7z file."),
    }
}

fn create(dest: &Path, rel: &Path) -> Result<File> {
    let out = dest.join(rel);
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)?;
    }
    File::create_new(&out).with_context(|| format!("creating {}", out.display()))
}

fn extract_zip<R: Read + Seek>(reader: R, dest: &Path, limits: Limits) -> Result<()> {
    each_zip_file(reader, limits, |rel, gate, entry| {
        let mut out = create(dest, rel)?;
        gate.copy(entry, &mut out)
    })
}

fn each_zip_file<R: Read + Seek>(
    reader: R,
    limits: Limits,
    mut visit: impl FnMut(&Path, &mut Gate, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    let mut zip = zip::ZipArchive::new(reader).context("the zip file is damaged")?;
    let mut gate = Gate::new(limits);
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).context("the zip file is damaged")?;
        let name = entry.name().context("the zip file is damaged")?.into_owned();
        if entry.is_dir() || name.ends_with('\\') {
            continue;
        }
        if entry.is_symlink() {
            bail!("the archive contains a link, which isn't allowed");
        }
        let rel = gate.admit(&name)?;
        visit(&rel, &mut gate, &mut entry)?;
    }
    Ok(())
}

fn extract_7z(path: &Path, dest: &Path, limits: Limits) -> Result<()> {
    let mut gate = Gate::new(limits);
    let mut failure = None;
    let result = sevenz_rust2::decompress_file_with_extract_fn(path, dest, |entry, reader, _| {
        if entry.is_directory() {
            return Ok(true);
        }
        let step = gate.admit(entry.name()).and_then(|rel| {
            let mut out = create(dest, &rel)?;
            gate.copy(reader, &mut out)
        });
        match step {
            Ok(()) => Ok(true),
            Err(e) => {
                failure = Some(e);
                Ok(false)
            }
        }
    });
    if let Some(e) = failure {
        return Err(e);
    }
    result.context("the 7z file is damaged or uses an unsupported format")
}

/// Reads a small zip into memory as (path, content) pairs.
pub fn read_zip(bytes: &[u8], limits: Limits) -> Result<Vec<(PathBuf, Vec<u8>)>> {
    let mut out = Vec::new();
    each_zip_file(Cursor::new(bytes), limits, |rel, gate, entry| {
        let mut data = Vec::new();
        gate.copy(entry, &mut data)?;
        out.push((rel.to_path_buf(), data));
        Ok(())
    })?;
    Ok(out)
}

/// Builds a zip from (forward-slash path, content) pairs.
pub fn write_zip<'a>(files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> Result<Vec<u8>> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in files {
        zip.start_file(name, options)?;
        zip.write_all(data)?;
    }
    Ok(zip.finish()?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract_bytes(bytes: &[u8], limits: Limits) -> (tempfile::TempDir, Result<()>) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("in");
        fs::write(&file, bytes).unwrap();
        let result = extract(&file, &dir.path().join("inner/out"), limits);
        (dir, result)
    }

    #[test]
    fn a_path_outside_the_folder_is_refused() {
        for name in ["../evil.dll", "..\\..\\evil.dll", "C:/evil.dll"] {
            let bytes = write_zip([(name, b"x".as_slice())]).unwrap();
            let (dir, result) = extract_bytes(&bytes, MOD_LIMITS);
            assert!(result.is_err(), "{name}");
            assert!(!dir.path().join("evil.dll").exists());
            assert!(!dir.path().join("inner/evil.dll").exists());
        }
    }

    #[test]
    fn size_and_case_collisions_are_refused() {
        let big = vec![0u8; 5000];
        let zip = write_zip([("a", big.as_slice())]).unwrap();
        assert!(extract_bytes(&zip, Limits { entries: 5, total_bytes: 4999 }).1.is_err());
        assert!(extract_bytes(&zip, Limits { entries: 5, total_bytes: 5000 }).1.is_ok());
        let zip = write_zip([("A.dll", b"1".as_slice()), ("a.dll", b"2")]).unwrap();
        assert!(extract_bytes(&zip, MOD_LIMITS).1.is_err());
    }

    #[test]
    fn rar_gets_a_useful_message() {
        let err = extract_bytes(b"Rar!\x1a\x07\x01\x00", MOD_LIMITS).1.unwrap_err();
        assert!(err.to_string().contains("RAR"));
    }
}
