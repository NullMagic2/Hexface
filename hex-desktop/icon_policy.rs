//! Module: hexface.hex_desktop.icon_policy
//! Purpose: Keep source visibility and monitor ownership separate from icon identity.
//! Created: 2026-12-09
//! Architecture: Typed inventories admit unavailable/unknown capabilities explicitly; filtering
//! never deletes a model record or its retained monitor/order hints. Media authority is carried separately from visibility.
use std::collections::BTreeSet;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Window,
    File {
        hidden: bool,
    },
    Home,
    Filesystem,
    Shortcut(super::shortcuts::Shortcut),
    Trash,
    Volume {
        class: Option<String>,
        removable: bool,
    },
    Mount {
        scheme: String,
        removable: bool,
        local: bool,
    },
}

/// The settings that show the built-in icons, each followed by an icon's name.
pub const SHOWN: &str = "/desktop-icons/file-icons/show-";

/// The built-in icons by the name in their setting and on the desktop.
pub const BUILT_IN: [(&str, &str); 5] = [
    ("home", "Home"),
    ("filesystem", "Computer"),
    ("documents", "Documents"),
    ("settings", "Settings"),
    ("trash", "Trash"),
];

impl Kind {
    /// The name of a built-in icon. It has no file to delete, only a place on the desktop.
    pub fn built_in(&self) -> Option<&'static str> {
        match self {
            Self::Home => Some("home"),
            Self::Filesystem => Some("filesystem"),
            Self::Trash => Some("trash"),
            Self::Shortcut(shortcut) => Some(shortcut.info().0),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visibility {
    pub enabled: bool,
    pub primary_only: bool,
    pub hidden: bool,
    pub home: bool,
    pub documents: bool,
    pub settings: bool,
    pub filesystem: bool,
    pub trash: bool,
    pub removable: bool,
    pub network: bool,
    pub device: bool,
    pub fixed: bool,
    pub unknown: bool,
}
impl Default for Visibility {
    fn default() -> Self {
        Self {
            enabled: true,
            primary_only: false,
            hidden: false,
            // A clean desktop by default: Computer, Documents, Trash and Settings.
            home: false,
            documents: true,
            settings: true,
            filesystem: true,
            trash: true,
            removable: false,
            network: true,
            device: true,
            fixed: true,
            unknown: true,
        }
    }
}
impl Visibility {
    /// As the user set it. The settings are read by path, with the value of an unset one.
    pub fn configured(enabled: bool, flag: impl Fn(&str, bool) -> bool) -> Self {
        let usual = Self::default();
        let shown = |name: &str, usual: bool| flag(&format!("{SHOWN}{name}"), usual);
        Self {
            enabled,
            primary_only: flag("/desktop-icons/primary", usual.primary_only),
            hidden: flag("/desktop-icons/show-hidden-files", usual.hidden),
            home: shown("home", usual.home),
            documents: shown("documents", usual.documents),
            settings: shown("settings", usual.settings),
            filesystem: shown("filesystem", usual.filesystem),
            trash: shown("trash", usual.trash),
            removable: shown("removable", usual.removable),
            network: shown("network-removable", usual.network),
            device: shown("device-removable", usual.device),
            fixed: shown("device-fixed", usual.fixed),
            unknown: shown("unknown-removable", usual.unknown),
        }
    }

    pub fn accepts(&self, kind: &Kind, available: bool) -> bool {
        if !self.enabled || !available {
            return false;
        }
        match kind {
            Kind::Window => false,
            Kind::File { hidden } => self.hidden || !hidden,
            Kind::Home => self.home,
            Kind::Filesystem => self.filesystem,
            Kind::Trash => self.trash,
            Kind::Shortcut(shortcut) => {
                use super::shortcuts::Shortcut;
                match shortcut {
                    Shortcut::Computer => self.filesystem,
                    Shortcut::Documents => self.documents,
                    Shortcut::Settings => self.settings,
                    Shortcut::Trash => self.trash,
                }
            }
            Kind::Volume { class, removable } => {
                self.removable
                    && match class.as_deref() {
                        Some("network") => self.network,
                        Some("device") => {
                            if *removable {
                                self.device
                            } else {
                                self.fixed
                            }
                        }
                        None | Some("loop") => self.unknown,
                        _ => false,
                    }
            }
            Kind::Mount {
                scheme,
                removable,
                local,
            } => {
                self.removable
                    && !["gphoto2", "mtp", "cdda"].contains(&scheme.as_str())
                    && (*removable
                        || (*local && (self.device || self.fixed))
                        || (!local && self.network))
            }
        }
    }
    pub fn owner<'a>(
        &self,
        assigned: Option<&'a str>,
        primary: Option<&'a str>,
        outputs: &BTreeSet<String>,
    ) -> Option<&'a str> {
        if self.primary_only {
            return primary.filter(|p| outputs.contains(*p));
        }
        assigned
            .filter(|p| outputs.contains(*p))
            .or(primary.filter(|p| outputs.contains(*p)))
    }
}
