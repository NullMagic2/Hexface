//! Module: hexface.snappy.ocr
//! Purpose: Read the text in a picture with Tesseract, on this computer.
//! Created: 2026-12-22
//! Architecture: Tesseract is optional and found when it is needed. Models may lie in several
//! folders; links in a private folder let one run read them together without copying any.
use super::{
    files::{self, Result},
    image_export::{self, Format},
    ocr_catalog::PACKS,
    ocr_packs, worker,
};
use crate::capture::Picture;
use std::{
    collections::BTreeSet,
    io::ErrorKind,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const LIST_LIMIT: Duration = Duration::from_secs(10);
const READ_LIMIT: Duration = Duration::from_secs(60);
const LONGEST_CODE: usize = 80;
/// Finds scattered labels, which is what most screenshots hold.
const SPARSE_TEXT: &str = "11";
/// Data for layout and equations, not languages.
const NOT_LANGUAGES: [&str; 2] = ["osd", "equ"];
/// Read last, in this order: an early English pass can lose the accents of other languages.
const LAST: [&str; 3] = ["ell", "spa", "eng"];

/// A language that can be read, and the file that holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub code: String,
    pub file: PathBuf,
}

pub fn available() -> bool {
    worker::find("tesseract").is_some()
}

fn failed(error: impl std::fmt::Display) -> String {
    format!("Text recognition failed: {error}")
}

fn tesseract(
    command: Command,
    scratch: &Path,
    limit: Duration,
    cancelled: &impl Fn() -> bool,
) -> Result<String> {
    worker::run(command, scratch, limit, cancelled).map_err(|error| match error.kind() {
        ErrorKind::TimedOut => "Text recognition timed out".into(),
        ErrorKind::Interrupted => "Text recognition cancelled".into(),
        _ => failed(error),
    })
}

fn scratch() -> Result<files::Scratch> {
    files::private_folder(&std::env::temp_dir(), "hexface-text-").map_err(failed)
}

/// A model name may have one script prefix, but is never a path.
pub fn valid_code(code: &str) -> bool {
    let name = code.strip_prefix("script/").unwrap_or(code);
    (1..=LONGEST_CODE).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Tesseract names its own folder in the heading of its list of languages.
pub fn native_folder(listing: &str) -> Option<PathBuf> {
    listing.lines().find_map(|line| {
        let rest = line.strip_prefix("List of available languages in \"")?;
        Some(rest.rsplit_once("\" (")?.0.into())
    })
}

/// Every language that can be read now: Snappy's packs first, then Tesseract's own.
pub fn models(cancelled: impl Fn() -> bool) -> Result<Vec<Model>> {
    let scratch = scratch()?;
    let mut command = Command::new("tesseract");
    command.arg("--list-langs");
    let listing = tesseract(command, scratch.path(), LIST_LIMIT, &cancelled)?;
    let native = native_folder(&listing);
    let listed: BTreeSet<&str> = listing
        .lines()
        .map(str::trim)
        .filter(|c| valid_code(c))
        .collect();
    let packs = PACKS.iter().map(|pack| pack.code);
    let codes: BTreeSet<&str> = packs.chain(listed.iter().copied()).collect();
    let mut models = Vec::new();
    for code in codes
        .into_iter()
        .filter(|code| !NOT_LANGUAGES.contains(code))
    {
        let own = || native.clone().filter(|_| listed.contains(code));
        let Some(folder) = ocr_packs::folder_of(code).or_else(own) else {
            continue;
        };
        if let Ok(file) = folder.join(ocr_packs::file_name(code)).canonicalize() {
            let code = code.to_owned();
            models.push(Model { code, file });
        }
    }
    if models.is_empty() {
        return Err("No supported OCR languages installed".into());
    }
    Ok(models)
}

/// Links the models into one folder and returns the names in reading order.
pub fn prepare(folder: &Path, models: &[Model]) -> Result<String> {
    let mut models: Vec<&Model> = models.iter().collect();
    models.sort_by_key(|model| {
        LAST.iter()
            .position(|last| *last == model.code)
            .map_or(0, |at| at + 1)
    });
    for model in &models {
        let link = folder.join(ocr_packs::file_name(&model.code));
        if let Some(parent) = link.parent() {
            std::fs::create_dir_all(parent).map_err(failed)?;
        }
        symlink(&model.file, link).map_err(failed)?;
    }
    let codes: Vec<&str> = models.iter().map(|model| model.code.as_str()).collect();
    Ok(codes.join("+"))
}

/// Reads the picture with all the given languages together.
pub fn read(picture: &Picture, models: &[Model], cancelled: impl Fn() -> bool) -> Result<String> {
    let scratch = scratch()?;
    let codes = prepare(scratch.path(), models)?;
    let input = scratch.path().join("image.png");
    std::fs::write(&input, image_export::encode(picture, Format::Png)?).map_err(failed)?;
    let mut command = Command::new("tesseract");
    command
        .arg(&input)
        .args([
            "stdout",
            "-l",
            &codes,
            "--psm",
            SPARSE_TEXT,
            "--tessdata-dir",
        ])
        .arg(scratch.path())
        .env("OMP_THREAD_LIMIT", "2");
    let text = tesseract(command, scratch.path(), READ_LIMIT, &cancelled)?;
    Ok(text.trim().to_owned())
}
