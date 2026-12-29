//! Module: hexface.panel_plugins
//! Purpose: Discover native panel modules and persist ordered, configurable plugin instances.
//! Created: 2026-12-06
//! Architecture: The application owns a bounded versioned registry. Missing modules remain as
//! disabled records, duplicate saved IDs are repaired explicitly, and output initialization is
//! remembered so removing the default clock does not recreate it on refresh or hotplug.

use crate::display_scaling::replace_private_file;
use crate::local_time::{CivilDate, LocalTimeZone, LocaleTime};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub const MAX_PLUGINS: usize = crate::native_plugins::MAX_INSTANCES;
pub const MAX_FORMAT_BYTES: usize = 128;
pub const MAX_TIMEZONE_BYTES: usize = 128;
pub const MAX_SPACER_SIZE: u32 = 256;
const DEFAULT_SPACER_SIZE: u32 = 8;
const MAX_RECORD_BYTES: u64 = 64 * 1024;
const MAX_OUTPUT_BYTES: usize = 256;
const MAX_OUTPUTS: usize = 32;
pub const RECORD_VERSION: u64 = 5;
/// While the clock stood before the speaker and the bell, and background programs had no place.
const PLAIN_VERSION: u64 = 4;
/// Before the notification bell and the sound mixer became part of every panel.
const SILENT_VERSION: u64 = 3;
const SETTINGS_VERSION: u64 = 2;
const LEGACY_VERSION: u64 = 1;
const BELL: &str = "notification-plugin";
const MIXER: &str = "pulseaudio";
const TRAY: &str = "systray";
const MAX_PLUGIN_ID: u64 = i32::MAX as u64;
const MAX_ZONE_BYTES: u64 = 1 << 20;
const SECONDS_PER_MINUTE: i64 = 60;
const MINUTES_PER_HOUR: i64 = 60;
const HOURS_PER_DAY: i64 = 24;
const SECONDS_PER_HOUR: i64 = SECONDS_PER_MINUTE * MINUTES_PER_HOUR;
const SECONDS_PER_DAY: i64 = SECONDS_PER_HOUR * HOURS_PER_DAY;
const HOURS_PER_HALF_DAY: i64 = 12;
const ZONE_DIRECTORY: &str = "/usr/share/zoneinfo";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PluginAvailability {
    Managed,
    Provided,
    Unavailable,
}

#[derive(Clone, Copy, Debug)]
pub struct PluginDescriptor {
    pub kind: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub availability: PluginAvailability,
}

pub const PLUGIN_CATALOG: &[PluginDescriptor] = &[
    PluginDescriptor {
        kind: "clock",
        name: "Clock",
        description: "Configurable date and time with a calendar",
        availability: PluginAvailability::Managed,
    },
    PluginDescriptor {
        kind: "separator",
        name: "Separator",
        description: "A line, dots, handle or expanding space",
        availability: PluginAvailability::Managed,
    },
    PluginDescriptor {
        kind: "applicationsmenu",
        name: "Applications Menu",
        description: "One native menu is currently provided per panel",
        availability: PluginAvailability::Provided,
    },
    PluginDescriptor {
        kind: "launcher",
        name: "Launchers",
        description: "The native launcher collection is managed below",
        availability: PluginAvailability::Provided,
    },
    PluginDescriptor {
        kind: "pager",
        name: "Workspace Switcher",
        description: "One native workspace chooser is currently provided per panel",
        availability: PluginAvailability::Provided,
    },
    PluginDescriptor {
        kind: "showdesktop",
        name: "Show Desktop",
        description: "One native show-desktop button is currently provided per panel",
        availability: PluginAvailability::Provided,
    },
    PluginDescriptor {
        kind: "tasklist",
        name: "Window Buttons",
        description: "One native task list is currently provided per panel",
        availability: PluginAvailability::Provided,
    },
    PluginDescriptor {
        kind: "power-manager-plugin",
        name: "Power Indicator",
        description: "Battery status and brightness controls when the power service is available",
        availability: PluginAvailability::Provided,
    },
    PluginDescriptor {
        kind: "directorymenu",
        name: "Directory Menu",
        description: "Native menu with fresh membership checks",
        availability: PluginAvailability::Managed,
    },
    PluginDescriptor {
        kind: "windowmenu",
        name: "Window Menu",
        description: "Native menu with fresh membership checks",
        availability: PluginAvailability::Managed,
    },
    PluginDescriptor {
        kind: BELL,
        name: "Notifications",
        description: "Recent notifications, unread status and Do Not Disturb",
        availability: PluginAvailability::Managed,
    },
    PluginDescriptor {
        kind: MIXER,
        name: "Sound Mixer",
        description: "Volumes of the output, each playing program and the system sounds",
        availability: PluginAvailability::Managed,
    },
    PluginDescriptor {
        kind: TRAY,
        name: "Status Tray",
        description: "XEmbed system tray and StatusNotifier host",
        availability: PluginAvailability::Managed,
    },
];

pub fn descriptor(kind: &str) -> Option<&'static PluginDescriptor> {
    PLUGIN_CATALOG.iter().find(|item| item.kind == kind)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClockSettings {
    pub mode: crate::panel_clock::ClockMode,
    pub show_seconds: bool,
    pub military: bool,
    pub fuzziness: u32,
    pub format: String,
    pub timezone: String,
}

impl Default for ClockSettings {
    fn default() -> Self {
        Self {
            mode: Default::default(),
            show_seconds: true,
            military: true,
            fuzziness: 0,
            format: "%H:%M".into(),
            timezone: "local".into(),
        }
    }
}

impl ClockSettings {
    pub fn validate(&self) -> io::Result<()> {
        if self.fuzziness > 2
            || self.format.is_empty()
            || self.format.len() > MAX_FORMAT_BYTES
            || self.format.contains('\0')
        {
            return Err(invalid("invalid clock format length"));
        }
        let mut chars = self.format.chars();
        while let Some(character) = chars.next() {
            if character == '%'
                && !chars
                    .next()
                    .is_some_and(|code| "%HIMSpPYymdFabABzZRTrXxheCjwunDtskl".contains(code))
            {
                return Err(invalid("unsupported clock format conversion"));
            }
        }
        self.zone().map(|_| ())
    }

    fn zone(&self) -> io::Result<LocalTimeZone> {
        if self.timezone == "local" {
            return Ok(LocalTimeZone::local());
        }
        if self.timezone == "UTC" {
            return Ok(LocalTimeZone::utc());
        }
        if self.timezone.is_empty()
            || self.timezone.len() > MAX_TIMEZONE_BYTES
            || self
                .timezone
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == "..")
            || !self
                .timezone
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"/_+-".contains(&byte))
        {
            return Err(invalid("use local, UTC or an installed IANA timezone"));
        }
        let root = Path::new(ZONE_DIRECTORY).canonicalize()?;
        let path = root
            .join(&self.timezone)
            .canonicalize()
            .map_err(|_| invalid("timezone is not installed"))?;
        if !path.starts_with(&root) {
            return Err(invalid("timezone escapes zoneinfo directory"));
        }
        let file = std::fs::File::open(&path)?;
        if !file.metadata()?.is_file() || file.metadata()?.len() > MAX_ZONE_BYTES {
            return Err(invalid("invalid timezone file"));
        }
        let mut magic = [0; 4];
        file.take(MAX_ZONE_BYTES).read_exact(&mut magic)?;
        if &magic != b"TZif" {
            return Err(invalid("invalid timezone file"));
        }
        Ok(LocalTimeZone::from_identifier(Some(
            path.to_str()
                .ok_or_else(|| invalid("invalid timezone path"))?,
        )))
    }

    /// Whether the clock shows just hours and minutes, with two digits each.
    pub fn shows_plain_time(&self) -> bool {
        self.mode == crate::panel_clock::ClockMode::Digital
            && matches!(self.format.as_str(), "%H:%M" | "%R" | "%I:%M")
    }

    pub fn time_at(&self, seconds: i64) -> io::Result<crate::panel_clock::ClockTime> {
        Ok(crate::panel_clock::ClockTime::at(
            seconds,
            self.zone()?.offset_at(seconds),
            self.military,
        ))
    }
    pub(crate) fn displays_seconds(&self) -> bool {
        match self.mode {
            crate::panel_clock::ClockMode::Digital => {
                let mut chars = self.format.chars();
                while let Some(ch) = chars.next() {
                    if ch == '%' && matches!(chars.next(), Some('S' | 'T' | 'X' | 'r' | 's')) {
                        return true;
                    }
                }
                false
            }
            crate::panel_clock::ClockMode::Fuzzy => false,
            _ => self.show_seconds,
        }
    }

    pub fn label_at(&self, seconds: i64, locale: &LocaleTime) -> io::Result<String> {
        let time = self.time_at(seconds)?;
        if self.mode == crate::panel_clock::ClockMode::Fuzzy {
            return Ok(time.fuzzy(self.fuzziness));
        }
        if self.mode.graphical() {
            return Ok(format!(
                "{:02}:{:02}:{:02}",
                time.hour,
                time.minute,
                if self.show_seconds { time.second } else { 0 }
            ));
        }
        self.format_at_with_locale(seconds, locale)
    }
    pub fn date_at(&self, seconds: i64) -> io::Result<CivilDate> {
        let local = seconds
            .checked_add(i64::from(self.zone()?.offset_at(seconds)))
            .ok_or_else(|| invalid("clock date overflow"))?;
        Ok(CivilDate::from_days_since_epoch(
            local.div_euclid(SECONDS_PER_DAY),
        ))
    }

    pub fn format_at(&self, seconds: i64) -> io::Result<String> {
        self.format_at_with_locale(seconds, &LocaleTime::from_environment())
    }

    pub fn format_at_with_locale(&self, seconds: i64, locale: &LocaleTime) -> io::Result<String> {
        self.validate()?;
        let offset = self.zone()?.offset_at(seconds);
        let local = seconds
            .checked_add(i64::from(offset))
            .ok_or_else(|| invalid("clock time overflow"))?;
        let date = CivilDate::from_days_since_epoch(local.div_euclid(SECONDS_PER_DAY));
        let hour = local.div_euclid(SECONDS_PER_HOUR).rem_euclid(HOURS_PER_DAY);
        let minute = local
            .div_euclid(SECONDS_PER_MINUTE)
            .rem_euclid(MINUTES_PER_HOUR);
        let second = local.rem_euclid(SECONDS_PER_MINUTE);
        let mut text = String::new();
        let mut chars = self.format.chars();
        while let Some(character) = chars.next() {
            if character != '%' {
                text.push(character);
                continue;
            }
            let code = chars
                .next()
                .ok_or_else(|| invalid("incomplete clock format"))?;
            text.push_str(&match code {
                '%' => "%".into(),
                'H' => format!("{hour:02}"),
                'I' => format!(
                    "{:02}",
                    if hour % HOURS_PER_HALF_DAY == 0 {
                        HOURS_PER_HALF_DAY
                    } else {
                        hour % HOURS_PER_HALF_DAY
                    }
                ),
                'M' => format!("{minute:02}"),
                'S' => format!("{second:02}"),
                'p' => {
                    if hour < HOURS_PER_HALF_DAY {
                        "AM".into()
                    } else {
                        "PM".into()
                    }
                }
                'z' => format!(
                    "{}{:02}{:02}",
                    if offset < 0 { '-' } else { '+' },
                    i64::from(offset).abs() / SECONDS_PER_HOUR,
                    (i64::from(offset).abs() / SECONDS_PER_MINUTE) % MINUTES_PER_HOUR
                ),
                'R' => format!("{hour:02}:{minute:02}"),
                'T' | 'X' => format!("{hour:02}:{minute:02}:{second:02}"),
                'r' => format!(
                    "{:02}:{minute:02}:{second:02} {}",
                    if hour % 12 == 0 { 12 } else { hour % 12 },
                    if hour < 12 { "AM" } else { "PM" }
                ),
                'P' => {
                    if hour < 12 {
                        "am".into()
                    } else {
                        "pm".into()
                    }
                }
                'x' => locale.format_date("%x", date),
                'h' => locale.abbreviated_months[date.month as usize - 1].clone(),
                'e' => format!("{:2}", date.day),
                'C' => format!("{:02}", date.year.div_euclid(100)),
                'j' => format!("{:03}", date.ordinal()),
                'w' => date.weekday().to_string(),
                'u' => ((date.weekday() + 6) % 7 + 1).to_string(),
                'D' => format!(
                    "{:02}/{:02}/{:02}",
                    date.month,
                    date.day,
                    date.year.rem_euclid(100)
                ),
                's' => seconds.to_string(),
                'n' => "\n".into(),
                't' => "\t".into(),
                'k' => format!("{hour:2}"),
                'l' => format!("{:2}", if hour % 12 == 0 { 12 } else { hour % 12 }),
                'Z' => crate::panel_clock::abbreviation(&self.timezone, seconds, offset)?,
                _ => locale.format_date(&format!("%{code}"), date),
            });
        }
        if text.len() > crate::native_plugins::MAX_LABEL {
            return Err(invalid("formatted clock label is too long"));
        }
        Ok(text)
    }

    fn value(&self) -> Value {
        json!({"format":self.format,"timezone":self.timezone,"mode":self.mode.key(),"show_seconds":self.show_seconds,"military":self.military,"fuzziness":self.fuzziness})
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SeparatorStyle {
    Transparent,
    Line,
    Handle,
    Dots,
}

impl SeparatorStyle {
    pub const ALL: [Self; 4] = [Self::Transparent, Self::Line, Self::Handle, Self::Dots];
    pub fn name(self) -> &'static str {
        match self {
            Self::Transparent => "Space",
            Self::Line => "Line",
            Self::Handle => "Handle",
            Self::Dots => "Dots",
        }
    }
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Transparent => "transparent",
            Self::Line => "line",
            Self::Handle => "handle",
            Self::Dots => "dots",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SeparatorSettings {
    pub style: SeparatorStyle,
    pub expand: bool,
    pub size: u32,
}

impl Default for SeparatorSettings {
    fn default() -> Self {
        Self {
            style: SeparatorStyle::Line,
            expand: false,
            size: DEFAULT_SPACER_SIZE,
        }
    }
}

impl SeparatorSettings {
    pub fn request(&self, horizontal: bool, row_edge: u32, rows: u32, row_span: u32) -> (u32, u32) {
        let span = if row_span == 0 {
            rows.max(1)
        } else {
            row_span.clamp(1, rows.max(1))
        };
        let cross = row_edge.max(1).saturating_mul(span);
        if horizontal {
            (self.size, cross)
        } else {
            (cross, self.size)
        }
    }
}

// XFCE 4.20.8 separator.c (GPL-2.0-or-later) supplies spacing/orientation reference;
// independent bounded rectangles are painted through installed SDK vector services.
pub fn separator_marks(
    style: SeparatorStyle,
    width: u32,
    height: u32,
    horizontal: bool,
) -> Vec<[f64; 4]> {
    const END_INSET: f64 = 0.15;
    const DOT_EDGE: f64 = 3.0;
    const DOT_PITCH: f64 = 7.0;
    const HANDLE_STROKES: usize = 3;
    const HANDLE_EDGE: f64 = 4.0;
    const HANDLE_STROKE: f64 = 1.5;
    const MAX_MARKS: usize = 512;
    let (major, cross) = if horizontal {
        (width as f64, height as f64)
    } else {
        (height as f64, width as f64)
    };
    if major < 1.0 || cross < 1.0 {
        return Vec::new();
    }
    let mut marks = Vec::new();
    match style {
        SeparatorStyle::Transparent => (),
        SeparatorStyle::Line => marks.push([
            (major - 1.0) / 2.0,
            cross * END_INSET,
            1.0,
            cross * (1.0 - END_INSET * 2.0),
        ]),
        SeparatorStyle::Dots => {
            let count = ((cross / DOT_PITCH).floor().max(1.0) as usize).min(MAX_MARKS);
            let edge = DOT_EDGE.min(major).min(cross);
            for i in 0..count {
                marks.push([
                    (major - edge) / 2.0,
                    (i as f64 + 0.5) * cross / count as f64 - edge / 2.0,
                    edge,
                    edge,
                ]);
            }
        }
        SeparatorStyle::Handle => {
            let width = HANDLE_EDGE.min(major);
            let thickness = HANDLE_STROKE.min(cross);
            for i in 0..HANDLE_STROKES {
                let y = ((cross - thickness) / 2.0 + (i as f64 - 1.0) * HANDLE_EDGE)
                    .clamp(0.0, cross - thickness);
                let mark = [(major - width) / 2.0, y, width, thickness];
                if !marks.contains(&mark) {
                    marks.push(mark);
                }
            }
        }
    }
    if !horizontal {
        for m in &mut marks {
            *m = [m[1], m[0], m[3], m[2]];
        }
    }
    marks
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TraySettings {
    pub legacy: bool,
    pub notifier: bool,
    pub icon_size: u32,
}
impl Default for TraySettings {
    fn default() -> Self {
        Self {
            legacy: true,
            notifier: true,
            icon_size: 0,
        }
    }
}
impl TraySettings {
    pub fn validate(&self) -> io::Result<()> {
        if self.icon_size > 128 {
            return Err(invalid("tray icon size"));
        }
        Ok(())
    }
    pub fn value(&self) -> Value {
        json!({"legacy":self.legacy,"notifier":self.notifier,"icon_size":self.icon_size})
    }
    pub fn parse(v: &Value) -> io::Result<Self> {
        fields(v, &["legacy", "notifier", "icon_size"])?;
        let s = Self {
            legacy: v["legacy"]
                .as_bool()
                .ok_or_else(|| invalid("tray legacy"))?,
            notifier: v["notifier"]
                .as_bool()
                .ok_or_else(|| invalid("tray notifier"))?,
            icon_size: v["icon_size"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| invalid("tray icon size"))?,
        };
        s.validate()?;
        Ok(s)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PluginSettings {
    /// The indicator shares xfce4-notifyd channel preferences across instances.
    Notifications,
    /// The sound server keeps the volumes.
    Mixer,
    Clock(ClockSettings),
    Tray(TraySettings),
    Directory(crate::panel_menus::DirectorySettings),
    Windows(crate::panel_menus::WindowMenuSettings),
    Separator(SeparatorSettings),
    Unavailable(Value),
}

impl PluginSettings {
    pub fn defaults(kind: &str) -> io::Result<Self> {
        match kind {
            "clock" => Ok(Self::Clock(ClockSettings::default())),
            BELL => Ok(Self::Notifications),
            MIXER => Ok(Self::Mixer),
            "systray" => Ok(Self::Tray(TraySettings::default())),
            "directorymenu" => Ok(Self::Directory(
                crate::panel_menus::DirectorySettings::default(),
            )),
            "windowmenu" => Ok(Self::Windows(
                crate::panel_menus::WindowMenuSettings::default(),
            )),
            "separator" => Ok(Self::Separator(SeparatorSettings::default())),
            _ => Err(invalid("unavailable native plugin")),
        }
    }
    pub fn value(&self) -> Value {
        match self {
            Self::Clock(settings) => settings.value(),
            Self::Notifications | Self::Mixer => json!({}),
            Self::Tray(settings) => settings.value(),
            Self::Directory(settings) => settings.value(),
            Self::Windows(settings) => settings.value(),
            Self::Separator(settings) => {
                json!({"style":settings.style.key(),"expand":settings.expand,"size":settings.size})
            }
            Self::Unavailable(value) => value.clone(),
        }
    }
    pub fn parse(kind: &str, value: &Value) -> io::Result<Self> {
        match kind {
            BELL if value.as_object().is_some_and(|v| v.is_empty()) => {
                Ok(Self::Notifications)
            }
            MIXER if value.as_object().is_some_and(|v| v.is_empty()) => Ok(Self::Mixer),
            "directorymenu" | "windowmenu"
                if value
                    .as_object()
                    .is_some_and(|o| o.keys().all(|k| k.starts_with('/'))) =>
            {
                Ok(Self::Unavailable(value.clone()))
            }
            "directorymenu" => Ok(Self::Directory(
                crate::panel_menus::DirectorySettings::parse(value)?,
            )),
            "windowmenu" => Ok(Self::Windows(
                crate::panel_menus::WindowMenuSettings::parse(value)?,
            )),
            "systray"
                if value
                    .as_object()
                    .is_some_and(|o| o.keys().all(|k| k.starts_with('/'))) =>
            {
                Ok(Self::Unavailable(value.clone()))
            }
            "systray" => Ok(Self::Tray(TraySettings::parse(value)?)),
            "clock" => {
                if value.get("mode").is_none() {
                    fields(value, &["format", "timezone"])?;
                } else {
                    fields(
                        value,
                        &[
                            "format",
                            "timezone",
                            "mode",
                            "show_seconds",
                            "military",
                            "fuzziness",
                        ],
                    )?;
                }
                let settings = ClockSettings {
                    mode: value
                        .get("mode")
                        .map(|v| crate::panel_clock::ClockMode::parse(v.as_str().unwrap_or("")))
                        .transpose()?
                        .unwrap_or_default(),
                    show_seconds: value
                        .get("show_seconds")
                        .map(|v| v.as_bool().ok_or_else(|| invalid("clock seconds")))
                        .transpose()?
                        .unwrap_or(true),
                    military: value
                        .get("military")
                        .map(|v| v.as_bool().ok_or_else(|| invalid("clock military")))
                        .transpose()?
                        .unwrap_or(true),
                    fuzziness: value
                        .get("fuzziness")
                        .map(|v| {
                            v.as_u64()
                                .filter(|n| *n <= 2)
                                .ok_or_else(|| invalid("clock fuzziness"))
                        })
                        .transpose()?
                        .unwrap_or(0) as u32,
                    format: string(value, "format", MAX_FORMAT_BYTES)?,
                    timezone: string(value, "timezone", MAX_TIMEZONE_BYTES)?,
                };
                // Unavailable timezone files disable only this record on restore; editing validates it.
                if settings.format.is_empty() {
                    return Err(invalid("empty clock format"));
                }
                Ok(Self::Clock(settings))
            }
            "separator" => {
                fields(value, &["style", "expand", "size"])?;
                let style = match value["style"].as_str() {
                    Some("transparent") => SeparatorStyle::Transparent,
                    Some("line") => SeparatorStyle::Line,
                    Some("handle") => SeparatorStyle::Handle,
                    Some("dots") => SeparatorStyle::Dots,
                    _ => return Err(invalid("invalid separator style")),
                };
                let expand = value["expand"]
                    .as_bool()
                    .ok_or_else(|| invalid("invalid separator expansion"))?;
                let size = value["size"]
                    .as_u64()
                    .filter(|size| *size > 0 && *size <= u64::from(MAX_SPACER_SIZE))
                    .ok_or_else(|| invalid("invalid separator size"))?
                    as u32;
                Ok(Self::Separator(SeparatorSettings {
                    style,
                    expand,
                    size,
                }))
            }
            _ => Ok(Self::Unavailable(value.clone())),
        }
    }
    pub fn validate(&self) -> io::Result<()> {
        match self {
            Self::Clock(settings) => settings.validate(),
            Self::Tray(settings) => settings.validate(),
            Self::Directory(settings) => settings.validate(),
            Self::Windows(_) | Self::Notifications | Self::Mixer => Ok(()),
            Self::Separator(settings) if settings.size > 0 && settings.size <= MAX_SPACER_SIZE => {
                Ok(())
            }
            Self::Separator(_) => Err(invalid("invalid separator size")),
            Self::Unavailable(_) => Err(invalid("plugin is unavailable")),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PluginInstance {
    pub id: u64,
    pub output: String,
    pub kind: String,
    pub settings: PluginSettings,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PanelPluginRegistry {
    pub instances: Vec<PluginInstance>,
    initialized_outputs: BTreeSet<String>,
    next_id: u64,
    pub diagnostics: Vec<String>,
}

impl Default for PanelPluginRegistry {
    fn default() -> Self {
        Self {
            instances: Vec::new(),
            initialized_outputs: BTreeSet::new(),
            next_id: 1,
            diagnostics: Vec::new(),
        }
    }
}

impl PanelPluginRegistry {
    pub fn path_for(config: &Path) -> PathBuf {
        config.with_extension("extensions.json")
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        if !file.metadata()?.is_file() || file.metadata()?.len() > MAX_RECORD_BYTES {
            return Err(invalid("invalid plugin record"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_RECORD_BYTES {
            return Err(invalid("plugin record is too large"));
        }
        let value: Value = serde_json::from_slice(&bytes)?;
        let version = value["version"]
            .as_u64()
            .ok_or_else(|| invalid("missing plugin record version"))?;
        if !(LEGACY_VERSION..=RECORD_VERSION).contains(&version) {
            return Err(invalid("unsupported plugin record version"));
        }
        fields(
            &value,
            if version == LEGACY_VERSION {
                &["version", "items"]
            } else {
                &["version", "items", "initialized_outputs", "next_id"]
            },
        )?;
        let items = value["items"]
            .as_array()
            .filter(|items| items.len() <= MAX_PLUGINS)
            .ok_or_else(|| invalid("invalid plugin items"))?;
        let mut registry = Self::default();
        if version >= SETTINGS_VERSION {
            registry.next_id = value["next_id"]
                .as_u64()
                .filter(|id| *id > 0 && *id <= MAX_PLUGIN_ID + 1)
                .ok_or_else(|| invalid("invalid next plugin ID"))?;
            let outputs = value["initialized_outputs"]
                .as_array()
                .filter(|outputs| outputs.len() <= MAX_OUTPUTS)
                .ok_or_else(|| invalid("invalid initialized outputs"))?;
            for output in outputs {
                let output = output
                    .as_str()
                    .filter(|text| valid_output(text))
                    .ok_or_else(|| invalid("invalid initialized output"))?;
                if !registry.initialized_outputs.insert(output.into()) {
                    return Err(invalid("duplicate initialized output"));
                }
            }
        }
        registry.next_id = registry.next_id.max(
            items
                .iter()
                .filter_map(|item| {
                    item["id"]
                        .as_u64()
                        .filter(|id| *id > 0 && *id <= MAX_PLUGIN_ID)
                })
                .max()
                .unwrap_or(0)
                + 1,
        );
        let mut used = BTreeSet::new();
        for item in items {
            fields(
                item,
                if version == LEGACY_VERSION {
                    &["id", "output", "kind"]
                } else {
                    &["id", "output", "kind", "settings"]
                },
            )?;
            let output = string(item, "output", MAX_OUTPUT_BYTES)?;
            if !valid_output(&output) {
                return Err(invalid("invalid plugin output"));
            }
            let kind = string(item, "kind", MAX_TIMEZONE_BYTES)?;
            let mut id = item["id"]
                .as_u64()
                .filter(|id| *id > 0 && *id <= MAX_PLUGIN_ID)
                .ok_or_else(|| invalid("invalid plugin ID"))?;
            registry.next_id = registry.next_id.max(id + 1);
            if !used.insert(id) {
                let old = id;
                id = registry.allocate_id()?;
                used.insert(id);
                registry
                    .diagnostics
                    .push(format!("Duplicate plugin ID {old} restored as {id}."));
            }
            let settings = if version == LEGACY_VERSION {
                PluginSettings::defaults(&kind).unwrap_or(PluginSettings::Unavailable(json!({})))
            } else {
                PluginSettings::parse(&kind, &item["settings"])?
            };
            if descriptor(&kind).is_none_or(|item| item.availability != PluginAvailability::Managed)
                || matches!(settings, PluginSettings::Unavailable(_))
            {
                registry.diagnostics.push(format!(
                    "Plugin {kind}-{id} is unavailable; its settings were retained."
                ));
            }
            registry.instances.push(PluginInstance {
                id,
                output,
                kind,
                settings,
            });
        }
        if version == LEGACY_VERSION {
            registry.diagnostics.push(
                "Restored legacy plugin instances; native defaults will be recorded on save."
                    .into(),
            );
        }
        let outputs = registry.initialized_outputs.clone();
        // Saved panels know the modules by the numbers that they get in this order.
        if version < PLAIN_VERSION {
            for output in &outputs {
                registry.add_status(output)?;
            }
        }
        if version < RECORD_VERSION {
            registry.arrange_status(path);
            for output in &outputs {
                registry.add_tray(output)?;
            }
        }
        Ok(registry)
    }

    pub fn backup_before_upgrade(path: &Path) -> io::Result<()> {
        crate::desktop_panel::backup_legacy_record(
            path,
            RECORD_VERSION,
            &[
                LEGACY_VERSION,
                SETTINGS_VERSION,
                SILENT_VERSION,
                PLAIN_VERSION,
            ],
        )
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if self.instances.len() > MAX_PLUGINS
            || self.initialized_outputs.len() > MAX_OUTPUTS
            || self.next_id == 0
            || self.next_id > MAX_PLUGIN_ID + 1
        {
            return Err(invalid("invalid plugin registry bounds"));
        }
        let mut ids = BTreeSet::new();
        for item in &self.instances {
            if item.id == 0
                || item.id >= self.next_id
                || item.id > MAX_PLUGIN_ID
                || !ids.insert(item.id)
                || !valid_output(&item.output)
                || item.kind.len() > MAX_TIMEZONE_BYTES
                || item.kind.contains('\0')
            {
                return Err(invalid("invalid plugin registry identity"));
            }
            PluginSettings::parse(&item.kind, &item.settings.value())?;
        }
        let items:Vec<_>=self.instances.iter().map(|item|json!({"id":item.id,"output":item.output,"kind":item.kind,"settings":item.settings.value()})).collect();
        let bytes = serde_json::to_vec_pretty(
            &json!({"version":RECORD_VERSION,"items":items,"initialized_outputs":self.initialized_outputs,"next_id":self.next_id}),
        )?;
        if bytes.len() as u64 > MAX_RECORD_BYTES {
            return Err(invalid("plugin record is too large"));
        }
        Self::backup_before_upgrade(path)?;
        replace_private_file(path, &bytes).map_err(|error| {
            io::Error::other(format!(
                "Plugin preferences may already have been saved; reload before retrying: {error}"
            ))
        })
    }

    fn allocate_id(&mut self) -> io::Result<u64> {
        if self.next_id > MAX_PLUGIN_ID {
            return Err(invalid("plugin IDs are exhausted"));
        }
        let id = self.next_id;
        self.next_id += 1;
        Ok(id)
    }

    /// Put the speaker and the bell side by side behind the clock of a panel.
    fn add_status(&mut self, output: &str) -> io::Result<()> {
        let behind_clock = self.place_of(output, "clock").map(|place| place + 1);
        self.add_at(output, BELL, behind_clock)?;
        self.add_at(output, MIXER, behind_clock)
    }

    /// Put the arrow of the background programs behind the bell of a panel, or before its clock.
    fn add_tray(&mut self, output: &str) -> io::Result<()> {
        let bell = self.place_of(output, BELL).map(|place| place + 1);
        self.add_at(output, TRAY, bell.or(self.place_of(output, "clock")))
    }

    fn place_of(&self, output: &str, kind: &str) -> Option<usize> {
        let found = |item: &PluginInstance| item.output == output && item.kind == kind;
        self.instances.iter().position(found)
    }

    /// Put a module at a place of the list, unless the panel has one of its kind.
    fn add_at(&mut self, output: &str, kind: &str, place: Option<usize>) -> io::Result<()> {
        if self.instances.len() >= MAX_PLUGINS || self.place_of(output, kind).is_some() {
            return Ok(());
        }
        self.add(output, kind)?;
        if let Some(place) = place {
            self.instances[place..].rotate_right(1);
        }
        Ok(())
    }

    /// The step to version 5, for the panels on which nobody moved these modules by hand. The
    /// record of a hand-made layout lies beside this one.
    fn arrange_status(&mut self, path: &Path) {
        use crate::panel_customization::PanelCustomizationStore;
        let layout = PanelCustomizationStore::path_for(&path.with_extension(""));
        let layout = PanelCustomizationStore::load(&layout).unwrap_or_default();
        for output in self.initialized_outputs.clone() {
            let panel = layout.panels.get(&output);
            if panel.is_none_or(|panel| panel.modules_in_place()) {
                self.put_clock_last(&output);
            }
        }
    }

    /// Move the clock of a panel to its end, if the panel still has the order of version 4.
    fn put_clock_last(&mut self, output: &str) {
        const OLD_ORDER: [&str; 3] = ["clock", MIXER, BELL];
        let places: Vec<_> = (0..self.instances.len())
            .filter(|index| self.instances[*index].output == output)
            .collect();
        let kinds: Vec<_> = places
            .iter()
            .map(|index| self.instances[*index].kind.as_str())
            .collect();
        let mut old = OLD_ORDER.to_vec();
        old.retain(|kind| kinds.contains(kind));
        if old.first() == Some(&"clock") && kinds.starts_with(&old) {
            for pair in places.windows(2) {
                self.instances.swap(pair[0], pair[1]);
            }
        }
    }

    pub fn bind_outputs(&mut self, outputs: &[String]) -> io::Result<bool> {
        let mut next = self.clone();
        let mut changed = false;
        for output in outputs {
            if !valid_output(output) {
                return Err(invalid("invalid plugin output"));
            }
            if next.initialized_outputs.insert(output.clone()) {
                if next.initialized_outputs.len() > MAX_OUTPUTS {
                    return Err(invalid("too many plugin outputs"));
                }
                let id = next.add(output, "clock")?;
                let last = next
                    .instances
                    .iter()
                    .position(|item| item.id == id)
                    .unwrap();
                let item = next.instances.remove(last);
                let first = next
                    .instances
                    .iter()
                    .position(|item| item.output == *output)
                    .unwrap_or(next.instances.len());
                next.instances.insert(first, item);
                next.add_status(output)?;
                next.put_clock_last(output);
                next.add_tray(output)?;
                changed = true;
            }
        }
        if changed {
            *self = next;
        }
        Ok(changed)
    }

    pub fn add(&mut self, output: &str, kind: &str) -> io::Result<u64> {
        if !valid_output(output) {
            return Err(invalid("invalid plugin output"));
        }
        match descriptor(kind).map(|item| item.availability) {
            Some(PluginAvailability::Managed) => (),
            Some(PluginAvailability::Provided) => {
                return Err(invalid(
                    "this native component is already provided once per panel",
                ));
            }
            _ => return Err(invalid("plugin is unavailable")),
        }
        if self.instances.len() >= MAX_PLUGINS {
            return Err(invalid("too many native plugin instances"));
        }
        let id = self.allocate_id()?;
        self.instances.push(PluginInstance {
            id,
            output: output.into(),
            kind: kind.into(),
            settings: PluginSettings::defaults(kind)?,
        });
        Ok(id)
    }

    pub fn remove(&mut self, id: u64) -> io::Result<()> {
        let index = self
            .instances
            .iter()
            .position(|item| item.id == id)
            .ok_or_else(|| invalid("plugin instance disappeared"))?;
        self.instances.remove(index);
        Ok(())
    }

    pub fn move_by(&mut self, id: u64, direction: i32) -> io::Result<()> {
        if !matches!(direction, -1 | 1) {
            return Err(invalid("invalid plugin move"));
        }
        let index = self
            .instances
            .iter()
            .position(|item| item.id == id)
            .ok_or_else(|| invalid("plugin instance disappeared"))?;
        let output = &self.instances[index].output;
        let target = if direction < 0 {
            (0..index)
                .rev()
                .find(|target| self.instances[*target].output == *output)
        } else {
            (index + 1..self.instances.len())
                .find(|target| self.instances[*target].output == *output)
        };
        if let Some(target) = target {
            self.instances.swap(index, target);
        }
        Ok(())
    }

    pub fn configure(&mut self, id: u64, settings: PluginSettings) -> io::Result<()> {
        settings.validate()?;
        let instance = self
            .instances
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or_else(|| invalid("plugin instance disappeared"))?;
        if !matches!(
            (&settings, instance.kind.as_str()),
            (PluginSettings::Clock(_), "clock")
                | (PluginSettings::Separator(_), "separator")
                | (PluginSettings::Notifications, BELL)
                | (PluginSettings::Mixer, MIXER)
                | (PluginSettings::Tray(_), "systray")
                | (PluginSettings::Directory(_), "directorymenu")
                | (PluginSettings::Windows(_), "windowmenu")
        ) {
            return Err(invalid("plugin settings do not match its module"));
        }
        instance.settings = settings;
        Ok(())
    }
}

fn fields(value: &Value, expected: &[&str]) -> io::Result<()> {
    if value.as_object().is_none_or(|object| {
        object.len() != expected.len() || expected.iter().any(|key| !object.contains_key(*key))
    }) {
        Err(invalid("invalid plugin record fields"))
    } else {
        Ok(())
    }
}
fn string(value: &Value, key: &str, limit: usize) -> io::Result<String> {
    value[key]
        .as_str()
        .filter(|value| value.len() <= limit && !value.contains('\0'))
        .map(str::to_owned)
        .ok_or_else(|| invalid("invalid plugin string"))
}
fn valid_output(output: &str) -> bool {
    !output.is_empty() && output.len() <= MAX_OUTPUT_BYTES && !output.contains('\0')
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
