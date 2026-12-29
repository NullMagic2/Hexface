//! A private session connection per indicator. No synchronous service call runs
//! on the panel loop. Each menu command is addressed to its original owner.
use super::{
    recent::{self, Row},
    rules::{self, Rules, Treatment},
};
use crate::session_host::notification_settings::prefs;
use hex_toolkit::{
    desktop_bus::{BusMessageKind, BusValue as B, DesktopBusConnection as Bus},
    xfconf::{XfconfChannel, XfconfValue as V},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{
    collections::HashSet,
    sync::mpsc::{self, Receiver, Sender, SyncSender},
    time::{Duration, Instant},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SERVICE: &str = "org.xfce.Notifyd";
const LOG: &str = "org.xfce.Notifyd.Log";
const PANEL: &str = "org.hexface.Notifications";
const PATH: &str = "/org/xfce/Notifyd";
const DND: &str = "/do-not-disturb";
/// The unread count stops here. Nobody reads a larger number on a small badge.
pub(super) const UNREAD_LIMIT: usize = 100;
/// The most notifications that are loaded when no limit is set.
const LOAD_LIMIT: usize = 300;
/// How many rows one request to the service returns.
const CHUNK: usize = 50;
pub(super) const LIMIT: &str = "/plugin/log-display-limit";
pub(super) const SIZE: &str = "/plugin/log-icon-size";
pub(super) const TODAY: &str = "/plugin/log-only-today";
pub(super) const HIDE: &str = "/plugin/hide-on-read";
pub(super) const PROMPT: &str = "/plugin/hide-clear-prompt";
pub(super) const FILTER: &str = "/plugin/show-in-menu";
pub(super) const READ: &str = "/plugin/after-menu-shown";
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Options {
    pub rules: Rules,
    pub limit: usize,
    pub size: u32,
    pub today: bool,
    pub hide: bool,
    pub skip_prompt: bool,
    pub unread_only: bool,
    pub read: String,
    pub format: String,
    pub custom: String,
}
impl Options {
    pub fn read(c: Option<&XfconfChannel>) -> Self {
        let get = |key: &str| c.and_then(|c| c.cached(key));
        let number = |key, default| match get(key) {
            Some(V::I32(n)) if *n >= 0 => *n as u32,
            Some(V::U32(n)) => *n,
            _ => default,
        };
        let flag = |key| matches!(get(key), Some(V::Bool(true)));
        let string = |key, default: &str| match get(key) {
            Some(V::String(s)) => s.clone(),
            _ => default.into(),
        };
        let empty = Default::default();
        let values = c.map_or(&empty, XfconfChannel::cached_properties);
        let senders = [prefs::MUTED, prefs::EXCLUDED, prefs::DENIED]
            .map(|key| prefs::names(values, key).unwrap_or_default());
        Self {
            rules: Rules::new(flag(DND), senders),
            limit: number(LIMIT, 100).min(100) as usize,
            size: number(SIZE, 24).clamp(8, 256),
            today: flag(TODAY),
            hide: flag(HIDE),
            skip_prompt: flag(PROMPT),
            unread_only: string(FILTER, "show-all") == "show-unread",
            read: string(READ, "mark-all-read"),
            format: string("/date-time-format", "locale-default"),
            custom: string("/date-time-custom-format", "%a %H:%M:%S"),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct State {
    pub options: Options,
    pub owner: Option<String>,
    /// None while the history is unavailable.
    pub unread: Option<usize>,
    /// Changes with every change of the history.
    pub revision: u64,
}
impl Default for State {
    fn default() -> Self {
        Self {
            options: Options::read(None),
            owner: None,
            unread: None,
            revision: 0,
        }
    }
}
pub(super) struct Page {
    pub rows: Vec<Row>,
    pub options: Options,
    pub owner: String,
}
pub(super) enum Command {
    Toggle,
    Load(u64),
    Mark(String, Vec<String>),
    All(String),
    Delete(String, Vec<String>),
    /// Run an action of a notification, which also removes it.
    Invoke(String, String, String),
    /// Delete everything of one sender.
    Forget(String, String),
    Clear(String),
    Treat(String, Treatment, bool),
}
pub(super) enum Event {
    State(State),
    Page(u64, Option<Page>),
    /// Notifications that have just arrived.
    New(Page),
    Failed,
}
pub(super) struct Client {
    stopped: Arc<AtomicBool>,
    stirred: Arc<AtomicBool>,
    tx: SyncSender<Command>,
    pub rx: Receiver<Event>,
}
impl Drop for Client {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}
impl Client {
    pub fn start() -> std::io::Result<Self> {
        let (tx, jobs) = mpsc::sync_channel(8);
        let (events, rx) = mpsc::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let stirred = Arc::new(AtomicBool::new(false));
        let events = Outbox {
            events,
            stirred: stirred.clone(),
        };
        let stop = stopped.clone();
        std::thread::Builder::new()
            .name("notification-indicator".into())
            .spawn(move || worker(jobs, events, stop))?;
        Ok(Self {
            tx,
            rx,
            stopped,
            stirred,
        })
    }
    /// Whether events arrived since the last call.
    pub fn stirred(&self) -> bool {
        self.stirred.swap(false, Ordering::AcqRel)
    }
    pub fn send(&self, c: Command) -> bool {
        self.tx.try_send(c).is_ok()
    }
}
/// Sends events and tells the panel, which otherwise sleeps, that there are some.
struct Outbox {
    events: Sender<Event>,
    stirred: Arc<AtomicBool>,
}
impl Outbox {
    fn send(&self, event: Event) -> bool {
        let sent = self.events.send(event).is_ok();
        self.stirred.store(true, Ordering::Release);
        sent
    }
}
fn strings(values: Vec<String>) -> B {
    B::Array {
        element_signature: "s".into(),
        values: values.into_iter().map(B::String).collect(),
    }
}
pub(in crate::session_host) struct Log {
    pub(in crate::session_host) bus: Bus,
    pub(in crate::session_host) owner: Option<String>,
    pub(in crate::session_host) dirty: bool,
}
impl Log {
    pub(in crate::session_host) fn connect() -> Result<Self> {
        let mut bus = Bus::connect_session()?;
        bus.add_match("type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.xfce.Notifyd'")?;
        bus.add_match("type='signal',interface='org.xfce.Notifyd.Log',path='/org/xfce/Notifyd'")?;
        let owner = bus.get_name_owner(SERVICE).ok();
        Ok(Self {
            bus,
            owner,
            dirty: true,
        })
    }
    pub(in crate::session_host) fn poll(&mut self) -> Result<()> {
        for _ in 0..64 {
            let Some(m) = self.bus.receive(Duration::ZERO)? else {
                break;
            };
            if m.kind != BusMessageKind::Signal {
                continue;
            }
            if m.sender.as_deref() == Some("org.freedesktop.DBus")
                && m.member.as_deref() == Some("NameOwnerChanged")
            {
                if let [B::String(name), _, B::String(new)] = m.body.as_slice()
                    && name == SERVICE
                {
                    self.owner = (!new.is_empty()).then(|| new.clone());
                    self.dirty = true;
                }
            } else if m.sender == self.owner
                && m.interface.as_deref() == Some(LOG)
                && m.path.as_deref() == Some(PATH)
                && matches!(
                    m.member.as_deref(),
                    Some("RowAdded" | "RowChanged" | "RowDeleted" | "Truncated" | "Cleared")
                )
            {
                self.dirty = true;
            }
        }
        Ok(())
    }
    pub(in crate::session_host) fn call(
        &mut self,
        owner: &str,
        method: &str,
        args: Vec<B>,
    ) -> Result<Vec<B>> {
        self.call_on(LOG, owner, method, args)
    }
    fn call_on(
        &mut self,
        interface: &str,
        owner: &str,
        method: &str,
        args: Vec<B>,
    ) -> Result<Vec<B>> {
        if self.owner.as_deref() != Some(owner) {
            return Err("notification service changed".into());
        }
        let timeout = Duration::from_millis(1800);
        let m = self.bus.call_timeout(owner, PATH, interface, method, args, timeout)?;
        self.poll()?;
        if self.owner.as_deref() != Some(owner)
            || m.kind != BusMessageKind::MethodReturn
            || m.sender.as_deref() != Some(owner)
        {
            return Err("notification log unavailable".into());
        }
        Ok(m.body)
    }
    fn list(&mut self, owner: &str, after: &str, count: usize, unread: bool) -> Result<Vec<Row>> {
        let request = vec![
            B::String(after.into()),
            B::U32(count as u32),
            B::Bool(unread),
        ];
        let reply = self.call(owner, "List", request)?;
        let [B::Array { values, .. }] = reply.as_slice() else {
            return Err("invalid notification list".into());
        };
        let rows = values.iter().map(Row::parse).collect::<Option<_>>();
        rows.ok_or_else(|| "invalid log row".into())
    }
    /// Take the actions from notifications whose senders are gone. Another service may not tell.
    fn keep_answers(&mut self, owner: &str, rows: &mut [Row]) {
        let reply = self.call_on(PANEL, owner, "LiveRows", vec![]);
        let live = match reply.as_deref() {
            Ok([B::Array { values, .. }]) => values.as_slice(),
            _ => &[],
        };
        for row in rows {
            if !live.iter().any(|id| matches!(id, B::String(id) if *id == row.id)) {
                row.actions.clear();
            }
        }
    }
    fn unread(&mut self) -> Option<Vec<Row>> {
        self.dirty = false;
        let owner = self.owner.clone()?;
        let rows = self.list(&owner, "", UNREAD_LIMIT, true).ok()?;
        (!self.dirty).then_some(rows)
    }
    /// The rows that nobody has seen, if their senders may show something now.
    fn news(&mut self, options: &Options, mut rows: Vec<Row>) -> Option<Page> {
        let rules = &options.rules;
        rows.retain(|row| !rules.quiet() && rules.treatment(&row.sender) == Treatment::Show);
        let owner = self.owner.clone().filter(|_| !rows.is_empty())?;
        self.keep_answers(&owner, &mut rows);
        Some(Page {
            rows,
            owner,
            options: options.clone(),
        })
    }
    fn page(&mut self, options: &Options) -> Result<Page> {
        let owner = self.owner.clone().ok_or("no notification service")?;
        let limit = match options.limit {
            0 => LOAD_LIMIT,
            limit => limit,
        };
        let today = options.today.then(|| recent::day(recent::now()));
        let mut rows: Vec<Row> = Vec::new();
        while rows.len() < limit {
            let after = rows.last().map(|row| row.id.clone()).unwrap_or_default();
            let count = CHUNK.min(limit - rows.len());
            let next = self.list(&owner, &after, count, options.unread_only)?;
            let received = next.len();
            let wanted = |row: &Row| today.as_ref().is_none_or(|day| *day == recent::day(row.seconds));
            rows.extend(next.into_iter().take_while(wanted));
            if received < count || rows.last().is_none_or(|row| !wanted(row) || row.id == after) {
                break;
            }
        }
        self.keep_answers(&owner, &mut rows);
        Ok(Page {
            rows,
            owner,
            options: options.clone(),
        })
    }
    fn forget(&mut self, owner: &str, sender: &str) -> Result<()> {
        let mut after = String::new();
        let mut found = Vec::new();
        loop {
            let rows = self.list(owner, &after, CHUNK, false)?;
            let last = rows.last().map(|row| row.id.clone());
            let full = rows.len() == CHUNK;
            let ours = rows.into_iter().filter(|row| row.sender == sender);
            found.extend(ours.map(|row| row.id));
            match last {
                Some(last) if full && last != after => after = last,
                _ => break,
            }
        }
        if !found.is_empty() {
            self.call(owner, "Delete", vec![strings(found)])?;
        }
        Ok(())
    }
}
/// Tells the notifications that arrive from those that were already there.
struct Arrivals {
    known: HashSet<String>,
    /// The time of the newest one so far. Older ones come up when others are read.
    since: i64,
}
impl Arrivals {
    fn new() -> Self {
        Self {
            known: HashSet::new(),
            since: recent::now(),
        }
    }
    fn take(&mut self, rows: &[Row]) -> Vec<Row> {
        let new = |row: &&Row| row.seconds >= self.since && !self.known.contains(&row.id);
        let new = rows.iter().filter(new).cloned().collect();
        self.known = rows.iter().map(|row| row.id.clone()).collect();
        self.since = rows.first().map_or(self.since, |row| row.seconds.max(self.since));
        new
    }
}
fn execute(log: &mut Log, cmd: Command) -> Result<()> {
    let (owner, method, args) = match cmd {
        Command::All(owner) => (owner, "MarkAllRead", vec![]),
        Command::Mark(owner, ids) => (owner, "MarkRead", vec![strings(ids)]),
        Command::Delete(owner, ids) => (owner, "Delete", vec![strings(ids)]),
        Command::Clear(owner) => (owner, "Clear", vec![]),
        Command::Invoke(owner, id, action) => {
            log.dirty = true;
            let args = vec![B::String(id), B::String(action)];
            log.call_on(PANEL, &owner, "Invoke", args)?;
            return Ok(());
        }
        Command::Forget(owner, sender) => {
            log.dirty = true;
            return log.forget(&owner, &sender);
        }
        Command::Toggle | Command::Load(_) | Command::Treat(..) => {
            return Err("unexpected log request".into());
        }
    };
    log.call(&owner, method, args)?;
    log.dirty = true;
    Ok(())
}
fn treat(c: &mut XfconfChannel, sender: &str, treatment: Treatment, urgent: bool) -> Result<()> {
    c.refresh()?;
    let before = c.cached_properties().clone();
    let mut changes = Vec::new();
    for (key, present) in rules::lists(treatment, urgent) {
        if let Some(value) = prefs::membership(&before, key, sender, present)? {
            changes.push((key, Some(value)));
        }
    }
    prefs::write(&before, changes)?;
    c.refresh()?;
    Ok(())
}
fn worker(jobs: Receiver<Command>, events: Outbox, stopped: Arc<AtomicBool>) {
    let mut channel = None;
    let mut log: Option<Log> = None;
    let mut last = State::default();
    let mut state = last.clone();
    let mut reconnect = Instant::now();
    let mut retry = Instant::now();
    let mut arrivals = Arrivals::new();
    loop {
        let cmd = match jobs.recv_timeout(Duration::from_millis(100)) {
            Ok(cmd) => Some(cmd),
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Err(_) => None,
        };
        if stopped.load(Ordering::Acquire) {
            return;
        }
        if Instant::now() >= reconnect {
            if log.is_none() {
                log = Log::connect().ok();
            }
            if channel.is_none() {
                channel = XfconfChannel::connect_session("xfce4-notifyd")
                    .ok()
                    .and_then(|mut c| {
                        c.refresh().ok()?;
                        Some(c)
                    });
            }
            reconnect = Instant::now() + Duration::from_secs(3);
        }
        let toggle = matches!(cmd, Some(Command::Toggle));
        if let Some(c) = channel.as_mut() {
            let owner = c.owner().to_owned();
            let sync = (|| -> Result<Options> {
                for _ in 0..16 {
                    if c.poll(Duration::ZERO)?.is_none() {
                        break;
                    }
                }
                if toggle {
                    c.refresh()?;
                    if c.owner() != owner {
                        return Err("Quiet mode provider changed. Reload the menu.".into());
                    }
                    let enabled = !matches!(c.cached(DND), Some(V::Bool(true)));
                    c.set(DND, V::Bool(enabled))?;
                }
                Ok(Options::read(Some(c)))
            })();
            match sync {
                Ok(o) => state.options = o,
                Err(_) => {
                    channel = None;
                }
            }
        }
        if toggle && channel.is_none() {
            events.send(Event::Failed);
        }
        if log.as_mut().is_some_and(|l| l.poll().is_err()) {
            log = None;
        }
        if stopped.load(Ordering::Acquire) {
            return;
        }
        let mut reply = None;
        match cmd {
            Some(Command::Load(token)) => {
                let page = log.as_mut().and_then(|l| l.page(&state.options).ok());
                reply = Some(Event::Page(token, page));
            }
            Some(Command::Toggle) | None => (),
            Some(Command::Treat(sender, treatment, urgent)) => {
                let done = channel
                    .as_mut()
                    .is_some_and(|c| treat(c, &sender, treatment, urgent).is_ok());
                if !done {
                    events.send(Event::Failed);
                }
                state.options = Options::read(channel.as_ref());
            }
            Some(command) => {
                if !log.as_mut().is_some_and(|l| execute(l, command).is_ok()) {
                    events.send(Event::Failed);
                }
            }
        }
        if let Some(l) = log.as_mut() {
            if l.dirty || (l.owner.is_some() && state.unread.is_none() && Instant::now() >= retry) {
                if l.dirty {
                    state.revision += 1;
                }
                let rows = l.unread();
                if !l.dirty || state.owner != l.owner {
                    state.unread = rows.as_ref().map(Vec::len);
                }
                let new = arrivals.take(rows.as_deref().unwrap_or_default());
                if let Some(page) = l.news(&state.options, new) {
                    events.send(Event::New(page));
                }
                retry = Instant::now() + Duration::from_secs(3);
            }
            state.owner = l.owner.clone();
        } else {
            state.owner = None;
            state.unread = None;
        }
        if state != last {
            last = state.clone();
            if !events.send(Event::State(last.clone())) {
                break;
            }
        }
        if let Some(event) = reply
            && !events.send(event)
        {
            break;
        }
    }
}
