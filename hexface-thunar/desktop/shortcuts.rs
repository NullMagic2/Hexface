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
        self.open_with_scale_config(None)
    }

    pub(crate) fn open_with_scale_config(self, config: Option<&std::path::Path>) -> io::Result<()> {
        let host = std::env::current_exe()?.with_file_name("hextk-desktop-session");
        let mut command = Command::new(host);
        // The desktop can be started with --config independently of XDG defaults.
        // Both the file and Trash entry points inspect that same display policy.
        if let Some(path) = config {
            command.env("HEXTK_DESKTOP_SCALE_CONFIG", path);
        }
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
                command.arg("--files").arg(hexface_thunar::uri(&path)?);
            }
        }
        let mut child = command.spawn()?;
        std::thread::Builder::new()
            .name("desktop-shortcut".into())
            .spawn(move || match child.wait() {
                Ok(status) if status.success() => (),
                Ok(status) => eprintln!("Hexface {self:?} shortcut exited with {status}"),
                Err(e) => eprintln!("Hexface {self:?} shortcut: {e}"),
            })?;
        Ok(())
    }
}
