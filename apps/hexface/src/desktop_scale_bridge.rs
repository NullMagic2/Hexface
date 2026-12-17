//! Module: hexface::desktop_scale_bridge
//! Purpose: Publish desktop settings through the installed SDK transport and native Xfconf client.
//! Created: 2026-12-06
//! Architecture: Scale/profile value types remain the installed SDK's types; the application
//! owns the typed configuration client and selected-property publication policy.

use crate::desktop_bus::{BusValue, DesktopBusConnection, DesktopBusError};
use crate::display_scaling::OutputScaleConfigError;
use crate::xfconf::{XfconfChannel, XfconfError, XfconfValue};
use crate::display_scaling::{OutputScaleConfig,replace_private_file};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

const PROFILE_VERSION: u64 = 1;
const MAX_PROFILE_BYTES: usize = 4096;
const MAX_SETTING_TEXT: usize = 256;
pub(crate) const DEFAULT_FONT_DPI: u32 = 96;
pub const MIN_FONT_DPI: u32 = 36;
pub const MAX_FONT_DPI: u32 = 384;
use hexface_display::pointer::DEFAULT_CURSOR_SIZE;
pub use hexface_display::pointer::MAX_LOGICAL_CURSOR_SIZE;
const MAX_PHYSICAL_CURSOR_SIZE: u32 = 4096;
const MAX_BRIDGE_CHANGES_PER_PASS: usize = 64;
const CHANNEL: &str = "xsettings";
const SCALE: &str = "/Gdk/WindowScalingFactor";
const DPI: &str = "/Xft/DPI";
const CURSOR_SIZE: &str = "/Gtk/CursorThemeSize";
const FONT: &str = "/Gtk/FontName";
const MONOSPACE: &str = "/Gtk/MonospaceFontName";
const CURSOR_THEME: &str = "/Gtk/CursorThemeName";

/// Font DPI and cursor size are logical units, independent of output density. Optional names
/// leave existing desktop choices untouched. Missing profiles disable publication. Disabling
/// stops future writes; it does not reset the user's current Xfconf preferences.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesktopScaleBridgeProfile {
    pub enabled: bool,
    pub font_dpi: u32,
    pub cursor_size: u32,
    pub font_name: Option<String>,
    pub monospace_font: Option<String>,
    pub cursor_theme: Option<String>,
}

impl Default for DesktopScaleBridgeProfile {
    fn default() -> Self {
        Self {
            enabled: false,
            font_dpi: DEFAULT_FONT_DPI,
            cursor_size: DEFAULT_CURSOR_SIZE,
            font_name: None,
            monospace_font: None,
            cursor_theme: None,
        }
    }
}

impl DesktopScaleBridgeProfile {
    pub fn path_for(preferences: &Path) -> PathBuf {
        preferences.with_extension("bridge.json")
    }

    pub fn validate(&self) -> Result<(), OutputScaleConfigError> {
        if !(MIN_FONT_DPI..=MAX_FONT_DPI).contains(&self.font_dpi)
            || self.cursor_size == 0
            || self.cursor_size > MAX_LOGICAL_CURSOR_SIZE
        {
            return Err(OutputScaleConfigError::Invalid(
                "invalid bridge font DPI or cursor size",
            ));
        }
        for text in [&self.font_name, &self.monospace_font, &self.cursor_theme]
            .into_iter()
            .flatten()
        {
            if text.trim().is_empty()
                || text.len() > MAX_SETTING_TEXT
                || text.chars().any(char::is_control)
            {
                return Err(OutputScaleConfigError::Invalid(
                    "invalid bridge font or theme name",
                ));
            }
        }
        Ok(())
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, OutputScaleConfigError> {
        use OutputScaleConfigError::Invalid;
        if bytes.len() > MAX_PROFILE_BYTES {
            return Err(Invalid("bridge profile is too large"));
        }
        let value: serde_json::Value = serde_json::from_slice(bytes)?;
        let root = value
            .as_object()
            .ok_or(Invalid("expected a bridge object"))?;
        let fields = [
            "version",
            "enabled",
            "font_dpi",
            "cursor_size",
            "font_name",
            "monospace_font",
            "cursor_theme",
        ];
        if root.len() != fields.len()
            || root.keys().any(|key| !fields.contains(&key.as_str()))
            || root.get("version").and_then(serde_json::Value::as_u64) != Some(PROFILE_VERSION)
        {
            return Err(Invalid("unknown bridge fields or unsupported version"));
        }
        let number = |name| {
            root.get(name)
                .and_then(serde_json::Value::as_u64)
                .and_then(|value| u32::try_from(value).ok())
                .ok_or(Invalid("invalid bridge number"))
        };
        let text = |name| match root.get(name) {
            Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::String(value)) => Ok(Some(value.clone())),
            _ => Err(Invalid("invalid bridge name")),
        };
        let profile = Self {
            enabled: root
                .get("enabled")
                .and_then(serde_json::Value::as_bool)
                .ok_or(Invalid("invalid bridge enable flag"))?,
            font_dpi: number("font_dpi")?,
            cursor_size: number("cursor_size")?,
            font_name: text("font_name")?,
            monospace_font: text("monospace_font")?,
            cursor_theme: text("cursor_theme")?,
        };
        profile.validate()?;
        Ok(profile)
    }

    pub fn encode(&self) -> Result<Vec<u8>, OutputScaleConfigError> {
        self.validate()?;
        let mut bytes = serde_json::to_vec_pretty(&serde_json::json!({
            "version": PROFILE_VERSION, "enabled": self.enabled, "font_dpi": self.font_dpi,
            "cursor_size": self.cursor_size, "font_name": self.font_name,
            "monospace_font": self.monospace_font, "cursor_theme": self.cursor_theme
        }))?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    pub fn load(path: &Path) -> Result<Self, OutputScaleConfigError> {
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error.into()),
        };
        let mut bytes = Vec::new();
        file.take((MAX_PROFILE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        Self::parse(&bytes)
    }

    pub fn save(&self, path: &Path) -> Result<(), OutputScaleConfigError> {
        replace_private_file(path, &self.encode()?)
    }

    /// Every active connector must have an explicit identical integer preference. Inherited
    /// settings cannot count as intent: writing a global scale would feed back into unmanaged
    /// HexTk outputs. Xfconf is shared across X screens, so multiple screens are unsupported.
    pub fn plan(
        &self,
        config: &OutputScaleConfig,
        active: &[&str],
        x_screens: usize,
    ) -> Result<DesktopScaleBridgePlan, OutputScaleConfigError> {
        self.validate()?;
        if !self.enabled {
            return Ok(DesktopScaleBridgePlan::Disabled);
        }
        let blocked = |reason| Ok(DesktopScaleBridgePlan::Blocked(reason));
        if x_screens != 1 {
            return blocked(DesktopScaleBridgeBlocker::MultipleScreens);
        }
        if active.is_empty() {
            return blocked(DesktopScaleBridgeBlocker::NoOutputs);
        }
        let mut scales = Vec::new();
        for name in active {
            let Some(Some(scale)) = config.preference(name) else {
                return blocked(DesktopScaleBridgeBlocker::UnmanagedOutput);
            };
            scales.push(scale);
        }
        let scale = scales[0];
        if scales.iter().any(|other| *other != scale) {
            return blocked(DesktopScaleBridgeBlocker::MixedScales);
        }
        if scale.denominator() != 1 {
            return blocked(DesktopScaleBridgeBlocker::FractionalScale);
        }
        let Ok(scale) = i32::try_from(scale.numerator()) else {
            return blocked(DesktopScaleBridgeBlocker::OutOfRange);
        };
        let mut settings = match self.appearance_plan(scale as u32) {
            Ok(settings) => settings,
            Err(_) => return blocked(DesktopScaleBridgeBlocker::OutOfRange),
        };
        settings.properties.insert(SCALE, BusValue::I32(scale));
        Ok(DesktopScaleBridgePlan::Publish(settings))
    }

    /// Shared appearance is independent of output layout. The existing GTK window scale is
    /// retained: only font DPI/names and cursor size/theme are selected. The caller must read
    /// the actual global factor; substituting a monitor factor would change logical cursor size.
    pub fn appearance_plan(
        &self,
        gtk_window_scale: u32,
    ) -> Result<XfceScaleSettings, OutputScaleConfigError> {
        self.validate()?;
        if !self.enabled || gtk_window_scale == 0 {
            return Err(OutputScaleConfigError::Invalid(
                "appearance bridge disabled or invalid GTK scale",
            ));
        }
        let cursor_size = self
            .cursor_size
            .checked_mul(gtk_window_scale)
            .filter(|size| *size <= MAX_PHYSICAL_CURSOR_SIZE)
            .ok_or(OutputScaleConfigError::Invalid(
                "physical bridge cursor size exceeds native limits",
            ))?;
        // GTK scales logical font DPI by the window factor; multiplying DPI here would scale
        // fonts twice. Xcursor sizes, conversely, are physical pixels (as in GTK's X11 backend).
        let mut properties = BTreeMap::from([
            (DPI, BusValue::I32(self.font_dpi as i32)),
            (CURSOR_SIZE, BusValue::I32(cursor_size as i32)),
        ]);
        for (key, value) in [
            (FONT, &self.font_name),
            (MONOSPACE, &self.monospace_font),
            (CURSOR_THEME, &self.cursor_theme),
        ] {
            if let Some(value) = value {
                properties.insert(key, BusValue::String(value.clone()));
            }
        }
        Ok(XfceScaleSettings { properties })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DesktopScaleBridgeBlocker {
    MultipleScreens,
    NoOutputs,
    UnmanagedOutput,
    MixedScales,
    FractionalScale,
    OutOfRange,
}

impl std::fmt::Display for DesktopScaleBridgeBlocker {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::MultipleScreens => "Xfconf is global across X screens; no settings published",
            Self::NoOutputs => "no active outputs; no settings published",
            Self::UnmanagedOutput => "every active output needs an explicit saved scale; no settings published",
            Self::MixedScales => "GTK 3/X11 has one global scale; mixed scales need component adaptation; GTK window scale retained",
            Self::FractionalScale => "GTK 3/X11 needs an integer scale; fractional scaling needs component adaptation; GTK window scale retained",
            Self::OutOfRange => "scale or cursor exceeds native limits; no settings published",
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DesktopScaleBridgePlan {
    Disabled,
    Blocked(DesktopScaleBridgeBlocker),
    Publish(XfceScaleSettings),
}

/// Validated publication produced only by the profile's capability check.
#[derive(Clone, Debug, PartialEq)]
pub struct XfceScaleSettings {
    properties: BTreeMap<&'static str, BusValue>,
}

impl XfceScaleSettings {
    pub fn properties(&self) -> impl Iterator<Item = (&'static str, &BusValue)> {
        self.properties.iter().map(|(key, value)| (*key, value))
    }
}
const CAPABILITY_VERSION: u32 = 1;
const CAPABILITY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Debug)]
pub enum DesktopScaleBridgeError {
    Profile(OutputScaleConfigError),
    Bus(DesktopBusError),
    Configuration(XfconfError),
    Protocol(String),
    Publication {
        property: &'static str,
        changed: usize,
        cause: String,
    },
}

impl std::fmt::Display for DesktopScaleBridgeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Profile(error) => write!(formatter, "appearance bridge: {error}"),
            Self::Bus(error) => write!(formatter, "Xfconf bridge: {error}"),
            Self::Configuration(error) => write!(formatter, "Xfconf bridge: {error}"),
            Self::Protocol(message) => write!(formatter, "Xfconf bridge: {message}"),
            Self::Publication {
                property,
                changed,
                cause,
            } => write!(
                formatter,
                "Xfconf bridge failed at {property} after {changed} updates (not atomic; retry reconciliation): {cause}"
            ),
        }
    }
}

impl std::error::Error for DesktopScaleBridgeError {}

impl From<DesktopBusError> for DesktopScaleBridgeError {
    fn from(error: DesktopBusError) -> Self {
        Self::Bus(error)
    }
}

impl From<XfconfError> for DesktopScaleBridgeError {
    fn from(error: XfconfError) -> Self {
        Self::Configuration(error)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AppearancePublication {
    pub gtk_window_scale: u32,
    pub changed_properties: usize,
}

/// Blocking session-service client; call from the controller, never a UI callback. Activation
/// and publication pin one unique Xfconf owner. Each pass reads all selected values before
/// writing, skips unchanged values and preserves every unselected property. A failed pass may
/// have applied a prefix; the error reports this and the controller retries from observed state.
/// This client never owns an X selection, replaces RESOURCE_MANAGER or starts xfsettingsd.
pub struct XfceScaleBridge {
    channel: XfconfChannel,
}

impl XfceScaleBridge {
    pub fn connect_session() -> Result<Self, DesktopScaleBridgeError> {
        Self::connect(DesktopBusConnection::connect_session()?)
    }

    pub fn connect(bus: DesktopBusConnection) -> Result<Self, DesktopScaleBridgeError> {
        Ok(Self {
            channel: XfconfChannel::connect(bus, CHANNEL)?,
        })
    }

    pub fn publish(
        &mut self,
        settings: &XfceScaleSettings,
    ) -> Result<usize, DesktopScaleBridgeError> {
        for _ in 0..MAX_BRIDGE_CHANGES_PER_PASS {
            if self.channel.poll(std::time::Duration::ZERO)?.is_none() {
                break;
            }
        }
        let mut pending = Vec::new();
        for (property, value) in settings.properties() {
            let current = self.read(property)?;
            if let Some(current) = &current {
                if std::mem::discriminant(current) != std::mem::discriminant(value) {
                    return Err(DesktopScaleBridgeError::Protocol(format!(
                        "unexpected type for {property}; no updates issued"
                    )));
                }
            }
            if current.as_ref() != Some(value) {
                if self.channel.is_locked(property)? {
                    return Err(XfconfError::Locked(property.into()).into());
                }
                pending.push((property, value.clone()));
            }
        }
        for (changed, (property, value)) in pending.iter().enumerate() {
            if let Err(error) = self
                .channel
                .set(property, XfconfValue::try_from(value.clone())?)
            {
                return Err(DesktopScaleBridgeError::Publication {
                    property,
                    changed,
                    cause: format!("{error}; last update may have applied"),
                });
            }
        }
        Ok(pending.len())
    }

    /// Reconcile shared appearance on a fractional/mixed layout without changing GTK's global
    /// window scale. Reads and verifies that factor around publication; concurrent writers may
    /// still cause intermediate settings, as Xfconf offers no multi-property transaction.
    pub fn publish_appearance(
        &mut self,
        profile: &DesktopScaleBridgeProfile,
    ) -> Result<AppearancePublication, DesktopScaleBridgeError> {
        let scale = self.read_window_scale()?;
        let settings = profile
            .appearance_plan(scale)
            .map_err(DesktopScaleBridgeError::Profile)?;
        let changed_properties = self.publish(&settings)?;
        if self.read_window_scale()? != scale {
            return Err(DesktopScaleBridgeError::Protocol(
                "GTK window scale changed during appearance publication; reconcile again".into(),
            ));
        }
        Ok(AppearancePublication {
            gtk_window_scale: scale,
            changed_properties,
        })
    }

    fn read_window_scale(&mut self) -> Result<u32, DesktopScaleBridgeError> {
        match self.read(SCALE)? {
            None => Ok(1),
            Some(BusValue::I32(scale)) if scale > 0 => Ok(scale as u32),
            _ => Err(DesktopScaleBridgeError::Protocol(
                "invalid existing GTK window scale; no appearance updates issued".into(),
            )),
        }
    }

    fn read(&mut self, property: &str) -> Result<Option<BusValue>, DesktopScaleBridgeError> {
        self.channel
            .get(property)?
            .map(|value| value.to_bus())
            .transpose()
            .map_err(Into::into)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompatibilityReport {
    pub mode: &'static str,
    pub blocker: Option<DesktopScaleBridgeBlocker>,
    pub global_window_scale: Option<u32>,
    pub shared_appearance: bool,
}

impl CompatibilityReport {
    /// Capability is not a publication receipt. Mixed/fractional layouts retain the existing
    /// external integer factor; only the elected native policy owner can publish settings.
    pub fn inspect(
        profile: &DesktopScaleBridgeProfile,
        config: &crate::display_scaling::OutputScaleConfig,
        active: &[&str],
        screens: usize,
    ) -> Result<Self, OutputScaleConfigError> {
        let (mode, blocker, global_window_scale, shared_appearance) =
            match profile.plan(config, active, screens)? {
                DesktopScaleBridgePlan::Disabled => ("disabled", None, None, false),
                DesktopScaleBridgePlan::Publish(settings) => {
                    let scale = settings.properties().find_map(|(key, v)| {
                        if key == SCALE {
                            if let BusValue::I32(n) = v {
                                u32::try_from(*n).ok()
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    });
                    ("uniform-integer", None, scale, true)
                }
                DesktopScaleBridgePlan::Blocked(reason) => (
                    "restricted",
                    Some(reason),
                    None,
                    matches!(
                        reason,
                        DesktopScaleBridgeBlocker::MixedScales
                            | DesktopScaleBridgeBlocker::FractionalScale
                    ),
                ),
            };
        Ok(Self {
            mode,
            blocker,
            global_window_scale,
            shared_appearance,
        })
    }

    pub fn value(&self) -> serde_json::Value {
        serde_json::json!({"version":CAPABILITY_VERSION,"native_policy":"exact-per-output","external_policy":"global-integer","mode":self.mode,"blocker":self.blocker.map(|b|b.to_string()),"available_global_window_scale":self.global_window_scale,"shared_appearance_available":self.shared_appearance,"external_per_output_fractional":false,"publication":"capability-only; no settings written","publisher_requirement":"one XSETTINGS owner per screen; native settings daemon or xfsettingsd"})
    }

    pub fn message(&self) -> String {
        if let Some(scale) = self.global_window_scale {
            format!(
                "Other applications: uniform {scale}× integer window scaling is available. Native windows keep exact per-display scaling. Requires the selected XSETTINGS publisher; this report changes no settings."
            )
        } else if let Some(reason) = self.blocker {
            format!(
                "Other applications: {reason}. {} Native windows keep exact per-display scaling. This report changes no settings.",
                if self.shared_appearance {
                    "Shared font/cursor appearance remains available at the existing global integer factor."
                } else {
                    "No compatibility settings are selected for publication."
                }
            )
        } else {
            "Appearance sharing is disabled. Native windows keep exact per-display scaling; other applications retain their global settings.".into()
        }
    }
}

pub fn compatibility_status(
    context: &crate::MainContext,
    display: &crate::GdkNativeDisplay,
    path: &std::path::Path,
) -> Result<CompatibilityReport, Box<dyn std::error::Error>> {
    use crate::x11::{X11DesktopOperation, X11DesktopResult};
    use crate::x11_worker::{X11Operation, X11OperationResult};
    let profile = DesktopScaleBridgeProfile::load(&DesktopScaleBridgeProfile::path_for(path))?;
    let config = crate::display_scaling::OutputScaleConfig::load(path)?;
    let operation = display
        .worker()
        .submit(X11Operation::Desktop(X11DesktopOperation::Setup))
        .map_err(|e| e.error)?;
    let X11OperationResult::Desktop(X11DesktopResult::Setup { setup, .. }) =
        context.wait_future(operation, CAPABILITY_TIMEOUT)??
    else {
        return Err("Unexpected native setup reply".into());
    };
    let names = (0..display.get_n_monitors())
        .filter_map(|i| display.get_monitor(i))
        .map(|m| m.snapshot().plug_name)
        .collect::<Vec<_>>();
    Ok(CompatibilityReport::inspect(
        &profile,
        &config,
        &names.iter().map(String::as_str).collect::<Vec<_>>(),
        setup.screens.len(),
    )?)
}

const APPEARANCE_ORIGIN: &str = "hexface-appearance";
const NATIVE_APPEARANCE_KEYS: [&str; 4] = [
    "gtk-xft-dpi",
    "gtk-cursor-theme-size",
    "gtk-font-name",
    "gtk-cursor-theme-name",
];

/// Derive the unscaled logical `gtk-xft-dpi` (in 1/1024 DPI units) for native
/// HexTk surfaces when XSETTINGS carries compatibility-scaled `Gdk/UnscaledDPI`
/// alongside `Xft/DPI` for a uniform non-unit scale. Native surfaces apply
/// `monitor.scale` directly via `set_scale_factor`, so consuming a scaled
/// `Gdk/UnscaledDPI` verbatim would double-scale text on fractional outputs.
pub fn unscaled_native_xft_dpi(
    xft_dpi: Option<i32>,
    has_unscaled_dpi: bool,
    uniform_scale: Option<crate::ScaleFactor>,
) -> Option<i32> {
    if !has_unscaled_dpi {
        return None;
    }
    let scale = uniform_scale?;
    if scale == crate::ScaleFactor::default() {
        return None;
    }
    let physical = xft_dpi.filter(|&dpi| dpi > 0)?;
    let logical = (f64::from(physical) * f64::from(scale.denominator())
        / f64::from(scale.numerator()))
    .round();
    if !logical.is_finite() || logical <= 0.0 || logical > f64::from(i32::MAX) {
        return None;
    }
    Some(logical as i32)
}

fn uniform_display_scale(display: &crate::GdkNativeDisplay) -> Option<crate::ScaleFactor> {
    let mut scale = None;
    for index in 0..display.get_n_monitors() {
        let Some(monitor) = display.get_monitor(index) else {
            continue;
        };
        if !monitor.is_valid() {
            continue;
        }
        let current = monitor.snapshot().scale;
        match scale {
            None => scale = Some(current),
            Some(first) if first == current => (),
            Some(_) => return None,
        }
    }
    scale
}

/// Apply shared native appearance extras and consistent logical font DPI across
/// every HexTk desktop surface (panel, desktop, notifications).
pub fn sync_native_display_appearance(
    context: &crate::MainContext,
    display: &crate::GdkNativeDisplay,
    config: &Path,
    active: &std::cell::Cell<bool>,
    timeout: std::time::Duration,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::settings::{SettingSource, SettingValue};
    use crate::x11::xsettings::X11SettingValue;
    const DPI_UNITS: u32 = 1024;

    let settings = display.get_settings()?;
    crate::appearance_policy::AppearanceExtras::load(config)?.apply_native(&settings)?;

    let clear_keys = |keys: &[&str]| -> Result<(), Box<dyn std::error::Error>> {
        for name in keys {
            settings.clear_source_value_if_origin(
                name,
                SettingSource::Application,
                APPEARANCE_ORIGIN,
            )?;
        }
        Ok(())
    };

    let path = DesktopScaleBridgeProfile::path_for(config);
    let snapshot = context.wait_future(
        display.get_default_screen().read_native_settings(),
        timeout,
    )??;

    if path.exists() {
        let profile = DesktopScaleBridgeProfile::load(&path)?;
        let source_scale = snapshot.window_scale.unwrap_or_default();
        let physical_cursor = source_scale.snap_edge(i64::from(profile.cursor_size))?;
        let values = [
            (
                "gtk-xft-dpi",
                Some(SettingValue::Integer(i64::from(
                    profile.font_dpi * DPI_UNITS,
                ))),
            ),
            (
                "gtk-cursor-theme-size",
                Some(SettingValue::Integer(physical_cursor)),
            ),
            (
                "gtk-font-name",
                profile.font_name.map(|v| SettingValue::Text(Some(v))),
            ),
            (
                "gtk-cursor-theme-name",
                profile.cursor_theme.map(|v| SettingValue::Text(Some(v))),
            ),
        ];
        for (name, value) in values {
            match value {
                Some(value) => settings.set_source_value(
                    name,
                    value,
                    SettingSource::Application,
                    Some(APPEARANCE_ORIGIN),
                )?,
                None => {
                    settings.clear_source_value_if_origin(
                        name,
                        SettingSource::Application,
                        APPEARANCE_ORIGIN,
                    )?;
                }
            }
        }
        active.set(true);
        return Ok(());
    }

    let xft_dpi = snapshot.entries.iter().find_map(|entry| {
        (entry.name == "Xft/DPI").then_some(match entry.value {
            X11SettingValue::Integer(n) => Some(n),
            _ => None,
        })?
    });
    let has_unscaled_dpi = snapshot
        .entries
        .iter()
        .any(|entry| entry.name == "Gdk/UnscaledDPI");
    if let Some(logical_dpi) =
        unscaled_native_xft_dpi(xft_dpi, has_unscaled_dpi, uniform_display_scale(display))
    {
        settings.set_source_value(
            "gtk-xft-dpi",
            SettingValue::Integer(i64::from(logical_dpi)),
            SettingSource::Application,
            Some(APPEARANCE_ORIGIN),
        )?;
        clear_keys(&NATIVE_APPEARANCE_KEYS[1..])?;
        active.set(true);
    } else if active.replace(false) {
        clear_keys(&NATIVE_APPEARANCE_KEYS)?;
    }
    Ok(())
}
