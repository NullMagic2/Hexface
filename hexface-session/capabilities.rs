//! Module: hexface.session_manager.capabilities
//! Purpose: Declare typed build, configuration and observed session-backend capabilities.
//! Created: 2026-12-09
//! Architecture: Startup rejects unsupported selections before authority or helpers. Native
//! service/settings clients share the same manifest; live availability remains an observation.
use super::{SessionConfig, invalid};
use serde_json::{Value, json};
use std::io;
pub const CAPABILITY_SCHEMA_VERSION: u64 = 1;
const MAX_CAPABILITY_TEXT: usize = 2048;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionCapability {
    Dbus,
    Xsmp,
    LegacySave,
    Store,
    Restore,
    Autostart,
    CommandLifecycle,
    SshAgent,
    GpgAgent,
    Gnome,
    Kde,
    Accessibility,
    Logind,
    ScreenLock,
    UserSwitch,
    OfflineUpdates,
    Settings,
    Wayland,
    BsdPower,
    TcpIce,
    GtkModules,
}
struct Definition {
    feature: SessionCapability,
    id: &'static str,
    label: &'static str,
    authority: &'static str,
    implemented: bool,
}
const DEFINITIONS: &[Definition] = &[
    Definition {
        feature: SessionCapability::Dbus,
        id: "dbus-session",
        label: "Session D-Bus protocol",
        authority: "org.xfce.SessionManager",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::Xsmp,
        id: "xsmp",
        label: "Local ICE/XSMP",
        authority: "authenticated Unix ICE",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::LegacySave,
        id: "legacy-save",
        label: "Legacy X11 saving",
        authority: "X11 WM_SAVE_YOURSELF",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::Store,
        id: "session-store",
        label: "Durable saved sessions",
        authority: "owned session store",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::Restore,
        id: "restore",
        label: "Session restore",
        authority: "native restore coordinator",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::Autostart,
        id: "autostart",
        label: "XDG autostart and hooks",
        authority: "native owned-child runner",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::CommandLifecycle,
        id: "command-lifecycle",
        label: "Client lifecycle commands",
        authority: "explicit owned-command policy",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::SshAgent,
        id: "ssh-agent",
        label: "SSH agent",
        authority: "selected ssh-agent socket/helper",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::GpgAgent,
        id: "gpg-agent",
        label: "GPG agent",
        authority: "selected standard Assuan socket/helper",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::Gnome,
        id: "gnome-compatibility",
        label: "GNOME compatibility",
        authority: "selected gnome-keyring-daemon",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::Kde,
        id: "kde-compatibility",
        label: "KDE compatibility",
        authority: "kdeinit4 / org.kde.klauncher",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::Accessibility,
        id: "accessibility-startup",
        label: "Accessibility startup",
        authority: "org.a11y.Bus / AT-SPI",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::Logind,
        id: "logind",
        label: "Power and sleep",
        authority: "org.freedesktop.login1",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::ScreenLock,
        id: "screen-lock",
        label: "Acknowledged screen locking",
        authority: "selected session locker",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::UserSwitch,
        id: "user-switch",
        label: "User switching",
        authority: "selected display-manager seat",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::OfflineUpdates,
        id: "offline-updates",
        label: "Offline update actions",
        authority: "org.freedesktop.PackageKit",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::Settings,
        id: "native-settings",
        label: "Native session settings",
        authority: "HexTk widgets / Xfconf",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::Wayland,
        id: "wayland-session",
        label: "Managed Wayland desktop session",
        authority: "Hexface desktop coordinator with external layer-shell compositor",
        implemented: true,
    },
    Definition {
        feature: SessionCapability::BsdPower,
        id: "bsd-power-fallback",
        label: "BSD privileged fallback",
        authority: "unimplemented",
        implemented: false,
    },
    Definition {
        feature: SessionCapability::TcpIce,
        id: "tcp-ice",
        label: "Remote ICE transport",
        authority: "unimplemented",
        implemented: false,
    },
    Definition {
        feature: SessionCapability::GtkModules,
        id: "gtk-module-injection",
        label: "GTK accessibility module injection",
        authority: "unimplemented",
        implemented: false,
    },
];
impl SessionCapability {
    fn definition(self) -> &'static Definition {
        DEFINITIONS.iter().find(|d| d.feature == self).unwrap()
    }
    pub fn parse(id: &str) -> io::Result<Self> {
        DEFINITIONS
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.feature)
            .ok_or_else(|| invalid("Unknown session capability"))
    }
    pub fn id(self) -> &'static str {
        self.definition().id
    }
    fn requested(self, config: &SessionConfig) -> Option<bool> {
        Some(match self {
            Self::Dbus | Self::Store | Self::Settings => true,
            Self::Xsmp => config.features.xsmp,
            Self::LegacySave => config.features.legacy_save,
            Self::Restore => config.features.restore,
            Self::Autostart => config.features.autostart,
            Self::CommandLifecycle => config.features.command_lifecycle,
            Self::SshAgent | Self::GpgAgent => config.features.agents,
            Self::Gnome | Self::Kde | Self::Accessibility => return None,
            Self::Logind | Self::ScreenLock | Self::UserSwitch | Self::OfflineUpdates => {
                config.features.system_actions
            }
            Self::Wayland | Self::BsdPower | Self::TcpIce | Self::GtkModules => false,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionCapabilityRecord {
    pub feature: SessionCapability,
    pub implemented: bool,
    pub enabled: Option<bool>,
    pub available: Option<bool>,
    pub reason: String,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionCapabilities {
    pub runtime: bool,
    pub features: Vec<SessionCapabilityRecord>,
}
impl SessionCapabilities {
    pub fn for_configuration(config: &SessionConfig) -> Self {
        Self {
            runtime: false,
            features: DEFINITIONS
                .iter()
                .map(|d| {
                    let implemented = d.implemented && cfg!(target_os = "linux");
                    let enabled = if implemented {
                        d.feature.requested(config)
                    } else {
                        Some(false)
                    };
                    let available = if !implemented || enabled == Some(false) {
                        Some(false)
                    } else {
                        None
                    };
                    let reason = if !implemented {
                        "Not implemented for this Linux/X11 target"
                    } else if enabled == Some(false) {
                        "Not enabled in the selected configuration"
                    } else {
                        "Runtime service/data availability has not been observed"
                    };
                    SessionCapabilityRecord {
                        feature: d.feature,
                        implemented,
                        enabled,
                        available,
                        reason: reason.into(),
                    }
                })
                .collect(),
        }
    }
    pub fn validate_configuration(config: &SessionConfig) -> io::Result<()> {
        if !cfg!(target_os = "linux") {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "The session manager requires Linux",
            ));
        }
        if (config.features.autostart
            || config.features.agents
            || config.features.restore
            || config.features.system_actions)
            && !config.startup.enabled
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "System actions, restore, autostart and agents require enabled startup",
            ));
        }
        Ok(())
    }
    pub fn select_platform(backend: &str) -> io::Result<()> {
        if backend != "x11" || !cfg!(target_os = "linux") {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "The XSMP session manager requires X11. Managed Wayland uses its own desktop coordinator",
            ));
        }
        Ok(())
    }
    pub fn feature(&self, feature: SessionCapability) -> &SessionCapabilityRecord {
        self.features.iter().find(|r| r.feature == feature).unwrap()
    }
    pub fn require_enabled(&self, feature: SessionCapability) -> io::Result<()> {
        let record = self.feature(feature);
        if !record.implemented || record.enabled != Some(true) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{} is not enabled/supported", feature.id()),
            ));
        }
        Ok(())
    }
    pub(super) fn observe(
        &mut self,
        feature: SessionCapability,
        enabled: bool,
        available: Option<bool>,
        reason: &str,
    ) {
        let record = self
            .features
            .iter_mut()
            .find(|r| r.feature == feature)
            .unwrap();
        record.enabled = Some(enabled && record.implemented);
        record.available = if record.enabled != Some(true) {
            Some(false)
        } else {
            available
        };
        record.reason = reason.into();
        self.runtime = true;
    }
    pub fn value(&self) -> Value {
        json!({"version":CAPABILITY_SCHEMA_VERSION,"platform":{"os":std::env::consts::OS,"backend":"x11","arch":std::env::consts::ARCH},"runtime":self.runtime,"features":self.features.iter().map(|r|{
            let d=r.feature.definition();json!({"id":d.id,"label":d.label,"authority":d.authority,"implemented":r.implemented,"enabled":r.enabled,"available":r.available,"reason":r.reason})
        }).collect::<Vec<_>>()})
    }
    pub fn from_value(value: &Value) -> io::Result<Self> {
        if value["version"] != CAPABILITY_SCHEMA_VERSION
            || value["platform"]
                != json!({"os":std::env::consts::OS,"backend":"x11","arch":std::env::consts::ARCH})
        {
            return Err(invalid("Unsupported session capability manifest/platform"));
        }
        let runtime = value["runtime"]
            .as_bool()
            .ok_or_else(|| invalid("Capability scope missing"))?;
        let rows = value["features"]
            .as_array()
            .filter(|r| r.len() == DEFINITIONS.len())
            .ok_or_else(|| invalid("Capability inventory differs"))?;
        let mut features = Vec::new();
        for row in rows {
            let feature = SessionCapability::parse(
                row["id"]
                    .as_str()
                    .ok_or_else(|| invalid("Capability ID missing"))?,
            )?;
            if features
                .iter()
                .any(|r: &SessionCapabilityRecord| r.feature == feature)
            {
                return Err(invalid("Repeated capability"));
            }
            let d = feature.definition();
            if row["label"] != d.label || row["authority"] != d.authority {
                return Err(invalid("Capability authority differs"));
            }
            let implemented = row["implemented"]
                .as_bool()
                .ok_or_else(|| invalid("Capability support missing"))?;
            let boolean = |key: &str| {
                if row[key].is_null() {
                    Ok(None)
                } else {
                    row[key]
                        .as_bool()
                        .map(Some)
                        .ok_or_else(|| invalid("Invalid capability selection/availability"))
                }
            };
            let enabled = boolean("enabled")?;
            let available = boolean("available")?;
            if (feature == SessionCapability::Wayland && enabled != Some(false))
                || implemented != (d.implemented && cfg!(target_os = "linux"))
                || (!implemented && (enabled != Some(false) || available != Some(false)))
                || (available == Some(true) && enabled != Some(true))
            {
                return Err(invalid(
                    "Capability advertises unimplemented or disabled behavior",
                ));
            }
            let reason = row["reason"]
                .as_str()
                .filter(|s| s.len() <= MAX_CAPABILITY_TEXT)
                .ok_or_else(|| invalid("Capability reason missing/oversized"))?
                .into();
            features.push(SessionCapabilityRecord {
                feature,
                implemented,
                enabled,
                available,
                reason,
            });
        }
        features.sort_by_key(|r| {
            DEFINITIONS
                .iter()
                .position(|d| d.feature == r.feature)
                .unwrap()
        });
        Ok(Self { runtime, features })
    }
    pub fn summary(&self) -> String {
        let names = |accept: fn(&SessionCapabilityRecord) -> bool| {
            self.features
                .iter()
                .filter(|r| accept(r))
                .map(|r| r.feature.definition().label)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let available = names(|r| r.available == Some(true));
        let unavailable =
            names(|r| r.implemented && r.enabled == Some(true) && r.available == Some(false));
        let disabled = names(|r| r.implemented && r.enabled == Some(false));
        let unsupported = names(|r| !r.implemented);
        format!(
            "Linux/X11 session. Available: {}. Unavailable now: {}. Not enabled: {}. Unsupported: {}. Availability is a current observation; actions recheck policy and service authority.",
            if available.is_empty() {
                "not observed"
            } else {
                &available
            },
            if unavailable.is_empty() {
                "none observed"
            } else {
                &unavailable
            },
            if disabled.is_empty() {
                "none"
            } else {
                &disabled
            },
            unsupported
        )
    }
}
