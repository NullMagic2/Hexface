//! Module: hexface::desktop_scale_bridge
//! Purpose: Publish desktop settings through the installed SDK transport and native Xfconf client.
//! Created: 2026-12-06
//! Architecture: Scale/profile value types remain the installed SDK's types; the application
//! owns the typed configuration client and selected-property publication policy.

use crate::desktop_bus::{BusValue, DesktopBusConnection, DesktopBusError};
use crate::display_scaling::OutputScaleConfigError;
use crate::xfconf::{XfconfChannel, XfconfError, XfconfValue};
pub use hextk::desktop_scale_bridge::{
    DesktopScaleBridgeBlocker, DesktopScaleBridgePlan, DesktopScaleBridgeProfile, MAX_FONT_DPI,
    MAX_LOGICAL_CURSOR_SIZE, MIN_FONT_DPI, XfceScaleSettings,
};
const CHANNEL: &str = "xsettings";
const SCALE: &str = "/Gdk/WindowScalingFactor";
const MAX_BRIDGE_CHANGES_PER_PASS: usize = 64;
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
