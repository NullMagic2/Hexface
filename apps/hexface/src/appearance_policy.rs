//! Module: hexface.appearance_policy
//! Purpose: Validate native theme/icon/rendering preferences and preserve reset semantics.
//! Created: 2026-12-07
//! Architecture: Installed SDK asset discovery and font parsing validate strict private overrides;
//! typed Xfconf publication preflights locks/types and never changes global window scale.

use crate::desktop_scale_bridge::{DesktopScaleBridgeProfile, XfceScaleBridge};
use crate::display_scaling::{PolicyFileLock, replace_private_file};
use crate::settings::{SettingSource, SettingValue, Settings, SettingsDirectories};
use crate::xfconf::{XfconfChannel, XfconfValue as V};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
const MAX_NAME: usize = 256;
const MAX_FILE: usize = 16 * 1024;
const MAX_ASSETS: usize = 512;
const ORIGIN: &str = "hexface-appearance-overrides";
const VERSION: u64 = 1;
const HINTS: &[&str] = &["hintnone", "hintslight", "hintmedium", "hintfull"];
const RGB: &[&str] = &["none", "rgb", "bgr", "vrgb", "vbgr"];
const FIELDS: &[(&str, &str)] = &[
    ("/Net/ThemeName", "gtk-theme-name"),
    ("/Net/IconThemeName", "gtk-icon-theme-name"),
    ("/Xft/Antialias", "gtk-xft-antialias"),
    ("/Xft/Hinting", "gtk-xft-hinting"),
    ("/Xft/HintStyle", "gtk-xft-hintstyle"),
    ("/Xft/RGBA", "gtk-xft-rgba"),
];

fn invalid(s: &str) -> io::Error {
    io::Error::other(s)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppearanceExtras {
    pub theme: Option<String>,
    pub icons: Option<String>,
    pub antialias: Option<i32>,
    pub hinting: Option<i32>,
    pub hint_style: Option<String>,
    pub rgba: Option<String>,
}

impl AppearanceExtras {
    pub fn path(config: &Path) -> PathBuf {
        config.with_extension("appearance-extra.json")
    }

    pub fn parse(v: &Value) -> io::Result<Self> {
        if v.as_object().is_none_or(|o| o.len() != 7) || v["version"] != VERSION {
            return Err(invalid("Appearance override schema"));
        }
        let text = |key: &str| {
            if v[key].is_null() {
                Ok(None)
            } else {
                v[key]
                    .as_str()
                    .map(|s| Some(s.to_owned()))
                    .ok_or_else(|| invalid("Appearance text type"))
            }
        };
        let integer = |key: &str| {
            if v[key].is_null() {
                Ok(None)
            } else {
                v[key]
                    .as_i64()
                    .and_then(|n| i32::try_from(n).ok())
                    .map(Some)
                    .ok_or_else(|| invalid("Appearance integer type"))
            }
        };
        for key in [
            "theme",
            "icons",
            "antialias",
            "hinting",
            "hint_style",
            "rgba",
        ] {
            if v.get(key).is_none() {
                return Err(invalid("Missing appearance field"));
            }
        }
        let result = Self {
            theme: text("theme")?,
            icons: text("icons")?,
            antialias: integer("antialias")?,
            hinting: integer("hinting")?,
            hint_style: text("hint_style")?,
            rgba: text("rgba")?,
        };
        result.validate()?;
        Ok(result)
    }

    pub fn load(config: &Path) -> io::Result<Self> {
        let file = match std::fs::File::open(Self::path(config)) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let mut bytes = vec![];
        file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_FILE {
            return Err(invalid("Appearance file capacity"));
        }
        Self::parse(&serde_json::from_slice(&bytes)?)
    }

    pub fn validate(&self) -> io::Result<()> {
        for name in [&self.theme, &self.icons].into_iter().flatten() {
            asset_name(name)?;
        }
        for n in [self.antialias, self.hinting].into_iter().flatten() {
            if ![-1, 0, 1].contains(&n) {
                return Err(invalid(
                    "Antialias/hinting must be default, disabled or enabled",
                ));
            }
        }
        if self
            .hint_style
            .as_ref()
            .is_some_and(|v| !HINTS.contains(&v.as_str()))
            || self
                .rgba
                .as_ref()
                .is_some_and(|v| !RGB.contains(&v.as_str()))
        {
            return Err(invalid("Unsupported font rendering preference"));
        }
        Ok(())
    }

    pub fn validate_assets(&self, dirs: &SettingsDirectories) -> io::Result<()> {
        self.validate()?;
        if self
            .theme
            .as_ref()
            .is_some_and(|name| dirs.find_theme(name, None).is_none())
        {
            return Err(invalid(
                "Selected widget theme has no installed GTK 3 stylesheet",
            ));
        }
        if self.icons.as_ref().is_some_and(|name| {
            !dirs
                .icon_search_path()
                .iter()
                .any(|p| p.join(name).join("index.theme").is_file())
        }) {
            return Err(invalid("Selected icon theme is not installed"));
        }
        Ok(())
    }

    pub fn save(&self, config: &Path, original: &Self) -> io::Result<()> {
        self.validate()?;
        let path = Self::path(config);
        let _lease = PolicyFileLock::acquire(&path.with_extension("lock"))?;
        if Self::load(config)? != *original {
            return Err(invalid(
                "Appearance changed in another editor; reopen before saving",
            ));
        }
        replace_private_file(&path,&serde_json::to_vec_pretty(&json!({"version":VERSION,"theme":self.theme,"icons":self.icons,"antialias":self.antialias,"hinting":self.hinting,"hint_style":self.hint_style,"rgba":self.rgba}))?).map_err(io::Error::other)
    }

    fn values(&self) -> [Option<V>; 6] {
        [
            self.theme.clone().map(V::String),
            self.icons.clone().map(V::String),
            self.antialias.map(V::I32),
            self.hinting.map(V::I32),
            self.hint_style.clone().map(V::String),
            self.rgba.clone().map(V::String),
        ]
    }

    pub fn publish(&self, original: &Self, channel: &mut XfconfChannel) -> io::Result<usize> {
        self.validate()?;
        channel.refresh().map_err(io::Error::other)?;
        let before = original.values();
        let after = self.values();
        let mut pending = vec![];
        for (i, (key, _)) in FIELDS.iter().enumerate() {
            if before[i] == after[i] && after[i].is_none() {
                continue;
            }
            let current = channel.cached(key);
            if let (Some(a), Some(b)) = (current, after[i].as_ref()) {
                if std::mem::discriminant(a) != std::mem::discriminant(b) {
                    return Err(invalid("Appearance backend property type differs"));
                }
            }
            if after[i].as_ref() != current || after[i].is_none() {
                if channel.is_locked(key).map_err(io::Error::other)? {
                    return Err(invalid("Appearance setting is locked"));
                }
                pending.push(i);
            }
        }
        for i in &pending {
            let key = FIELDS[*i].0;
            match &after[*i] {
                Some(value) => channel.set(key, value.clone()).map_err(io::Error::other)?,
                None => channel.reset(key, false).map_err(io::Error::other)?,
            };
        }
        Ok(pending.len())
    }

    pub fn apply_native(&self, settings: &Settings) -> io::Result<()> {
        self.validate()?;
        for ((_, name), value) in FIELDS.iter().zip(self.values()) {
            match value {
                Some(value) => {
                    let value = match value {
                        V::String(s) => SettingValue::Text(Some(s)),
                        V::I32(n) => SettingValue::Integer(i64::from(n)),
                        _ => unreachable!(),
                    };
                    settings
                        .set_source_value(name, value, SettingSource::Application, Some(ORIGIN))
                        .map_err(io::Error::other)?;
                }
                None => {
                    settings
                        .clear_source_value_if_origin(name, SettingSource::Application, ORIGIN)
                        .map_err(io::Error::other)?;
                }
            }
        }
        Ok(())
    }
}

pub fn asset_name(name: &str) -> io::Result<()> {
    if name.trim() != name
        || name.is_empty()
        || name.len() > MAX_NAME
        || name == "."
        || name == ".."
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return Err(invalid("Invalid theme asset name"));
    }
    Ok(())
}

pub fn validate_profile(
    profile: &DesktopScaleBridgeProfile,
    dirs: &SettingsDirectories,
) -> io::Result<()> {
    profile.validate().map_err(io::Error::other)?;
    for font in [&profile.font_name, &profile.monospace_font]
        .into_iter()
        .flatten()
    {
        if font.len() > MAX_NAME || font.chars().any(char::is_control) {
            return Err(invalid("Invalid font description"));
        }
        crate::text_attributes::TextFontDescriptionValue::from_string(font)
            .map_err(io::Error::other)?;
    }
    if let Some(name) = &profile.cursor_theme {
        asset_name(name)?;
        if !cursor_exists(dirs, name, &mut BTreeSet::new()) {
            return Err(invalid(
                "Selected cursor theme or its inherited assets are missing",
            ));
        }
    }
    Ok(())
}

fn cursor_exists(dirs: &SettingsDirectories, name: &str, seen: &mut BTreeSet<String>) -> bool {
    if seen.len() >= 8 || !seen.insert(name.into()) || asset_name(name).is_err() {
        return false;
    }
    for root in dirs.icon_search_path() {
        let dir = root.join(name);
        if std::fs::read_dir(dir.join("cursors")).is_ok_and(|rows| {
            rows.flatten()
                .take(MAX_ASSETS)
                .any(|entry| entry.path().is_file())
        }) {
            return true;
        }
        if let Ok(ini) = crate::panel_applications::read_ini(&dir.join("index.theme")) {
            if let Some(inherits) = ini.get("Icon Theme").and_then(|g| g.get("Inherits")) {
                for parent in inherits.split(',').take(8) {
                    if cursor_exists(dirs, parent.trim(), seen) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

pub fn asset_catalog(dirs: &SettingsDirectories) -> (Vec<String>, Vec<String>) {
    let mut themes = BTreeSet::new();
    let mut icons = BTreeSet::new();
    let mut roots = vec![
        dirs.user_data.join("themes"),
        dirs.home.join(".themes"),
        dirs.data_prefix.join("share/themes"),
    ];
    roots.extend(dirs.system_data.iter().map(|p| p.join("themes")));
    for root in roots {
        if let Ok(rows) = std::fs::read_dir(root) {
            for row in rows.flatten().take(MAX_ASSETS) {
                let name = row.file_name().to_string_lossy().into_owned();
                if asset_name(&name).is_ok() && dirs.find_theme(&name, None).is_some() {
                    themes.insert(name);
                }
            }
        }
    }
    for root in dirs.icon_search_path() {
        if let Ok(rows) = std::fs::read_dir(root) {
            for row in rows.flatten().take(MAX_ASSETS) {
                let name = row.file_name().to_string_lossy().into_owned();
                if asset_name(&name).is_ok() && row.path().join("index.theme").is_file() {
                    icons.insert(name);
                }
            }
        }
    }
    (
        themes.into_iter().take(MAX_ASSETS).collect(),
        icons.into_iter().take(MAX_ASSETS).collect(),
    )
}

pub fn publish_profile(
    display: &str,
    original: &DesktopScaleBridgeProfile,
    profile: &DesktopScaleBridgeProfile,
) -> io::Result<()> {
    if !profile.enabled {
        return Ok(());
    }
    let cookie = crate::toolkit_init::xauthority_cookie(display);
    let observer = crate::x11::X11Connection::connect(
        crate::x11::X11Display::parse(display).map_err(io::Error::other)?,
        cookie.as_ref(),
        std::time::Duration::from_secs(2),
    )
    .map_err(io::Error::other)?;
    if observer.setup().screens.len() != 1 {
        return Err(invalid(
            "Shared font/cursor publication across multiple X11 screens is unsupported; native preferences are saved",
        ));
    }
    let mut bridge = XfceScaleBridge::connect_session().map_err(io::Error::other)?;
    bridge
        .publish_appearance(profile)
        .map_err(io::Error::other)?;
    let mut channel = XfconfChannel::connect_session("xsettings").map_err(io::Error::other)?;
    for (key, old, new) in [
        ("/Gtk/FontName", &original.font_name, &profile.font_name),
        (
            "/Gtk/MonospaceFontName",
            &original.monospace_font,
            &profile.monospace_font,
        ),
        (
            "/Gtk/CursorThemeName",
            &original.cursor_theme,
            &profile.cursor_theme,
        ),
    ] {
        if old.is_some() && new.is_none() {
            channel.reset(key, false).map_err(io::Error::other)?;
        }
    }
    Ok(())
}
