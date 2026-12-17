//! Module: hexface.hex_desktop.wayland_platform
//! Purpose: Resolve explicit managed desktop platforms without environment-based native claims.
//! Created: 2026-12-11
//! Architecture: Persistent intent is distinct from observed compositor availability. Runtime
//! admission remains in public SDK services; explicit X11 selection is compatibility, never
//! evidence that a native Wayland inventory was exercised.
use super::{Backend, Result};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DesktopPlatform {
    #[default]
    Auto,
    X11,
    Wayland,
}

impl DesktopPlatform {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "auto" => Ok(Self::Auto),
            "x11" => Ok(Self::X11),
            "wayland" => Ok(Self::Wayland),
            _ => Err("Desktop platform must be auto, x11 or wayland".into()),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::X11 => "x11",
            Self::Wayland => "wayland",
        }
    }
}

/// Resolution selects a desired backend only. It opens no bus/display and grants no capability.
pub fn resolve(
    configured: DesktopPlatform,
    explicit: Option<Backend>,
    session_type: Option<&str>,
) -> Result<Backend> {
    let selected = match configured {
        DesktopPlatform::Auto => explicit.unwrap_or(match session_type {
            Some("x11") => Backend::X11,
            Some("wayland") => Backend::Wayland,
            _ if cfg!(feature = "native-wayland") => Backend::Wayland,
            _ => Backend::X11,
        }),
        DesktopPlatform::X11 => Backend::X11,
        DesktopPlatform::Wayland => Backend::Wayland,
    };
    if configured != DesktopPlatform::Auto && explicit.is_some_and(|backend| backend != selected) {
        return Err("Explicit backend differs from the selected managed platform; change the next-login selection explicitly".into());
    }
    Ok(selected)
}

pub fn resolve_selected(explicit: Option<Backend>) -> Result<Backend> {
    let configured = super::installation::Installation::from_current()?
        .map(|installation| installation.selected_platform())
        .transpose()?
        .unwrap_or_default();
    resolve(
        configured,
        explicit,
        std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
    )
}
