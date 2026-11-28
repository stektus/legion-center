//! Small helpers for reading sysfs. Everything here is read-only.

use std::fs;
use std::io;
use std::path::Path;

pub fn read_str(path: impl AsRef<Path>) -> io::Result<String> {
    Ok(fs::read_to_string(path)?
        .trim_end_matches(['\n', '\0'])
        .trim()
        .to_string())
}

pub fn read_u64(path: impl AsRef<Path>) -> io::Result<u64> {
    let s = read_str(path)?;
    s.parse::<u64>()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{s:?}: {e}")))
}

pub fn read_i64(path: impl AsRef<Path>) -> io::Result<i64> {
    let s = read_str(path)?;
    s.parse::<i64>()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{s:?}: {e}")))
}

/// Same as [`read_str`] but a missing or unreadable file is simply `None`.
/// Most of this hardware is optional, so absence is normal, not an error.
pub fn opt_str(path: impl AsRef<Path>) -> Option<String> {
    read_str(path).ok().filter(|s| !s.is_empty())
}

pub fn opt_u64(path: impl AsRef<Path>) -> Option<u64> {
    read_u64(path).ok()
}

pub fn opt_i64(path: impl AsRef<Path>) -> Option<i64> {
    read_i64(path).ok()
}

/// Directory entries sorted by name, or an empty vec if the directory is absent.
pub fn entries(dir: impl AsRef<Path>) -> Vec<std::path::PathBuf> {
    let mut v: Vec<_> = match fs::read_dir(dir) {
        Ok(rd) => rd.filter_map(|e| e.ok()).map(|e| e.path()).collect(),
        Err(_) => Vec::new(),
    };
    v.sort();
    v
}
