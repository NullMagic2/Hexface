//! Module: hexface.session_manager.clients
//! Purpose: Own bounded client identities, restore provenance and typed session properties.
//! Created: 2026-12-08
//! Architecture: D-Bus and future XSMP providers share this registry and property validation.
//! Transport credentials and owned startup generations are separate from caller supplied IDs.

use super::{CLIENT_PREFIX, LaunchTicket, MAX_CLIENTS, MAX_NAME_BYTES, MAX_REQUEST_BYTES, invalid};
use crate::desktop_bus::BusValue;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;

pub const CLIENT_INTERFACE: &str = "org.xfce.Session.Client";
pub const DEFAULT_PRIORITY: u8 = 50;
pub const DEFAULT_RESTART_STYLE: u8 = 0;
pub const MAX_PROPERTIES: usize = 256;
pub const MAX_PROPERTY_STRING: usize = 16 * 1024;
pub const MAX_PROPERTY_LIST: usize = 256;
const NONCE_BYTES: usize = 16;
const PROC_STAT_BYTES: u64 = 8192;
const PROC_START_TIME_INDEX: usize = 19;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub uid: u32,
    pub start_time: u64,
}

impl ProcessIdentity {
    /// The kernel start tick fences PID reuse. Daemon credentials supply PID/UID, and two bounded
    /// stat reads reject a process disappearing or changing while its identity is acquired.
    pub fn read(pid: u32, uid: u32) -> io::Result<Self> {
        if pid == 0 {
            return Err(invalid("Invalid client process"));
        }
        let path = format!("/proc/{pid}/stat");
        let read = || -> io::Result<u64> {
            let mut file = File::open(&path)?;
            if file.metadata()?.uid() != uid {
                return Err(invalid("Client process credential mismatch"));
            }
            let mut bytes = Vec::new();
            (&mut file)
                .take(PROC_STAT_BYTES + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() > PROC_STAT_BYTES as usize {
                return Err(invalid("Client process stat budget"));
            }
            let text = std::str::from_utf8(&bytes).map_err(|_| invalid("Invalid process stat"))?;
            text.rsplit_once(')')
                .and_then(|(_, tail)| tail.split_whitespace().nth(PROC_START_TIME_INDEX))
                .and_then(|s| s.parse().ok())
                .filter(|value| *value > 0)
                .ok_or_else(|| invalid("Invalid client start time"))
        };
        let start_time = read()?;
        if read()? != start_time {
            return Err(invalid("Client process generation changed"));
        }
        Ok(Self {
            pid,
            uid,
            start_time,
        })
    }

    pub fn is_current(self) -> bool {
        Self::read(self.pid, self.uid).is_ok_and(|current| current == self)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClientTransport {
    Dbus {
        sender: String,
        process: ProcessIdentity,
    },
    Xsmp {
        connection: u64,
        generation: u64,
    },
    Coordinator,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClientPhase {
    Pending,
    Running,
    Disconnected,
    RestartPending,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RestoreProvenance {
    pub ticket: LaunchTicket,
    pub source: String,
    pub process: Option<ProcessIdentity>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SmValue {
    String(String),
    Strings(Vec<String>),
    Byte(u8),
}

impl SmValue {
    pub fn from_bus(value: &BusValue) -> io::Result<Self> {
        match value {
            BusValue::String(value) => Ok(Self::String(value.clone())),
            BusValue::Byte(value) => Ok(Self::Byte(*value)),
            BusValue::Array {
                element_signature,
                values,
            } if element_signature == "s" => {
                let values = values
                    .iter()
                    .map(|value| match value {
                        BusValue::String(value) => Ok(value.clone()),
                        _ => Err(invalid("Invalid session property list")),
                    })
                    .collect::<io::Result<Vec<_>>>()?;
                Ok(Self::Strings(values))
            }
            _ => Err(invalid(
                "Session properties require string, string-list or byte",
            )),
        }
    }

    /// This converts typed XSMP property payloads only; ICE framing/authentication is separate.
    /// ARRAY8 strings must be UTF-8 without NUL, with one optional terminal NUL accepted.
    pub fn from_xsmp(kind: &str, values: &[Vec<u8>]) -> io::Result<Self> {
        if values.len() > MAX_PROPERTY_LIST
            || values.iter().map(Vec::len).sum::<usize>() > MAX_REQUEST_BYTES
        {
            return Err(invalid("XSMP property payload budget"));
        }
        let string = |bytes: &[u8]| -> io::Result<String> {
            let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
            if bytes.len() > MAX_PROPERTY_STRING || bytes.contains(&0) {
                return Err(invalid("Invalid XSMP string length or NUL"));
            }
            String::from_utf8(bytes.to_vec()).map_err(|_| invalid("Non-UTF8 XSMP string"))
        };
        match kind {
            "ARRAY8" if values.len() == 1 => Ok(Self::String(string(&values[0])?)),
            "LISTofARRAY8" if values.len() <= MAX_PROPERTY_LIST => Ok(Self::Strings(
                values
                    .iter()
                    .map(|s| string(s))
                    .collect::<io::Result<_>>()?,
            )),
            "CARD8" if values.len() == 1 && values[0].len() == 1 => Ok(Self::Byte(values[0][0])),
            _ => Err(invalid("Invalid XSMP property type or cardinality")),
        }
    }

    pub fn to_xsmp(&self) -> (&'static str, Vec<Vec<u8>>) {
        match self {
            Self::String(value) => ("ARRAY8", vec![value.as_bytes().to_vec()]),
            Self::Strings(values) => (
                "LISTofARRAY8",
                values.iter().map(|s| s.as_bytes().to_vec()).collect(),
            ),
            Self::Byte(value) => ("CARD8", vec![vec![*value]]),
        }
    }

    pub fn to_bus(&self) -> BusValue {
        match self {
            Self::String(value) => BusValue::String(value.clone()),
            Self::Strings(values) => BusValue::Array {
                element_signature: "s".into(),
                values: values.iter().cloned().map(BusValue::String).collect(),
            },
            Self::Byte(value) => BusValue::Byte(*value),
        }
    }

    fn size(&self) -> usize {
        match self {
            Self::String(value) => value.len() + 1,
            Self::Strings(values) => values.iter().map(|v| v.len() + 1).sum(),
            Self::Byte(_) => 1,
        }
    }

    fn validate(&self) -> io::Result<()> {
        let valid = |value: &str| value.len() <= MAX_PROPERTY_STRING && !value.contains('\0');
        let accepted = match self {
            Self::String(value) => valid(value),
            Self::Strings(values) => {
                values.len() <= MAX_PROPERTY_LIST && values.iter().all(|s| valid(s))
            }
            Self::Byte(_) => true,
        };
        if !accepted || self.size() > MAX_REQUEST_BYTES {
            return Err(invalid("Session property value budget or encoding"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClientEvent {
    StateChanged { old: u32, new: u32 },
    PropertyChanged { name: String, value: SmValue },
    PropertyDeleted(String),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SmProperties(BTreeMap<String, SmValue>);

fn property_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.len() > MAX_NAME_BYTES
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(invalid("Invalid session property name"));
    }
    Ok(())
}

impl SmProperties {
    pub fn entries(&self) -> impl Iterator<Item = (&String, &SmValue)> {
        self.0.iter()
    }

    pub fn get(&self, name: &str) -> Option<&SmValue> {
        self.0.get(name)
    }

    pub fn priority(&self) -> u8 {
        match self.get("_GSM_Priority") {
            Some(SmValue::Byte(value)) => *value,
            _ => DEFAULT_PRIORITY,
        }
    }

    pub fn restart_style(&self) -> u8 {
        match self.get("RestartStyleHint") {
            Some(SmValue::Byte(value)) => *value,
            _ => DEFAULT_RESTART_STYLE,
        }
    }

    pub fn from_bus(value: &BusValue) -> io::Result<Vec<(String, SmValue)>> {
        let BusValue::Array {
            element_signature,
            values,
        } = value
        else {
            return Err(invalid("Expected property dictionary"));
        };
        if element_signature != "{sv}" || values.len() > MAX_PROPERTIES {
            return Err(invalid("Invalid property dictionary or count"));
        }
        values
            .iter()
            .map(|entry| {
                let BusValue::DictEntry(key, value) = entry else {
                    return Err(invalid("Invalid property entry"));
                };
                let (BusValue::String(name), BusValue::Variant(value)) =
                    (key.as_ref(), value.as_ref())
                else {
                    return Err(invalid("Invalid property variant"));
                };
                Ok((name.clone(), SmValue::from_bus(value)?))
            })
            .collect()
    }

    pub fn names(value: &BusValue) -> io::Result<Vec<String>> {
        let BusValue::Array {
            element_signature,
            values,
        } = value
        else {
            return Err(invalid("Expected property names"));
        };
        if element_signature != "s" || values.len() > MAX_PROPERTIES {
            return Err(invalid("Property name count or type"));
        }
        let mut seen = BTreeSet::new();
        values
            .iter()
            .map(|value| {
                let BusValue::String(name) = value else {
                    return Err(invalid("Invalid property name"));
                };
                property_name(name)?;
                if !seen.insert(name) {
                    return Err(invalid("Duplicate property name"));
                }
                Ok(name.clone())
            })
            .collect()
    }

    pub fn to_bus(&self, names: Option<&[String]>) -> BusValue {
        BusValue::Array {
            element_signature: "{sv}".into(),
            values: self
                .0
                .iter()
                .filter(|(name, _)| names.is_none_or(|names| names.contains(name)))
                .map(|(name, value)| {
                    BusValue::DictEntry(
                        Box::new(BusValue::String(name.clone())),
                        Box::new(BusValue::Variant(Box::new(value.to_bus()))),
                    )
                })
                .collect(),
        }
    }

    /// A whole edit is validated before changing the store. Unknown bounded names retain source
    /// extension support; known SM fields have fixed types. ProcessID is credential-owned.
    pub fn set(&mut self, changes: Vec<(String, SmValue)>) -> io::Result<Vec<ClientEvent>> {
        if changes.len() > MAX_PROPERTIES {
            return Err(invalid("Property edit count"));
        }
        let mut candidate = self.clone();
        let mut seen = BTreeSet::new();
        let mut events = Vec::new();
        for (name, value) in changes {
            property_name(&name)?;
            value.validate()?;
            if !seen.insert(name.clone()) || name == "ProcessID" {
                return Err(invalid("Duplicate or credential-owned property"));
            }
            let typed = match name.as_str() {
                "CloneCommand" | "DiscardCommand" | "Environment" | "ResignCommand"
                | "RestartCommand" | "ShutdownCommand" => matches!(value, SmValue::Strings(_)),
                "CurrentDirectory" | "_GSM_DesktopFile" | "Program" | "UserID" => {
                    matches!(value, SmValue::String(_))
                }
                "_GSM_Priority" => matches!(value, SmValue::Byte(_)),
                "RestartStyleHint" => matches!(value, SmValue::Byte(0..=3)),
                _ => true,
            };
            if !typed {
                return Err(invalid("Wrong type or value for standard session property"));
            }
            if name == "RestartCommand"
                && matches!(&value, SmValue::Strings(argv) if argv.is_empty() || argv[0].is_empty())
            {
                return Err(invalid("Empty restart command"));
            }
            if candidate.0.get(&name) != Some(&value) {
                events.push(ClientEvent::PropertyChanged {
                    name: name.clone(),
                    value: value.clone(),
                });
                candidate.0.insert(name, value);
            }
        }
        if candidate.0.len() > MAX_PROPERTIES
            || candidate
                .0
                .iter()
                .map(|(name, value)| name.len() + value.size())
                .sum::<usize>()
                > MAX_REQUEST_BYTES
        {
            return Err(invalid("Client property storage budget"));
        }
        *self = candidate;
        Ok(events)
    }

    /// XSMP ProcessID is descriptive client data, never a credential or a signal target.
    pub(super) fn set_xsmp(
        &mut self,
        changes: Vec<(String, SmValue)>,
    ) -> io::Result<Vec<ClientEvent>> {
        if changes.len() > MAX_PROPERTIES {
            return Err(invalid("Property edit count"));
        }
        let mut candidate = self.clone();
        let mut events = Vec::new();
        let mut seen = BTreeSet::new();
        let mut ordinary = Vec::new();
        for (name, value) in changes {
            if !seen.insert(name.clone()) {
                return Err(invalid("Duplicate XSMP property"));
            }
            if name == "ProcessID" {
                value.validate()?;
                if !matches!(&value,SmValue::String(text) if text.parse::<u32>().is_ok_and(|pid|pid>0))
                {
                    return Err(invalid("Invalid descriptive XSMP PID"));
                }
                if candidate.0.get(&name) != Some(&value) {
                    candidate.0.insert(name.clone(), value.clone());
                    events.push(ClientEvent::PropertyChanged { name, value });
                }
            } else {
                ordinary.push((name, value));
            }
        }
        events.extend(candidate.set(ordinary)?);
        *self = candidate;
        Ok(events)
    }

    pub(super) fn delete_xsmp(&mut self, names: &[String]) -> io::Result<Vec<ClientEvent>> {
        let mut candidate = self.clone();
        let ordinary = names
            .iter()
            .filter(|name| name.as_str() != "ProcessID")
            .cloned()
            .collect::<Vec<_>>();
        if names.len() > MAX_PROPERTIES
            || names.iter().collect::<BTreeSet<_>>().len() != names.len()
        {
            return Err(invalid("Invalid XSMP deletion"));
        }
        let mut events = candidate.delete(&ordinary)?;
        if names.iter().any(|name| name == "ProcessID") && candidate.0.remove("ProcessID").is_some()
        {
            events.push(ClientEvent::PropertyDeleted("ProcessID".into()));
        }
        *self = candidate;
        Ok(events)
    }

    pub fn delete(&mut self, names: &[String]) -> io::Result<Vec<ClientEvent>> {
        if names.len() > MAX_PROPERTIES {
            return Err(invalid("Property deletion count"));
        }
        let mut seen = BTreeSet::new();
        for name in names {
            property_name(name)?;
            if !seen.insert(name) || name == "ProcessID" {
                return Err(invalid("Duplicate or credential-owned property"));
            }
        }
        Ok(names
            .iter()
            .filter_map(|name| {
                self.0
                    .remove(name)
                    .map(|_| ClientEvent::PropertyDeleted(name.clone()))
            })
            .collect())
    }

    pub(super) fn process(&mut self, process: ProcessIdentity) {
        self.0
            .insert("ProcessID".into(), SmValue::String(process.pid.to_string()));
    }
}

#[derive(Clone, Debug)]
pub struct SessionClient {
    pub id: String,
    pub path: String,
    pub app_id: String,
    pub startup_id: String,
    pub phase: ClientPhase,
    pub transport: Option<ClientTransport>,
    pub provenance: Option<RestoreProvenance>,
    pub properties: SmProperties,
    pub(super) protocol_state: u32,
}

impl SessionClient {
    pub fn state(&self) -> u32 {
        if self.phase == ClientPhase::Running {
            self.protocol_state
        } else {
            7
        }
    }

    pub fn owned_by(&self, sender: &str, process: ProcessIdentity) -> bool {
        self.phase == ClientPhase::Running
            && self.transport.as_ref()
                == Some(&ClientTransport::Dbus {
                    sender: sender.into(),
                    process,
                })
    }
}

#[derive(Clone)]
pub struct ClientRegistry {
    records: Vec<SessionClient>,
    paths: Vec<String>,
    limit: usize,
    nonce: String,
    next: u64,
}

impl ClientRegistry {
    pub fn new(limit: usize) -> io::Result<Self> {
        if limit == 0 || limit > MAX_CLIENTS {
            return Err(invalid("Client registry limit"));
        }
        let mut nonce = [0; NONCE_BYTES];
        File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        Ok(Self {
            records: Vec::new(),
            paths: Vec::new(),
            limit,
            nonce: nonce.iter().map(|b| format!("{b:02x}")).collect(),
            next: 0,
        })
    }

    pub fn clients(&self) -> &[SessionClient] {
        &self.records
    }

    pub fn paths(&self) -> &[String] {
        &self.paths
    }

    pub fn running(&self, path: &str) -> Option<&SessionClient> {
        self.records
            .iter()
            .find(|client| client.path == path && client.phase == ClientPhase::Running)
    }

    pub fn running_mut(&mut self, path: &str) -> Option<&mut SessionClient> {
        self.records
            .iter_mut()
            .find(|client| client.path == path && client.phase == ClientPhase::Running)
    }

    fn refresh(&mut self) {
        self.paths = self
            .records
            .iter()
            .filter(|client| client.phase == ClientPhase::Running)
            .map(|client| client.path.clone())
            .collect();
    }

    fn allocate(&mut self, id: Option<String>) -> io::Result<SessionClient> {
        if self.records.len() >= self.limit {
            let expired = self
                .records
                .iter()
                .position(|client| {
                    client.phase == ClientPhase::Disconnected && client.provenance.is_none()
                })
                .ok_or_else(|| invalid("Client registry full"))?;
            self.records.remove(expired);
        }
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| invalid("Client sequence exhausted"))?;
        let token = format!("{}_{}", self.nonce, self.next);
        Ok(SessionClient {
            id: id.unwrap_or_else(|| format!("hexface_{token}")),
            path: format!("{CLIENT_PREFIX}Client{token}"),
            app_id: String::new(),
            startup_id: String::new(),
            phase: ClientPhase::Pending,
            transport: None,
            provenance: None,
            properties: SmProperties::default(),
            protocol_state: 0,
        })
    }

    /// Reserve a generation from the admitted startup plan, never from an untrusted prior ID.
    /// A replacement invalidates the old object path even if the logical restore ID is reused.
    pub fn reserve(
        &mut self,
        id: &str,
        provenance: RestoreProvenance,
        properties: SmProperties,
    ) -> io::Result<()> {
        identity_text(id, false)?;
        if provenance.ticket.generation == 0 || provenance.source.len() > MAX_NAME_BYTES {
            return Err(invalid("Invalid restore provenance"));
        }
        let mut properties = properties;
        let mut provenance = provenance;
        if let Some(existing) = self.records.iter_mut().find(|client| {
            client
                .provenance
                .as_ref()
                .is_some_and(|p| p.ticket.index == provenance.ticket.index)
        }) {
            let previous = existing.provenance.as_ref().unwrap();
            if previous.ticket.generation > provenance.ticket.generation {
                return Err(invalid("Stale startup generation"));
            }
            if previous.ticket == provenance.ticket
                && (existing.id != id
                    || previous.source != provenance.source
                    || matches!((previous.process, provenance.process), (Some(old), Some(new)) if old != new))
            {
                return Err(invalid("Startup generation identity changed"));
            }
            properties = existing.properties.clone();
            if existing
                .provenance
                .as_ref()
                .is_some_and(|p| p.ticket == provenance.ticket)
            {
                // Losing process visibility never erases an already bound kernel generation.
                if provenance.process.is_none() {
                    provenance.process = previous.process;
                }
                existing.provenance = Some(provenance);
                return Ok(());
            }
        }
        if self.records.iter().any(|client| {
            client.id == id
                && client
                    .provenance
                    .as_ref()
                    .is_none_or(|p| p.ticket.index != provenance.ticket.index)
        }) {
            return Err(invalid("Duplicate startup client identity"));
        }
        self.records.retain(|client| {
            client
                .provenance
                .as_ref()
                .is_none_or(|p| p.ticket.index != provenance.ticket.index)
        });
        self.refresh();
        let mut record = self.allocate(Some(id.into()))?;
        record.provenance = Some(provenance);
        record.properties = properties;
        self.records.push(record);
        Ok(())
    }

    pub fn register(
        &mut self,
        app_id: &str,
        startup_id: &str,
        transport: ClientTransport,
    ) -> io::Result<String> {
        self.register_with_claim(app_id, startup_id, transport, None)
    }

    /// An authenticated XSMP provider supplies the coordinator's exact pending ticket. A wire
    /// previous ID alone never grants another generation's reservation. No ICE listener is opened.
    pub fn register_restored_xsmp(
        &mut self,
        app_id: &str,
        previous_id: &str,
        connection: u64,
        generation: u64,
        ticket: LaunchTicket,
    ) -> io::Result<String> {
        if previous_id.is_empty() {
            return Err(invalid("Restored XSMP client requires a previous ID"));
        }
        self.register_with_claim(
            app_id,
            previous_id,
            ClientTransport::Xsmp {
                connection,
                generation,
            },
            Some(ticket),
        )
    }

    fn register_with_claim(
        &mut self,
        app_id: &str,
        startup_id: &str,
        transport: ClientTransport,
        claim: Option<LaunchTicket>,
    ) -> io::Result<String> {
        identity_text(app_id, true)?;
        identity_text(startup_id, true)?;
        if matches!(transport, ClientTransport::Coordinator) {
            return Err(invalid("Coordinator requires explicit object admission"));
        }
        let valid_transport = match &transport {
            ClientTransport::Dbus { sender, process } => {
                sender.starts_with(':')
                    && sender.len() <= MAX_NAME_BYTES
                    && !sender.chars().any(char::is_control)
                    && process.pid > 0
                    && process.start_time > 0
            }
            ClientTransport::Xsmp {
                connection,
                generation,
            } => *connection > 0 && *generation > 0,
            ClientTransport::Coordinator => false,
        };
        if !valid_transport {
            return Err(invalid("Invalid provider identity"));
        }
        if self.records.iter().any(|client| {
            client.phase == ClientPhase::Running
                && match (&client.transport, &transport) {
                    (
                        Some(ClientTransport::Dbus { sender: old, .. }),
                        ClientTransport::Dbus { sender: new, .. },
                    ) => old == new,
                    (
                        Some(ClientTransport::Xsmp {
                            connection: old, ..
                        }),
                        ClientTransport::Xsmp {
                            connection: new, ..
                        },
                    ) => old == new,
                    _ => false,
                }
        }) {
            return Err(invalid("Transport already registered"));
        }
        let process = match &transport {
            ClientTransport::Dbus { process, .. } => Some(*process),
            _ => None,
        };
        let mut matches = self.records.iter().enumerate().filter(|(_, client)| {
            client.phase == ClientPhase::Pending
                && client.provenance.as_ref().is_some_and(|p| {
                    (p.process.is_some() && p.process == process)
                        || (matches!(transport, ClientTransport::Xsmp { .. })
                            && claim == Some(p.ticket))
                })
                && (startup_id.is_empty() || client.id == startup_id)
        });
        let index = matches.next().map(|(index, _)| index);
        if matches.next().is_some() {
            return Err(invalid("Ambiguous startup process"));
        }
        if index.is_none()
            && !startup_id.is_empty()
            && self.records.iter().any(|client| {
                client.id == startup_id
                    || (client.phase == ClientPhase::Running && client.startup_id == startup_id)
            })
        {
            return Err(invalid(
                "Prior client ID belongs to another generation or transport",
            ));
        }
        if index.is_none()
            && matches!(transport, ClientTransport::Xsmp { .. })
            && !startup_id.is_empty()
        {
            return Err(invalid("Unknown or stale XSMP restore claim"));
        }
        let index = match index {
            Some(index) => index,
            None => {
                let record = self.allocate(None)?;
                self.records.push(record);
                self.records.len() - 1
            }
        };
        let client = &mut self.records[index];
        client.app_id = app_id.into();
        client.startup_id = startup_id.into();
        client.phase = ClientPhase::Running;
        if let Some(process) = process {
            client.properties.process(process);
        }
        client.transport = Some(transport);
        let path = client.path.clone();
        self.refresh();
        Ok(path)
    }

    /// Internal coordinators may admit a pre-exported object. Public transports cannot use this
    /// path adapter to impersonate an authenticated D-Bus or future XSMP connection.
    pub fn admit_object(&mut self, path: &str) -> io::Result<()> {
        let suffix = path
            .strip_prefix(CLIENT_PREFIX)
            .ok_or_else(|| invalid("Invalid client path"))?;
        if path.len() > super::MAX_OBJECT_PATH_BYTES
            || suffix.is_empty()
            || !suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || self.records.iter().any(|client| client.path == path)
        {
            return Err(invalid("Invalid or duplicate client object"));
        }
        let mut record = self.allocate(None)?;
        record.path = path.into();
        record.phase = ClientPhase::Running;
        record.transport = Some(ClientTransport::Coordinator);
        self.records.push(record);
        self.refresh();
        Ok(())
    }

    pub fn disconnect(&mut self, path: &str) -> io::Result<ClientEvent> {
        let client = self
            .running_mut(path)
            .ok_or_else(|| invalid("Unknown running client"))?;
        let old = client.state();
        client.phase = if client.provenance.is_some() {
            ClientPhase::RestartPending
        } else {
            ClientPhase::Disconnected
        };
        client.transport = None;
        self.refresh();
        Ok(ClientEvent::StateChanged { old, new: 7 })
    }

    pub fn resign_retained(&mut self, path: &str) -> io::Result<()> {
        let client = self
            .records
            .iter_mut()
            .find(|client| {
                client.path == path
                    && matches!(
                        client.phase,
                        ClientPhase::Disconnected | ClientPhase::RestartPending
                    )
                    && client.properties.restart_style() == super::RestartStyle::Anyway as u8
            })
            .ok_or_else(|| invalid("Resign requires retained client"))?;
        client.properties.set(vec![(
            "RestartStyleHint".into(),
            SmValue::Byte(super::RestartStyle::Never as u8),
        )])?;
        Ok(())
    }

    pub fn owner_paths(&self, sender: &str) -> Vec<String> {
        self.records.iter().filter(|client| client.phase == ClientPhase::Running && matches!(&client.transport, Some(ClientTransport::Dbus { sender: owner, .. }) if owner == sender)).map(|client| client.path.clone()).collect()
    }

    pub fn value(&self) -> Value {
        json!(self.records.iter().map(|client| json!({"id":client.id,"path":client.path,"app_id":client.app_id,"startup_id":client.startup_id,"phase":format!("{:?}",client.phase),"transport":format!("{:?}",client.transport),"restore":client.provenance.as_ref().map(|p|json!({"generation":p.ticket.generation,"index":p.ticket.index,"source":p.source})),"priority":client.properties.priority(),"restart_style":client.properties.restart_style()})).collect::<Vec<_>>())
    }
}

fn identity_text(value: &str, empty: bool) -> io::Result<()> {
    if (!empty && value.is_empty())
        || value.len() > MAX_NAME_BYTES
        || value.chars().any(char::is_control)
    {
        return Err(invalid("Invalid client identity text"));
    }
    Ok(())
}
