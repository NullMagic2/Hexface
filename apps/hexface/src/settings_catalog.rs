//! Module: hexface.settings_catalog
//! Purpose: Discover native and installed settings modules with fresh checked standalone launch.
//! Created: 2026-12-07
//! Architecture: The shared bounded desktop-entry reader owns XDG precedence and localized
//! metadata. Search/category policy stays independent of native widgets and process dispatch.

use crate::panel_applications::{ApplicationCatalog, ApplicationEntry, find_program, parse_exec};
use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SettingsLaunch {
    Native(String),
    Desktop(ApplicationEntry),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettingsModule {
    pub id: String,
    pub name: String,
    pub comment: String,
    pub keywords: String,
    pub categories: BTreeSet<String>,
    pub icon: Option<String>,
    pub launch: SettingsLaunch,
    pub unavailable: Option<String>,
    pub standalone_notice: bool,
}

impl SettingsModule {
    pub fn matches(&self, query: &str, category: &str) -> bool {
        let text = format!("{} {} {}", self.name, self.comment, self.keywords).to_lowercase();
        query
            .split_whitespace()
            .all(|term| text.contains(&term.to_lowercase()))
            && (category.is_empty()
                || self
                    .categories
                    .iter()
                    .any(|c| c.to_lowercase() == category.to_lowercase()))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettingsCatalog {
    pub modules: Vec<SettingsModule>,
}
const NATIVE: &[(&str, &str, &str, &str)] = &[
    (
        "power-settings",
        "Power Manager",
        "Hardware",
        "Battery, brightness and inactivity",
    ),
    (
        "saver-settings",
        "Screensaver",
        "Personal",
        "Themes, locking and accessibility",
    ),
    (
        "session-general",
        "Session and Startup",
        "System",
        "Save on exit chooser compatibility accessibility lock preferences",
    ),
    (
        "session-saved",
        "Saved Sessions",
        "System",
        "Current session save restore select remove clear saved records previews",
    ),
    (
        "session-autostart",
        "Application Autostart",
        "System",
        "Login entries commands event hooks user overrides",
    ),
    (
        "session-clients",
        "Running Applications",
        "System",
        "Session clients priority restart policy stop applications",
    ),
    (
        "color-settings",
        "Color Profiles",
        "Hardware",
        "ICC profiles calibration display color renderer and external metadata",
    ),
    (
        "accessibility-settings",
        "Keyboard Accessibility",
        "Personal",
        "Sticky slow bounce mouse keys and keyboard shortcuts",
    ),
    (
        "default-applications",
        "Default Applications",
        "Personal",
        "MIME types file associations browser mail and file manager",
    ),
    (
        "appearance-themes",
        "Themes and Rendering",
        "Personal",
        "Widget and icon themes and font rendering",
    ),
    (
        "display-modes",
        "Displays",
        "Hardware",
        "Resolution refresh rotation reflection position and primary output",
    ),
    (
        "scaling",
        "Display scaling",
        "Hardware",
        "Exact per-output high DPI scale",
    ),
    ("appearance", "Appearance", "Personal", "Font cursor theme"),
    (
        "configuration-editor",
        "Configuration Editor",
        "System",
        "Typed Xfconf properties",
    ),
    (
        "input-devices",
        "Input Devices",
        "Hardware",
        "Keyboard mouse device capabilities",
    ),
    (
        "panel",
        "Panel",
        "Desktop",
        "Placement appearance visibility",
    ),
    (
        "panel-items",
        "Panel Items",
        "Desktop",
        "Plugins launchers composition",
    ),
    (
        "workspaces",
        "Workspaces",
        "Desktop",
        "Workspace count and names",
    ),
    ("desktop", "Desktop", "Desktop", "Background files"),
    (
        "session",
        "Session",
        "System",
        "Logout lock restart shutdown sleep",
    ),
];
fn native_module(entry: &ApplicationEntry) -> bool {
    matches!(
        entry.id.as_str(),
        "xfce4-color-settings.desktop"
            | "xfce4-accessibility-settings.desktop"
            | "xfce4-mime-settings.desktop"
            | "xfce-mime-settings.desktop"
            | "xfce-ui-settings.desktop"
            | "xfce-display-settings.desktop"
            | "xfce4-display-settings.desktop"
            | "xfce4-settings-editor.desktop"
            | "xfce-settings-manager.desktop"
    ) || entry
        .exec
        .as_deref()
        .and_then(|s| parse_exec(s).ok())
        .and_then(|a| a.first().map(|s| PathBuf::from(s)))
        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
        .is_some_and(|p| p == "hextk-desktop-session" || p == "hextk-display-scaling")
}

pub enum SettingsAction<'a> {
    Native(&'a str),
    Desktop(crate::panel_applications::LaunchPlan),
}

impl SettingsCatalog {
    pub fn discover(directories: &crate::uri_launcher::DesktopDirectories) -> io::Result<Self> {
        let roots = directories
            .data
            .iter()
            .map(|p| p.join("applications"))
            .collect::<Vec<_>>();
        let languages = std::env::var("LANGUAGE")
            .or_else(|_| std::env::var("LC_MESSAGES"))
            .or_else(|_| std::env::var("LANG"))
            .unwrap_or_default()
            .split(':')
            .map(|s| s.split('.').next().unwrap_or(s).to_owned())
            .collect::<Vec<_>>();
        Self::load(&roots, &directories.desktops, &languages)
    }

    /// Both backends resolve the original row against freshly read launchers.
    pub fn resolve(&self, module: &SettingsModule) -> io::Result<SettingsAction<'_>> {
        Ok(match &self.revalidate(module)?.launch {
            SettingsLaunch::Native(role) => SettingsAction::Native(role),
            SettingsLaunch::Desktop(entry) => {
                SettingsAction::Desktop(crate::panel_applications::launch_plan(entry, &[], None)?)
            }
        })
    }

    pub fn load(roots: &[PathBuf], desktops: &[String], languages: &[String]) -> io::Result<Self> {
        let catalog = ApplicationCatalog::load(roots, desktops, languages)?;
        let mut modules = Vec::new();
        for (role, name, category, comment) in NATIVE {
            modules.push(SettingsModule {
                id: format!("hexface-native-{role}"),
                name: (*name).into(),
                comment: (*comment).into(),
                keywords: (*role).into(),
                categories: BTreeSet::from([(*category).into()]),
                icon: None,
                launch: SettingsLaunch::Native((*role).into()),
                unavailable: None,
                standalone_notice: false,
            });
        }
        for entry in catalog.entries.into_values() {
            if !entry.visible
                || native_module(&entry)
                || !entry
                    .categories
                    .iter()
                    .any(|c| c == "Settings" || c == "X-XFCE-SettingsDialog")
            {
                continue;
            }
            let ini = crate::panel_applications::read_ini(&entry.path)?;
            let main = ini
                .get("Desktop Entry")
                .ok_or_else(|| io::Error::other("settings desktop group disappeared"))?;
            if main
                .get("X-XfceSettingsManagerHidden")
                .is_some_and(|v| v == "true")
            {
                continue;
            }
            let mut categories = BTreeSet::new();
            for (token, title) in [
                ("X-XFCE-PersonalSettings", "Personal"),
                ("X-XFCE-HardwareSettings", "Hardware"),
                ("X-XFCE-SystemSettings", "System"),
                ("DesktopSettings", "Desktop"),
            ] {
                if entry.categories.contains(token) {
                    categories.insert(title.into());
                }
            }
            if categories.is_empty() {
                categories.insert("Other".into());
            }
            let parsed = entry.exec.as_ref().map(|s| parse_exec(s)).transpose();
            let (args, malformed) = match parsed {
                Ok(args) => (args, None),
                Err(e) => (None, Some(format!("Invalid settings command: {e}"))),
            };
            let unavailable = malformed.or_else(|| {
                if args.as_ref().is_some_and(|args| {
                    args.iter().any(|arg| {
                        arg.starts_with("--socket-id") || arg.starts_with("--plug-id")
                    })
                }) {
                    Some("This entry requires an unsupported embedded socket; no plug ID will be invented".into())
                } else if !entry.dbus
                    && args.as_ref().and_then(|args| args.first())
                        .is_some_and(|program| find_program(program).is_none())
                {
                    Some("The module executable is missing".into())
                } else {
                    crate::panel_applications::launch_plan(&entry, &[], None)
                        .err()
                        .map(|error| format!("Unsupported settings command: {error}"))
                }
            });
            modules.push(SettingsModule {
                id: entry.id.clone(),
                name: entry.name.clone(),
                comment: entry.comment.clone(),
                keywords: crate::panel_applications::localized(main, "Keywords", languages)
                    .replace(';', " "),
                categories,
                icon: entry.icon.clone(),
                standalone_notice: main.get("X-XfcePluggable").is_some_and(|v| v == "true"),
                launch: SettingsLaunch::Desktop(entry),
                unavailable,
            });
        }
        modules.sort_by_key(|m| (m.name.to_lowercase(), m.id.clone()));
        Ok(Self { modules })
    }

    pub fn categories(&self) -> BTreeSet<String> {
        self.modules
            .iter()
            .flat_map(|m| m.categories.iter().cloned())
            .collect()
    }

    pub fn revalidate(&self, module: &SettingsModule) -> io::Result<&SettingsModule> {
        let current = self
            .modules
            .iter()
            .find(|m| m.id == module.id)
            .ok_or_else(|| {
                io::Error::other("Settings module was removed; refresh and choose again")
            })?;
        if current != module {
            return Err(io::Error::other(
                "Settings module changed; refresh and choose again",
            ));
        }
        if let Some(e) = &current.unavailable {
            return Err(io::Error::other(e.clone()));
        }
        Ok(current)
    }
}
