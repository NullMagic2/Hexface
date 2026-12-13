//! Shared desktop shortcuts. No executable launcher files are written to the user's desktop.
use std::{io, path::PathBuf, process::Command};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Computer,
    Documents,
    Trash,
    Settings,
}

impl Shortcut {
    pub const ALL: [Self; 4] = [Self::Computer, Self::Documents, Self::Trash, Self::Settings];

    pub fn info(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Computer => ("filesystem", "Computer", "computer"),
            Self::Documents => ("documents", "Documents", "folder-documents"),
            Self::Trash => ("trash", "Trash", "user-trash"),
            Self::Settings => ("settings", "Settings", "preferences-system"),
        }
    }

    pub fn open(self) -> io::Result<()> {
        let host = std::env::current_exe()?.with_file_name("hextk-desktop-session");
        let mut command = Command::new(host);
        match self {
            Self::Settings => {
                command.arg("--settings-manager");
            }
            Self::Trash => {
                command.arg("--show-trash");
            }
            Self::Computer | Self::Documents => {
                let path = if self == Self::Computer {
                    PathBuf::from("/")
                } else {
                    let dirs = crate::uri_launcher::DesktopDirectories::from_environment();
                    let home = std::env::var_os("HOME")
                        .map(PathBuf::from)
                        .filter(|p| p.is_absolute())
                        .ok_or_else(|| io::Error::other("No home directory"))?;
                    let config = dirs
                        .config
                        .first()
                        .cloned()
                        .unwrap_or_else(|| home.join(".config"));
                    let path = super::file_model::user_directory(
                        &home,
                        &config,
                        "XDG_DOCUMENTS_DIR=",
                        "Documents",
                    )?;
                    if path == home.join("Documents") && !path.exists() {
                        std::fs::create_dir_all(&path)?;
                    }
                    if !path.is_dir() {
                        return Err(io::Error::other(format!(
                            "Folder unavailable: {}",
                            path.display()
                        )));
                    }
                    path
                };
                command.arg("--files").arg(
                    super::policy::file_uri(&path).map_err(|e| io::Error::other(e.to_string()))?,
                );
            }
        }
        let mut child = command.spawn()?;
        std::thread::Builder::new()
            .name("desktop-shortcut".into())
            .spawn(move || {
                if let Err(e) = child.wait() {
                    eprintln!("Hexface shortcut: {e}");
                }
            })?;
        Ok(())
    }
}
