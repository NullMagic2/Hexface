//! Module: hexface.gtk_propagation
//! Purpose: Synchronize supported external GSettings and GTK decoration preferences in Rust.
//! Created: 2026-12-07
//! Architecture: Xfconf owns startup preference, observed equality prevents echo writes. The
//! installed gsettings configuration endpoint is an optional external-consumer adapter; no GTK
//! implementation or binding is linked. Mapping metadata follows Xfce 4.20.5 gtk-settings.c.

use crate::variant::VariantValue;
use crate::xfconf::{XfconfChannel, XfconfValue as V};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::process::{Command, Stdio};
const ENDPOINT: &str = "/usr/bin/gsettings";
const LAYOUT_LIMIT: usize = 32;
const DIAGNOSTIC_CHARS: usize = 240;
const DEFAULT_LAYOUT: &str = "O|HMC";
pub const DECORATION: &str = "/Gtk/DecorationLayout";
pub const WM_LAYOUT: &str = "/general/button_layout";
pub const MAPPINGS: &[(&str, &str, &str)] = &[
    ("org.gnome.desktop.interface", "gtk-theme", "/Net/ThemeName"),
    (
        "org.gnome.desktop.interface",
        "gtk-key-theme",
        "/Gtk/KeyThemeName",
    ),
    (
        "org.gnome.desktop.interface",
        "icon-theme",
        "/Net/IconThemeName",
    ),
    (
        "org.gnome.desktop.interface",
        "cursor-theme",
        "/Gtk/CursorThemeName",
    ),
    (
        "org.gnome.desktop.interface",
        "cursor-size",
        "/Gtk/CursorThemeSize",
    ),
    ("org.gnome.desktop.interface", "font-name", "/Gtk/FontName"),
    (
        "org.gnome.desktop.interface",
        "cursor-blink",
        "/Net/CursorBlink",
    ),
    (
        "org.gnome.desktop.interface",
        "cursor-blink-time",
        "/Net/CursorBlinkTime",
    ),
    (
        "org.gnome.desktop.interface",
        "cursor-blink-timeout",
        "/Gtk/CursorBlinkTimeout",
    ),
    (
        "org.gnome.desktop.interface",
        "gtk-im-module",
        "/Gtk/ImModule",
    ),
    (
        "org.gnome.desktop.interface",
        "enable-animations",
        "/Gtk/EnableAnimations",
    ),
    (
        "org.gnome.desktop.interface",
        "gtk-enable-primary-paste",
        "/Gtk/EnablePrimaryPaste",
    ),
    (
        "org.gnome.desktop.interface",
        "overlay-scrolling",
        "/Gtk/OverlayScrolling",
    ),
    (
        "org.gnome.desktop.peripherals.mouse",
        "double-click",
        "/Net/DoubleClickTime",
    ),
    (
        "org.gnome.desktop.peripherals.mouse",
        "drag-threshold",
        "/Net/DndDragThreshold",
    ),
    (
        "org.gnome.desktop.sound",
        "theme-name",
        "/Net/SoundThemeName",
    ),
    (
        "org.gnome.desktop.sound",
        "event-sounds",
        "/Net/EnableEventSounds",
    ),
    (
        "org.gnome.desktop.sound",
        "input-feedback-sounds",
        "/Net/EnableInputFeedbackSounds",
    ),
    (
        "org.gnome.desktop.privacy",
        "recent-files-max-age",
        "/Gtk/RecentFilesMaxAge",
    ),
    (
        "org.gnome.desktop.privacy",
        "remember-recent-files",
        "/Gtk/RecentFilesEnabled",
    ),
    (
        "org.gnome.desktop.wm.preferences",
        "button-layout",
        "/Gtk/DecorationLayout",
    ),
    (
        "org.gnome.desktop.wm.preferences",
        "action-double-click-titlebar",
        "/Gtk/TitlebarDoubleClick",
    ),
    (
        "org.gnome.desktop.wm.preferences",
        "action-middle-click-titlebar",
        "/Gtk/TitlebarMiddleClick",
    ),
    (
        "org.gnome.desktop.wm.preferences",
        "action-right-click-titlebar",
        "/Gtk/TitlebarRightClick",
    ),
    (
        "org.gnome.desktop.a11y",
        "always-show-text-caret",
        "/Gtk/KeynavUseCaret",
    ),
    ("org.gnome.fontconfig", "serial", "/Gtk/FontconfigTimestamp"),
];

fn invalid(s: &str) -> io::Error {
    io::Error::other(s)
}

pub fn decoration_layout(source: &str) -> io::Result<String> {
    if source.len() > LAYOUT_LIMIT
        || source.matches('|').count() > 1
        || source.chars().any(|c| !"OHMCSTAB|".contains(c))
    {
        return Err(invalid("Unsupported window button layout"));
    }
    let mut sides = [Vec::new(), Vec::new()];
    let mut side = 0;
    let mut seen = BTreeSet::new();
    for c in source.chars() {
        if c == '|' {
            side = 1;
            continue;
        }
        if !seen.insert(c) {
            return Err(invalid("Duplicate window button"));
        }
        match c {
            'O' => {
                if side == 0 {
                    sides[side].extend(["icon", "menu"])
                } else {
                    sides[side].extend(["menu", "icon"])
                }
            }
            'H' => sides[side].push("minimize"),
            'M' => sides[side].push("maximize"),
            'C' => sides[side].push("close"),
            _ => (),
        }
    }
    Ok(format!("{}:{}", sides[0].join(","), sides[1].join(",")))
}

pub fn valid_gtk_layout(value: &str) -> bool {
    let mut seen = BTreeSet::new();
    value.matches(':').count() == 1
        && value
            .split(':')
            .flat_map(|s| s.split(','))
            .filter(|s| !s.is_empty())
            .all(|s| {
                ["icon", "menu", "minimize", "maximize", "close"].contains(&s) && seen.insert(s)
            })
}

pub fn parse_value(text: &str) -> io::Result<V> {
    match VariantValue::parse(text.trim()).map_err(io::Error::other)? {
        VariantValue::Boolean(b) => Ok(V::Bool(b)),
        VariantValue::Int32(n) => Ok(V::I32(n)),
        VariantValue::Uint32(n) => Ok(V::U32(n)),
        VariantValue::String(s) => Ok(V::String(s)),
        _ => Err(invalid("Unsupported external setting type")),
    }
}

pub fn format_value(value: &V) -> io::Result<String> {
    let v = match value {
        V::Bool(b) => VariantValue::Boolean(*b),
        V::I32(n) => VariantValue::Int32(*n),
        V::U32(n) => VariantValue::Uint32(*n),
        V::String(s) => VariantValue::String(s.clone()),
        _ => return Err(invalid("Unsupported external setting type")),
    };
    v.to_text().map_err(io::Error::other)
}

fn endpoint(args: &[&str]) -> io::Result<String> {
    crate::platform_command::run(Command::new(ENDPOINT).args(args).stdin(Stdio::null()))
}

pub trait ExternalSettings {
    fn get(&mut self, schema: &str, key: &str) -> io::Result<V>;
    fn set(&mut self, schema: &str, key: &str, value: Option<&V>) -> io::Result<()>;
}

pub struct GSettings;
impl ExternalSettings for GSettings {
    fn get(&mut self, schema: &str, key: &str) -> io::Result<V> {
        parse_value(&endpoint(&["get", schema, key])?)
    }
    fn set(&mut self, schema: &str, key: &str, value: Option<&V>) -> io::Result<()> {
        if endpoint(&["writable", schema, key])?.trim() != "true" {
            return Err(invalid("External setting is locked"));
        }
        match value {
            Some(v) => endpoint(&["set", schema, key, &format_value(v)?])?,
            None => endpoint(&["reset", schema, key])?,
        };
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SyncAction {
    None,
    ToExternal(Option<V>),
    ToXfconf(V),
}

#[derive(Default)]
pub struct SyncRecord {
    previous: Option<(Option<V>, V)>,
}
impl SyncRecord {
    pub fn action(&self, xfconf: Option<&V>, external: &V) -> io::Result<SyncAction> {
        if let Some(x) = xfconf {
            if std::mem::discriminant(x) != std::mem::discriminant(external) {
                return Err(invalid("External/Xfconf setting types differ"));
            }
        }
        match &self.previous {
            None => Ok(if xfconf == Some(external) {
                SyncAction::None
            } else {
                SyncAction::ToExternal(xfconf.cloned())
            }),
            Some((old_x, old_g)) => Ok(if xfconf != old_x.as_ref() {
                if xfconf == Some(external) {
                    SyncAction::None
                } else {
                    SyncAction::ToExternal(xfconf.cloned())
                }
            } else if external != old_g {
                if xfconf == Some(external) {
                    SyncAction::None
                } else {
                    SyncAction::ToXfconf(external.clone())
                }
            } else {
                SyncAction::None
            }),
        }
    }

    pub fn commit(&mut self, xfconf: Option<V>, external: V) {
        self.previous = Some((xfconf, external));
    }
}

// dconf atomically replaces the user database. Compare both its identity
// and its timestamp so an unchanged desktop needs no gsettings processes.
#[derive(PartialEq, Eq)]
struct DatabaseStamp(u64, u64, i64, i64);

fn database_stamp() -> Option<DatabaseStamp> {
    use std::os::unix::fs::MetadataExt;
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(std::path::PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
    let file = std::fs::metadata(config.join("dconf/user")).ok()?;
    Some(DatabaseStamp(
        file.dev(),
        file.ino(),
        file.mtime(),
        file.mtime_nsec(),
    ))
}

pub struct GtkPropagation {
    database: Option<DatabaseStamp>,
    initialized: bool,
    last_values: BTreeMap<usize, Option<V>>,
    backend: GSettings,
    records: BTreeMap<usize, SyncRecord>,
    keys: Vec<usize>,
    wm: XfconfChannel,
    last_layout: Option<V>,
    unavailable: Option<String>,
}
impl GtkPropagation {
    pub fn connect() -> io::Result<Self> {
        let response = endpoint(&["list-schemas"]);
        let unavailable = response
            .as_ref()
            .err()
            .map(|e| format!("GSettings endpoint unavailable: {e}"));
        let schemas = response.unwrap_or_default();
        let schemas = schemas.lines().collect::<BTreeSet<_>>();
        let mut available = BTreeMap::new();
        for (schema, _, _) in MAPPINGS {
            if schemas.contains(schema) && !available.contains_key(*schema) {
                let keys = endpoint(&["list-keys", schema])?
                    .lines()
                    .map(str::to_owned)
                    .collect::<BTreeSet<_>>();
                available.insert(*schema, keys);
            }
        }
        let keys = MAPPINGS
            .iter()
            .enumerate()
            .filter(|(_, (s, k, _))| available.get(s).is_some_and(|keys| keys.contains(*k)))
            .map(|(i, _)| i)
            .collect();
        Ok(Self {
            backend: GSettings,
            database: None,
            initialized: false,
            last_values: BTreeMap::new(),
            records: BTreeMap::new(),
            keys,
            wm: XfconfChannel::connect_session("xfwm4").map_err(io::Error::other)?,
            last_layout: None,
            unavailable,
        })
    }

    pub fn external_available(&self) -> bool {
        self.unavailable.is_none()
    }

    pub fn refresh(&mut self, channel: &mut XfconfChannel) -> io::Result<()> {
        if self.wm.update().is_err() {
            self.wm = XfconfChannel::connect_session("xfwm4").map_err(io::Error::other)?;
            self.wm.refresh().map_err(io::Error::other)?;
            self.last_layout = None;
        }
        let mut errors = self.unavailable.iter().cloned().collect::<Vec<_>>();
        let source = self
            .wm
            .cached(WM_LAYOUT)
            .cloned()
            .unwrap_or(V::String(DEFAULT_LAYOUT.into()));
        if self.last_layout.as_ref() != Some(&source) {
            let result = (|| -> io::Result<()> {
                let V::String(layout) = &source else {
                    return Err(invalid("Window layout must be text"));
                };
                let translated = V::String(decoration_layout(layout)?);
                if channel.cached(DECORATION) != Some(&translated) {
                    channel
                        .set(DECORATION, translated)
                        .map_err(io::Error::other)?;
                }
                self.last_layout = Some(source.clone());
                Ok(())
            })();
            if let Err(e) = result {
                errors.push(e.to_string());
            }
        }
        // External dconf writes replace the database. An unsupported or
        // locked key must not cause the entire schema to run on a timer.
        let database = database_stamp();
        let scan = !self.initialized || database != self.database;
        self.database = database;
        self.initialized = true;
        for index in &self.keys {
            let (schema, key, property) = MAPPINGS[*index];
            if !scan
                && self
                    .last_values
                    .get(index)
                    .is_some_and(|v| v.as_ref() == channel.cached(property))
            {
                continue;
            }
            let result = (|| -> io::Result<()> {
                let external = self.backend.get(schema, key)?;
                let xfconf = channel.cached(property).cloned();
                if property == DECORATION {
                    for value in [Some(&external), xfconf.as_ref()].into_iter().flatten() {
                        if !matches!(value,V::String(s) if valid_gtk_layout(s)) {
                            return Err(invalid("Decoration layout is unsupported"));
                        }
                    }
                }
                let record = self.records.entry(*index).or_default();
                match record.action(xfconf.as_ref(), &external)? {
                    SyncAction::ToExternal(value) => {
                        self.backend.set(schema, key, value.as_ref())?;
                        let current = self.backend.get(schema, key)?;
                        if value.as_ref().is_some_and(|v| *v != current) {
                            return Err(invalid("External setting did not retain update"));
                        }
                        record.commit(value, current);
                    }
                    SyncAction::ToXfconf(value) => {
                        channel
                            .set(property, value.clone())
                            .map_err(io::Error::other)?;
                        record.commit(Some(value.clone()), value);
                    }
                    SyncAction::None => record.commit(xfconf, external),
                }
                Ok(())
            })();
            if let Err(e) = result {
                errors.push(format!(
                    "{property}: {}",
                    e.to_string()
                        .chars()
                        .take(DIAGNOSTIC_CHARS)
                        .collect::<String>()
                ));
            }
            self.last_values
                .insert(*index, channel.cached(property).cloned());
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(io::Error::other(errors.join("; ")))
        }
    }
}
