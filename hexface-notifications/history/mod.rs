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

fn eligible(p: &policy::Policy, n: &Notice) -> bool {
    let Some(c) = p.history_channel() else {
        return false;
    };
    if n.hints.transient || !matches!(c.cached("/notification-log"), Some(V::Bool(true))) {
        return false;
    }
    if matches!(c.cached("/applications/excluded-from-log"),Some(V::Array(a)) if a.iter().any(|v|matches!(v,V::String(s) if *s==n.app)))
    {
        return false;
    }
    let always = match c.cached("/log-level") {
        Some(V::String(s)) => s == "always",
        Some(V::U32(1) | V::I32(1)) => true,
        _ => false,
    };
    if !always && !p.quiet && p.appearance.fields == content::Fields::Full {
        return false;
    }
    let muted = p.is_muted(&n.app);
    match c.cached("/log-level-apps") {
        Some(V::String(s)) if s == "except-blocked" => !muted,
        Some(V::String(s)) if s == "only-blocked" => muted,
        Some(V::U32(1) | V::I32(1)) => !muted,
        Some(V::U32(2) | V::I32(2)) => muted,
        _ => true,
    }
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
    Cleared,
    Truncated(u32),
}
impl Signal {
    fn send(self, bus: &mut DesktopBusConnection) {
        let (name, args) = match self {
            Self::Added(id) => ("RowAdded", vec![B::String(id)]),
            Self::Changed(id) => ("RowChanged", vec![B::String(id)]),
            Self::Deleted(id) => ("RowDeleted", vec![B::String(id)]),
            Self::Cleared => ("Cleared", vec![]),
            Self::Truncated(n) => ("Truncated", vec![B::U32(n)]),
        };
        let _ = bus.signal(PRIVATE_OBJECT, LOG, name, args);
    }
}
enum Job {
    Log(Box<Notice>, i64, Option<u32>, bool),
    Close(Ticket, bool),
    Call(Op),
}
struct Request {
    message: Option<BusMessage>,
    job: Job,
}
struct Response {
    message: Option<BusMessage>,
    result: std::result::Result<(Vec<B>, Vec<Signal>), String>,
}

fn worker(rx: Receiver<Request>, tx: Sender<Response>, stopping: Arc<AtomicBool>) {
    let mut db = Store::open().ok();
    for Request { message, job } in rx {
        if db.is_none() && matches!(job, Job::Close(..)) {
            continue;
        }
        let result = (|| -> Result<_> {
            let db = match db.as_mut() {
                Some(s) => s,
                None => db.insert(Store::open()?),
            };
            let signals = match job {
                Job::Log(n, time, limit, replacing) => db.append(*n, time, limit, replacing)?,
                Job::Close(id, dismissed) => db.close(id, dismissed)?,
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
        if tx.send(Response { message, result }).is_err() {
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
    pub(super) fn start() -> Option<Self> {
        let (tx, jobs) = mpsc::sync_channel(32);
        let (results, rx) = mpsc::channel();
        let stopping = Arc::new(AtomicBool::new(false));
        let shutdown = stopping.clone();
        let handle = std::thread::Builder::new()
            .name("notification-log".into())
            .spawn(move || worker(jobs, results, shutdown))
            .ok()?;
        Some(Self {
            tx: Some(tx),
            rx,
            handle: Some(handle),
            limit: None,
            initialized: false,
            stopping,
        })
    }
    fn enqueue(&self, job: Job) -> bool {
        self.tx
            .as_ref()
            .is_some_and(|tx| tx.try_send(Request { message: None, job }).is_ok())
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
    pub(super) fn append(&self, p: &policy::Policy, n: &Notice, replacing: bool) {
        if eligible(p, n) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_micros() as i64;
            if !self.enqueue(Job::Log(Box::new(n.clone()), now, self.limit, replacing)) {
                eprintln!("Hexface history queue unavailable");
            }
        } else if replacing {
            self.close(n.ticket, false);
        }
    }
    pub(super) fn close(&self, id: Ticket, dismissed: bool) {
        self.enqueue(Job::Close(id, dismissed));
    }
    pub(super) fn call(history: Option<&Self>, bus: &mut DesktopBusConnection, m: BusMessage) {
        let op = match parse_call(&m) {
            Ok(op) => op,
            Err(name) => return fail(bus, &m, name, "invalid history request"),
        };
        let Some(tx) = history.and_then(|h| h.tx.as_ref()) else {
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
    pub(super) fn pump(&self, bus: &mut DesktopBusConnection) {
        for Response { message, result } in self.rx.try_iter() {
            match result {
                Ok((body, signals)) => {
                    for signal in signals {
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
                }
            }
        }
    }
}
