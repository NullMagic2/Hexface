//! Module: hexface.hex_desktop.preferences
//! Purpose: Describe native settings controls using the runtime schema and binding identities.
//! Created: 2026-12-10
//! Architecture: The UI uses these pure choices/parsers and immutable Xfconf observations;
//! the existing settings worker owns locks, readback and cancellable per-control publication.
use super::{
    Result,
    settings::{self, Edit, MonitorName, Snapshot, Spec},
};
use crate::xfconf::XfconfValue as V;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Background,
    Icons,
    Menus,
    Shortcuts,
}
impl Section {
    pub const ALL: [Self; 4] = [Self::Background, Self::Icons, Self::Menus, Self::Shortcuts];
    /// The Wayland desktop has no wallpaper settings of its own.
    pub fn available(wayland: bool) -> &'static [Self] {
        if wayland { &Self::ALL[1..] } else { &Self::ALL }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Background => "Background",
            Self::Icons => "Icons",
            Self::Menus => "Menus",
            Self::Shortcuts => "Keyboard shortcuts",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Context {
    pub screen: u32,
    pub connector: String,
    pub workspace: u32,
}
impl Context {
    pub fn prefix(&self) -> Result<String> {
        super::workspaces::backdrop_key(self.screen, &self.connector, self.workspace)
    }
    pub fn valid(&self, monitors: &[MonitorName], spaces: &[u32]) -> bool {
        monitors
            .iter()
            .any(|m| m.screen == self.screen && m.connector == self.connector)
            && spaces.contains(&self.workspace)
    }
}
#[derive(Clone, Debug)]
pub struct Control {
    pub path: String,
    pub label: String,
    pub spec: Spec,
    pub choices: Vec<&'static str>,
}
fn label(path: &str) -> String {
    match path {
        "/backdrop/single-workspace-mode" => "Use one background for all workspaces".into(),
        "/backdrop/single-workspace-number" => {
            "Shared background workspace number (starts at zero)".into()
        }
        "/desktop-icons/style" => "Desktop icons".into(),
        "/desktop-icons/gravity" => "Icon orientation".into(),
        _ => {
            let text = path.rsplit('/').next().unwrap_or(path).replace('-', " ");
            let mut chars = text.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        }
    }
}
pub fn controls(section: Section, context: Option<&Context>) -> Result<Vec<Control>> {
    let mut entries = settings::global_schema();
    entries.extend(settings::delegated_schema());
    let paths = match section {
        Section::Background => {
            let mut p = vec![
                "/backdrop/single-workspace-mode".into(),
                "/backdrop/single-workspace-number".into(),
            ];
            if let Some(c) = context {
                let prefix = c.prefix()?;
                p.extend(
                    settings::backdrop_schema()
                        .keys()
                        .map(|name| format!("{prefix}/{name}")),
                );
            }
            p
        }
        Section::Icons => entries
            .keys()
            .filter(|p| p.starts_with("/desktop-icons/"))
            .cloned()
            .collect(),
        Section::Menus => entries
            .keys()
            .filter(|p| p.starts_with("/desktop-menu/") || p.starts_with("/windowlist-menu/"))
            .filter(|p| !p.ends_with("max-template-files"))
            .cloned()
            .collect(),
        Section::Shortcuts => vec![],
    };
    paths
        .into_iter()
        .map(|path| {
            let spec = settings::property_spec(&path).ok_or("Settings schema unavailable")?;
            let choices = choices(&path);
            Ok(Control {
                label: label(&path),
                path,
                spec,
                choices,
            })
        })
        .collect()
}
pub fn choices(path: &str) -> Vec<&'static str> {
    match path.rsplit('/').next().unwrap_or(path) {
        "image-style" => vec![
            "None",
            "Centered",
            "Tiled",
            "Stretched",
            "Scaled to fit",
            "Zoomed to fill",
            "Spanning displays",
        ],
        "color-style" => vec![
            "Solid",
            "Horizontal gradient",
            "Vertical gradient",
            "Transparent",
        ],
        "backdrop-cycle-period" => vec![
            "Seconds",
            "Minutes",
            "Hours",
            "At startup",
            "Hourly",
            "Daily",
            "Chronological",
        ],
        "style" if path == "/desktop-icons/style" => {
            vec!["None", "Minimized windows", "Files and launchers"]
        }
        "gravity" => vec![
            "Top left, columns",
            "Top left, rows",
            "Top right, columns",
            "Top right, rows",
            "Bottom left, columns",
            "Bottom left, rows",
            "Bottom right, columns",
            "Bottom right, rows",
        ],
        _ => vec![],
    }
}
pub fn text(value: &V) -> String {
    match value {
        V::Array(v) => format!(
            "[{}]",
            v.iter()
                .map(crate::settings_editor::value_text)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => crate::settings_editor::value_text(value),
    }
}
pub fn parse(control: &Control, text: &str) -> Result<V> {
    let value = match &control.spec.default {
        V::Bool(_) => V::Bool(text.parse()?),
        V::I32(_) => V::I32(text.parse()?),
        V::U32(_) => V::U32(text.parse()?),
        V::Double(_) => V::Double(text.parse()?),
        V::String(_) => V::String(text.into()),
        V::Array(_) => V::Array(
            serde_json::from_str::<Vec<f64>>(text)?
                .into_iter()
                .map(V::Double)
                .collect(),
        ),
        _ => return Err("Unsupported desktop setting type".into()),
    };
    control.spec.validate(&value)?;
    Ok(value)
}
pub fn enabled(control: &Control, snapshot: &Snapshot) -> bool {
    let flag = |p: &str, default: bool| match snapshot.values.get(p).map(|o| &o.value) {
        Some(V::Bool(v)) => *v,
        _ => default,
    };
    let mode = match snapshot
        .values
        .get("/desktop-icons/style")
        .map(|o| &o.value)
    {
        Some(V::I32(v)) => *v,
        _ => 2,
    };
    let p = control.path.as_str();
    if !cfg!(feature = "desktop-applications-menu")
        && matches!(p, "/desktop-menu/show" | "/desktop-menu/show-icons")
    {
        return false;
    }
    if p == "/desktop-menu/show-delete" && mode != 2 {
        return false;
    }
    if let Some((prefix, name)) = p.rsplit_once('/') {
        if prefix.starts_with("/backdrop/screen") {
            let integer = |name: &str, default: i32| match snapshot
                .values
                .get(&format!("{prefix}/{name}"))
                .map(|o| &o.value)
            {
                Some(V::I32(n)) => *n,
                Some(V::U32(n)) => *n as i32,
                _ => default,
            };
            let cycling = flag(&format!("{prefix}/backdrop-cycle-enable"), false);
            if matches!(
                name,
                "backdrop-cycle-period" | "backdrop-cycle-random-order" | "backdrop-cycle-timer"
            ) && !cycling
            {
                return false;
            }
            if name == "backdrop-cycle-random-order" && integer("backdrop-cycle-period", 1) == 6 {
                return false;
            }
            if name == "backdrop-cycle-timer" && integer("backdrop-cycle-period", 1) > 2 {
                return false;
            }
            if matches!(name, "rgba1" | "rgba2") && integer("color-style", 3) == 3 {
                return false;
            }
            if name == "rgba2" && integer("color-style", 3) == 0 {
                return false;
            }
        }
    }

    if p.starts_with("/desktop-icons/") && p != "/desktop-icons/style" && mode == 0 {
        return false;
    }
    if (p.contains("/file-icons/")
        || [
            "show-thumbnails",
            "show-hidden-files",
            "sort-folders-before-files",
            "always-auto-assign-layouts",
        ]
        .iter()
        .any(|n| p.ends_with(n)))
        && mode != 2
    {
        return false;
    }
    if p == "/desktop-icons/font-size" && !flag("/desktop-icons/use-custom-font-size", false) {
        return false;
    }
    if p == "/desktop-icons/label-text-color"
        && !flag("/desktop-icons/use-custom-label-text-color", false)
    {
        return false;
    }
    if p == "/desktop-icons/label-background-color"
        && !flag("/desktop-icons/use-custom-label-background-color", false)
    {
        return false;
    }
    if p == "/desktop-icons/tooltip-size" && !flag("/desktop-icons/show-tooltips", true) {
        return false;
    }
    if p == "/desktop-icons/single-click-underline-hover"
        && !flag("/desktop-icons/single-click", false)
    {
        return false;
    }
    if p == "/desktop-menu/show-icons"
        && (!cfg!(feature = "desktop-applications-menu") || !flag("/desktop-menu/show", true))
    {
        return false;
    }
    if p.starts_with("/windowlist-menu/")
        && p != "/windowlist-menu/show"
        && !flag("/windowlist-menu/show", true)
    {
        return false;
    }
    if p == "/windowlist-menu/show-submenus" && !flag("/windowlist-menu/show-workspace-names", true)
    {
        return false;
    }
    if p.contains("/file-icons/show-")
        && !p.ends_with("show-removable")
        && !p.ends_with("show-home")
        && !p.ends_with("show-documents")
        && !p.ends_with("show-settings")
        && !p.ends_with("show-filesystem")
        && !p.ends_with("show-trash")
        && !flag("/desktop-icons/file-icons/show-removable", false)
    {
        return false;
    }
    true
}
pub fn edit(snapshot: &Snapshot, control: &Control, value: Option<V>) -> Result<Edit> {
    let observed = snapshot
        .values
        .get(&control.path)
        .ok_or("Setting is not observed yet")?;
    if observed.locked || !enabled(control, snapshot) {
        return Err("Setting is locked or unavailable in the current mode".into());
    }
    if let Some(value) = &value {
        control.spec.validate(value)?;
    }
    Ok(Edit {
        path: control.path.clone(),
        expected: snapshot.raw_values.get(&control.path).cloned(),
        value,
    })
}
pub fn all_workspaces(snapshot: &Snapshot, context: &Context) -> Result<Vec<Edit>> {
    let defs = controls(Section::Background, Some(context))?;
    [
        (
            "/backdrop/single-workspace-number",
            V::I32(context.workspace as i32),
        ),
        ("/backdrop/single-workspace-mode", V::Bool(true)),
    ]
    .into_iter()
    .map(|(p, v)| {
        edit(
            snapshot,
            defs.iter().find(|c| c.path == p).unwrap(),
            Some(v),
        )
    })
    .collect()
}
