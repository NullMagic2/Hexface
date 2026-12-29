//! Module: hexface.hex_desktop.removal
//! Purpose: Start the removal of desktop icons, which asks first.
//! Created: 2026-12-22
//! Architecture: The desktop only checks that the files are still the ones it shows. A session
//! process asks, does the work and reports failures, the same on both desktops. The file
//! manager on the bus may be another program, which decides for itself what to ask.
//! Built-in icons have no file: deleting one turns off the setting that shows it.
use super::{file_actions::Target, rename, shortcuts};
use std::io;

/// Comes before the name of a built-in icon among the addresses of files.
pub const BUILT_IN: &str = "icon:";
/// The menu entry that deletes a built-in icon, named like the one of files.
pub const DELETE: &str = "Delete…";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal {
    /// Moves to the Trash.
    Trash,
    /// Deletes for good. Built-in icons can be shown again.
    Erase,
}

impl Removal {
    /// Removes files and the built-in icons with these names.
    pub fn start(self, targets: &[Target], built_in: &[&str]) -> io::Result<()> {
        if targets.is_empty() && built_in.is_empty() {
            return Err(io::Error::other("Select an item that can be removed"));
        }
        for target in targets {
            rename::current(target)?;
        }
        let mut command = shortcuts::session_command()?;
        command.arg(match self {
            Self::Trash => "--trash-files",
            Self::Erase => "--delete-files",
        });
        command.args(targets.iter().map(|t| &t.uri));
        command.args(built_in.iter().map(|name| format!("{BUILT_IN}{name}")));
        shortcuts::run(command, format!("{self:?} files"))
    }
}
