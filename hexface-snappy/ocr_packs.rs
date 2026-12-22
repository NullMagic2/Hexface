//! Module: hexface.snappy.ocr_packs
//! Purpose: Install and remove the languages text recognition can read, for this user.
//! Created: 2026-12-22
//! Architecture: Packs go to Snappy's own folder, never to Tesseract's. Each download is
//! checked against the pinned size and SHA-256 before it gets its name, so a partial or changed
//! file is never used. Packs that Snappy installed for all users are read as well.
use super::{
    files::{self, Result},
    i18n,
    ocr_catalog::{PACKS, REVISION},
    worker,
};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const SOURCE: &str = "https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast";
const SHARED: &str = "/var/lib/snappy/ocr/tessdata";
const LICENSE: &[u8] = include_bytes!("assets/ocr-models-license.txt");
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(185);
const SUM_LIMIT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug)]
pub struct Pack {
    pub code: &'static str,
    pub names: [&'static str; 5],
    pub size: u64,
    pub sha256: &'static str,
}

impl Pack {
    pub fn name(self) -> &'static str {
        self.names[i18n::language() as usize]
    }

    /// Whether the pack answers a search, in any language, that is already in lower case.
    pub fn matches(self, search: &str) -> bool {
        let found = |text: &str| text.to_lowercase().contains(search);
        found(self.code) || self.names.into_iter().any(found)
    }

    pub fn installed(self) -> bool {
        own_folder().join(file_name(self.code)).is_file()
    }
}

pub fn find(code: &str) -> Option<Pack> {
    PACKS.iter().copied().find(|pack| pack.code == code)
}

pub fn file_name(code: &str) -> String {
    format!("{code}.traineddata")
}

fn own_folder() -> PathBuf {
    files::data_folder().join("snappy/ocr/tessdata")
}

/// The folder an installed pack is in. The user's own copy comes first.
pub fn folder_of(code: &str) -> Option<PathBuf> {
    [own_folder(), SHARED.into()]
        .into_iter()
        .find(|folder| folder.join(file_name(code)).is_file())
}

fn problem(error: std::io::Error) -> String {
    match error.kind() {
        ErrorKind::TimedOut => "Language pack operation timed out".into(),
        ErrorKind::Interrupted => "Language pack operation cancelled".into(),
        _ => error.to_string(),
    }
}

/// Downloads one pack over HTTPS and puts it in place only after it was verified.
pub fn install(pack: Pack, cancelled: impl Fn() -> bool) -> Result<()> {
    let failed = |error: String| format!("Language pack installation failed: {error}");
    let folder = own_folder();
    let target = folder.join(file_name(pack.code));
    let parent = target.parent().unwrap_or(&folder).to_owned();
    let scratch = files::private_folder(&parent, ".download-").map_err(failed)?;
    let fresh = scratch.path().join("pack");
    download(pack, &fresh, scratch.path(), &cancelled).map_err(failed)?;
    let _ = files::write_private(&folder.join("LICENSE"), LICENSE);
    std::fs::rename(&fresh, &target).map_err(|e| failed(e.to_string()))
}

fn download(pack: Pack, fresh: &Path, scratch: &Path, cancelled: &impl Fn() -> bool) -> Result<()> {
    let curl = worker::find("curl").ok_or("curl is required to download language packs")?;
    let mut command = Command::new(curl);
    command
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
        ])
        .args(["--proto", "=https", "--proto-redir", "=https"])
        .args(["--connect-timeout", "10", "--max-time", "180"])
        .args(["--max-filesize", &pack.size.to_string(), "--output"])
        .arg(fresh)
        .arg(format!("{SOURCE}/{REVISION}/{}", file_name(pack.code)));
    worker::run(command, scratch, DOWNLOAD_LIMIT, cancelled).map_err(problem)?;
    let mut sum = Command::new("sha256sum");
    sum.arg("--").arg(fresh);
    let printed = worker::run(sum, scratch, SUM_LIMIT, cancelled).map_err(problem)?;
    let size = fresh.metadata().map_err(|e| e.to_string())?.len();
    if size != pack.size || printed.split_whitespace().next() != Some(pack.sha256) {
        return Err("Language pack checksum mismatch".into());
    }
    Ok(())
}

/// Removes the user's own copy. Packs of the system and of other users are never touched.
pub fn remove(pack: Pack) -> Result<()> {
    match std::fs::remove_file(own_folder().join(file_name(pack.code))) {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            Err(format!("Language pack removal failed: {e}"))
        }
        _ => Ok(()),
    }
}
