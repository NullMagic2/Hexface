//! Module: hexface.session_manager.legacy
//! Purpose: Collect bounded X11R5 restart records without relaunching or terminating clients.
//! Created: 2026-12-08
//! Architecture: A dedicated installed-SDK X11 connection observes all setup screens and owns
//! its event interests. XFCE 4.20.4 legacy behavior and ICCCM Appendix C are reference inputs.
use super::{MAX_CLIENTS, ProcessIdentity, invalid, other};
use crate::x11::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::time::{Duration, Instant};

pub const LEGACY_SAVE_TIMEOUT: Duration = Duration::from_secs(4);
const IO_TIMEOUT: Duration = Duration::from_millis(100);
const MAX_PROPERTY_BYTES: usize = 16 * 1024;
const MAX_ARGUMENTS: usize = 64;
const MAX_TREE_DEPTH: usize = 8;
const MAX_TREE_NODES: usize = MAX_CLIENTS * 4;
const EVENT_BATCH: usize = 256;
const SEQUENCE_MODULUS: u64 = 1 << 16;
const MAX_DISCOVERY_WORK: usize = 16;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LegacyRecord {
    pub leader: u32,
    pub screen: usize,
    pub command: Vec<String>,
    pub machine: String,
    pub instance: String,
    pub class: String,
}

impl LegacyRecord {
    pub fn value(&self) -> Value {
        json!({"leader":self.leader,"screen":self.screen,"command":self.command,"machine":self.machine,"instance":self.instance,"class":self.class})
    }
}

/// WM_COMMAND is a NUL-separated argv, never shell text. Reject partial/non-UTF8/empty programs.
pub fn decode_legacy_command(bytes: &[u8]) -> io::Result<Vec<String>> {
    if bytes.is_empty() || bytes.len() > MAX_PROPERTY_BYTES {
        return Err(invalid("Legacy command byte budget"));
    }
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    let values = bytes
        .split(|byte| *byte == 0)
        .map(|value| {
            String::from_utf8(value.to_vec()).map_err(|_| invalid("Legacy argv must be UTF-8"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    if values.len() > MAX_ARGUMENTS || values.first().is_none_or(String::is_empty) {
        return Err(invalid("Legacy command argument budget"));
    }
    Ok(values)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Disposition {
    Waiting,
    Ready,
    TimedOut,
    Disappeared,
    NotRestartable,
    Managed,
    Invalid,
    Cancelled,
}

struct Target {
    leader: u32,
    screen: usize,
    windows: BTreeSet<u32>,
    class: Vec<u8>,
    requested: bool,
    sent: Option<u64>,
    subscribed: u64,
    acknowledged: bool,
    disposition: Disposition,
}

pub struct LegacyCapture {
    connection: Option<X11Connection>,
    generation: u64,
    deadline: Instant,
    roots: Vec<u32>,
    atoms: BTreeMap<&'static str, X11Atom>,
    queue: VecDeque<(u32, usize, usize)>,
    visited: BTreeSet<u32>,
    targets: BTreeMap<u32, Target>,
    records: Vec<LegacyRecord>,
    limit: usize,
    finished: bool,
    failed: bool,
    local_host: String,
}

impl LegacyCapture {
    pub fn begin(display: &str, generation: u64, limit: usize, now: Instant) -> io::Result<Self> {
        if generation == 0 || limit == 0 || limit > MAX_CLIENTS {
            return Err(invalid("Legacy capture bounds"));
        }
        let mut connection = X11Connection::connect(
            X11Display::parse(display).map_err(other)?,
            crate::toolkit_init::xauthority_cookie(display).as_ref(),
            IO_TIMEOUT,
        )
        .map_err(other)?;
        let roots = connection
            .setup()
            .screens
            .iter()
            .map(|screen| screen.root)
            .collect::<Vec<_>>();
        let mut atoms = BTreeMap::new();
        for name in [
            "WINDOW",
            "ATOM",
            "STRING",
            "CARDINAL",
            "WM_STATE",
            "WM_CLIENT_LEADER",
            "SM_CLIENT_ID",
            "WM_PROTOCOLS",
            "WM_SAVE_YOURSELF",
            "WM_COMMAND",
            "WM_CLASS",
            "WM_CLIENT_MACHINE",
            "_NET_CLIENT_LIST",
            "_NET_WM_PID",
        ] {
            atoms.insert(
                name,
                connection
                    .intern_atom(
                        &X11AtomName::new(name.as_bytes().to_vec()).map_err(other)?,
                        false,
                    )
                    .map_err(other)?
                    .ok_or_else(|| invalid("Missing legacy atom"))?,
            );
        }
        let queue = roots
            .iter()
            .enumerate()
            .map(|(screen, root)| (*root, screen, 0))
            .collect();
        let local_host = std::fs::read_to_string("/proc/sys/kernel/hostname")?
            .trim()
            .to_owned();
        Ok(Self {
            connection: Some(connection),
            generation,
            deadline: now
                .checked_add(LEGACY_SAVE_TIMEOUT)
                .ok_or_else(|| invalid("Legacy deadline overflow"))?,
            roots,
            atoms,
            queue,
            visited: BTreeSet::new(),
            targets: BTreeMap::new(),
            records: Vec::new(),
            limit,
            finished: false,
            failed: false,
            local_host,
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn complete(&self) -> bool {
        self.finished
    }
    pub fn success(&self) -> bool {
        self.finished && !self.failed
    }
    pub fn records(&self) -> &[LegacyRecord] {
        &self.records
    }

    fn connection(&mut self) -> io::Result<&mut X11Connection> {
        self.connection
            .as_mut()
            .ok_or_else(|| invalid("Legacy capture connection closed"))
    }

    fn property(
        &mut self,
        window: u32,
        name: &'static str,
        kind: &'static str,
    ) -> io::Result<Option<X11PropertyData>> {
        let atom = self.atoms[name];
        let kind = self.atoms[kind];
        let peer = self.connection()?.peer_window(window).map_err(other)?;
        let reply = self
            .connection()?
            .get_property(
                peer,
                atom,
                Some(kind),
                0,
                (MAX_PROPERTY_BYTES / 4) as u32,
                false,
            )
            .map_err(other)?;
        if reply.property_type.is_none() {
            return Ok(None);
        }
        if reply.property_type != Some(kind) || reply.bytes_after != 0 {
            return Err(invalid("Legacy property type or byte budget"));
        }
        Ok(reply.data)
    }

    fn words(
        &mut self,
        window: u32,
        name: &'static str,
        kind: &'static str,
    ) -> io::Result<Option<Vec<u32>>> {
        self.property(window, name, kind)?
            .map(|data| {
                if data.format() != 32 {
                    return Err(invalid("Legacy word property format"));
                }
                Ok(data
                    .encoded()
                    .chunks_exact(4)
                    .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
                    .collect())
            })
            .transpose()
    }

    fn text(&mut self, window: u32, name: &'static str) -> io::Result<Option<Vec<u8>>> {
        self.property(window, name, "STRING")?
            .map(|data| {
                if data.format() != 8 {
                    return Err(invalid("Legacy text property format"));
                }
                Ok(data.encoded().to_vec())
            })
            .transpose()
    }

    fn managed(&mut self, window: u32, processes: &[ProcessIdentity]) -> io::Result<bool> {
        if self
            .text(window, "SM_CLIENT_ID")?
            .is_some_and(|value| !value.is_empty())
        {
            return Ok(true);
        }
        let pid = self.words(window, "_NET_WM_PID", "CARDINAL")?;
        Ok(pid.is_some_and(|values| {
            values.len() == 1
                && processes
                    .iter()
                    .any(|process| process.pid == values[0] && process.is_current())
        }))
    }

    fn leader(&mut self, window: u32) -> io::Result<u32> {
        match self.words(window, "WM_CLIENT_LEADER", "WINDOW")? {
            None => Ok(window),
            Some(values) if values.len() == 1 && values[0] != 0 => Ok(values[0]),
            _ => Err(invalid("Malformed client leader")),
        }
    }

    fn enqueue(
        &mut self,
        windows: impl IntoIterator<Item = u32>,
        screen: usize,
        depth: usize,
    ) -> io::Result<()> {
        for window in windows {
            if window == 0 || self.visited.contains(&window) {
                continue;
            }
            if self.queue.len() + self.visited.len() >= MAX_TREE_NODES {
                return Err(invalid("Legacy discovery node budget"));
            }
            self.queue.push_back((window, screen, depth));
        }
        Ok(())
    }

    fn discover(
        &mut self,
        window: u32,
        screen: usize,
        depth: usize,
        processes: &[ProcessIdentity],
    ) -> io::Result<()> {
        if !self.visited.insert(window) {
            return Ok(());
        }
        let peer = self.connection()?.peer_window(window).map_err(other)?;
        if depth == 0 {
            if let Some(windows) = self.words(window, "_NET_CLIENT_LIST", "WINDOW")? {
                self.enqueue(windows, screen, 1)?;
                return Ok(());
            }
        } else {
            let attributes = self
                .connection()?
                .query_window_attributes(peer)
                .map_err(other)?;
            if attributes.override_redirect || attributes.input_only {
                return Ok(());
            }
            let state = self.words(window, "WM_STATE", "WM_STATE")?;
            let command = self.text(window, "WM_COMMAND")?;
            let protocols = self
                .words(window, "WM_PROTOCOLS", "ATOM")?
                .unwrap_or_default();
            let mapped = attributes.map_state == X11WindowMapState::Viewable;
            let candidate = state
                .as_ref()
                .is_some_and(|values| matches!(values.first(), Some(1 | 3)))
                || (depth == 1
                    && mapped
                    && (command.is_some()
                        || protocols.contains(&self.atoms["WM_SAVE_YOURSELF"].id())));
            if candidate {
                let leader = self.leader(window)?;
                let is_managed =
                    self.managed(window, processes)? || self.managed(leader, processes)?;
                if let Some(target) = self.targets.get_mut(&leader) {
                    target.windows.insert(window);
                    if is_managed {
                        target.disposition = Disposition::Managed;
                    }
                    return Ok(());
                }
                if self.targets.len() >= self.limit {
                    return Err(invalid("Legacy group count budget"));
                }
                let leader_peer = self.connection()?.peer_window(leader).map_err(other)?;
                let geometry = self
                    .connection()?
                    .query_window_geometry(leader_peer)
                    .map_err(other)?;
                let leader_screen = self
                    .roots
                    .iter()
                    .position(|root| *root == geometry.root.id())
                    .ok_or_else(|| invalid("Legacy leader outside admitted roots"))?;
                let class = self.text(leader, "WM_CLASS")?.unwrap_or_default();
                let requested = self
                    .words(leader, "WM_PROTOCOLS", "ATOM")?
                    .unwrap_or_default()
                    .contains(&self.atoms["WM_SAVE_YOURSELF"].id());
                let subscription = self
                    .connection()?
                    .set_peer_event_mask(
                        leader_peer,
                        X11EventMask::from_bits(
                            X11EventMask::PROPERTY_CHANGED.bits() | X11EventMask::STRUCTURE.bits(),
                        )
                        .map_err(other)?,
                    )
                    .map_err(other)?;
                self.connection()?
                    .query_window_attributes(leader_peer)
                    .map_err(other)?;
                self.targets.insert(
                    leader,
                    Target {
                        leader,
                        screen: leader_screen,
                        windows: BTreeSet::from([window]),
                        class,
                        requested,
                        sent: None,
                        subscribed: subscription.sequence,
                        acknowledged: false,
                        disposition: if is_managed {
                            Disposition::Managed
                        } else {
                            Disposition::Waiting
                        },
                    },
                );
                return Ok(());
            }
        }
        if depth < MAX_TREE_DEPTH {
            let children = self
                .connection()?
                .query_window_tree(peer)
                .map_err(other)?
                .children;
            self.enqueue(
                children.into_iter().map(|window| window.id()),
                screen,
                depth + 1,
            )?;
        }
        Ok(())
    }

    fn dispatch(&mut self) -> io::Result<()> {
        let ids = self
            .targets
            .iter()
            .filter(|(_, target)| {
                target.disposition == Disposition::Waiting
                    && target.requested
                    && target.sent.is_none()
            })
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in ids {
            let peer = self.connection()?.peer_window(id).map_err(other)?;
            let message_type = self.atoms["WM_PROTOCOLS"];
            let save = self.atoms["WM_SAVE_YOURSELF"].id();
            let result = self
                .connection()?
                .desktop_operation(X11DesktopOperation::SelectedClientMessage {
                    destination: peer,
                    window: peer,
                    message_type,
                    payload: [save, 0, 0, 0, 0],
                    event_mask: X11EventMask::from_bits(0).map_err(other)?,
                })
                .map_err(other)?;
            let X11DesktopResult::Sent(request) = result else {
                return Err(invalid("Unexpected legacy send receipt"));
            };
            self.targets.get_mut(&id).unwrap().sent = Some(request.sequence);
        }
        Ok(())
    }

    fn drain(&mut self) -> io::Result<bool> {
        for _ in 0..EVENT_BATCH {
            let Some(observation) = self
                .connection()?
                .poll_observed_message(Duration::ZERO)
                .map_err(other)?
            else {
                return Ok(true);
            };
            let issued = self
                .connection()?
                .request_serial_snapshot()
                .map_err(other)?
                .next_sequence()
                .saturating_sub(1);
            let X11ServerMessage::Event(event) = observation.message() else {
                continue;
            };
            if event.synthetic {
                continue;
            }
            match event.kind {
                X11EventKind::Destroy { window, .. } => {
                    if let Some(target) = self.targets.get_mut(&window) {
                        target.disposition = Disposition::Disappeared;
                        self.failed = true;
                    }
                }
                X11EventKind::PropertyChanged {
                    window,
                    atom,
                    state,
                    ..
                } if atom == self.atoms["WM_COMMAND"].id()
                    && state == X11PropertyState::NewValue =>
                {
                    if let Some(target) = self.targets.get_mut(&window) {
                        // The installed SDK expands input serials only. Qualify this raw
                        // property serial in a strictly shorter-than-one-wrap subscription span.
                        if let (Some(sent), Some(low)) = (target.sent, event.sequence) {
                            let mut seen = (issued & !(SEQUENCE_MODULUS - 1)) | u64::from(low);
                            if seen > issued {
                                seen = seen.wrapping_sub(SEQUENCE_MODULUS);
                            }
                            if issued.saturating_sub(target.subscribed) < SEQUENCE_MODULUS
                                && seen >= sent
                                && seen <= issued
                            {
                                target.acknowledged = true;
                            }
                        }
                    }
                }
                _ => (),
            }
        }
        Ok(false)
    }

    fn record(
        &mut self,
        id: u32,
        processes: &[ProcessIdentity],
    ) -> io::Result<Option<LegacyRecord>> {
        let target = &self.targets[&id];
        let windows = target
            .windows
            .iter()
            .copied()
            .chain(std::iter::once(id))
            .collect::<BTreeSet<_>>();
        let expected_class = target.class.clone();
        let screen = target.screen;
        if self.text(id, "WM_CLASS")?.unwrap_or_default() != expected_class {
            return Err(invalid("Legacy leader identity changed"));
        }
        for window in &windows {
            if self.managed(*window, processes)? {
                self.targets.get_mut(&id).unwrap().disposition = Disposition::Managed;
                return Ok(None);
            }
            if *window != id && self.leader(*window)? != id {
                return Err(invalid("Legacy group changed during save"));
            }
        }
        let mut commands = BTreeSet::new();
        for window in windows {
            if let Some(value) = self.text(window, "WM_COMMAND")? {
                if !value.is_empty() {
                    commands.insert(decode_legacy_command(&value)?);
                }
            }
        }
        // A normal window need not implement the old ICCCM session protocol.
        // Never invent a restart command. A client that promised to supply
        // one via WM_SAVE_YOURSELF must still complete that handshake.
        if commands.is_empty() && !self.targets[&id].requested
            && self.targets[&id].disposition == Disposition::Waiting
        {
            self.targets.get_mut(&id).unwrap().disposition = Disposition::NotRestartable;
            return Ok(None);
        }
        if commands.len() != 1 {
            return Err(invalid("Legacy command missing or ambiguous within group"));
        }
        let machine = self
            .text(id, "WM_CLIENT_MACHINE")?
            .unwrap_or_else(|| b"localhost".to_vec());
        let machine = String::from_utf8(machine.strip_suffix(&[0]).unwrap_or(&machine).to_vec())
            .map_err(|_| invalid("Legacy machine encoding"))?;
        if !matches!(machine.as_str(), "localhost" | "") && machine != self.local_host {
            return Err(invalid("Remote legacy relaunch requires separate policy"));
        }
        let fields = expected_class.split(|byte| *byte == 0).collect::<Vec<_>>();
        let text = |value: &[u8]| {
            String::from_utf8(value.to_vec()).map_err(|_| invalid("Legacy class encoding"))
        };
        let instance = text(fields.first().copied().unwrap_or_default())?;
        let class = text(fields.get(1).copied().unwrap_or_default())?;
        Ok(Some(LegacyRecord {
            leader: id,
            screen,
            command: commands.into_iter().next().unwrap(),
            machine,
            instance,
            class,
        }))
    }

    pub fn poll(&mut self, now: Instant, processes: &[ProcessIdentity]) -> io::Result<bool> {
        if self.finished {
            return Ok(true);
        }
        if !self.drain()? {
            if now >= self.deadline {
                self.cancel();
            }
            return Ok(self.finished);
        }
        for _ in 0..MAX_DISCOVERY_WORK {
            if Instant::now() >= self.deadline || now >= self.deadline {
                break;
            }
            let Some((window, screen, depth)) = self.queue.pop_front() else {
                break;
            };
            if self.discover(window, screen, depth, processes).is_err() {
                self.failed = true;
                if self
                    .connection
                    .as_ref()
                    .is_some_and(X11Connection::is_closed)
                {
                    self.cancel();
                    return Ok(true);
                }
            }
        }
        let expired = now >= self.deadline || Instant::now() >= self.deadline;
        if !self.queue.is_empty() && !expired {
            return Ok(false);
        }
        if expired && !self.queue.is_empty() {
            self.failed = true;
            self.queue.clear();
        }
        if !expired {
            self.dispatch()?;
        }
        if !self.drain()? {
            return Ok(false);
        }
        let ids = self.targets.keys().copied().collect::<Vec<_>>();
        let mut waiting = false;
        for id in ids {
            if self.targets[&id].disposition != Disposition::Waiting {
                continue;
            }
            if self.managed(id, processes).unwrap_or(true) {
                self.targets.get_mut(&id).unwrap().disposition = Disposition::Managed;
                continue;
            }
            if self.targets[&id].requested && !self.targets[&id].acknowledged {
                if expired {
                    self.targets.get_mut(&id).unwrap().disposition = Disposition::TimedOut;
                    self.failed = true;
                } else {
                    waiting = true;
                }
                continue;
            }
            match self.record(id, processes) {
                Ok(Some(record)) => {
                    self.records.push(record);
                    self.targets.get_mut(&id).unwrap().disposition = Disposition::Ready;
                }
                Ok(None) => (),
                Err(_) => {
                    self.targets.get_mut(&id).unwrap().disposition = Disposition::Invalid;
                    self.failed = true;
                }
            }
        }
        if !waiting {
            self.finished = true;
        }
        Ok(self.finished)
    }

    pub fn revalidate(&mut self, processes: &[ProcessIdentity]) -> io::Result<bool> {
        if !self.finished {
            return Ok(false);
        }
        if self.connection.is_none() {
            return Ok(false);
        }
        if !self.drain()? {
            return Ok(false);
        }
        let ids = self
            .records
            .iter()
            .map(|record| record.leader)
            .collect::<Vec<_>>();
        let mut records = Vec::new();
        for id in ids {
            if self.targets[&id].disposition == Disposition::Disappeared {
                continue;
            }
            match self.record(id, processes) {
                Ok(Some(record)) => records.push(record),
                Ok(None) => (),
                Err(_) => {
                    self.targets.get_mut(&id).unwrap().disposition = Disposition::Invalid;
                    self.failed = true;
                }
            }
        }
        self.records = records;
        Ok(!self.failed)
    }

    pub fn cancel(&mut self) {
        self.connection.take();
        self.queue.clear();
        self.records.clear();
        self.failed = true;
        self.finished = true;
        for target in self.targets.values_mut() {
            if target.disposition == Disposition::Waiting {
                target.disposition = Disposition::Cancelled;
            }
        }
    }
    pub fn value(&self) -> Value {
        json!({"generation":self.generation,"complete":self.finished,"success":self.success(),"records":self.records.iter().map(LegacyRecord::value).collect::<Vec<_>>(),"groups":self.targets.values().map(|target|json!({"leader":target.leader,"screen":target.screen,"state":format!("{:?}",target.disposition),"requested":target.requested,"acknowledged":target.acknowledged})).collect::<Vec<_>>()})
    }
}
