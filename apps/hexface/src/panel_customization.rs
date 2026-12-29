//! Module: hexface.panel_customization
//! Purpose: Persist per-panel appearance, complete item order and checked cross-panel moves.
//! Created: 2026-12-06
//! Architecture: Application policy consumes panel/provider records and installed SDK geometry.
//! One customization record owns order/packing; membership updates validate before publication.

use crate::desktop_panel::{MAX_PANEL_LAUNCHERS, PanelItems};
use crate::display_scaling::replace_private_file;
use crate::geometry::PixelRect;
use crate::panel_plugins::PanelPluginRegistry;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub const MAX_CUSTOM_PANELS: usize = crate::desktop_panel::MAX_PANELS;
pub const MAX_ITEMS: usize = 256;
pub const MAX_RECORD_BYTES: u64 = crate::display_scaling::MAX_SCALE_CONFIG_BYTES as u64;
pub const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_IMAGE_PIXELS_BYTES: usize = crate::png::MAX_PNG_BYTES;
pub const MAX_ITEM_SIZE: u32 = 4096;
const VERSION: u64 = 5;
/// While the power indicator stood after the modules.
const APPLICATIONS_VERSION: u64 = 4;
const NAVIGATION_VERSION: u64 = 3;
const TASKS_VERSION: u64 = 2;
const LEGACY_VERSION: u64 = 1;
const MAX_NAME_BYTES: usize = 4096;
const MAX_LAUNCHER_ID: u64 = i32::MAX as u64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackgroundStyle {
    Theme,
    Color,
    Image,
}

impl BackgroundStyle {
    pub fn key(self) -> &'static str {
        match self {
            Self::Theme => "theme",
            Self::Color => "color",
            Self::Image => "image",
        }
    }

    pub fn parse(value: &str) -> io::Result<Self> {
        match value {
            "theme" => Ok(Self::Theme),
            "color" => Ok(Self::Color),
            "image" => Ok(Self::Image),
            _ => Err(invalid("invalid panel background style")),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PanelAppearance {
    pub style: BackgroundStyle,
    pub color: String,
    pub foreground: String,
    pub image: Option<PathBuf>,
    pub enter_opacity: u32,
    pub leave_opacity: u32,
}

impl Default for PanelAppearance {
    fn default() -> Self {
        Self {
            style: BackgroundStyle::Theme,
            color: "#ececec".into(),
            foreground: "#202020".into(),
            image: None,
            enter_opacity: 100,
            leave_opacity: 100,
        }
    }
}

impl PanelAppearance {
    pub fn validate(&self) -> io::Result<()> {
        let color = |s: &str| {
            s.len() == 7
                && s.starts_with('#')
                && s.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
        };
        if !color(&self.color)
            || !color(&self.foreground)
            || self.enter_opacity > 100
            || self.leave_opacity > 100
            || self.image.as_ref().is_some_and(|p| {
                !p.is_absolute()
                    || p.to_str().is_none()
                    || p.as_os_str().len() > MAX_NAME_BYTES
                    || p.to_string_lossy().chars().any(char::is_control)
            })
            || self.style == BackgroundStyle::Image && self.image.is_none()
        {
            return Err(invalid("invalid panel appearance"));
        }
        Ok(())
    }

    pub fn image_ready(&self) -> io::Result<()> {
        if self.style != BackgroundStyle::Image {
            return Ok(());
        }
        let path = self
            .image
            .as_ref()
            .ok_or_else(|| invalid("select a background PNG"))?;
        let metadata = std::fs::metadata(path)?;
        if !metadata.is_file() || metadata.len() > MAX_IMAGE_BYTES as u64 {
            return Err(invalid("background image must be a bounded regular PNG"));
        }
        let file = std::fs::File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > MAX_IMAGE_BYTES as u64 {
            return Err(invalid("background image must be a bounded regular PNG"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_IMAGE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(invalid("background image byte limit"));
        }
        crate::png::decode_png_rgba(
            &bytes,
            crate::png::PngDecodeOptions {
                max_bytes: MAX_IMAGE_BYTES,
                max_decoded_bytes: MAX_IMAGE_PIXELS_BYTES,
                ..Default::default()
            },
        )
        .map_err(io::Error::other)?;
        Ok(())
    }

    pub fn effective_opacity(&self, pointer_inside: bool, composited: bool) -> u32 {
        if composited {
            if pointer_inside {
                self.enter_opacity
            } else {
                self.leave_opacity
            }
        } else {
            100
        }
    }

    pub fn value(&self) -> Value {
        json!({"style":self.style.key(),"color":self.color,"foreground":self.foreground,"image":self.image,"enter_opacity":self.enter_opacity,"leave_opacity":self.leave_opacity})
    }

    pub fn parse(v: &Value) -> io::Result<Self> {
        fields(
            v,
            &[
                "style",
                "color",
                "foreground",
                "image",
                "enter_opacity",
                "leave_opacity",
            ],
        )?;
        let result = Self {
            style: BackgroundStyle::parse(&string(v, "style")?)?,
            color: string(v, "color")?,
            foreground: string(v, "foreground")?,
            image: match &v["image"] {
                Value::Null => None,
                Value::String(s) => Some(s.into()),
                _ => return Err(invalid("background image path")),
            },
            enter_opacity: number(v, "enter_opacity")? as u32,
            leave_opacity: number(v, "leave_opacity")? as u32,
        };
        result.validate()?;
        Ok(result)
    }

    pub fn css(&self, class: &str, image_available: bool) -> String {
        if self.style == BackgroundStyle::Theme {
            return String::new();
        }
        let image = if self.style == BackgroundStyle::Image && image_available {
            format!(
                "url(\"{}\")",
                hexface_core::utils::files::file_uri(self.image.as_ref().unwrap())
            )
        } else {
            "none".into()
        };
        format!(
            ".{class}, .{class} viewport {{background-color:{};color:{};background-image:{image};background-size:cover;background-position:center;background-repeat:no-repeat;}} .{class} * {{color:{};background-color:transparent;background-image:none;}}",
            self.color, self.foreground, self.foreground
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum BuiltinItem {
    Applications,
    Workspaces,
    ShowDesktop,
    Tasks,
    PowerIndicator,
}

impl BuiltinItem {
    pub const ALL: [Self; 5] = [
        Self::Applications,
        Self::Workspaces,
        Self::ShowDesktop,
        Self::Tasks,
        Self::PowerIndicator,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Applications => "applicationsmenu",
            Self::Workspaces => "pager",
            Self::ShowDesktop => "showdesktop",
            Self::Tasks => "tasklist",
            Self::PowerIndicator => "power-manager-plugin",
        }
    }

    pub fn parse(value: &str) -> io::Result<Self> {
        // Existing Hexface layouts placed the power indicator in this shared slot.
        if value == "actions" {
            return Ok(Self::PowerIndicator);
        }
        Self::ALL
            .into_iter()
            .find(|v| v.key() == value)
            .ok_or_else(|| invalid("invalid built-in panel item"))
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum PanelItemId {
    Builtin(BuiltinItem),
    Launcher(u64),
    Plugin(u64),
}

impl PanelItemId {
    pub fn key(&self) -> String {
        match self {
            Self::Builtin(b) => format!("builtin:{}", b.key()),
            Self::Launcher(id) => format!("launcher:{id}"),
            Self::Plugin(id) => format!("plugin:{id}"),
        }
    }

    pub fn parse(value: &str) -> io::Result<Self> {
        let (kind, id) = value
            .split_once(':')
            .ok_or_else(|| invalid("panel item identity"))?;
        if kind == "builtin" {
            return Ok(Self::Builtin(BuiltinItem::parse(id)?));
        }
        let id = id
            .parse::<u64>()
            .ok()
            .filter(|id| *id > 0 && *id <= MAX_LAUNCHER_ID)
            .ok_or_else(|| invalid("panel item numeric identity"))?;
        match kind {
            "launcher" => Ok(Self::Launcher(id)),
            "plugin" => Ok(Self::Plugin(id)),
            _ => Err(invalid("panel item identity kind")),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ItemPacking {
    pub expand: bool,
    pub row_span: u32,
    pub minimum_size: u32,
}

impl Default for ItemPacking {
    fn default() -> Self {
        Self {
            expand: false,
            row_span: 1,
            minimum_size: 0,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PanelItem {
    pub id: PanelItemId,
    pub enabled: bool,
    pub packing: ItemPacking,
}

impl PanelItem {
    fn new(id: PanelItemId) -> Self {
        let expand = id == PanelItemId::Builtin(BuiltinItem::Tasks);
        Self {
            id,
            enabled: true,
            packing: ItemPacking {
                expand,
                ..Default::default()
            },
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LauncherBinding {
    pub id: u64,
    pub desktop_id: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PanelCustomization {
    pub appearance: PanelAppearance,
    pub tasks: crate::panel_tasks::TaskSettings,
    pub navigation: crate::panel_navigation::NavigationSettings,
    pub applications: crate::panel_applications::ApplicationsSettings,
    pub launcher_settings: BTreeMap<u64, crate::panel_applications::LauncherSettings>,
    pub locked: bool,
    pub items: Vec<PanelItem>,
    pub launchers: Vec<LauncherBinding>,
}

impl PanelCustomization {
    /// Whether every module still follows the window buttons, where it stood at first.
    pub fn modules_in_place(&self) -> bool {
        let module = |item: &&PanelItem| matches!(item.id, PanelItemId::Plugin(_));
        let mut end = self
            .items
            .iter()
            .filter(|item| item.id != PanelItemId::Builtin(BuiltinItem::PowerIndicator))
            .skip_while(|item| item.id != PanelItemId::Builtin(BuiltinItem::Tasks))
            .skip(1);
        end.clone().count() == self.items.iter().filter(module).count()
            && end.all(|item| module(&item))
    }

    /// Up to version 4 the power indicator was the last item, where the clock is now.
    fn put_power_before_modules(&mut self) {
        let power = PanelItemId::Builtin(BuiltinItem::PowerIndicator);
        if self.items.last().is_some_and(|item| item.id == power) && self.modules_in_place() {
            let module = |item: &PanelItem| matches!(item.id, PanelItemId::Plugin(_));
            if let Some(first) = self.items.iter().position(module) {
                self.items[first..].rotate_right(1);
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PanelCustomizationStore {
    pub panels: BTreeMap<String, PanelCustomization>,
    next_launcher: u64,
}

impl Default for PanelCustomizationStore {
    fn default() -> Self {
        Self {
            panels: BTreeMap::new(),
            next_launcher: 1,
        }
    }
}

impl PanelCustomizationStore {
    pub fn path_for(config: &Path) -> PathBuf {
        config.with_extension("panel-customization.json")
    }

    pub fn validate(&self) -> io::Result<()> {
        let mut launcher_ids = BTreeSet::new();
        if self.panels.len() > MAX_CUSTOM_PANELS
            || self.next_launcher == 0
            || self.next_launcher > MAX_LAUNCHER_ID + 1
        {
            return Err(invalid("panel customization capacity"));
        }
        for (name, panel) in &self.panels {
            if name.is_empty()
                || name.len() > MAX_NAME_BYTES
                || name.chars().any(char::is_control)
                || panel.items.len() > MAX_ITEMS
                || panel.launchers.len() > MAX_PANEL_LAUNCHERS
            {
                return Err(invalid("panel customization bounds"));
            }
            panel.appearance.validate()?;
            panel.tasks.validate()?;
            panel.navigation.validate()?;
            panel.applications.validate()?;
            for (id, settings) in &panel.launcher_settings {
                if !panel.launchers.iter().any(|l| l.id == *id) {
                    return Err(invalid("orphan launcher preferences"));
                }
                settings.validate()?;
                let binding = panel.launchers.iter().find(|l| l.id == *id).unwrap();
                if settings.entries.contains(&binding.desktop_id)
                    || settings.move_first && binding.desktop_id.starts_with("hexface-import-")
                {
                    return Err(invalid("ambiguous launcher group policy"));
                }
            }
            let mut ids = BTreeSet::new();
            for item in &panel.items {
                if !ids.insert(&item.id)
                    || item.packing.row_span > crate::desktop_panel::layout::MAX_ROWS
                    || item.packing.minimum_size > MAX_ITEM_SIZE
                {
                    return Err(invalid("invalid or duplicate panel item"));
                }
                PanelItemId::parse(&item.id.key())?;
            }
            for launcher in &panel.launchers {
                if launcher.id == 0
                    || launcher.id >= self.next_launcher
                    || launcher.id > MAX_LAUNCHER_ID
                    || !launcher_ids.insert(launcher.id)
                    || launcher.desktop_id.len() > MAX_NAME_BYTES
                    || !launcher.desktop_id.ends_with(".desktop")
                    || launcher.desktop_id.contains('/')
                    || launcher.desktop_id.chars().any(char::is_control)
                {
                    return Err(invalid("invalid launcher binding"));
                }
            }
        }
        Ok(())
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        if !file.metadata()?.is_file() || file.metadata()?.len() > MAX_RECORD_BYTES {
            return Err(invalid("panel customization record bound"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_RECORD_BYTES {
            return Err(invalid("panel customization record bound"));
        }
        let v: Value = serde_json::from_slice(&bytes)?;
        fields(&v, &["version", "next_launcher", "panels"])?;
        let version = number(&v, "version")?;
        if !(LEGACY_VERSION..=VERSION).contains(&version) {
            return Err(invalid("unsupported customization version"));
        }
        let mut store = Self {
            next_launcher: number(&v, "next_launcher")?,
            panels: BTreeMap::new(),
        };
        for (name, v) in v["panels"]
            .as_object()
            .ok_or_else(|| invalid("customization panels"))?
        {
            fields(
                v,
                if version == LEGACY_VERSION {
                    &["appearance", "locked", "items", "launchers"]
                } else if version == TASKS_VERSION {
                    &["appearance", "tasks", "locked", "items", "launchers"]
                } else if version == NAVIGATION_VERSION {
                    &[
                        "appearance",
                        "tasks",
                        "navigation",
                        "locked",
                        "items",
                        "launchers",
                    ]
                } else {
                    &[
                        "applications",
                        "launcher_settings",
                        "appearance",
                        "tasks",
                        "navigation",
                        "locked",
                        "items",
                        "launchers",
                    ]
                },
            )?;
            let mut panel = PanelCustomization {
                appearance: PanelAppearance::parse(&v["appearance"])?,
                tasks: if version == LEGACY_VERSION {
                    Default::default()
                } else {
                    crate::panel_tasks::TaskSettings::parse(&v["tasks"])?
                },
                navigation: if version < NAVIGATION_VERSION {
                    Default::default()
                } else {
                    crate::panel_navigation::NavigationSettings::parse(&v["navigation"])?
                },
                applications: if version < APPLICATIONS_VERSION {
                    Default::default()
                } else {
                    crate::panel_applications::ApplicationsSettings::parse(&v["applications"])?
                },
                locked: boolean(v, "locked")?,
                ..Default::default()
            };
            for v in v["items"]
                .as_array()
                .filter(|v| v.len() <= MAX_ITEMS)
                .ok_or_else(|| invalid("panel items"))?
            {
                fields(v, &["id", "enabled", "expand", "row_span", "minimum_size"])?;
                panel.items.push(PanelItem {
                    id: PanelItemId::parse(&string(v, "id")?)?,
                    enabled: boolean(v, "enabled")?,
                    packing: ItemPacking {
                        expand: boolean(v, "expand")?,
                        row_span: u32::try_from(number(v, "row_span")?)
                            .map_err(io::Error::other)?,
                        minimum_size: u32::try_from(number(v, "minimum_size")?)
                            .map_err(io::Error::other)?,
                    },
                });
            }
            for v in v["launchers"]
                .as_array()
                .filter(|v| v.len() <= MAX_PANEL_LAUNCHERS)
                .ok_or_else(|| invalid("panel launcher bindings"))?
            {
                fields(v, &["id", "desktop_id"])?;
                panel.launchers.push(LauncherBinding {
                    id: number(v, "id")?,
                    desktop_id: string(v, "desktop_id")?,
                });
            }
            if version >= APPLICATIONS_VERSION {
                for (id, settings) in v["launcher_settings"]
                    .as_object()
                    .ok_or_else(|| invalid("launcher preferences"))?
                {
                    let number: u64 = id
                        .parse()
                        .map_err(|_| invalid("launcher preference identity"))?;
                    if number.to_string() != *id {
                        return Err(invalid("launcher preference identity"));
                    }
                    panel.launcher_settings.insert(
                        number,
                        crate::panel_applications::LauncherSettings::parse(settings)?,
                    );
                }
            }
            if version < VERSION {
                panel.put_power_before_modules();
            }
            store.panels.insert(name.clone(), panel);
        }
        store.validate()?;
        Ok(store)
    }

    pub fn backup_before_upgrade(path: &Path) -> io::Result<()> {
        crate::desktop_panel::backup_legacy_record(
            path,
            VERSION,
            &[
                LEGACY_VERSION,
                TASKS_VERSION,
                NAVIGATION_VERSION,
                APPLICATIONS_VERSION,
            ],
        )
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        self.validate()?;
        let panels:BTreeMap<_,_>=self.panels.iter().map(|(name,p)|(name,json!({"appearance":p.appearance.value(),"tasks":p.tasks.value(),"navigation":p.navigation.value(),"applications":p.applications.value(),"launcher_settings":p.launcher_settings.iter().map(|(id,s)|(id.to_string(),s.value())).collect::<BTreeMap<_,_>>(),"locked":p.locked,"items":p.items.iter().map(|i|json!({"id":i.id.key(),"enabled":i.enabled,"expand":i.packing.expand,"row_span":i.packing.row_span,"minimum_size":i.packing.minimum_size})).collect::<Vec<_>>(),"launchers":p.launchers.iter().map(|l|json!({"id":l.id,"desktop_id":l.desktop_id})).collect::<Vec<_>>()}))).collect();
        let bytes = serde_json::to_vec_pretty(
            &json!({"version":VERSION,"next_launcher":self.next_launcher,"panels":panels}),
        )?;
        if bytes.len() as u64 > MAX_RECORD_BYTES {
            return Err(invalid("panel customization record bound"));
        }
        Self::backup_before_upgrade(path)?;
        replace_private_file(path, &bytes).map_err(io::Error::other)
    }

    pub fn synchronize(
        &mut self,
        items: &PanelItems,
        plugins: &PanelPluginRegistry,
    ) -> io::Result<bool> {
        let mut next = self.clone();
        for (home, source) in &items.panels {
            let panel = next.panels.entry(home.clone()).or_default();
            let mut old: BTreeMap<String, VecDeque<u64>> = BTreeMap::new();
            for l in &panel.launchers {
                old.entry(l.desktop_id.clone()).or_default().push_back(l.id);
            }
            let mut bindings = Vec::new();
            for desktop in &source.launchers {
                let id = if let Some(id) = old.get_mut(desktop).and_then(VecDeque::pop_front) {
                    id
                } else {
                    if next.next_launcher > MAX_LAUNCHER_ID {
                        return Err(invalid("launcher identity capacity"));
                    }
                    let id = next.next_launcher;
                    next.next_launcher += 1;
                    id
                };
                bindings.push(LauncherBinding {
                    id,
                    desktop_id: desktop.clone(),
                });
            }
            panel.launchers = bindings;
            panel
                .launcher_settings
                .retain(|id, _| panel.launchers.iter().any(|l| l.id == *id));
            let mut desired = vec![PanelItemId::Builtin(BuiltinItem::Applications)];
            desired.push(PanelItemId::Builtin(BuiltinItem::Workspaces));
            desired.push(PanelItemId::Builtin(BuiltinItem::ShowDesktop));
            desired.extend(panel.launchers.iter().map(|l| PanelItemId::Launcher(l.id)));
            desired.push(PanelItemId::Builtin(BuiltinItem::Tasks));
            desired.push(PanelItemId::Builtin(BuiltinItem::PowerIndicator));
            desired.extend(
                plugins
                    .instances
                    .iter()
                    .filter(|p| p.output == *home)
                    .map(|p| PanelItemId::Plugin(p.id)),
            );
            panel.items.retain(|i| desired.contains(&i.id));
            for (index, id) in desired.iter().enumerate() {
                if !panel.items.iter().any(|i| i.id == *id) {
                    let next_id = desired[index + 1..]
                        .iter()
                        .find_map(|next| panel.items.iter().position(|i| i.id == *next));
                    panel.items.insert(
                        next_id.unwrap_or(panel.items.len()),
                        PanelItem::new(id.clone()),
                    );
                }
            }
            // Existing service records own relative membership order; their slots retain
            // the complete bar's interleaving and each item's independent packing.
            for launcher in [true, false] {
                let order: Vec<_> = desired
                    .iter()
                    .filter(|id| {
                        if launcher {
                            matches!(id, PanelItemId::Launcher(_))
                        } else {
                            matches!(id, PanelItemId::Plugin(_))
                        }
                    })
                    .cloned()
                    .collect();
                reconcile_item_slots(&mut panel.items, &order);
            }
        }
        for instance in &plugins.instances {
            if let crate::panel_plugins::PluginSettings::Separator(settings) = &instance.settings {
                if let Some(item) = next.panels.get_mut(&instance.output).and_then(|p| {
                    p.items
                        .iter_mut()
                        .find(|i| i.id == PanelItemId::Plugin(instance.id))
                }) {
                    item.packing.expand = settings.expand;
                }
            }
        }
        next.validate()?;
        let changed = *self != next;
        *self = next;
        Ok(changed)
    }

    pub fn configure_item(
        &mut self,
        home: &str,
        id: &PanelItemId,
        packing: ItemPacking,
        enabled: bool,
    ) -> io::Result<()> {
        let mut next = self.clone();
        let panel = next
            .panels
            .get_mut(home)
            .ok_or_else(|| invalid("panel disappeared"))?;
        if panel.locked {
            return Err(invalid("panel item layout is locked"));
        }
        let item = panel
            .items
            .iter_mut()
            .find(|i| i.id == *id)
            .ok_or_else(|| invalid("panel item disappeared"))?;
        item.packing = packing;
        item.enabled = enabled;
        next.validate()?;
        *self = next;
        Ok(())
    }

    /// Moves preserve plugin and launcher instance IDs. Built-ins remain unique per panel.
    /// The caller commits all three validated records together with returned-error rollback.
    pub fn move_item(
        &mut self,
        panels: &mut PanelItems,
        plugins: &mut PanelPluginRegistry,
        source: &str,
        target: &str,
        id: &PanelItemId,
        before: Option<&PanelItemId>,
    ) -> io::Result<()> {
        let mut next = self.clone();
        let mut next_panels = panels.clone();
        let mut next_plugins = plugins.clone();
        if source == target && before == Some(id) {
            return Ok(());
        }
        if next.panels.get(source).is_none_or(|p| p.locked)
            || next.panels.get(target).is_none_or(|p| p.locked)
        {
            return Err(invalid("panel item layout is locked or unavailable"));
        }
        let source_index = next.panels[source]
            .items
            .iter()
            .position(|i| i.id == *id)
            .ok_or_else(|| invalid("source item disappeared"))?;
        let mut item = next
            .panels
            .get_mut(source)
            .unwrap()
            .items
            .remove(source_index);
        if !item.enabled {
            return Err(invalid("disabled item cannot be dragged"));
        }
        if source != target {
            match id {
                PanelItemId::Builtin(_) => {
                    let panel = next.panels.get_mut(source).unwrap();
                    let mut disabled = item.clone();
                    disabled.enabled = false;
                    panel.items.insert(source_index, disabled);
                    let target_panel = next.panels.get_mut(target).unwrap();
                    let index = target_panel
                        .items
                        .iter()
                        .position(|i| i.id == *id)
                        .ok_or_else(|| invalid("target built-in missing"))?;
                    if target_panel.items[index].enabled {
                        return Err(invalid(
                            "that built-in is already present on the destination panel",
                        ));
                    }
                    target_panel.items.remove(index);
                }
                PanelItemId::Plugin(id) => {
                    next_plugins
                        .instances
                        .iter_mut()
                        .find(|p| p.id == *id && p.output == source)
                        .ok_or_else(|| invalid("provider changed during move"))?
                        .output = target.into();
                }
                PanelItemId::Launcher(id) => {
                    let source_panel = next.panels.get_mut(source).unwrap();
                    let index = source_panel
                        .launchers
                        .iter()
                        .position(|l| l.id == *id)
                        .ok_or_else(|| invalid("launcher binding disappeared"))?;
                    let binding = source_panel.launchers.remove(index);
                    let settings = source_panel.launcher_settings.remove(id);
                    let owner = next_panels
                        .panel_mut(source)
                        .ok_or_else(|| invalid("source panel missing"))?;
                    if owner.launchers.get(index) != Some(&binding.desktop_id) {
                        return Err(invalid("launcher membership changed"));
                    }
                    owner.launchers.remove(index);
                    let target_panel = next.panels.get_mut(target).unwrap();
                    let at = before
                        .and_then(|before| {
                            target_panel
                                .launchers
                                .iter()
                                .position(|l| PanelItemId::Launcher(l.id) == *before)
                        })
                        .unwrap_or(target_panel.launchers.len());
                    target_panel.launchers.insert(at, binding.clone());
                    if let Some(settings) = settings {
                        target_panel.launcher_settings.insert(*id, settings);
                    }
                    next_panels
                        .panel_mut(target)
                        .ok_or_else(|| invalid("target panel missing"))?
                        .launchers
                        .insert(at, binding.desktop_id);
                }
            }
        }
        let panel = next.panels.get_mut(target).unwrap();
        let index = match before {
            Some(before) => panel
                .items
                .iter()
                .position(|i| i.id == *before)
                .ok_or_else(|| invalid("drop target disappeared"))?,
            None => panel.items.len(),
        };
        item.enabled = true;
        panel.items.insert(index, item);
        // Mirror relative service order so synchronization preserves complete-bar moves.
        for home in [source, target] {
            let panel = next.panels.get_mut(home).unwrap();
            let order: Vec<_> = panel
                .items
                .iter()
                .filter_map(|i| {
                    if let PanelItemId::Launcher(id) = i.id {
                        Some(id)
                    } else {
                        None
                    }
                })
                .collect();
            panel.launchers.sort_by_key(|l| {
                order
                    .iter()
                    .position(|id| *id == l.id)
                    .unwrap_or(usize::MAX)
            });
            next_panels
                .panel_mut(home)
                .ok_or_else(|| invalid("panel disappeared"))?
                .launchers = panel
                .launchers
                .iter()
                .map(|l| l.desktop_id.clone())
                .collect();
            let mut ordered = panel
                .items
                .iter()
                .filter_map(|item| {
                    if let PanelItemId::Plugin(id) = item.id {
                        next_plugins.instances.iter().find(|p| p.id == id).cloned()
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .into_iter();
            for instance in next_plugins
                .instances
                .iter_mut()
                .filter(|p| p.output == home)
            {
                *instance = ordered
                    .next()
                    .ok_or_else(|| invalid("provider membership changed"))?;
            }
            if ordered.next().is_some() {
                return Err(invalid("provider membership changed"));
            }
        }
        next.validate()?;
        next_panels.validate().map_err(io::Error::other)?;
        *self = next;
        *panels = next_panels;
        *plugins = next_plugins;
        Ok(())
    }
}

fn reconcile_item_slots(items: &mut [PanelItem], order: &[PanelItemId]) {
    let mut ordered = order
        .iter()
        .filter_map(|id| items.iter().find(|item| item.id == *id).cloned())
        .collect::<Vec<_>>()
        .into_iter();
    for item in items.iter_mut().filter(|item| order.contains(&item.id)) {
        if let Some(next) = ordered.next() {
            *item = next;
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ItemCell {
    pub major: u32,
    pub cross: u32,
    pub span: u32,
}

pub fn pack_items(items: &[PanelItem], rows: u32) -> io::Result<Vec<ItemCell>> {
    if !(1..=crate::desktop_panel::layout::MAX_ROWS).contains(&rows) {
        return Err(invalid("panel row count"));
    }
    let mut major = 0;
    let mut cross = 0;
    let mut result = Vec::new();
    for item in items {
        let span = if item.packing.row_span == 0 {
            rows
        } else {
            item.packing.row_span.min(rows)
        };
        if cross + span > rows {
            major += 1;
            cross = 0;
        }
        result.push(ItemCell { major, cross, span });
        cross += span;
        if cross == rows {
            major += 1;
            cross = 0;
        }
    }
    Ok(result)
}

#[derive(Clone, Debug)]
pub struct ItemBounds {
    pub id: PanelItemId,
    pub bounds: PixelRect,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DropPosition {
    pub before: Option<PanelItemId>,
    pub marker: PixelRect,
}

pub fn drop_position(
    items: &[ItemBounds],
    x: i64,
    y: i64,
    horizontal: bool,
    viewport: PixelRect,
) -> io::Result<DropPosition> {
    let point = if horizontal { x } else { y };
    let distance = |b: PixelRect| {
        let dx = if x < b.x() {
            b.x() - x
        } else if x >= b.right() {
            x - b.right() + 1
        } else {
            0
        };
        let dy = if y < b.y() {
            b.y() - y
        } else if y >= b.bottom() {
            y - b.bottom() + 1
        } else {
            0
        };
        dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
    };
    let (before, edge, cross, cross_size) = if let Some((index, item)) = items
        .iter()
        .enumerate()
        .filter(|(_, i)| i.bounds.intersection(viewport).is_some())
        .min_by_key(|(_, i)| distance(i.bounds))
    {
        let b = item.bounds;
        let start = if horizontal { b.x() } else { b.y() };
        let size = if horizontal { b.width() } else { b.height() };
        let first = point < start + i64::from(size) / 2;
        let before = if first {
            Some(item.id.clone())
        } else {
            items.get(index + 1).map(|i| i.id.clone())
        };
        (
            before,
            if first {
                start
            } else {
                start + i64::from(size)
            },
            if horizontal { b.y() } else { b.x() },
            if horizontal { b.height() } else { b.width() },
        )
    } else {
        (
            None,
            if horizontal {
                viewport.x()
            } else {
                viewport.y()
            },
            if horizontal {
                viewport.y()
            } else {
                viewport.x()
            },
            if horizontal {
                viewport.height()
            } else {
                viewport.width()
            },
        )
    };
    const MARKER_PIXELS: u32 = 2;
    if viewport.is_empty() {
        return Err(invalid("empty drop viewport"));
    }
    let major_start = if horizontal {
        viewport.x()
    } else {
        viewport.y()
    };
    let major_size = if horizontal {
        viewport.width()
    } else {
        viewport.height()
    };
    let marker_size = MARKER_PIXELS.min(major_size);
    let edge = edge.clamp(
        major_start,
        major_start + i64::from(major_size - marker_size),
    );
    let cross_start = if horizontal {
        viewport.y()
    } else {
        viewport.x()
    };
    let cross_extent = if horizontal {
        viewport.height()
    } else {
        viewport.width()
    };
    let cross = cross.clamp(cross_start, cross_start + i64::from(cross_extent - 1));
    let cross_size = cross_size
        .max(1)
        .min((cross_start + i64::from(cross_extent) - cross) as u32);
    let marker = if horizontal {
        PixelRect::new(edge, cross, marker_size, cross_size)
    } else {
        PixelRect::new(cross, edge, cross_size, marker_size)
    }
    .map_err(io::Error::other)?;
    Ok(DropPosition { before, marker })
}

pub fn commit_customization(
    config: &Path,
    original: &PanelCustomizationStore,
    updated: &PanelCustomizationStore,
    original_panels: &PanelItems,
    updated_panels: &PanelItems,
    original_plugins: &PanelPluginRegistry,
    updated_plugins: &PanelPluginRegistry,
) -> io::Result<()> {
    let paths = [
        PanelCustomizationStore::path_for(config),
        PanelItems::path_for(config),
        PanelPluginRegistry::path_for(config),
    ];
    let matches_original = || -> io::Result<bool> {
        Ok(PanelCustomizationStore::load(&paths[0])? == *original
            && PanelItems::load(&paths[1]).map_err(io::Error::other)? == *original_panels
            && PanelPluginRegistry::load(&paths[2])? == *original_plugins)
    };
    if !matches_original()? {
        return Err(invalid(
            "panel items changed during the edit; reopen or retry",
        ));
    }
    let stage = PreparedRecords::new()?;
    updated.save(&stage.directory.join("custom.json"))?;
    updated_panels
        .save(&stage.directory.join("panel.json"))
        .map_err(io::Error::other)?;
    updated_plugins.save(&stage.directory.join("plugins.json"))?;
    let prepared = [
        std::fs::read(stage.directory.join("custom.json"))?,
        std::fs::read(stage.directory.join("panel.json"))?,
        std::fs::read(stage.directory.join("plugins.json"))?,
    ];
    let backups: Vec<_> = paths
        .iter()
        .map(|path| read_optional(path))
        .collect::<io::Result<_>>()?;
    if !matches_original()? {
        return Err(invalid("panel items changed while preparing the edit"));
    }
    PanelCustomizationStore::backup_before_upgrade(&paths[0])?;
    PanelItems::backup_before_upgrade(&paths[1])?;
    PanelPluginRegistry::backup_before_upgrade(&paths[2])?;
    publish_records(
        &[paths[1].clone(), paths[2].clone(), paths[0].clone()],
        &[backups[1].clone(), backups[2].clone(), backups[0].clone()],
        &[
            prepared[1].clone(),
            prepared[2].clone(),
            prepared[0].clone(),
        ],
    )
}

/// Publish prevalidated records in caller-specified order, rejecting observed concurrent edits.
/// Returned failures restore only attempted writes still matching this publication. Cross-file
/// crash atomicity and filesystem compare-and-swap are unavailable.
pub fn publish_records(
    paths: &[PathBuf],
    backups: &[Option<Vec<u8>>],
    prepared: &[Vec<u8>],
) -> io::Result<()> {
    if paths.len() != backups.len() || paths.len() != prepared.len() {
        return Err(invalid("record publication shape"));
    }
    let mut attempted = Vec::new();
    let publish = (|| -> io::Result<()> {
        for index in 0..paths.len() {
            if read_optional(&paths[index])? != backups[index] {
                return Err(invalid("panel record changed before publication"));
            }
            if backups[index].as_deref() == Some(prepared[index].as_slice()) {
                continue;
            }
            attempted.push(index);
            replace_private_file(&paths[index], &prepared[index]).map_err(io::Error::other)?;
        }
        Ok(())
    })();
    if let Err(error) = publish {
        let mut conflicts = Vec::new();
        for index in attempted.into_iter().rev() {
            let current = match read_optional(&paths[index]) {
                Ok(value) => value,
                Err(e) => {
                    conflicts.push(format!("{}: {e}", paths[index].display()));
                    continue;
                }
            };
            if current == backups[index] {
                continue;
            }
            if current.as_deref() != Some(prepared[index].as_slice()) {
                conflicts.push(format!(
                    "{} changed independently; left untouched",
                    paths[index].display()
                ));
                continue;
            }
            let restored = match &backups[index] {
                Some(bytes) => replace_private_file(&paths[index], bytes).map_err(io::Error::other),
                None => std::fs::remove_file(&paths[index]),
            };
            if let Err(e) = restored {
                conflicts.push(format!("{}: {e}", paths[index].display()));
            }
        }
        return Err(io::Error::other(if conflicts.is_empty() {
            format!("Panel edit failed and published records were restored: {error}")
        } else {
            format!(
                "Panel edit failed: {error}. Rollback is uncertain: {}",
                conflicts.join("; ")
            )
        }));
    }
    Ok(())
}

struct PreparedRecords {
    directory: PathBuf,
}

impl PreparedRecords {
    fn new() -> io::Result<Self> {
        const MAX_ATTEMPTS: usize = 16;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        for attempt in 0..MAX_ATTEMPTS {
            let directory = std::env::temp_dir().join(format!(
                "hexface-panel-edit-{}-{stamp}-{attempt}",
                std::process::id()
            ));
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&directory) {
                Ok(()) => return Ok(Self { directory }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "panel edit staging capacity",
        ))
    }
}

impl Drop for PreparedRecords {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn fields(v: &Value, expected: &[&str]) -> io::Result<()> {
    if v.as_object()
        .is_none_or(|o| o.len() != expected.len() || expected.iter().any(|k| !o.contains_key(*k)))
    {
        Err(invalid("panel customization fields"))
    } else {
        Ok(())
    }
}

fn string(v: &Value, key: &str) -> io::Result<String> {
    v[key]
        .as_str()
        .filter(|s| s.len() <= MAX_NAME_BYTES && !s.chars().any(char::is_control))
        .map(str::to_owned)
        .ok_or_else(|| invalid("panel customization string"))
}

fn number(v: &Value, key: &str) -> io::Result<u64> {
    v[key]
        .as_u64()
        .filter(|n| *n <= MAX_LAUNCHER_ID + 1)
        .ok_or_else(|| invalid("panel customization number"))
}

fn boolean(v: &Value, key: &str) -> io::Result<bool> {
    v[key]
        .as_bool()
        .ok_or_else(|| invalid("panel customization boolean"))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
