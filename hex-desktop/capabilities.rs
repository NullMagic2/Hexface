//! Module: hexface.hex_desktop.capabilities
//! Purpose: Separate desktop support, configured intent and observed availability.
//! Created: 2026-12-10
//! Architecture: One typed inventory serves pure CLI queries, native status and settings.
//! Snapshots describe last observations only; operation-specific owner/lock receipts authorize I/O.
use super::{Backend, Result};
use serde_json::{Value, json};
use std::collections::BTreeMap;
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Feature {
    X11,
    Wayland,
    FileIcons,
    WindowIcons,
    ApplicationsMenu,
    WindowMenu,
    Thumbnails,
    Media,
    FileBackend,
    FileActivation,
    Settings,
    Shortcuts,
    LayoutImport,
    Clipboard,
    DragDrop,
    ManagedInstallation,
    FractionalScale,
    OutputColor,
    Png,
    Jpeg,
    Svg,
    Webp,
    Thunarx,
    AccessibleObjects,
    Atspi,
}

struct Definition {
    feature: Feature,
    id: &'static str,
    supported: bool,
    authority: &'static str,
}

const DEFINITIONS: &[Definition] = &[
    Definition {
        feature: Feature::X11,
        id: "x11",
        supported: cfg!(target_os = "linux"),
        authority: "installed native X11 transport",
    },
    Definition {
        feature: Feature::Wayland,
        id: "wayland",
        supported: true,
        authority: "installed native Wayland background/output backend; XD60–XD64 remain separate",
    },
    Definition {
        feature: Feature::FileIcons,
        id: "file-icons",
        supported: true,
        authority: "native file model and viewport",
    },
    Definition {
        feature: Feature::WindowIcons,
        id: "window-icons",
        supported: true,
        authority: "current X11 WM observation",
    },
    Definition {
        feature: Feature::ApplicationsMenu,
        id: "applications-menu",
        supported: cfg!(feature = "desktop-applications-menu"),
        authority: "native applications catalog",
    },
    Definition {
        feature: Feature::WindowMenu,
        id: "window-menu",
        supported: true,
        authority: "current X11 WM observation",
    },
    Definition {
        feature: Feature::Thumbnails,
        id: "thumbnails",
        supported: true,
        authority: "org.freedesktop.thumbnails.Thumbnailer1",
    },
    Definition {
        feature: Feature::Media,
        id: "media",
        supported: true,
        authority: "current device identities and per-operation service owner",
    },
    Definition {
        feature: Feature::FileBackend,
        id: "file-manager",
        supported: true,
        authority: "org.xfce.FileManager / org.freedesktop.FileManager1",
    },
    Definition {
        feature: Feature::FileActivation,
        id: "file-activation",
        supported: true,
        authority: "selected URI handler",
    },
    Definition {
        feature: Feature::Settings,
        id: "settings",
        supported: true,
        authority: "observed Xfconf owner and per-control locks",
    },
    Definition {
        feature: Feature::Shortcuts,
        id: "shortcuts",
        supported: true,
        authority: "owned accelerator-file preimages",
    },
    Definition {
        feature: Feature::LayoutImport,
        id: "layout-import",
        supported: true,
        authority: "preserved source files and explicit selected layout",
    },
    Definition {
        feature: Feature::Clipboard,
        id: "clipboard",
        supported: true,
        authority: "current clipboard owner receipt",
    },
    Definition {
        feature: Feature::DragDrop,
        id: "drag-drop",
        supported: true,
        authority: "current native XDND and destination receipt",
    },
    Definition {
        feature: Feature::ManagedInstallation,
        id: "managed-installation",
        supported: true,
        authority: "owned prefix and managed activity leases",
    },
    Definition {
        feature: Feature::FractionalScale,
        id: "fractional-scale",
        supported: true,
        authority: "installed exact-scale owner",
    },
    Definition {
        feature: Feature::OutputColor,
        id: "output-color",
        supported: true,
        authority: "shared Hexface compositor final pass",
    },
    Definition {
        feature: Feature::Png,
        id: "png",
        supported: true,
        authority: "installed bounded PNG decoder; supported relative ICC only",
    },
    Definition {
        feature: Feature::Jpeg,
        id: "jpeg",
        supported: true,
        authority: "installed bounded JPEG decoder; embedded ICC unavailable",
    },
    Definition {
        feature: Feature::Svg,
        id: "svg",
        supported: true,
        authority: "installed bounded vector renderer",
    },
    Definition {
        feature: Feature::Webp,
        id: "webp",
        supported: false,
        authority: "no installed decoder",
    },
    Definition {
        feature: Feature::Thunarx,
        id: "thunarx-binary-plugins",
        supported: false,
        authority: "C/GTK plugin ABI is unsupported",
    },
    Definition {
        feature: Feature::AccessibleObjects,
        id: "accessible-objects",
        supported: true,
        authority: "installed SDK names, roles and selection",
    },
    Definition {
        feature: Feature::Atspi,
        id: "atspi-bus-bridge",
        supported: false,
        authority: "external bridge absent from installed SDK",
    },
];
impl Feature {
    pub fn parse(id: &str) -> Result<Self> {
        DEFINITIONS
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.feature)
            .ok_or_else(|| format!("Unknown desktop capability: {id}").into())
    }

    pub fn id(self) -> &'static str {
        DEFINITIONS.iter().find(|d| d.feature == self).unwrap().id
    }

    pub fn require(self) -> Result<()> {
        if DEFINITIONS
            .iter()
            .any(|d| d.feature == self && d.supported && cfg!(target_os = "linux"))
        {
            Ok(())
        } else {
            Err(format!("Requested desktop support is unavailable: {}", self.id()).into())
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    pub available: Option<bool>,
    pub owner: Option<String>,
    pub reason: String,
}

impl Observation {
    pub fn unknown(reason: impl Into<String>) -> Self {
        Self {
            available: None,
            owner: None,
            reason: reason.into(),
        }
    }

    pub fn local(available: bool, reason: impl Into<String>) -> Self {
        Self {
            available: Some(available),
            owner: None,
            reason: reason.into(),
        }
    }

    pub fn owner(owner: Option<String>, error: Option<String>) -> Self {
        Self{available:if error.is_some(){Some(false)}else{None},owner,reason:error.unwrap_or_else(||"Owner presence or activation intent does not establish operation support; fresh per-operation qualification is required".into())}
    }
}
#[derive(Default)]
pub struct Context {
    pub runtime: bool,
    pub backend: Option<Backend>,
    pub active: Option<bool>,
    pub icon_mode: Option<u8>,
    pub applications_menu: Option<bool>,
    pub window_menu: Option<bool>,
    pub thumbnails: Option<bool>,
    pub observations: BTreeMap<Feature, Observation>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub feature: Feature,
    pub implemented: bool,
    pub enabled: Option<bool>,
    pub observation: Observation,
}

pub struct Manifest {
    pub runtime: bool,
    pub features: Vec<Record>,
}

impl Manifest {
    pub fn new(context: Context) -> Self {
        let features=DEFINITIONS.iter().map(|d|{
   let implemented=d.supported&&cfg!(target_os="linux") && (context.backend!=Some(Backend::Wayland) || matches!(d.feature,Feature::Wayland|Feature::FractionalScale|Feature::Png|Feature::Jpeg|Feature::Svg|Feature::ManagedInstallation));
   let enabled=if !implemented{Some(false)}else{match d.feature{
    Feature::X11=>context.backend.map(|b|b==Backend::X11),Feature::Wayland=>context.backend.map(|b|b==Backend::Wayland),Feature::FileIcons|Feature::Media|Feature::FileBackend|Feature::FileActivation=>context.icon_mode.map(|m|m==2),Feature::WindowIcons=>context.icon_mode.map(|m|m==1),Feature::ApplicationsMenu=>context.applications_menu,Feature::WindowMenu=>context.window_menu,Feature::Thumbnails=>context.thumbnails,_=>None,
   }};
   let observation=if !implemented{Observation::local(false,d.authority)}else if enabled==Some(false){Observation::local(false,"Disabled by the selected mode or configuration")}
   else if let Some(o)=context.observations.get(&d.feature){o.clone()}
   else if context.runtime && context.active.is_some() && matches!(d.feature,Feature::X11|Feature::FileIcons|Feature::FractionalScale|Feature::AccessibleObjects){Observation::local(context.active==Some(true),"Native desktop surface observation; operation receipts remain authoritative")}
   else{Observation::unknown("Not observed in this query; no service was activated to infer availability")};
   Record{feature:d.feature,implemented,enabled,observation}
  }).collect();
        Self {
            runtime: context.runtime,
            features,
        }
    }

    pub fn pure(backend: Option<Backend>) -> Self {
        Self::new(Context {
            backend,
            ..Default::default()
        })
    }

    pub fn settings(snapshot: Option<&super::settings::Snapshot>) -> Self {
        use crate::xfconf::XfconfValue as V;
        let boolean = |key| {
            snapshot.and_then(|s| s.values.get(key)).and_then(|v| {
                if let V::Bool(b) = v.value {
                    Some(b)
                } else {
                    None
                }
            })
        };
        let mut c = Context {
            runtime: false,
            backend: Some(Backend::X11),
            icon_mode: snapshot
                .and_then(|s| s.values.get("/desktop-icons/style"))
                .and_then(|v| {
                    if let V::I32(n) = v.value {
                        u8::try_from(n).ok()
                    } else {
                        None
                    }
                }),
            applications_menu: boolean("/desktop-menu/show"),
            window_menu: boolean("/windowlist-menu/show"),
            thumbnails: boolean("/desktop-icons/show-thumbnails"),
            ..Default::default()
        };
        c.observations.insert(Feature::Settings,match snapshot{Some(s) if s.owner.starts_with(':')=>Observation{available:Some(true),owner:Some(s.owner.clone()),reason:"Observed settings owner; individual locks and raw preimages still guard writes".into()},_=>Observation::unknown("Settings service has not been observed")});
        Self::new(c)
    }

    pub fn settings_notice(&self) -> &'static str {
        let menu = self
            .features
            .iter()
            .find(|r| r.feature == Feature::ApplicationsMenu)
            .expect("defined feature");
        if !menu.implemented {
            "Applications menu support is unavailable in this build. Other controls keep their own availability."
        } else if menu.enabled == Some(false) {
            "The applications menu is disabled in settings. File and device actions still require current backend receipts."
        } else {
            "File and device actions are checked against current service owners when requested."
        }
    }

    pub fn value(&self) -> Value {
        json!({"component":"hex-desktop","version":1,"runtime":self.runtime,"observation_policy":"last admitted snapshot, never mutation authorization","features":self.features.iter().map(|r|{let d=DEFINITIONS.iter().find(|d|d.feature==r.feature).unwrap();json!({"id":d.id,"implemented":r.implemented,"enabled":r.enabled,"available":r.observation.available,"owner":r.observation.owner,"reason":r.observation.reason,"authority":d.authority})}).collect::<Vec<_>>()})
    }
}

pub fn validate_start(backend: Option<Backend>, required: &[Feature]) -> Result<()> {
    if !cfg!(target_os = "linux") {
        return Err("Native desktop currently requires Linux/X11".into());
    }
    for feature in required {
        feature.require()?;
        if backend == Some(Backend::Wayland)
            && !matches!(
                feature,
                Feature::Wayland
                    | Feature::FractionalScale
                    | Feature::Png
                    | Feature::Jpeg
                    | Feature::Svg
                    | Feature::ManagedInstallation
            )
        {
            return Err(format!(
                "{} is unavailable in the Wayland background/output adapter; see XD60–XD64",
                feature.id()
            )
            .into());
        }
    }
    Ok(())
}
