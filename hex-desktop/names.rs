//! Compatibility reads for the former component's user profiles. New writes use hex-desktop.
use std::{
    io,
    path::{Path, PathBuf},
};
pub const LEGACY_COMPONENT: &str = "hexdesktop";
pub fn read_path(path: &Path) -> PathBuf {
    if std::fs::symlink_metadata(path).is_ok() {
        return path.into();
    }
    // Only genuine absence permits fallback; a denied/malformed new target stays authoritative.
    if !std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        return path.into();
    }
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return path.into();
    };
    if !name.contains(".hex-desktop.") {
        return path.into();
    }
    let old =
        path.with_file_name(name.replacen(".hex-desktop.", &format!(".{LEGACY_COMPONENT}."), 1));
    if std::fs::symlink_metadata(&old).is_ok() {
        old
    } else {
        path.into()
    }
}
