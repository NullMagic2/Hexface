//! Module: hexface.panel_tray
//! Purpose: Own StatusNotifier watcher/host policy and decode bounded item/menu snapshots.
//! Created: 2026-12-07
//! Architecture: One reconnecting D-Bus worker owns registration and asynchronous foreign calls.
//! Immutable snapshots cross into native UI; action commands pin unique owners and object paths.

use crate::desktop_bus::{BusMessage, BusMessageKind, BusValue, DesktopBusConnection};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";
pub const WATCHERS: [&str; 2] = [
    "org.kde.StatusNotifierWatcher",
    "org.freedesktop.StatusNotifierWatcher",
];
pub const ITEM_PATH: &str = "/StatusNotifierItem";
pub const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";
pub const MENU_INTERFACE: &str = "com.canonical.dbusmenu";
pub const MAX_ITEMS: usize = 64;
pub const MAX_PIXMAP_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_PIXMAP_EDGE: u32 = 512;
pub const MAX_MENU_NODES: usize = 512;
const MAX_TEXT: usize = 4096;
const MAX_MENU_DEPTH: usize = 12;
const MAX_PIXMAPS: usize = 8;
/// Icon files of a program lie in its folder, or as deep as a theme sorts them: by theme, size
/// and purpose.
const ICON_TYPES: [&str; 2] = ["svg", "png"];
use hexface_core::dbus::{DO_NOT_QUEUE, PRIMARY_OWNER, PROPERTIES, SERVICE as BUS};
const ICON_DEPTH: usize = 3;
const MAX_FOLDERS: usize = 64;
const POLL: Duration = Duration::from_millis(50);
const REQUEST_TIMEOUT: Duration = Duration::from_millis(250);
/// Programs tell of their changes. This is for those that forget to.
const REFRESH: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(1);
const CHANNELS: usize = 4;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct ItemKey {
    pub owner: String,
    pub path: String,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pixmap {
    pub width: u32,
    pub height: u32,
    pub argb: Arc<[u8]>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MenuEntry {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub visible: bool,
    pub separator: bool,
    pub toggle: Option<bool>,
    pub icon: String,
    pub children: Vec<MenuEntry>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NotifierItem {
    pub key: ItemKey,
    pub service: String,
    pub title: String,
    pub status: String,
    pub icon: String,
    pub pixmaps: Vec<Pixmap>,
    pub attention_icon: String,
    pub attention_pixmaps: Vec<Pixmap>,
    pub overlay_icon: String,
    pub overlay_pixmaps: Vec<Pixmap>,
    pub tooltip: String,
    pub item_is_menu: bool,
    /// The program refused to be activated, and showed its menu instead.
    pub menu_only: bool,
    /// Where the program keeps icons of its own.
    pub icon_path: String,
    pub menu_path: Option<String>,
    pub menu: Option<Arc<MenuEntry>>,
    pub menu_revision: u32,
    pub menu_generation: u64,
}
/// The file of an icon: its name may be a whole path, or belong to a folder of the program.
pub fn icon_file(name: &str, folder: &str) -> Option<PathBuf> {
    if Path::new(name).is_absolute() {
        return Some(name.into());
    }
    let root = Path::new(folder);
    if !root.is_absolute() || name.is_empty() || name.contains('/') {
        return None;
    }
    let names = ICON_TYPES.map(|kind| format!("{name}.{kind}"));
    let mut folders = vec![root.to_owned()];
    // The largest picture is in the folder with the largest size, below that of the theme.
    let mut best = None;
    for depth in 0..=ICON_DEPTH {
        for folder in &folders {
            let size = folder
                .ancestors()
                .filter_map(|part| part.file_name()?.to_str()?.split('x').next()?.parse().ok())
                .next()
                .unwrap_or(0u32);
            let files = names.iter().map(|name| folder.join(name));
            let file = files.into_iter().find(|file| file.is_file());
            if let Some(file) = file
                && best.as_ref().is_none_or(|(known, _)| *known < size)
            {
                best = Some((size, file));
            }
        }
        if depth == ICON_DEPTH || best.is_some() && depth == 0 {
            break;
        }
        let read = folders.iter().filter_map(|folder| folder.read_dir().ok());
        let entries = read.flat_map(|entries| entries.flatten());
        let below = entries.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()));
        folders = below.map(|entry| entry.path()).take(MAX_FOLDERS).collect();
    }
    best.map(|(_, file)| file)
}

impl NotifierItem {
    fn new(key: ItemKey, service: String) -> Self {
        Self {
            key,
            service,
            title: String::new(),
            status: "Active".into(),
            icon: String::new(),
            pixmaps: Vec::new(),
            attention_icon: String::new(),
            attention_pixmaps: Vec::new(),
            overlay_icon: String::new(),
            overlay_pixmaps: Vec::new(),
            tooltip: String::new(),
            item_is_menu: false,
            menu_only: false,
            icon_path: String::new(),
            menu_path: None,
            menu: None,
            menu_revision: 0,
            menu_generation: 0,
        }
    }
    pub fn apply_properties(&mut self, value: &BusValue) -> io::Result<()> {
        let props = dictionary(value)?;
        self.title = string_property(&props, "Title")?;
        let status = string_property(&props, "Status")?;
        if !matches!(status.as_str(), "Active" | "Passive" | "NeedsAttention") {
            return Err(invalid("invalid StatusNotifier status"));
        }
        self.status = status;
        self.icon = string_property(&props, "IconName")?;
        self.attention_icon = string_property(&props, "AttentionIconName")?;
        self.icon_path = string_property(&props, "IconThemePath")?;
        self.overlay_icon = string_property(&props, "OverlayIconName")?;
        self.pixmaps = props
            .get("IconPixmap")
            .map(|v| decode_pixmaps(v))
            .transpose()?
            .unwrap_or_default();
        self.attention_pixmaps = props
            .get("AttentionIconPixmap")
            .map(|v| decode_pixmaps(v))
            .transpose()?
            .unwrap_or_default();
        self.overlay_pixmaps = props
            .get("OverlayIconPixmap")
            .map(|v| decode_pixmaps(v))
            .transpose()?
            .unwrap_or_default();
        self.item_is_menu = match props.get("ItemIsMenu") {
            Some(BusValue::Bool(v)) => *v,
            None => false,
            _ => return Err(invalid("ItemIsMenu type")),
        };
        let menu = match props.get("Menu") {
            Some(BusValue::ObjectPath(p)) if p != "/" => Some(p.clone()),
            Some(BusValue::ObjectPath(_)) | None => None,
            _ => return Err(invalid("Menu path type")),
        };
        if self.menu_path != menu {
            self.menu = None;
        }
        self.menu_path = menu;
        self.tooltip = if let Some(BusValue::Struct(v)) = props.get("ToolTip") {
            if let [
                BusValue::String(_),
                _,
                BusValue::String(title),
                BusValue::String(body),
            ] = v.as_slice()
            {
                bounded_text(&format!("{title}\n{body}"))?
            } else {
                return Err(invalid("ToolTip signature"));
            }
        } else {
            self.title.clone()
        };
        Ok(())
    }
    /// Whether the program wants its icon to be seen.
    pub fn shown(&self) -> bool {
        self.status != "Passive"
    }

    /// The file with the icon, for a program that brings its own.
    pub fn icon_file(&self) -> Option<PathBuf> {
        icon_file(self.display_icon().0, &self.icon_path)
    }

    pub fn display_icon(&self) -> (&str, &[Pixmap]) {
        if self.status == "NeedsAttention"
            && (!self.attention_icon.is_empty() || !self.attention_pixmaps.is_empty())
        {
            (&self.attention_icon, &self.attention_pixmaps)
        } else {
            (&self.icon, &self.pixmaps)
        }
    }
}

pub fn decode_pixmaps(value: &BusValue) -> io::Result<Vec<Pixmap>> {
    let BusValue::Array {
        element_signature,
        values,
    } = value
    else {
        return Err(invalid("pixmap array"));
    };
    if element_signature != "(iiay)" || values.len() > MAX_PIXMAPS {
        return Err(invalid("pixmap signature/count"));
    }
    let mut total = 0usize;
    let mut result = Vec::new();
    for v in values {
        let BusValue::Struct(v) = v else {
            return Err(invalid("pixmap structure"));
        };
        let [BusValue::I32(width), BusValue::I32(height), bytes] = v.as_slice() else {
            return Err(invalid("pixmap fields"));
        };
        if *width <= 0
            || *height <= 0
            || *width as u32 > MAX_PIXMAP_EDGE
            || *height as u32 > MAX_PIXMAP_EDGE
        {
            return Err(invalid("pixmap dimensions"));
        }
        let bytes = byte_array(bytes)?;
        let expected = *width as usize * *height as usize * CHANNELS;
        total = total.saturating_add(bytes.len());
        if bytes.len() != expected || total > MAX_PIXMAP_BYTES {
            return Err(invalid("pixmap byte bound"));
        }
        result.push(Pixmap {
            width: *width as u32,
            height: *height as u32,
            argb: bytes.into(),
        });
    }
    Ok(result)
}
pub fn decode_menu(value: &BusValue) -> io::Result<MenuEntry> {
    fn node(
        value: &BusValue,
        depth: usize,
        count: &mut usize,
        ids: &mut BTreeSet<i32>,
    ) -> io::Result<MenuEntry> {
        *count += 1;
        if depth > MAX_MENU_DEPTH || *count > MAX_MENU_NODES {
            return Err(invalid("menu bounds"));
        }
        let value = unvariant(value);
        let BusValue::Struct(fields) = value else {
            return Err(invalid("menu structure"));
        };
        let [
            BusValue::I32(id),
            properties,
            BusValue::Array {
                element_signature,
                values,
            },
        ] = fields.as_slice()
        else {
            return Err(invalid("menu layout signature"));
        };
        if element_signature != "v" || !ids.insert(*id) {
            return Err(invalid("menu children/duplicate id"));
        }
        let props = dictionary(properties)?;
        let bool_prop = |key: &str, default| match props.get(key) {
            None => Ok(default),
            Some(BusValue::Bool(b)) => Ok(*b),
            _ => Err(invalid("menu bool property")),
        };
        let label = string_property(&props, "label")?
            .replace("__", "\0")
            .replace('_', "")
            .replace('\0', "_");
        let kind = string_property(&props, "type")?;
        let toggle = match props.get("toggle-state") {
            Some(BusValue::I32(v)) if (-1..=1).contains(v) => Some(*v == 1),
            None => None,
            _ => return Err(invalid("menu toggle state")),
        };
        let mut children = Vec::new();
        for child in values {
            children.push(node(child, depth + 1, count, ids)?);
        }
        Ok(MenuEntry {
            id: *id,
            label,
            enabled: bool_prop("enabled", true)?,
            visible: bool_prop("visible", true)?,
            separator: kind == "separator",
            toggle,
            icon: string_property(&props, "icon-name")?,
            children,
        })
    }
    node(value, 0, &mut 0, &mut BTreeSet::new())
}
pub fn dictionary(value: &BusValue) -> io::Result<BTreeMap<String, BusValue>> {
    let BusValue::Array {
        element_signature,
        values,
    } = unvariant(value)
    else {
        return Err(invalid("property dictionary"));
    };
    if element_signature != "{sv}" || values.len() > MAX_MENU_NODES {
        return Err(invalid("dictionary bounds"));
    }
    let mut result = BTreeMap::new();
    for pair in values {
        let BusValue::DictEntry(k, v) = pair else {
            return Err(invalid("dictionary entry"));
        };
        let BusValue::String(k) = k.as_ref() else {
            return Err(invalid("dictionary key"));
        };
        bounded_text(k)?;
        if result.insert(k.clone(), unvariant(v).clone()).is_some() {
            return Err(invalid("duplicate dictionary property"));
        }
    }
    Ok(result)
}
fn string_property(props: &BTreeMap<String, BusValue>, key: &str) -> io::Result<String> {
    match props.get(key) {
        None => Ok(String::new()),
        Some(BusValue::String(v)) => bounded_text(v),
        _ => Err(invalid("string property")),
    }
}
fn bounded_text(value: &str) -> io::Result<String> {
    if value.len() > MAX_TEXT || value.contains('\0') {
        Err(invalid("tray text bound"))
    } else {
        Ok(value.into())
    }
}
fn byte_array(value: &BusValue) -> io::Result<Vec<u8>> {
    if let BusValue::ByteArray(bytes) = value {
        if bytes.len() > MAX_PIXMAP_BYTES {
            return Err(invalid("byte array limit"));
        }
        return Ok(bytes.clone());
    }
    let BusValue::Array {
        element_signature,
        values,
    } = value
    else {
        return Err(invalid("byte array"));
    };
    if element_signature != "y" || values.len() > MAX_PIXMAP_BYTES {
        return Err(invalid("byte array limit"));
    }
    values
        .iter()
        .map(|v| match v {
            BusValue::Byte(b) => Ok(*b),
            _ => Err(invalid("byte array value")),
        })
        .collect()
}
fn unvariant(value: &BusValue) -> &BusValue {
    if let BusValue::Variant(v) = value {
        v.as_ref()
    } else {
        value
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TraySnapshot {
    pub generation: u64,
    pub connected: bool,
    pub owns_watcher: bool,
    pub watcher_owner: Option<String>,
    pub items: Vec<NotifierItem>,
    pub error: Option<String>,
}
#[derive(Clone, Debug)]
pub enum TrayAction {
    Activate(i32, i32),
    Secondary(i32, i32),
    Context(i32, i32),
    Scroll(i32, bool),
    Menu,
    MenuEvent(i32, u32),
}
enum Command {
    Action(ItemKey, TrayAction),
    Stop,
}
pub struct StatusNotifierHost {
    sender: mpsc::SyncSender<Command>,
    snapshot: Arc<Mutex<TraySnapshot>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl StatusNotifierHost {
    pub fn connect(address: Option<String>) -> io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel(MAX_ITEMS);
        let snapshot = Arc::new(Mutex::new(TraySnapshot::default()));
        let shared = snapshot.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::Builder::new()
            .name("hexface-status-tray".into())
            .spawn(move || {
                let mut generation = 0;
                while !stopping.load(Ordering::Relaxed) {
                    generation += 1;
                    let result = (|| -> io::Result<()> {
                        let bus = match &address {
                            Some(a) => DesktopBusConnection::connect_address(a),
                            None => DesktopBusConnection::connect_session(),
                        }
                        .map_err(io::Error::other)?;
                        Watcher::new(bus, generation)?.run(&receiver, &shared, &stopping)
                    })();
                    if let Err(error) = result {
                        let mut s = shared.lock().unwrap();
                        *s = TraySnapshot {
                            generation,
                            error: Some(error.to_string()),
                            ..Default::default()
                        };
                    }
                    if !stopping.load(Ordering::Relaxed) {
                        std::thread::sleep(RETRY);
                    }
                }
            })?;
        Ok(Self {
            sender,
            snapshot,
            stop,
            thread: Some(thread),
        })
    }
    pub fn snapshot(&self) -> TraySnapshot {
        self.snapshot.lock().unwrap().clone()
    }
    pub fn action(&self, key: ItemKey, action: TrayAction) -> io::Result<()> {
        self.sender
            .try_send(Command::Action(key, action))
            .map_err(|_| invalid("tray command queue full"))
    }
}
impl Drop for StatusNotifierHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.sender.try_send(Command::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Clone)]
enum PendingKind {
    Item(ItemKey),
    Menu(ItemKey),
    Activate(ItemKey),
    ExternalItems,
}
struct Pending {
    kind: PendingKind,
    owner: String,
    deadline: Instant,
}
struct Watcher {
    bus: DesktopBusConnection,
    generation: u64,
    owned: bool,
    external: Option<String>,
    items: BTreeMap<ItemKey, NotifierItem>,
    fd_items: BTreeSet<ItemKey>,
    hosts: BTreeMap<String, String>,
    pending: BTreeMap<u32, Pending>,
    last_refresh: Instant,
    dirty: bool,
    error: Option<String>,
}
impl Watcher {
    fn new(mut bus: DesktopBusConnection, generation: u64) -> io::Result<Self> {
        bus.add_match("type='signal',interface='org.freedesktop.DBus',member='NameOwnerChanged'")
            .map_err(io::Error::other)?;
        bus.add_match("type='signal',interface='org.kde.StatusNotifierItem'")
            .map_err(io::Error::other)?;
        bus.add_match("type='signal',interface='org.freedesktop.StatusNotifierItem'")
            .map_err(io::Error::other)?;
        bus.add_match(
            "type='signal',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged'",
        )
        .map_err(io::Error::other)?;
        bus.add_match("type='signal',interface='com.canonical.dbusmenu'")
            .map_err(io::Error::other)?;
        let owned = bus
            .request_name(WATCHERS[0], DO_NOT_QUEUE)
            .map_err(io::Error::other)?
            == PRIMARY_OWNER;
        if owned {
            let _ = bus.request_name(WATCHERS[1], DO_NOT_QUEUE);
        }
        let own = bus.unique_name().to_owned();
        let mut this = Self {
            bus,
            generation,
            owned,
            external: None,
            items: BTreeMap::new(),
            fd_items: BTreeSet::new(),
            hosts: BTreeMap::from([(own.clone(), own)]),
            pending: BTreeMap::new(),
            last_refresh: Instant::now() - REFRESH,
            dirty: true,
            error: None,
        };
        if !owned {
            this.external = this.bus.get_name_owner(WATCHERS[0]).ok();
            this.register_external()?;
        }
        Ok(this)
    }
    fn register_external(&mut self) -> io::Result<()> {
        if let Some(owner) = self.external.clone() {
            self.bus
                .add_match(&format!(
                    "type='signal',sender='{owner}',path='{WATCHER_PATH}'"
                ))
                .map_err(io::Error::other)?;
            let mut message = call(
                &owner,
                WATCHER_PATH,
                WATCHERS[0],
                "RegisterStatusNotifierHost",
                vec![BusValue::String(self.bus.unique_name().into())],
            );
            message.flags = 1;
            self.bus.send(message).map_err(io::Error::other)?;
            self.query_external()?;
        }
        Ok(())
    }
    fn query_external(&mut self) -> io::Result<()> {
        if let Some(owner) = self.external.clone() {
            self.query(
                &owner,
                WATCHER_PATH,
                PROPERTIES,
                "Get",
                vec![
                    BusValue::String(WATCHERS[0].into()),
                    BusValue::String("RegisteredStatusNotifierItems".into()),
                ],
                PendingKind::ExternalItems,
            )?;
        }
        Ok(())
    }
    fn query(
        &mut self,
        owner: &str,
        path: &str,
        interface: &str,
        member: &str,
        body: Vec<BusValue>,
        kind: PendingKind,
    ) -> io::Result<()> {
        if self.pending.len() >= MAX_ITEMS * 3 {
            return Ok(());
        }
        if self.pending.values().any(|p| match (&p.kind, &kind) {
            (PendingKind::Item(a), PendingKind::Item(b))
            | (PendingKind::Menu(a), PendingKind::Menu(b)) => a == b,
            (PendingKind::ExternalItems, PendingKind::ExternalItems) => true,
            _ => false,
        }) {
            return Ok(());
        }
        let serial = self
            .bus
            .send(call(owner, path, interface, member, body))
            .map_err(io::Error::other)?;
        self.pending.insert(
            serial,
            Pending {
                kind,
                owner: owner.into(),
                deadline: Instant::now() + REQUEST_TIMEOUT,
            },
        );
        Ok(())
    }
    fn query_item(&mut self, key: &ItemKey) -> io::Result<()> {
        self.query(
            &key.owner,
            &key.path,
            PROPERTIES,
            "GetAll",
            vec![BusValue::String(
                if self.fd_items.contains(key) {
                    "org.freedesktop.StatusNotifierItem"
                } else {
                    ITEM_INTERFACE
                }
                .into(),
            )],
            PendingKind::Item(key.clone()),
        )
    }
    fn query_menu(&mut self, key: &ItemKey) -> io::Result<()> {
        let Some(path) = self.items.get(key).and_then(|i| i.menu_path.clone()) else {
            return Ok(());
        };
        self.query(
            &key.owner,
            &path,
            MENU_INTERFACE,
            "GetLayout",
            vec![
                BusValue::I32(0),
                BusValue::I32(-1),
                BusValue::Array {
                    element_signature: "s".into(),
                    values: Vec::new(),
                },
            ],
            PendingKind::Menu(key.clone()),
        )
    }
    fn resolve(&mut self, service: &str, sender: &str) -> io::Result<(ItemKey, String)> {
        bounded_text(service)?;
        let (name, path) = if service.starts_with('/') {
            (sender, service)
        } else {
            (service, ITEM_PATH)
        };
        if path.len() > MAX_TEXT
            || !(path == "/"
                || path.strip_prefix('/').is_some_and(|p| {
                    p.split('/').all(|s| {
                        !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    })
                }))
        {
            return Err(invalid("tray item path"));
        }
        let owner = self.bus.get_name_owner(name).map_err(io::Error::other)?;
        if owner != sender {
            return Err(invalid("registration is not owned by its sender"));
        }
        Ok((
            ItemKey {
                owner,
                path: path.into(),
            },
            format!("{name}{path}"),
        ))
    }
    fn register_item(&mut self, service: &str, sender: &str) -> io::Result<()> {
        let (key, canonical) = self.resolve(service, sender)?;
        if self.items.contains_key(&key) {
            return Ok(());
        }
        if self.items.len() >= MAX_ITEMS {
            return Err(invalid("tray item capacity"));
        }
        self.items.insert(
            key.clone(),
            NotifierItem::new(key.clone(), canonical.clone()),
        );
        self.query_item(&key)?;
        self.signal(
            "StatusNotifierItemRegistered",
            vec![BusValue::String(canonical)],
        )?;
        self.dirty = true;
        Ok(())
    }
    fn signal(&mut self, member: &str, body: Vec<BusValue>) -> io::Result<()> {
        if self.owned {
            for interface in WATCHERS {
                let mut message = BusMessage::new(BusMessageKind::Signal, body.clone());
                message.path = Some(WATCHER_PATH.into());
                message.interface = Some(interface.into());
                message.member = Some(member.into());
                self.bus.send(message).map_err(io::Error::other)?;
            }
        }
        Ok(())
    }
    fn props(&self) -> Vec<(&str, BusValue)> {
        vec![
            (
                "RegisteredStatusNotifierItems",
                BusValue::Array {
                    element_signature: "s".into(),
                    values: self
                        .items
                        .values()
                        .map(|i| BusValue::String(i.service.clone()))
                        .collect(),
                },
            ),
            (
                "IsStatusNotifierHostRegistered",
                BusValue::Bool(!self.hosts.is_empty()),
            ),
            ("ProtocolVersion", BusValue::I32(0)),
        ]
    }
    fn method(&mut self, message: &BusMessage) -> io::Result<()> {
        let sender = message
            .sender
            .as_deref()
            .ok_or_else(|| invalid("bus request has no sender"))?;
        let result = (|| -> io::Result<Vec<BusValue>> {
            if message.path.as_deref() != Some(WATCHER_PATH) || !self.owned {
                return Err(invalid("unknown tray object"));
            }
            let interface = message.interface.as_deref().unwrap_or("");
            let member = message.member.as_deref().unwrap_or("");
            match (interface, member, message.body.as_slice()) {
                (i, "RegisterStatusNotifierItem", [BusValue::String(service)])
                    if WATCHERS.contains(&i) =>
                {
                    self.register_item(service, sender)?;
                    Ok(vec![])
                }
                (i, "RegisterStatusNotifierHost", [BusValue::String(service)])
                    if WATCHERS.contains(&i) =>
                {
                    let owner = self.bus.get_name_owner(service).map_err(io::Error::other)?;
                    if owner != sender || self.hosts.len() >= MAX_ITEMS {
                        return Err(invalid("invalid tray host"));
                    }
                    if self.hosts.insert(service.clone(), owner).is_none() {
                        self.signal("StatusNotifierHostRegistered", vec![])?;
                        self.dirty = true;
                    }
                    Ok(vec![])
                }
                (PROPERTIES, "Get", [BusValue::String(i), BusValue::String(name)])
                    if WATCHERS.contains(&i.as_str()) =>
                {
                    self.props()
                        .into_iter()
                        .find(|(n, _)| *n == name)
                        .map(|(_, v)| vec![BusValue::Variant(Box::new(v))])
                        .ok_or_else(|| invalid("unknown watcher property"))
                }
                (PROPERTIES, "GetAll", [BusValue::String(i)]) if WATCHERS.contains(&i.as_str()) => {
                    Ok(vec![dict(self.props())])
                }
                ("org.freedesktop.DBus.Introspectable", "Introspect", []) => {
                    Ok(vec![BusValue::String(WATCHER_XML.into())])
                }
                ("org.freedesktop.DBus.Peer", "Ping", []) => Ok(vec![]),
                _ => Err(invalid("unknown method or invalid arguments")),
            }
        })();
        if message.flags & 1 != 0 {
            return Ok(());
        }
        match result {
            Ok(body) => {
                self.bus.reply(message, body).map_err(io::Error::other)?;
            }
            Err(error) => {
                self.bus
                    .reply_error(
                        message,
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        vec![BusValue::String(error.to_string())],
                    )
                    .map_err(io::Error::other)?;
            }
        }
        Ok(())
    }
    fn action(&mut self, key: &ItemKey, action: TrayAction) -> io::Result<()> {
        let Some(item) = self.items.get(key) else {
            return Ok(());
        };
        let (path, interface, member, body) = match action {
            TrayAction::Activate(x, y) if !item.item_is_menu && !item.menu_only => (
                &key.path[..],
                ITEM_INTERFACE,
                "Activate",
                vec![BusValue::I32(x), BusValue::I32(y)],
            ),
            TrayAction::Secondary(x, y) => (
                &key.path[..],
                ITEM_INTERFACE,
                "SecondaryActivate",
                vec![BusValue::I32(x), BusValue::I32(y)],
            ),
            TrayAction::Scroll(delta, horizontal) => (
                &key.path[..],
                ITEM_INTERFACE,
                "Scroll",
                vec![
                    BusValue::I32(delta),
                    BusValue::String(if horizontal { "horizontal" } else { "vertical" }.into()),
                ],
            ),
            TrayAction::MenuEvent(id, time) => {
                fn has(root: &MenuEntry, id: i32) -> bool {
                    root.enabled
                        && root.visible
                        && (root.id == id || root.children.iter().any(|c| has(c, id)))
                }
                if item.menu.as_ref().is_none_or(|m| !has(m, id)) {
                    return Ok(());
                }
                let Some(path) = item.menu_path.as_deref() else {
                    return Ok(());
                };
                (
                    path,
                    MENU_INTERFACE,
                    "Event",
                    vec![
                        BusValue::I32(id),
                        BusValue::String("clicked".into()),
                        BusValue::Variant(Box::new(BusValue::I32(0))),
                        BusValue::U32(time),
                    ],
                )
            }
            TrayAction::Context(x, y) | TrayAction::Activate(x, y) => {
                if item.menu_path.is_some() {
                    return self.action(key, TrayAction::Menu);
                }
                (
                    &key.path[..],
                    ITEM_INTERFACE,
                    "ContextMenu",
                    vec![BusValue::I32(x), BusValue::I32(y)],
                )
            }
            TrayAction::Menu => {
                if let Some(path) = item.menu_path.clone() {
                    let mut about = call(
                        &key.owner,
                        &path,
                        MENU_INTERFACE,
                        "AboutToShow",
                        vec![BusValue::I32(0)],
                    );
                    about.flags = 1;
                    self.bus.send(about).map_err(io::Error::other)?;
                    self.query_menu(key)?;
                }
                return Ok(());
            }
        };
        let interface = if interface == ITEM_INTERFACE && self.fd_items.contains(key) {
            "org.freedesktop.StatusNotifierItem"
        } else {
            interface
        };
        if member == "Activate" && item.menu_path.is_some() {
            // Not every program knows this request. The others have only a menu.
            let (path, kind) = (path.to_owned(), PendingKind::Activate(key.clone()));
            return self.query(&key.owner, &path, interface, member, body, kind);
        }
        let mut message = call(&key.owner, path, interface, member, body);
        message.flags = 1;
        self.bus.send(message).map_err(io::Error::other)?;
        Ok(())
    }
    fn message(&mut self, message: BusMessage) -> io::Result<()> {
        if message.kind == BusMessageKind::MethodCall {
            return self.method(&message);
        }
        if matches!(
            message.kind,
            BusMessageKind::MethodReturn | BusMessageKind::Error
        ) {
            let Some(pending) = message.reply_serial.and_then(|s| self.pending.remove(&s)) else {
                return Ok(());
            };
            if message.sender.as_deref() != Some(pending.owner.as_str()) {
                return Ok(());
            }
            if message.kind == BusMessageKind::Error {
                if let PendingKind::Activate(key) = pending.kind {
                    if let Some(item) = self.items.get_mut(&key) {
                        item.menu_only = true;
                        self.action(&key, TrayAction::Menu)?;
                    }
                } else if let PendingKind::Item(key) = pending.kind {
                    if !self.fd_items.contains(&key) {
                        self.fd_items.insert(key.clone());
                        self.query_item(&key)?;
                    }
                }
                return Ok(());
            }
            match pending.kind {
                PendingKind::Item(key) => {
                    if let (Some(item), [properties]) =
                        (self.items.get_mut(&key), message.body.as_slice())
                    {
                        let mut next = item.clone();
                        match next.apply_properties(properties) {
                            Ok(()) => {
                                if self.error.take().is_some() {
                                    self.dirty = true;
                                }
                                if *item != next {
                                    *item = next;
                                    self.dirty = true;
                                }
                            }
                            Err(error) => {
                                self.error = Some(error.to_string());
                                self.dirty = true;
                            }
                        }
                    }
                }
                PendingKind::Menu(key) => {
                    if let (Some(item), [BusValue::U32(revision), value]) =
                        (self.items.get_mut(&key), message.body.as_slice())
                    {
                        match decode_menu(value) {
                            Ok(menu) => {
                                item.menu = Some(Arc::new(menu));
                                item.menu_revision = *revision;
                                item.menu_generation = item.menu_generation.wrapping_add(1);
                                self.dirty = true;
                            }
                            Err(error) => {
                                self.error = Some(error.to_string());
                                self.dirty = true;
                            }
                        }
                    }
                }
                PendingKind::Activate(_) => (),
                PendingKind::ExternalItems => {
                    if let [value] = message.body.as_slice() {
                        if let BusValue::Array { values, .. } = unvariant(value) {
                            let mut expected = BTreeSet::new();
                            for value in values.iter().take(MAX_ITEMS) {
                                let BusValue::String(service) = value else {
                                    continue;
                                };
                                let Some(index) = service.find('/') else {
                                    continue;
                                };
                                let (name, path) = service.split_at(index);
                                if let Ok(owner) = self.bus.get_name_owner(name) {
                                    let key = ItemKey {
                                        owner,
                                        path: path.into(),
                                    };
                                    expected.insert(key.clone());
                                    if !self.items.contains_key(&key) {
                                        self.items.insert(
                                            key.clone(),
                                            NotifierItem::new(key.clone(), service.clone()),
                                        );
                                        self.query_item(&key)?;
                                        self.dirty = true;
                                    }
                                }
                            }
                            self.items.retain(|key, _| expected.contains(key));
                            self.fd_items.retain(|key| self.items.contains_key(key));
                            self.dirty = true;
                        }
                    }
                }
            }
            return Ok(());
        }
        if message.kind != BusMessageKind::Signal {
            return Ok(());
        }
        if message.sender.as_deref() == Some(BUS)
            && message.interface.as_deref() == Some(BUS)
            && message.member.as_deref() == Some("NameOwnerChanged")
        {
            if let [
                BusValue::String(name),
                BusValue::String(old),
                BusValue::String(new),
            ] = message.body.as_slice()
            {
                if !old.is_empty() {
                    let removed = self
                        .items
                        .iter()
                        .filter(|(key, item)| {
                            key.owner == *old
                                && (name == old || item.service.starts_with(&format!("{name}/")))
                        })
                        .map(|(key, item)| (key.clone(), item.service.clone()))
                        .collect::<Vec<_>>();
                    for (key, service) in removed {
                        self.items.remove(&key);
                        self.fd_items.remove(&key);
                        self.signal(
                            "StatusNotifierItemUnregistered",
                            vec![BusValue::String(service)],
                        )?;
                        self.dirty = true;
                    }
                    let before = self.hosts.len();
                    self.hosts.retain(|service, owner| {
                        !(owner == old && (name == old || service == name))
                    });
                    if self.hosts.len() != before {
                        self.signal("StatusNotifierHostUnregistered", vec![])?;
                    }
                }
                if name == WATCHERS[0] {
                    let own = self.bus.unique_name().to_owned();
                    if new.is_empty() {
                        self.owned = self
                            .bus
                            .request_name(WATCHERS[0], DO_NOT_QUEUE)
                            .map_err(io::Error::other)?
                            == PRIMARY_OWNER;
                        if self.owned {
                            let _ = self.bus.request_name(WATCHERS[1], DO_NOT_QUEUE);
                            self.external = None;
                            self.hosts.insert(own.clone(), own);
                            self.signal("StatusNotifierHostRegistered", vec![])?;
                        }
                    } else if new != &own {
                        self.external = Some(new.clone());
                        self.owned = false;
                        self.register_external()?;
                    }
                    self.dirty = true;
                }
            }
            return Ok(());
        }
        if self.external.as_deref() == message.sender.as_deref()
            && message.path.as_deref() == Some(WATCHER_PATH)
        {
            self.query_external()?;
        }
        let keys = self
            .items
            .keys()
            .filter(|k| message.sender.as_deref() == Some(k.owner.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        for key in keys {
            if message.path.as_deref() == Some(key.path.as_str()) {
                self.query_item(&key)?;
            } else if self.items.get(&key).and_then(|i| i.menu_path.as_deref())
                == message.path.as_deref()
            {
                self.query_menu(&key)?;
            }
        }
        Ok(())
    }
    fn run(
        &mut self,
        commands: &mpsc::Receiver<Command>,
        shared: &Mutex<TraySnapshot>,
        stop: &AtomicBool,
    ) -> io::Result<()> {
        while !stop.load(Ordering::Relaxed) {
            for _ in 0..MAX_ITEMS {
                match commands.try_recv() {
                    Ok(Command::Stop) => return Ok(()),
                    Ok(Command::Action(key, action)) => self.action(&key, action)?,
                    Err(_) => break,
                }
            }
            self.pending.retain(|_, p| p.deadline > Instant::now());
            if self.last_refresh.elapsed() >= REFRESH {
                self.last_refresh = Instant::now();
                for key in self.items.keys().cloned().collect::<Vec<_>>() {
                    self.query_item(&key)?;
                }
                if !self.owned {
                    self.query_external()?;
                }
            }
            let mut messages = self.bus.take_pending();
            if let Some(message) = self.bus.receive(POLL).map_err(io::Error::other)? {
                messages.push(message);
            }
            for message in messages {
                self.message(message)?;
            }
            if self.dirty && self.owned {
                for interface in WATCHERS {
                    let values = dict(self.props());
                    self.bus
                        .signal(
                            WATCHER_PATH,
                            PROPERTIES,
                            "PropertiesChanged",
                            vec![
                                BusValue::String(interface.into()),
                                values,
                                BusValue::Array {
                                    element_signature: "s".into(),
                                    values: Vec::new(),
                                },
                            ],
                        )
                        .map_err(io::Error::other)?;
                }
            }
            if self.dirty {
                *shared.lock().unwrap() = TraySnapshot {
                    generation: self.generation,
                    connected: true,
                    owns_watcher: self.owned,
                    watcher_owner: Some(
                        self.external
                            .clone()
                            .unwrap_or_else(|| self.bus.unique_name().into()),
                    ),
                    items: self.items.values().cloned().collect(),
                    error: self.error.clone(),
                };
                self.dirty = false;
            }
        }
        Ok(())
    }
}
fn call(owner: &str, path: &str, interface: &str, member: &str, body: Vec<BusValue>) -> BusMessage {
    let mut m = BusMessage::new(BusMessageKind::MethodCall, body);
    m.destination = Some(owner.into());
    m.path = Some(path.into());
    m.interface = Some(interface.into());
    m.member = Some(member.into());
    m
}
fn dict(props: Vec<(&str, BusValue)>) -> BusValue {
    BusValue::Array {
        element_signature: "{sv}".into(),
        values: props
            .into_iter()
            .map(|(k, v)| {
                BusValue::DictEntry(
                    Box::new(BusValue::String(k.into())),
                    Box::new(BusValue::Variant(Box::new(v))),
                )
            })
            .collect(),
    }
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
const WATCHER_XML: &str = r#"<node><interface name="org.kde.StatusNotifierWatcher"><method name="RegisterStatusNotifierItem"><arg name="service" type="s" direction="in"/></method><method name="RegisterStatusNotifierHost"><arg name="service" type="s" direction="in"/></method><property name="RegisteredStatusNotifierItems" type="as" access="read"/><property name="IsStatusNotifierHostRegistered" type="b" access="read"/><property name="ProtocolVersion" type="i" access="read"/><signal name="StatusNotifierItemRegistered"><arg type="s"/></signal><signal name="StatusNotifierItemUnregistered"><arg type="s"/></signal><signal name="StatusNotifierHostRegistered"/><signal name="StatusNotifierHostUnregistered"/></interface></node>"#;
