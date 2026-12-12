//! A private session connection per indicator. No synchronous service call runs
//! on the panel loop. Each menu command is addressed to its original owner.
use super::recent::{self, Row};
use hex_toolkit::{
    desktop_bus::{BusMessageKind, BusValue as B, DesktopBusConnection as Bus},
    xfconf::{XfconfChannel, XfconfValue as V},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{
    sync::mpsc::{self, Receiver, Sender, SyncSender},
    time::{Duration, Instant},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SERVICE: &str = "org.xfce.Notifyd";
const LOG: &str = "org.xfce.Notifyd.Log";
const PATH: &str = "/org/xfce/Notifyd";
const DND: &str = "/do-not-disturb";
pub(super) const LIMIT: &str = "/plugin/log-display-limit";
pub(super) const SIZE: &str = "/plugin/log-icon-size";
pub(super) const TODAY: &str = "/plugin/log-only-today";
pub(super) const HIDE: &str = "/plugin/hide-on-read";
pub(super) const PROMPT: &str = "/plugin/hide-clear-prompt";
pub(super) const FILTER: &str = "/plugin/show-in-menu";
pub(super) const READ: &str = "/plugin/after-menu-shown";
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Options {
    pub quiet: bool,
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
        Self {
            quiet: flag(DND),
            limit: number(LIMIT, 10).min(100) as usize,
            size: number(SIZE, 16).clamp(8, 256),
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
    pub unread: Option<bool>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            options: Options::read(None),
            owner: None,
            unread: None,
        }
    }
}
pub(super) struct Page {
    pub rows: Vec<Row>,
    pub more: bool,
    pub options: Options,
    pub owner: String,
}
pub(super) enum Command {
    Toggle,
    Page(u64, String, usize, usize),
    Mark(String, Vec<String>),
    All(String),
    Clear(String),
}
pub(super) enum Event {
    State(State),
    Page(u64, Option<Page>),
    Failed,
}
pub(super) struct Client {
    stopped: Arc<AtomicBool>,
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
        let stop = stopped.clone();
        std::thread::Builder::new()
            .name("notification-indicator".into())
            .spawn(move || worker(jobs, events, stop))?;
        Ok(Self { tx, rx, stopped })
    }
    pub fn send(&self, c: Command) -> bool {
        self.tx.try_send(c).is_ok()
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
        if self.owner.as_deref() != Some(owner) {
            return Err("notification service changed".into());
        }
        let m =
            self.bus
                .call_timeout(owner, PATH, LOG, method, args, Duration::from_millis(1800))?;
        self.poll()?;
        if self.owner.as_deref() != Some(owner)
            || m.kind != BusMessageKind::MethodReturn
            || m.sender.as_deref() != Some(owner)
        {
            return Err("notification log unavailable".into());
        }
        Ok(m.body)
    }
    fn unread(&mut self) -> Option<bool> {
        self.dirty = false;
        let owner = self.owner.clone()?;
        let result = self.call(&owner, "HasUnread", vec![]).ok()?;
        match result.as_slice() {
            [B::Bool(value)] if !self.dirty => Some(*value),
            _ => None,
        }
    }
    fn page(
        &mut self,
        options: &Options,
        cursor: String,
        shown: usize,
        capacity: usize,
    ) -> Result<Page> {
        let owner = self.owner.clone().ok_or("no notification service")?;
        let remaining = if options.limit == 0 {
            usize::MAX
        } else {
            options.limit.saturating_sub(shown)
        };
        let count = capacity.min(remaining);
        let request = (count + 1).min(remaining);
        let data = self.call(
            &owner,
            "List",
            vec![
                B::String(cursor),
                B::U32(request as u32),
                B::Bool(options.unread_only),
            ],
        )?;
        let [B::Array { values, .. }] = data.as_slice() else {
            return Err("invalid notification list".into());
        };
        let today = recent::day(recent::now());
        let mut rows = Vec::new();
        for value in values {
            let r = Row::parse(value).ok_or("invalid log row")?;
            if options.today && recent::day(r.seconds) != today {
                continue;
            }
            rows.push(r);
        }
        let more = rows.len() > count;
        rows.truncate(count);
        Ok(Page {
            rows,
            more,
            owner,
            options: options.clone(),
        })
    }
}
fn execute(log: &mut Log, cmd: Command) -> Result<()> {
    let (owner, method, args) = match cmd {
        Command::All(owner) => (owner, "MarkAllRead", vec![]),
        Command::Mark(owner, ids) => (
            owner,
            "MarkRead",
            vec![B::Array {
                element_signature: "s".into(),
                values: ids.into_iter().map(B::String).collect(),
            }],
        ),
        Command::Clear(owner) => (owner, "Clear", vec![]),
        _ => return Err("unexpected log request".into()),
    };
    log.call(&owner, method, args)?;
    log.dirty = true;
    Ok(())
}
fn worker(jobs: Receiver<Command>, events: Sender<Event>, stopped: Arc<AtomicBool>) {
    let mut channel = None;
    let mut log: Option<Log> = None;
    let mut last = State::default();
    let mut state = last.clone();
    let mut reconnect = Instant::now();
    let mut retry = Instant::now();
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
            let _ = events.send(Event::Failed);
        }
        if log.as_mut().is_some_and(|l| l.poll().is_err()) {
            log = None;
        }
        if stopped.load(Ordering::Acquire) {
            return;
        }
        let mut reply = None;
        match cmd {
            Some(Command::Page(token, cursor, shown, count)) => {
                let page = log
                    .as_mut()
                    .and_then(|l| l.page(&state.options, cursor, shown, count).ok());
                reply = Some(Event::Page(token, page));
            }
            Some(Command::Toggle) | None => (),
            Some(command) => {
                if !log.as_mut().is_some_and(|l| execute(l, command).is_ok()) {
                    let _ = events.send(Event::Failed);
                }
            }
        }
        if let Some(l) = log.as_mut() {
            if l.dirty || (l.owner.is_some() && state.unread.is_none() && Instant::now() >= retry) {
                let value = l.unread();
                if !l.dirty || state.owner != l.owner {
                    state.unread = value;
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
            if events.send(Event::State(last.clone())).is_err() {
                break;
            }
        }
        if let Some(event) = reply
            && events.send(event).is_err()
        {
            break;
        }
    }
}
