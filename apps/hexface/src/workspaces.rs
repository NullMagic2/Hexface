//! Module: hexface.workspaces
//! Purpose: Share typed workspace settings between the native WM, editor and EWMH pagers.
//! Created: 2026-12-06
//! Architecture: An application worker owns one per-display bus lease and atomic Xfconf state.
//! Public installed-SDK X11 requests drive the WM; acknowledged root/client properties are
//! reconciled with legacy xfwm4 mirrors. Retained xfsettingsd is unnecessary for this policy.

use crate::desktop_bus::{
    BUS_NO_REPLY_EXPECTED, BusMessage, BusMessageKind, BusValue, DesktopBusConnection,
};
use crate::xfconf::{XfconfChannel, XfconfValue};
use hextk::x11::*;
use std::collections::BTreeMap;
use std::error::Error;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub type WorkspaceResult<T> = Result<T, Box<dyn Error>>;
/// Active Hexface desktops. Larger historical settings, saved sessions and
/// shortcut numbers must remain readable without dropping inactive names.
pub const ACTIVE_WORKSPACE_LIMIT: u32 = 3;
pub use hexface_wm::wm_session::MAX_WORKSPACES;
pub const MAX_WORKSPACE_NAME_BYTES: usize = MAX_X11_PROPERTY_BYTES / MAX_WORKSPACES as usize - 1;
pub const WORKSPACE_INTERFACE: &str = "org.hextk.Workspaces";
pub const WORKSPACE_PATH: &str = "/org/hextk/Workspaces";
pub const WORKSPACE_CHANNEL: &str = "hexface-workspaces";
pub const WORKSPACE_SETTINGS_LEASE: &str = "org.hextk.WorkspaceSettingsPolicy";
pub const WORKSPACE_STATE_PROPERTY: &str = "/state";
const LEGACY_CHANNEL: &str = "xfwm4";
const LEGACY_COUNT: &str = "/general/workspace_count";
const LEGACY_NAMES: &str = "/general/workspace_names";
const STATE_VERSION: u32 = 1;
const STATE_PREFIX_FIELDS: usize = 3;
const EDIT_DESCRIPTOR_FIELDS: usize = 3;
const DO_NOT_QUEUE: u32 = 4;
const PRIMARY_OWNER: u32 = 1;
const PROPERTY_WORD_BITS: u8 = 32;
const PROPERTY_BYTE_BITS: u8 = 8;
const WORD_BYTES: usize = size_of::<u32>();
const MAX_CLIENTS: usize = 1024;
const MAX_CONFIG_EVENTS_PER_PASS: usize = 16;
const ALL_WORKSPACES: u32 = u32::MAX;
const SOURCE_PAGER: u32 = 2;
const POLL_STEP: Duration = Duration::from_millis(25);
// Direct workspace requests reconcile immediately before dispatch.
const RECONCILE_STEP: Duration = Duration::from_millis(500);
const RETRY_STEP: Duration = Duration::from_secs(1);
const IO_TIMEOUT: Duration = Duration::from_secs(2);
const ACK_TIMEOUT: Duration = Duration::from_secs(2);
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_NAME_PROPERTY_BYTES: usize = MAX_WORKSPACES as usize * (MAX_WORKSPACE_NAME_BYTES + 1);
const INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";
const INVALID_ARGUMENTS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const FAILED: &str = "org.freedesktop.DBus.Error.Failed";
const CONFLICT: &str = "org.hextk.Workspaces.Error.Conflict";
const INTROSPECTION: &str = r#"<node name="/org/hextk/Workspaces">
<interface name="org.hextk.Workspaces">
<method name="GetState"><arg direction="out" type="t" name="revision"/><arg direction="out" type="u" name="count"/><arg direction="out" type="as" name="names"/><arg direction="out" type="u" name="current"/></method>
<method name="Apply"><arg direction="in" type="t" name="expected_revision"/><arg direction="in" type="u" name="count"/><arg direction="in" type="as" name="names"/><arg direction="out" type="t" name="revision"/><arg direction="out" type="u" name="count"/><arg direction="out" type="as" name="names"/><arg direction="out" type="u" name="current"/></method>
<method name="Insert"><arg direction="in" type="t"/><arg direction="in" type="u"/><arg direction="in" type="s"/><arg direction="out" type="t"/><arg direction="out" type="u"/><arg direction="out" type="as"/><arg direction="out" type="u"/></method>
<method name="Delete"><arg direction="in" type="t"/><arg direction="in" type="u"/><arg direction="out" type="t"/><arg direction="out" type="u"/><arg direction="out" type="as"/><arg direction="out" type="u"/></method>
<method name="Navigate"><arg direction="in" type="u"/><arg direction="out" type="t"/><arg direction="out" type="u"/><arg direction="out" type="as"/><arg direction="out" type="u"/></method>
</interface><interface name="org.freedesktop.DBus.Introspectable"><method name="Introspect"><arg direction="out" type="s" name="xml"/></method></interface>
</node>"#;

/// Names retain a bounded inactive tail across count reduction, so re-expansion restores names.
/// Count and names are one persisted property. Revision is optimistic edit protection; selection
/// remains WM-owned. Empty names are rejected because the SDK pager omits empty EWMH fields.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceSettings {
    pub count: u32,
    pub names: Vec<String>,
}

impl WorkspaceSettings {
    pub fn new(count: u32, mut names: Vec<String>) -> WorkspaceResult<Self> {
        if !(1..=MAX_WORKSPACES).contains(&count)
            || names.len() > MAX_WORKSPACES as usize
            || names.iter().any(|name| {
                name.is_empty() || name.len() > MAX_WORKSPACE_NAME_BYTES || name.contains('\0')
            })
        {
            return Err("invalid workspace count or names".into());
        }
        while names.len() < count as usize {
            names.push(format!("Workspace {}", names.len() + 1));
        }
        Ok(Self { count, names })
    }

    fn active_names(&self) -> &[String] {
        &self.names[..self.count as usize]
    }

    fn value(&self, revision: u64) -> XfconfValue {
        let mut fields = vec![
            XfconfValue::U32(STATE_VERSION),
            XfconfValue::U64(revision),
            XfconfValue::U32(self.count),
        ];
        fields.extend(self.names.iter().cloned().map(XfconfValue::String));
        XfconfValue::Array(fields)
    }

    fn parse(value: &XfconfValue) -> WorkspaceResult<(u64, Self)> {
        let XfconfValue::Array(fields) = value else {
            return Err("invalid workspace state type".into());
        };
        if fields.len() < STATE_PREFIX_FIELDS
            || fields.len() > STATE_PREFIX_FIELDS + MAX_WORKSPACES as usize
        {
            return Err("invalid workspace state fields".into());
        }
        let [
            XfconfValue::U32(STATE_VERSION),
            XfconfValue::U64(revision),
            XfconfValue::U32(count),
        ] = &fields[..STATE_PREFIX_FIELDS]
        else {
            return Err("invalid workspace state schema".into());
        };
        let names = &fields[STATE_PREFIX_FIELDS..];
        if *revision == 0 {
            return Err("invalid workspace revision".into());
        }
        let names = names
            .iter()
            .map(|name| match name {
                XfconfValue::String(name) => Ok(name.clone()),
                _ => Err("invalid workspace name type"),
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok((*revision, Self::new(*count, names)?))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceState {
    pub revision: u64,
    pub settings: WorkspaceSettings,
    pub current: u32,
}

impl WorkspaceState {
    fn body(&self) -> Vec<BusValue> {
        vec![
            BusValue::U64(self.revision),
            BusValue::U32(self.settings.count),
            BusValue::Array {
                element_signature: "s".into(),
                values: self
                    .settings
                    .names
                    .iter()
                    .cloned()
                    .map(BusValue::String)
                    .collect(),
            },
            BusValue::U32(self.current),
        ]
    }

    fn parse(body: &[BusValue]) -> WorkspaceResult<Self> {
        let [
            BusValue::U64(revision),
            BusValue::U32(count),
            names,
            BusValue::U32(current),
        ] = body
        else {
            return Err("invalid workspace reply".into());
        };
        if *revision == 0 || *current >= *count {
            return Err("invalid workspace reply bounds".into());
        }
        Ok(Self {
            revision: *revision,
            settings: WorkspaceSettings::new(*count, bus_names(names)?)?,
            current: *current,
        })
    }
}

pub fn workspace_service_name(display: &str) -> WorkspaceResult<String> {
    let display = X11Display::parse(display)?;
    Ok(format!(
        "{WORKSPACE_INTERFACE}.D{}.S{}",
        display.display, display.screen
    ))
}

#[derive(Clone)]
pub(crate) struct WorkspaceSeed {
    revision: u64,
    pub(crate) settings: WorkspaceSettings,
    pending_edit: Option<WorkspaceEdit>,
}

impl WorkspaceSeed {
    fn capped(mut self) -> Self {
        if self.settings.count > ACTIVE_WORKSPACE_LIMIT
            || self
                .pending_edit
                .is_some_and(|edit| edit.previous_count > ACTIVE_WORKSPACE_LIMIT)
        {
            self.settings.count = self.settings.count.min(ACTIVE_WORKSPACE_LIMIT);
            // An old pending edit cannot be replayed against a smaller WM.
            // Its committed name list already reflects the requested edit.
            self.pending_edit = None;
        }
        self
    }

    fn parse(value: &XfconfValue) -> WorkspaceResult<Self> {
        if let XfconfValue::Array(fields) = value {
            if fields.first() == Some(&XfconfValue::U32(EDIT_STATE_VERSION)) {
                let Some(edit) =
                    fields.get(STATE_PREFIX_FIELDS..STATE_PREFIX_FIELDS + EDIT_DESCRIPTOR_FIELDS)
                else {
                    return Err("invalid pending workspace edit".into());
                };
                let [
                    XfconfValue::U32(previous_count),
                    XfconfValue::Bool(insert),
                    XfconfValue::U32(index),
                ] = edit
                else {
                    return Err("invalid pending workspace edit".into());
                };
                let edit = WorkspaceEdit {
                    previous_count: *previous_count,
                    insert: *insert,
                    index: *index,
                };
                let mut plain = fields.clone();
                plain.drain(STATE_PREFIX_FIELDS..STATE_PREFIX_FIELDS + EDIT_DESCRIPTOR_FIELDS);
                plain[0] = XfconfValue::U32(STATE_VERSION);
                let (revision, settings) = WorkspaceSettings::parse(&XfconfValue::Array(plain))?;
                if edit.count()? != settings.count {
                    return Err("inconsistent pending workspace edit".into());
                }
                return Ok(Self {
                    revision,
                    settings,
                    pending_edit: Some(edit),
                });
            }
        }
        let (revision, settings) = WorkspaceSettings::parse(value)?;
        Ok(Self {
            revision,
            settings,
            pending_edit: None,
        })
    }

    pub(crate) fn initial_count(
        &self,
        connection: &mut X11Connection,
        root: X11PeerWindow,
    ) -> WorkspaceResult<u32> {
        let Some(edit) = self.pending_edit else {
            return Ok(self.settings.count);
        };
        let property = connection
            .intern_atom(&X11AtomName::new(WORKSPACE_EDIT_PROPERTY.to_vec())?, false)?
            .ok_or("missing workspace edit atom")?;
        let cardinal = connection
            .intern_atom(&X11AtomName::new(b"CARDINAL".to_vec())?, false)?
            .ok_or("missing cardinal atom")?;
        let observed = connection.get_property(
            root,
            property,
            Some(cardinal),
            0,
            WORKSPACE_EDIT_WORDS,
            false,
        )?;
        let words = observed
            .data
            .filter(|d| d.format() == PROPERTY_WORD_BITS && observed.bytes_after == 0)
            .map(|d| {
                d.encoded()
                    .chunks_exact(WORD_BYTES)
                    .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        Ok(if words == edit.words(self.revision)? {
            self.settings.count
        } else {
            edit.previous_count
        })
    }
}

pub(crate) fn capture_workspace_seed() -> WorkspaceResult<Option<WorkspaceSeed>> {
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")?;
    let mut store = XfconfChannel::connect(
        DesktopBusConnection::connect_address(&address)?,
        WORKSPACE_CHANNEL,
    )?;
    let mut legacy = XfconfChannel::connect(
        DesktopBusConnection::connect_address(&address)?,
        LEGACY_CHANNEL,
    )?;
    read_initial_settings(&mut store, &mut legacy, None)
}

fn read_initial_settings(
    store: &mut XfconfChannel,
    legacy: &mut XfconfChannel,
    fallback: Option<WorkspaceSettings>,
) -> WorkspaceResult<Option<WorkspaceSeed>> {
    if let Some(value) = store.get(WORKSPACE_STATE_PROPERTY)? {
        return Ok(Some(WorkspaceSeed::parse(&value)?.capped()));
    }
    let count = match legacy.get(LEGACY_COUNT)? {
        Some(XfconfValue::I32(value)) if value > 0 => Some(value as u32),
        Some(XfconfValue::U32(value)) => Some(value),
        None => fallback.as_ref().map(|settings| settings.count),
        _ => return Err("invalid legacy workspace count".into()),
    };
    let Some(count) = count else {
        return Ok(None);
    };
    let names = match legacy.get(LEGACY_NAMES)? {
        Some(XfconfValue::Array(values)) => values
            .into_iter()
            .map(|value| match value {
                XfconfValue::String(name) => Ok(name),
                _ => Err("invalid legacy workspace names"),
            })
            .collect::<Result<Vec<_>, _>>()?,
        None => fallback.map_or_else(Vec::new, |settings| settings.names),
        _ => return Err("invalid legacy workspace names".into()),
    };
    Ok(Some(
        WorkspaceSeed {
            revision: 1,
            settings: WorkspaceSettings::new(count, names)?,
            pending_edit: None,
        }
        .capped(),
    ))
}

/// A topology edit keeps sticky desktops unchanged and relocates only indexed desktops.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkspaceEdit {
    pub previous_count: u32,
    pub index: u32,
    pub insert: bool,
}

pub const WORKSPACE_EDIT_PROPERTY: &[u8] = b"_HEXFACE_WORKSPACE_EDIT";
pub const WORKSPACE_EDIT_VERSION: u32 = 1;
const WORKSPACE_EDIT_WORDS: u32 = 5;
const EDIT_STATE_VERSION: u32 = 2;

impl WorkspaceEdit {
    pub fn count(self) -> WorkspaceResult<u32> {
        if !(1..=MAX_WORKSPACES).contains(&self.previous_count)
            || (self.insert
                && (self.index > self.previous_count || self.previous_count == MAX_WORKSPACES))
            || (!self.insert && (self.index >= self.previous_count || self.previous_count == 1))
        {
            return Err("invalid workspace insertion/deletion".into());
        }
        Ok(if self.insert {
            self.previous_count + 1
        } else {
            self.previous_count - 1
        })
    }

    pub fn relocate(self, desktop: u32) -> WorkspaceResult<u32> {
        let count = self.count()?;
        if desktop == ALL_WORKSPACES {
            return Ok(desktop);
        }
        if desktop >= self.previous_count {
            return Err("invalid source desktop".into());
        }
        Ok(if self.insert {
            desktop + u32::from(desktop >= self.index)
        } else {
            (desktop - u32::from(desktop > self.index)).min(count - 1)
        })
    }

    pub fn settings(
        self,
        previous: &WorkspaceSettings,
        name: &str,
    ) -> WorkspaceResult<WorkspaceSettings> {
        let count = self.count()?;
        if previous.count != self.previous_count {
            return Err("workspace topology changed".into());
        }
        let mut names = previous.names.clone();
        if self.insert {
            names.insert(self.index as usize, name.into());
            names.truncate(MAX_WORKSPACES as usize);
        } else {
            names.remove(self.index as usize);
        }
        WorkspaceSettings::new(count, names)
    }

    pub fn words(self, revision: u64) -> WorkspaceResult<[u32; 5]> {
        let serial = u32::try_from(revision).map_err(|_| "workspace edit serial exhausted")?;
        if serial == 0 {
            return Err("invalid workspace edit serial".into());
        }
        Ok([
            WORKSPACE_EDIT_VERSION,
            self.previous_count,
            u32::from(self.insert),
            self.index,
            serial,
        ])
    }

    fn value(self, settings: &WorkspaceSettings, revision: u64) -> XfconfValue {
        let XfconfValue::Array(mut fields) = settings.value(revision) else {
            unreachable!()
        };
        fields[0] = XfconfValue::U32(EDIT_STATE_VERSION);
        fields.splice(
            STATE_PREFIX_FIELDS..STATE_PREFIX_FIELDS,
            [
                XfconfValue::U32(self.previous_count),
                XfconfValue::Bool(self.insert),
                XfconfValue::U32(self.index),
            ],
        );
        XfconfValue::Array(fields)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum WorkspaceDirection {
    Left = 0,
    Right = 1,
    Up = 2,
    Down = 3,
    Previous = 4,
    Next = 5,
}

impl TryFrom<u32> for WorkspaceDirection {
    type Error = &'static str;
    fn try_from(value: u32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Left),
            1 => Ok(Self::Right),
            2 => Ok(Self::Up),
            3 => Ok(Self::Down),
            4 => Ok(Self::Previous),
            5 => Ok(Self::Next),
            _ => Err("invalid workspace direction"),
        }
    }
}

/// EWMH layout orientation/corner determine cell numbering; holes are skipped during wrapping.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkspaceLayout {
    count: u32,
    columns: u32,
    rows: u32,
    vertical: bool,
    corner: u32,
}

impl WorkspaceLayout {
    pub fn new(count: u32, words: &[u32]) -> WorkspaceResult<Self> {
        if !(1..=MAX_WORKSPACES).contains(&count) {
            return Err("invalid workspace count".into());
        }
        let (vertical, mut columns, mut rows, corner) = if words.is_empty() {
            (false, count, 1, 0)
        } else if (words.len() == 3 || words.len() == 4)
            && words[0] <= 1
            && words.get(3).copied().unwrap_or(0) <= 3
        {
            (
                words[0] == 1,
                words[1],
                words[2],
                words.get(3).copied().unwrap_or(0),
            )
        } else {
            return Err("invalid workspace layout".into());
        };
        if columns == 0 && rows == 0 {
            return Err("empty workspace grid".into());
        }
        if columns == 0 {
            columns = count.div_ceil(rows);
        }
        if rows == 0 {
            rows = count.div_ceil(columns);
        }
        if columns > MAX_WORKSPACES || rows > MAX_WORKSPACES || columns * rows < count {
            return Err("invalid workspace grid".into());
        }
        Ok(Self {
            count,
            columns,
            rows,
            vertical,
            corner,
        })
    }

    fn cell(self, desktop: u32) -> (u32, u32) {
        let (mut x, mut y) = if self.vertical {
            (desktop / self.rows, desktop % self.rows)
        } else {
            (desktop % self.columns, desktop / self.columns)
        };
        if self.corner == 1 || self.corner == 2 {
            x = self.columns - 1 - x;
        }
        if self.corner == 2 || self.corner == 3 {
            y = self.rows - 1 - y;
        }
        (x, y)
    }

    pub fn target(
        self,
        current: u32,
        direction: u32,
        wrap_layout: bool,
        wrap_cycle: bool,
    ) -> WorkspaceResult<u32> {
        let direction = WorkspaceDirection::try_from(direction)?;
        if current >= self.count {
            return Err("invalid workspace navigation".into());
        }
        if matches!(
            direction,
            WorkspaceDirection::Previous | WorkspaceDirection::Next
        ) {
            let n = i64::from(current)
                + if direction == WorkspaceDirection::Previous {
                    -1
                } else {
                    1
                };
            return Ok(if wrap_cycle {
                n.rem_euclid(i64::from(self.count)) as u32
            } else {
                n.clamp(0, i64::from(self.count - 1)) as u32
            });
        }
        let (x, y) = self.cell(current);
        let (dx, dy) = match direction {
            WorkspaceDirection::Left => (-1, 0),
            WorkspaceDirection::Right => (1, 0),
            WorkspaceDirection::Up => (0, -1),
            WorkspaceDirection::Down => (0, 1),
            WorkspaceDirection::Previous | WorkspaceDirection::Next => unreachable!(),
        };
        let (mut x, mut y) = (i64::from(x), i64::from(y));
        for _ in 0..self.columns.max(self.rows) {
            x += dx;
            y += dy;
            if !wrap_layout
                && (x < 0 || y < 0 || x >= i64::from(self.columns) || y >= i64::from(self.rows))
            {
                return Ok(current);
            }
            x = x.rem_euclid(i64::from(self.columns));
            y = y.rem_euclid(i64::from(self.rows));
            if let Some(target) = (0..self.count).find(|d| self.cell(*d) == (x as u32, y as u32)) {
                return Ok(target);
            }
        }
        Ok(current)
    }
}

pub struct WorkspaceClient {
    bus: DesktopBusConnection,
    service: String,
    owner: String,
}

impl WorkspaceClient {
    pub fn connect_session(display: &str) -> WorkspaceResult<Self> {
        Self::connect(DesktopBusConnection::connect_session()?, display)
    }

    pub fn connect(mut bus: DesktopBusConnection, display: &str) -> WorkspaceResult<Self> {
        let service = workspace_service_name(display)?;
        let owner = bus.get_name_owner(&service)?;
        Ok(Self {
            bus,
            service,
            owner,
        })
    }

    pub fn get(&mut self) -> WorkspaceResult<WorkspaceState> {
        self.call("GetState", vec![])
    }

    pub fn apply(
        &mut self,
        expected_revision: u64,
        settings: WorkspaceSettings,
    ) -> WorkspaceResult<WorkspaceState> {
        let settings = WorkspaceSettings::new(settings.count, settings.names)?;
        self.call(
            "Apply",
            vec![
                BusValue::U64(expected_revision),
                BusValue::U32(settings.count),
                BusValue::Array {
                    element_signature: "s".into(),
                    values: settings.names.into_iter().map(BusValue::String).collect(),
                },
            ],
        )
    }

    pub fn insert(
        &mut self,
        revision: u64,
        index: u32,
        name: &str,
    ) -> WorkspaceResult<WorkspaceState> {
        self.call(
            "Insert",
            vec![
                BusValue::U64(revision),
                BusValue::U32(index),
                BusValue::String(name.into()),
            ],
        )
    }

    pub fn delete(&mut self, revision: u64, index: u32) -> WorkspaceResult<WorkspaceState> {
        self.call(
            "Delete",
            vec![BusValue::U64(revision), BusValue::U32(index)],
        )
    }

    pub fn navigate(&mut self, direction: u32) -> WorkspaceResult<WorkspaceState> {
        self.call("Navigate", vec![BusValue::U32(direction)])
    }

    fn call(&mut self, method: &str, body: Vec<BusValue>) -> WorkspaceResult<WorkspaceState> {
        if self.bus.get_name_owner(&self.service)? != self.owner {
            return Err("workspace owner changed; reconnect before editing".into());
        }
        let reply = self.bus.call_timeout(
            &self.owner,
            WORKSPACE_PATH,
            WORKSPACE_INTERFACE,
            method,
            body,
            CLIENT_TIMEOUT,
        )?;
        if reply.kind != BusMessageKind::MethodReturn {
            return Err(format!(
                "workspace request rejected: {:?} {:?}",
                reply.error_name, reply.body
            )
            .into());
        }
        WorkspaceState::parse(&reply.body)
    }
}

pub struct WorkspaceService {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl WorkspaceService {
    pub fn start(display: &str, wm_window: u32) -> WorkspaceResult<Self> {
        Self::start_seeded(display, wm_window, None)
    }

    pub(crate) fn start_seeded(
        display: &str,
        wm_window: u32,
        seed: Option<WorkspaceSeed>,
    ) -> WorkspaceResult<Self> {
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")?;
        Self::start_at_seeded(&address, display, wm_window, seed)
    }

    pub fn start_at(address: &str, display: &str, wm_window: u32) -> WorkspaceResult<Self> {
        Self::start_at_seeded(address, display, wm_window, None)
    }

    fn start_at_seeded(
        address: &str,
        display: &str,
        wm_window: u32,
        seed: Option<WorkspaceSeed>,
    ) -> WorkspaceResult<Self> {
        let mut bus = DesktopBusConnection::connect_address(address)?;
        if bus.request_name(WORKSPACE_SETTINGS_LEASE, DO_NOT_QUEUE)? != PRIMARY_OWNER {
            return Err("workspace settings policy already owned on this session bus".into());
        }
        if bus.request_name(&workspace_service_name(display)?, DO_NOT_QUEUE)? != PRIMARY_OWNER {
            return Err("workspace policy already owned for this display".into());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let display = display.to_owned();
        let address = address.to_owned();
        let worker = std::thread::Builder::new()
            .name("hexface-workspaces".into())
            .spawn(move || {
                serve(bus, &address, &display, wm_window, seed, stopped);
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for WorkspaceService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct WorkspaceX11 {
    connection: X11Connection,
    root: X11PeerWindow,
    wm_window: u32,
    selection: X11Atom,
    atoms: BTreeMap<Vec<u8>, X11Atom>,
}

impl WorkspaceX11 {
    fn connect(display: &str, wm_window: u32) -> WorkspaceResult<Self> {
        let address = X11Display::parse(display)?;
        let mut connection = X11Connection::connect(
            address,
            hextk::toolkit_init::xauthority_cookie(display).as_ref(),
            IO_TIMEOUT,
        )?;
        let root = connection.peer_window(connection.screen().root)?;
        let selection = connection
            .intern_atom(
                &X11AtomName::new(format!("WM_S{}", address.screen).into_bytes())?,
                false,
            )?
            .ok_or("missing WM selection atom")?;
        let mut connection = Self {
            connection,
            root,
            wm_window,
            selection,
            atoms: BTreeMap::new(),
        };
        connection.check_owner()?;
        Ok(connection)
    }

    fn atom(&mut self, name: &[u8]) -> WorkspaceResult<X11Atom> {
        if let Some(atom) = self.atoms.get(name) {
            return Ok(*atom);
        }
        let atom = self
            .connection
            .intern_atom(&X11AtomName::new(name.to_vec())?, false)?
            .ok_or("missing workspace atom")?;
        self.atoms.insert(name.to_vec(), atom);
        Ok(atom)
    }

    fn words(
        &mut self,
        window: X11PeerWindow,
        property: &[u8],
        kind: &[u8],
        maximum: usize,
    ) -> WorkspaceResult<Vec<u32>> {
        let property = self.atom(property)?;
        let kind = self.atom(kind)?;
        let reply =
            self.connection
                .get_property(window, property, Some(kind), 0, maximum as u32, false)?;
        if reply.property_type.is_none() {
            return Ok(Vec::new());
        }
        let data = reply.data.ok_or("wrong workspace property type")?;
        if data.format() != PROPERTY_WORD_BITS || reply.bytes_after != 0 {
            return Err("invalid workspace word property".into());
        }
        Ok(data
            .encoded()
            .chunks_exact(WORD_BYTES)
            .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
            .collect())
    }

    fn one(&mut self, name: &[u8]) -> WorkspaceResult<u32> {
        let words = self.words(self.root, name, b"CARDINAL", 1)?;
        if words.len() != 1 {
            return Err("missing workspace property".into());
        }
        Ok(words[0])
    }

    fn check_owner(&mut self) -> WorkspaceResult<()> {
        if self.words(self.root, b"_NET_SUPPORTING_WM_CHECK", b"WINDOW", 1)? != [self.wm_window]
            || self
                .connection
                .get_selection_owner(self.selection)?
                .window
                .map(|owner| owner.id())
                != Some(self.wm_window)
        {
            return Err("workspace WM ownership changed".into());
        }
        Ok(())
    }

    fn names(&mut self) -> WorkspaceResult<Vec<String>> {
        let property = self.atom(b"_NET_DESKTOP_NAMES")?;
        let utf8 = self.atom(b"UTF8_STRING")?;
        let maximum_words = MAX_NAME_PROPERTY_BYTES.div_ceil(WORD_BYTES) as u32;
        let reply = self.connection.get_property(
            self.root,
            property,
            Some(utf8),
            0,
            maximum_words,
            false,
        )?;
        if reply.property_type.is_none() {
            return Ok(Vec::new());
        }
        let data = reply.data.ok_or("wrong workspace name property type")?;
        if data.format() != PROPERTY_BYTE_BITS || reply.bytes_after != 0 {
            return Err("invalid workspace names property".into());
        }
        let bytes = data.encoded();
        if bytes.last() != Some(&0) {
            return Err("unterminated workspace names".into());
        }
        let mut parts: Vec<_> = bytes.split(|byte| *byte == 0).collect();
        while parts.last() == Some(&b"".as_slice()) {
            parts.pop();
        }
        let names = parts
            .into_iter()
            .map(|bytes| std::str::from_utf8(bytes).map(str::to_owned))
            .collect::<Result<Vec<_>, _>>()?;
        WorkspaceSettings::new(1, names.clone())?;
        Ok(names)
    }

    fn send(
        &mut self,
        window: X11PeerWindow,
        property: &[u8],
        words: [u32; 5],
    ) -> WorkspaceResult<()> {
        self.check_owner()?;
        let message_type = self.atom(property)?;
        self.connection
            .desktop_operation(X11DesktopOperation::SelectedClientMessage {
                destination: self.root,
                window,
                message_type,
                payload: words,
                event_mask: X11EventMask::from_bits(
                    X11EventMask::SUBSTRUCTURE.bits() | X11EventMask::SUBSTRUCTURE_REDIRECT.bits(),
                )?,
            })?;
        self.connection.synchronize()?;
        Ok(())
    }

    fn edit(&mut self, edit: WorkspaceEdit, revision: u64) -> WorkspaceResult<()> {
        let words = edit.words(revision)?;
        let count = self.one(b"_NET_NUMBER_OF_DESKTOPS")?;
        let acknowledged = self.words(
            self.root,
            WORKSPACE_EDIT_PROPERTY,
            b"CARDINAL",
            WORKSPACE_EDIT_WORDS as usize,
        )? == words;
        if acknowledged && count == edit.count()? {
            return Ok(());
        }
        if acknowledged || count != edit.previous_count {
            return Err("workspace edit source count changed".into());
        }
        self.send(self.root, WORKSPACE_EDIT_PROPERTY, words)?;
        let end = Instant::now() + ACK_TIMEOUT;
        while self.one(b"_NET_NUMBER_OF_DESKTOPS")? != edit.count()?
            || self.words(
                self.root,
                WORKSPACE_EDIT_PROPERTY,
                b"CARDINAL",
                WORKSPACE_EDIT_WORDS as usize,
            )? != words
        {
            if Instant::now() >= end {
                return Err("workspace edit acknowledgement expired".into());
            }
            self.check_owner()?;
            std::thread::sleep(POLL_STEP);
        }
        Ok(())
    }

    fn select(&mut self, target: u32) -> WorkspaceResult<()> {
        self.send(self.root, b"_NET_CURRENT_DESKTOP", [target, 0, 0, 0, 0])?;
        let end = Instant::now() + ACK_TIMEOUT;
        while self.one(b"_NET_CURRENT_DESKTOP")? != target {
            if Instant::now() >= end {
                return Err("workspace selection acknowledgement expired".into());
            }
            self.check_owner()?;
            std::thread::sleep(POLL_STEP);
        }
        Ok(())
    }

    fn apply(&mut self, settings: &WorkspaceSettings) -> WorkspaceResult<u32> {
        let start = Instant::now();
        self.check_owner()?;
        if self.one(b"_NET_NUMBER_OF_DESKTOPS")? != settings.count {
            self.send(
                self.root,
                b"_NET_NUMBER_OF_DESKTOPS",
                [settings.count, 0, 0, 0, 0],
            )?;
            while self.one(b"_NET_NUMBER_OF_DESKTOPS")? != settings.count {
                if start.elapsed() >= ACK_TIMEOUT {
                    return Err(
                        "workspace count acknowledgement expired; saved intent remains pending"
                            .into(),
                    );
                }
                std::thread::sleep(POLL_STEP);
                self.check_owner()?;
            }
        }
        let current = self.one(b"_NET_CURRENT_DESKTOP")?;
        if current >= settings.count {
            return Err("WM did not clamp workspace selection".into());
        }
        let clients = self.words(self.root, b"_NET_CLIENT_LIST", b"WINDOW", MAX_CLIENTS)?;
        for id in clients {
            let window = self.connection.peer_window(id)?;
            let desktop = match self.words(window, b"_NET_WM_DESKTOP", b"CARDINAL", 1) {
                Ok(value) => value,
                Err(_) => continue,
            };
            if let [desktop] = desktop.as_slice() {
                if *desktop != ALL_WORKSPACES && *desktop >= settings.count {
                    self.send(
                        window,
                        b"_NET_WM_DESKTOP",
                        [settings.count - 1, SOURCE_PAGER, 0, 0, 0],
                    )?;
                    while self.words(window, b"_NET_WM_DESKTOP", b"CARDINAL", 1)?
                        != [settings.count - 1]
                    {
                        if start.elapsed() >= ACK_TIMEOUT {
                            return Err(
                                "client workspace relocation acknowledgement expired".into()
                            );
                        }
                        std::thread::sleep(POLL_STEP);
                        self.check_owner()?;
                    }
                }
            }
        }
        let observed_names = match self.names() {
            Err(error) if error.downcast_ref::<X11Error>().is_some() => return Err(error),
            observation => observation,
        };
        if observed_names.ok().as_deref() != Some(settings.active_names()) {
            self.check_owner()?;
            let property = self.atom(b"_NET_DESKTOP_NAMES")?;
            let utf8 = self.atom(b"UTF8_STRING")?;
            let bytes = settings
                .active_names()
                .iter()
                .flat_map(|name| name.bytes().chain(std::iter::once(0)))
                .collect();
            self.connection.change_peer_property(
                self.root,
                property,
                utf8,
                &X11PropertyData::from_bytes(bytes)?,
            )?;
            self.connection.synchronize()?;
        }
        self.check_owner()?;
        Ok(current)
    }
}

struct WorkspacePolicy {
    x11: WorkspaceX11,
    store: XfconfChannel,
    legacy: XfconfChannel,
    state: WorkspaceState,
    canonical: XfconfValue,
    last_names: Vec<String>,
    last_count: u32,
    pending: bool,
    pending_edit: Option<WorkspaceEdit>,
}

impl WorkspacePolicy {
    fn connect(
        address: &str,
        display: &str,
        wm_window: u32,
        seed: Option<&WorkspaceSeed>,
    ) -> WorkspaceResult<Self> {
        let mut x11 = WorkspaceX11::connect(display, wm_window)?;
        let mut store = XfconfChannel::connect(
            DesktopBusConnection::connect_address(address)?,
            WORKSPACE_CHANNEL,
        )?;
        let mut legacy = XfconfChannel::connect(
            DesktopBusConnection::connect_address(address)?,
            LEGACY_CHANNEL,
        )?;
        let stored = store.get(WORKSPACE_STATE_PROPERTY)?;
        let initial = if let Some(value) = &stored {
            WorkspaceSeed::parse(value)?.capped()
        } else if let Some(seed) = seed {
            seed.clone()
        } else {
            let fallback =
                WorkspaceSettings::new(x11.one(b"_NET_NUMBER_OF_DESKTOPS")?, x11.names()?)?;
            read_initial_settings(&mut store, &mut legacy, Some(fallback))?
                .ok_or("missing initial workspace settings")?
        };
        let WorkspaceSeed {
            revision,
            settings,
            pending_edit,
        } = initial;
        let canonical = pending_edit.map_or_else(
            || settings.value(revision),
            |edit| edit.value(&settings, revision),
        );
        let state = WorkspaceState {
            revision,
            settings,
            current: 0,
        };
        let mut policy = Self {
            x11,
            store,
            legacy,
            canonical,
            state,
            last_names: Vec::new(),
            last_count: 0,
            pending: true,
            pending_edit,
        };
        let migrate = stored.as_ref() != Some(&policy.canonical);
        policy.preflight(&policy.state.settings.clone(), migrate)?;
        if migrate && policy.store.get(WORKSPACE_STATE_PROPERTY)? == stored {
            policy
                .store
                .set(WORKSPACE_STATE_PROPERTY, policy.canonical.clone())?;
        }
        policy.publish()?;
        Ok(policy)
    }

    fn preflight(&mut self, settings: &WorkspaceSettings, editing: bool) -> WorkspaceResult<()> {
        self.x11.check_owner()?;
        if settings.count > ACTIVE_WORKSPACE_LIMIT {
            return Err("Hexface supports at most three desktops".into());
        }
        if editing && self.store.is_locked(WORKSPACE_STATE_PROPERTY)? {
            return Err("workspace settings are locked".into());
        }
        for (property, value) in [
            (LEGACY_COUNT, XfconfValue::I32(settings.count as i32)),
            (
                LEGACY_NAMES,
                XfconfValue::Array(
                    settings
                        .names
                        .iter()
                        .cloned()
                        .map(XfconfValue::String)
                        .collect(),
                ),
            ),
        ] {
            if self.legacy.get(property)? != Some(value) && self.legacy.is_locked(property)? {
                return Err(
                    format!("workspace compatibility property is locked: {property}").into(),
                );
            }
        }
        Ok(())
    }

    fn commit(&mut self, settings: WorkspaceSettings) -> WorkspaceResult<()> {
        if settings == self.state.settings {
            return self.publish();
        }
        self.preflight(&settings, true)?;
        let revision = self
            .state
            .revision
            .checked_add(1)
            .ok_or("workspace revision exhausted")?;
        let value = settings.value(revision);
        self.store.set(WORKSPACE_STATE_PROPERTY, value.clone())?;
        self.canonical = value;
        self.state.revision = revision;
        self.state.settings = settings;
        self.pending = true;
        self.publish()
    }

    fn edit(&mut self, edit: WorkspaceEdit, name: &str) -> WorkspaceResult<()> {
        let settings = edit.settings(&self.state.settings, name)?;
        self.preflight(&settings, true)?;
        let revision = self
            .state
            .revision
            .checked_add(1)
            .ok_or("workspace revision exhausted")?;
        edit.words(revision)?;
        let canonical = edit.value(&settings, revision);
        self.store
            .set(WORKSPACE_STATE_PROPERTY, canonical.clone())?;
        self.canonical = canonical;
        self.state.revision = revision;
        self.state.settings = settings;
        self.pending = true;
        self.pending_edit = Some(edit);
        self.publish()
    }

    fn publish(&mut self) -> WorkspaceResult<()> {
        if let Some(edit) = self.pending_edit {
            self.x11.edit(edit, self.state.revision)?;
        }
        self.state.current = self.x11.apply(&self.state.settings)?;
        for (property, value) in [
            (
                LEGACY_NAMES,
                XfconfValue::Array(
                    self.state
                        .settings
                        .names
                        .iter()
                        .cloned()
                        .map(XfconfValue::String)
                        .collect(),
                ),
            ),
            (
                LEGACY_COUNT,
                XfconfValue::I32(self.state.settings.count as i32),
            ),
        ] {
            if self.legacy.get(property)? != Some(value.clone()) {
                self.legacy.set(property, value)?;
            }
        }
        self.last_names = self.state.settings.active_names().to_vec();
        self.last_count = self.state.settings.count;
        if self.pending_edit.is_some() {
            let canonical = self.state.settings.value(self.state.revision);
            self.store
                .set(WORKSPACE_STATE_PROPERTY, canonical.clone())?;
            self.canonical = canonical;
            self.pending_edit = None;
        }
        self.pending = false;
        Ok(())
    }

    fn reconcile(&mut self) -> WorkspaceResult<()> {
        self.x11.check_owner()?;
        for channel in [&mut self.store, &mut self.legacy] {
            for _ in 0..MAX_CONFIG_EVENTS_PER_PASS {
                if channel.poll(Duration::ZERO)?.is_none() {
                    break;
                }
            }
        }
        let canonical = self
            .store
            .get(WORKSPACE_STATE_PROPERTY)?
            .ok_or("workspace settings were removed; restore valid state before reconciling")?;
        if canonical != self.canonical {
            let WorkspaceSeed {
                revision,
                settings,
                pending_edit,
            } = WorkspaceSeed::parse(&canonical)?;
            if revision <= self.state.revision {
                return Err("stale workspace settings revision".into());
            }
            self.preflight(&settings, false)?;
            self.canonical = canonical;
            self.state.revision = revision;
            self.state.settings = settings;
            self.pending_edit = pending_edit;
            self.pending = true;
            return self.publish();
        }
        if self.pending {
            return self.publish();
        }
        let count = self.x11.one(b"_NET_NUMBER_OF_DESKTOPS")?;
        if !(1..=MAX_WORKSPACES).contains(&count) {
            return Err("invalid WM workspace count".into());
        }
        let root_names = match self.x11.names() {
            Err(error) if error.downcast_ref::<X11Error>().is_some() => return Err(error),
            observation => observation,
        };
        let legacy_count = match self.legacy.get(LEGACY_COUNT)? {
            Some(XfconfValue::I32(value)) if value > 0 => value as u32,
            Some(XfconfValue::U32(value)) => value,
            None => self.state.settings.count,
            _ => return Err("invalid legacy workspace count".into()),
        };
        let legacy_names = match self.legacy.get(LEGACY_NAMES)? {
            Some(XfconfValue::Array(values)) => values
                .into_iter()
                .map(|value| match value {
                    XfconfValue::String(name) => Ok(name),
                    _ => Err("invalid legacy workspace names"),
                })
                .collect::<Result<Vec<_>, _>>()?,
            None => self.state.settings.names.clone(),
            _ => return Err("invalid legacy workspace names".into()),
        };
        let mut legacy = WorkspaceSettings::new(legacy_count, legacy_names)?;
        legacy.count = legacy.count.min(ACTIVE_WORKSPACE_LIMIT);
        if legacy_count > ACTIVE_WORKSPACE_LIMIT
            && legacy == self.state.settings
            && count == self.last_count
        {
            return self.publish();
        }
        if count == self.last_count && legacy != self.state.settings {
            return self.commit(legacy);
        }
        if count != self.last_count
            || root_names
                .as_ref()
                .is_ok_and(|names| names != &self.last_names)
        {
            let mut names = self.state.settings.names.clone();
            if let Ok(observed) = root_names {
                for (index, name) in observed.into_iter().take(count as usize).enumerate() {
                    if let Some(existing) = names.get_mut(index) {
                        *existing = name;
                    } else {
                        names.push(name);
                    }
                }
            }
            return self.commit(WorkspaceSettings::new(count, names)?);
        }
        if root_names.is_err() {
            return self.publish();
        }
        self.state.current = self.x11.one(b"_NET_CURRENT_DESKTOP")?;
        if self.state.current >= self.state.settings.count {
            return Err("workspace selection changed during observation; retry".into());
        }
        Ok(())
    }
}

fn serve(
    mut bus: DesktopBusConnection,
    address: &str,
    display: &str,
    wm_window: u32,
    mut seed: Option<WorkspaceSeed>,
    stop: Arc<AtomicBool>,
) {
    let mut policy: Option<WorkspacePolicy> = None;
    let mut root = crate::shell_watch::ShellWatch::new(display, false);
    let mut next = Instant::now();
    let mut previous_error = String::new();
    while !stop.load(Ordering::Acquire) {
        if Instant::now() >= next {
            let result = match policy.as_mut() {
                Some(policy) => {
                    if !policy.pending
                        && previous_error.is_empty()
                        && root.as_mut().is_some_and(|watch| !watch.changed())
                        && matches!(policy.store.poll(Duration::ZERO), Ok(None))
                        && matches!(policy.legacy.poll(Duration::ZERO), Ok(None))
                    {
                        Ok(())
                    } else {
                        policy.reconcile()
                    }
                }
                None => WorkspacePolicy::connect(address, display, wm_window, seed.as_ref()).map(
                    |value| {
                        policy = Some(value);
                        seed = None;
                    },
                ),
            };
            match result {
                Ok(()) => {
                    previous_error.clear();
                    next = Instant::now() + RECONCILE_STEP;
                }
                Err(error) => {
                    let message = error.to_string();
                    if message != previous_error {
                        eprintln!("Hexface workspace policy: {message}");
                        previous_error = message;
                    }
                    if matches!(
                        error.downcast_ref::<crate::xfconf::XfconfError>(),
                        Some(
                            crate::xfconf::XfconfError::OwnerChanged
                                | crate::xfconf::XfconfError::Bus(_)
                        )
                    ) {
                        policy = None;
                    }
                    next = Instant::now() + RETRY_STEP;
                }
            }
        }
        let message = match bus.receive(Duration::from_millis(200)) {
            Ok(Some(message)) => message,
            Ok(None) => continue,
            Err(_) => break,
        };
        if message.kind != BusMessageKind::MethodCall {
            continue;
        }
        let response = handle(&message, policy.as_mut());
        if message.flags & BUS_NO_REPLY_EXPECTED != 0 {
            continue;
        }
        let result = match response {
            Ok(body) => bus.reply(&message, body),
            Err((name, message_text)) => {
                bus.reply_error(&message, name, vec![BusValue::String(message_text)])
            }
        };
        if result.is_err() {
            break;
        }
    }
}

fn handle(
    message: &BusMessage,
    policy: Option<&mut WorkspacePolicy>,
) -> Result<Vec<BusValue>, (&'static str, String)> {
    let fail = |error: Box<dyn Error>| {
        (
            FAILED,
            format!("{error}; reread state before retrying, saved intent may already have applied"),
        )
    };
    if message.path.as_deref() != Some(WORKSPACE_PATH) {
        return Err((
            "org.freedesktop.DBus.Error.UnknownObject",
            "unknown workspace object".into(),
        ));
    }
    if message.interface.as_deref() == Some(INTROSPECTABLE)
        && message.member.as_deref() == Some("Introspect")
        && message.body.is_empty()
    {
        return Ok(vec![BusValue::String(INTROSPECTION.into())]);
    }
    if message.interface.as_deref() != Some(WORKSPACE_INTERFACE) {
        return Err((
            "org.freedesktop.DBus.Error.UnknownMethod",
            "unknown workspace interface".into(),
        ));
    }
    let Some(policy) = policy else {
        return Err((
            FAILED,
            "workspace configuration service is not ready".into(),
        ));
    };
    match (message.member.as_deref(), message.body.as_slice()) {
        (Some("GetState"), []) => {
            policy.reconcile().map_err(fail)?;
            Ok(policy.state.body())
        }
        (Some("Apply"), [BusValue::U64(expected), BusValue::U32(count), names]) => {
            let names = bus_names(names).map_err(|error| (INVALID_ARGUMENTS, error.to_string()))?;
            let mut settings = WorkspaceSettings::new(*count, names)
                .map_err(|error| (INVALID_ARGUMENTS, error.to_string()))?;
            policy.reconcile().map_err(fail)?;
            if *expected != policy.state.revision {
                return Err((
                    CONFLICT,
                    "workspace settings changed; reload before applying".into(),
                ));
            }
            while settings.names.len() < policy.state.settings.names.len() {
                settings
                    .names
                    .push(policy.state.settings.names[settings.names.len()].clone());
            }
            policy.commit(settings).map_err(fail)?;
            Ok(policy.state.body())
        }
        (Some(method @ ("Insert" | "Delete")), body) => {
            let (expected, index, name) = match (method, body) {
                (
                    "Insert",
                    [
                        BusValue::U64(revision),
                        BusValue::U32(index),
                        BusValue::String(name),
                    ],
                ) => (*revision, *index, name.as_str()),
                ("Delete", [BusValue::U64(revision), BusValue::U32(index)]) => {
                    (*revision, *index, "")
                }
                _ => {
                    return Err((
                        INVALID_ARGUMENTS,
                        "workspace edit signature mismatch".into(),
                    ));
                }
            };
            policy.reconcile().map_err(fail)?;
            if expected != policy.state.revision {
                return Err((
                    CONFLICT,
                    "workspace settings changed; reload before editing".into(),
                ));
            }
            let edit = WorkspaceEdit {
                previous_count: policy.state.settings.count,
                index,
                insert: method == "Insert",
            };
            edit.settings(&policy.state.settings, name)
                .map_err(|error| (INVALID_ARGUMENTS, error.to_string()))?;
            policy.edit(edit, name).map_err(fail)?;
            Ok(policy.state.body())
        }
        (Some("Navigate"), [BusValue::U32(direction)]) => {
            policy.reconcile().map_err(fail)?;
            let words = policy
                .x11
                .words(policy.x11.root, b"_NET_DESKTOP_LAYOUT", b"CARDINAL", 4)
                .map_err(fail)?;
            let flag = |value: Option<XfconfValue>| -> WorkspaceResult<bool> {
                match value {
                    None => Ok(true),
                    Some(XfconfValue::Bool(value)) => Ok(value),
                    _ => Err("invalid workspace wrapping preference".into()),
                }
            };
            let wrap_layout = flag(
                policy
                    .legacy
                    .get("/general/wrap_layout")
                    .map_err(|e| fail(e.into()))?,
            )
            .map_err(fail)?;
            let wrap_cycle = flag(
                policy
                    .legacy
                    .get("/general/wrap_cycle")
                    .map_err(|e| fail(e.into()))?,
            )
            .map_err(fail)?;
            let target = WorkspaceLayout::new(policy.state.settings.count, &words)
                .and_then(|layout| {
                    layout.target(policy.state.current, *direction, wrap_layout, wrap_cycle)
                })
                .map_err(|e| (INVALID_ARGUMENTS, e.to_string()))?;
            policy.x11.select(target).map_err(fail)?;
            policy.state.current = target;
            Ok(policy.state.body())
        }
        (Some("GetState" | "Apply"), _) => Err((
            INVALID_ARGUMENTS,
            "workspace method signature mismatch".into(),
        )),
        _ => Err((
            "org.freedesktop.DBus.Error.UnknownMethod",
            "unknown workspace method".into(),
        )),
    }
}

fn bus_names(value: &BusValue) -> WorkspaceResult<Vec<String>> {
    let BusValue::Array {
        element_signature,
        values,
    } = value
    else {
        return Err("expected workspace string array".into());
    };
    if element_signature != "s" || values.len() > MAX_WORKSPACES as usize {
        return Err("invalid workspace name array".into());
    }
    values
        .iter()
        .map(|value| match value {
            BusValue::String(name) => Ok(name.clone()),
            _ => Err("invalid workspace name type".into()),
        })
        .collect()
}
