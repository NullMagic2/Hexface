//! A single worker serializes cache operations. Delivery never waits on a
//! SQLite lock. A log query is also a barrier for previously queued writes.
use super::*;
use BusValue as B;
use hex_toolkit::xfconf::XfconfValue as V;
use sqlite::{
    Bind::{Blob, Int, Text},
    Db,
};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
    },
};
use store::{Entry, Store};
mod icons;
mod migrate;
mod sqlite;
mod store;

pub(super) const LOG: &str = "org.xfce.Notifyd.Log";
const QUEUE_JOBS: usize = 32;
/// The service answers nobody while it waits for the queue, so this is short.
const QUEUE_PATIENCE: Duration = Duration::from_millis(500);
const QUEUE_POLL: Duration = Duration::from_millis(2);

fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    if !path.symlink_metadata()?.is_dir() {
        return Err("unexpected history directory".into());
    }
    Ok(())
}

enum Op {
    Get(String),
    List(String, u32, bool),
    Unread,
    Counts,
    Read(Vec<String>),
    ReadAll,
    Delete(Vec<String>),
    Truncate(u32),
    ClearKeepIcons,
}

fn parse_call(m: &BusMessage) -> std::result::Result<Op, &'static str> {
    let invalid = "org.freedesktop.DBus.Error.InvalidArgs";
    Ok(
        match (m.member.as_deref().unwrap_or_default(), m.body.as_slice()) {
            ("Get", [B::String(id)]) => Op::Get(id.clone()),
            ("List", [B::String(id), B::U32(n), B::Bool(filter)]) => {
                Op::List(id.clone(), *n, *filter)
            }
            ("HasUnread", []) => Op::Unread,
            ("GetAppIdCounts", []) => Op::Counts,
            (
                name @ ("MarkRead" | "Delete"),
                [
                    B::Array {
                        element_signature,
                        values,
                    },
                ],
            ) if element_signature == "s" => {
                let ids = values
                    .iter()
                    .map(|v| {
                        if let B::String(s) = v {
                            Ok(s.clone())
                        } else {
                            Err(invalid)
                        }
                    })
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                if name == "MarkRead" {
                    Op::Read(ids)
                } else {
                    Op::Delete(ids)
                }
            }
            ("MarkAllRead", []) => Op::ReadAll,
            ("Truncate", [B::U32(n)]) => Op::Truncate(*n),
            ("ClearKeepIcons", []) => Op::ClearKeepIcons,
            ("Clear", []) => Op::Truncate(0),
            (
                "Get" | "List" | "HasUnread" | "GetAppIdCounts" | "MarkRead" | "Delete"
                | "MarkAllRead" | "Truncate" | "Clear" | "ClearKeepIcons",
                _,
            ) => return Err(invalid),
            _ => return Err("org.freedesktop.DBus.Error.UnknownMethod"),
        },
    )
}

enum Signal {
    Added(String),
    Changed(String),
    Deleted(String),
    /// With the entries that are gone.
    Cleared(Vec<String>),
    Truncated(u32, Vec<String>),
}
impl Signal {
    /// The entries that this change removed, and the reason to give their senders.
    fn removed(&self) -> (Vec<String>, u32) {
        match self {
            Self::Added(_) | Self::Changed(_) => (Vec::new(), REASON_DISMISSED),
            Self::Deleted(id) => (vec![id.clone()], REASON_DISMISSED),
            Self::Cleared(ids) => (ids.clone(), REASON_DISMISSED),
            Self::Truncated(_, ids) => (ids.clone(), REASON_EXPIRED),
        }
    }

    fn send(self, bus: &mut DesktopBusConnection) {
        let (name, args) = match self {
            Self::Added(id) => ("RowAdded", vec![B::String(id)]),
            Self::Changed(id) => ("RowChanged", vec![B::String(id)]),
            Self::Deleted(id) => ("RowDeleted", vec![B::String(id)]),
            Self::Cleared(_) => ("Cleared", vec![]),
            Self::Truncated(n, _) => ("Truncated", vec![B::U32(n)]),
        };
        let _ = bus.signal(PRIVATE_OBJECT, LOG, name, args);
    }
}
enum Job {
    /// Write a notice to this row, over what the row had.
    Log(String, Box<Notice>, i64, Option<u32>),
    Call(Op),
}
struct Request {
    message: Option<BusMessage>,
    job: Job,
}
struct Response {
    message: Option<BusMessage>,
    /// The row that was to be written.
    row: Option<String>,
    result: std::result::Result<(Vec<B>, Vec<Signal>), String>,
}

fn worker(rx: Receiver<Request>, tx: Sender<Response>, stopping: Arc<AtomicBool>) {
    let mut db = Store::open().ok();
    for Request { message, job } in rx {
        let row = match &job {
            Job::Log(row, ..) => Some(row.clone()),
            Job::Call(_) => None,
        };
        let result = (|| -> Result<_> {
            let db = match db.as_mut() {
                Some(s) => s,
                None => db.insert(Store::open()?),
            };
            let signals = match job {
                Job::Log(row, n, time, limit) => db.append(row, *n, time, limit)?,
                Job::Call(op) => return db.execute(op),
            };
            Ok((vec![], signals))
        })()
        .map_err(|e| e.to_string());
        // Flush queued work on normal shutdown but avoid repeated busy
        // timeouts if the database remains inaccessible.
        if result.is_err() && stopping.load(Ordering::Relaxed) {
            break;
        }
        if tx.send(Response { message, row, result }).is_err() {
            break;
        }
    }
}

pub(super) struct History {
    tx: Option<SyncSender<Request>>,
    rx: Receiver<Response>,
    handle: Option<std::thread::JoinHandle<()>>,
    limit: Option<u32>,
    initialized: bool,
    stopping: Arc<AtomicBool>,
}
impl Drop for History {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        self.tx.take();
        if let Some(thread) = self.handle.take() {
            let _ = thread.join();
        }
    }
}
fn fail(bus: &mut DesktopBusConnection, m: &BusMessage, name: &str, reason: &str) {
    if m.flags & BUS_NO_REPLY_EXPECTED == 0 {
        let _ = bus.reply_error(m, name, vec![B::String(reason.into())]);
    }
}

impl History {
    pub(super) fn start() -> Result<Self> {
        let (tx, jobs) = mpsc::sync_channel(QUEUE_JOBS);
        let (results, rx) = mpsc::channel();
        let stopping = Arc::new(AtomicBool::new(false));
        let shutdown = stopping.clone();
        let handle = std::thread::Builder::new()
            .name("notification-log".into())
            .spawn(move || worker(jobs, results, shutdown))?;
        Ok(Self {
            tx: Some(tx),
            rx,
            handle: Some(handle),
            limit: None,
            initialized: false,
            stopping,
        })
    }
    /// Hand a job to the worker. After a burst this waits a moment for a place in the queue.
    fn enqueue(&self, job: Job) -> bool {
        let Some(tx) = &self.tx else {
            return false;
        };
        let end = Instant::now() + QUEUE_PATIENCE;
        let mut request = Request { message: None, job };
        loop {
            match tx.try_send(request) {
                Ok(()) => return true,
                Err(mpsc::TrySendError::Full(back)) if Instant::now() < end => request = back,
                Err(_) => return false,
            }
            std::thread::sleep(QUEUE_POLL);
        }
    }
    pub(super) fn update_limit(&mut self, p: &policy::Policy) {
        let Some(c) = p.history_channel() else { return };
        let limit = if matches!(c.cached("/log-max-size-enabled"), Some(V::Bool(false))) {
            None
        } else {
            match c.cached("/log-max-size") {
                Some(V::U32(n)) => Some(*n),
                Some(V::I32(n)) => u32::try_from(*n).ok(),
                _ => Some(1000),
            }
            .filter(|n| *n > 0)
        };
        if self.initialized && self.limit != limit {
            if let Some(n) = limit {
                if !self.enqueue(Job::Call(Op::Truncate(n))) {
                    return;
                }
            }
        }
        self.initialized = true;
        self.limit = limit;
    }
    /// Queue a notice for the list. False when the queue is full.
    pub(super) fn append(&self, row: String, notice: Notice, time: i64) -> bool {
        self.enqueue(Job::Log(row, Box::new(notice), time, self.limit))
    }
    pub(super) fn mark_read(&self, row: String) {
        self.edit(Op::Read(vec![row]));
    }
    pub(super) fn delete(&self, row: String) {
        self.edit(Op::Delete(vec![row]));
    }
    /// Tell viewers to read an entry again, because its actions ended.
    pub(super) fn changed(&self, bus: &mut DesktopBusConnection, row: String) {
        Signal::Changed(row).send(bus);
    }
    fn edit(&self, op: Op) {
        if !self.enqueue(Job::Call(op)) {
            eprintln!("Hexface history queue unavailable");
        }
    }
    pub(super) fn call(&self, bus: &mut DesktopBusConnection, m: BusMessage) {
        let op = match parse_call(&m) {
            Ok(op) => op,
            Err(name) => return fail(bus, &m, name, "invalid history request"),
        };
        let Some(tx) = self.tx.as_ref() else {
            return fail(
                bus,
                &m,
                "org.freedesktop.DBus.Error.Failed",
                "history disabled",
            );
        };
        if let Err(mpsc::TrySendError::Full(req) | mpsc::TrySendError::Disconnected(req)) = tx
            .try_send(Request {
                message: Some(m),
                job: Job::Call(op),
            })
        {
            if let Some(m) = req.message {
                fail(
                    bus,
                    &m,
                    "org.freedesktop.DBus.Error.LimitsExceeded",
                    "history unavailable",
                );
            }
        }
    }
    /// Answer the finished requests. Returns the entries that are no longer in the list, with
    /// the reason to give their senders.
    pub(super) fn pump(&self, bus: &mut DesktopBusConnection) -> Vec<(Vec<String>, u32)> {
        let mut gone = Vec::new();
        for Response { message, row, result } in self.rx.try_iter() {
            match result {
                Ok((body, signals)) => {
                    for signal in signals {
                        gone.push(signal.removed());
                        signal.send(bus);
                    }
                    if let Some(m) = message {
                        if m.flags & BUS_NO_REPLY_EXPECTED == 0 && bus.reply(&m, body).is_err() {
                            fail(
                                bus,
                                &m,
                                "org.freedesktop.DBus.Error.Failed",
                                "history response unavailable",
                            );
                        }
                    }
                }
                Err(e) => {
                    if let Some(m) = message {
                        let name = if e == "log entry not found" {
                            "org.freedesktop.DBus.Error.FileNotFound"
                        } else {
                            "org.freedesktop.DBus.Error.Failed"
                        };
                        fail(bus, &m, name, &e);
                    } else {
                        eprintln!("Hexface history unavailable: {e}");
                    }
                    gone.push((row.into_iter().collect(), REASON_UNDEFINED));
                }
            }
        }
        gone
    }
}
