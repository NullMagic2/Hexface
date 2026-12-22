//! Module: hexface.snappy.files
//! Purpose: Name captures, reserve their files without overwriting any, and find user folders.
//! Created: 2026-12-22
//! Architecture: One file policy, taken from Snappy, for screenshots, recordings and the portal.
use hexface_core::local_time::{CivilDate, LocalTimeZone, unix_now};
use std::{
    fs::{DirBuilder, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

pub type Result<T> = std::result::Result<T, String>;

/// Seconds in one day.
const DAY: i64 = 86_400;
const LOG_TAIL: u64 = 8192;
const MAX_SAME_NAME: u32 = 1000;

fn base_folder(variable: &str, fallback: &str) -> PathBuf {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home().join(fallback))
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

pub fn cache_folder() -> PathBuf {
    base_folder("XDG_CACHE_HOME", ".cache")
}

pub fn config_folder() -> PathBuf {
    base_folder("XDG_CONFIG_HOME", ".config")
}

pub fn data_folder() -> PathBuf {
    base_folder("XDG_DATA_HOME", ".local/share")
}

/// The local time of a capture, for its name.
pub fn stamp() -> String {
    let now = unix_now();
    let now = now + i64::from(LocalTimeZone::local().offset_at(now));
    let day = CivilDate::from_days_since_epoch(now.div_euclid(DAY));
    let time = now.rem_euclid(DAY);
    format!(
        "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        day.year,
        day.month,
        day.day,
        time / 3600,
        time / 60 % 60,
        time % 60
    )
}

/// Capture 0 has the plain name a window can show before saving; others avoid a collision.
pub fn name(stamp: &str, counter: u32, extension: &str) -> String {
    if counter == 0 {
        format!("Capture_{stamp}.{extension}")
    } else {
        format!("Capture_{stamp}_{counter}.{extension}")
    }
}

/// Creates a new empty file for a capture, so nothing else can take its name.
pub fn reserve(folder: &Path, stamp: &str, extension: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(folder).map_err(|e| format!("Cannot create output folder: {e}"))?;
    for counter in 0..MAX_SAME_NAME {
        let path = folder.join(name(stamp, counter, extension));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("Cannot save capture: {e}")),
        }
    }
    Err("Too many captures with the same timestamp".into())
}

/// A new folder only this user can open, for the parts of a capture in progress.
pub fn private_folder(parent: &Path, prefix: &str) -> Result<Scratch> {
    std::fs::create_dir_all(parent).map_err(|e| format!("Cannot create output folder: {e}"))?;
    for counter in 0..MAX_SAME_NAME {
        let path = parent.join(format!("{prefix}{}-{counter}", std::process::id()));
        match DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return Ok(Scratch(Some(path))),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("Cannot create a scratch folder".into())
}

/// Writes a new private file, refusing to replace or follow anything already there.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| file.write_all(bytes))
        .map_err(|e| format!("Cannot save capture: {e}"))
}

/// A folder of our own that is removed with its contents, unless it is kept.
pub struct Scratch(Option<PathBuf>);

impl Scratch {
    pub fn path(&self) -> &Path {
        self.0.as_deref().unwrap_or(Path::new(""))
    }

    pub fn keep(mut self) -> PathBuf {
        self.0.take().unwrap_or_default()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

/// The last lines a program wrote, which is all a message needs even after a long recording.
pub fn log_tail(path: &Path) -> String {
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let size = file.metadata().map(|data| data.len()).unwrap_or(0);
    let _ = file.seek(SeekFrom::Start(size.saturating_sub(LOG_TAIL)));
    let mut bytes = Vec::new();
    let _ = file.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).trim().to_owned()
}
