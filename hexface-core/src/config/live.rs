//! Nonblocking settings for event loops. A worker owns the protocol connection.
//! Handles only read published snapshots and enqueue bounded, guarded edits.
use super::{Key, Scope, Setting, XfconfChange, XfconfError as Error, XfconfValue as V};
use crate::xfconf::XfconfChannel as Protocol;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        mpsc::{self, Receiver, SyncSender},
    },
    time::Duration,
};

#[derive(Clone)]
struct Snapshot {
    generation: u64,
    values: BTreeMap<String, V>,
}
type Latest = Arc<Mutex<Option<Arc<Snapshot>>>>;
pub type EditResult = Receiver<Result<(), Error>>;
struct Edit {
    generation: u64,
    path: String,
    expected: Option<V>,
    next: Option<V>,
    done: mpsc::Sender<Result<(), Error>>,
}
struct Worker {
    latest: Latest,
    tx: SyncSender<Edit>,
}
type Pool = BTreeMap<(String, String), Weak<Worker>>;
static POOL: OnceLock<Mutex<Pool>> = OnceLock::new();

fn publish(latest: &Latest, client: Option<&Protocol>, generation: u64) {
    let snapshot = client.map(|c| {
        Arc::new(Snapshot {
            generation,
            values: c.cached_properties().clone(),
        })
    });
    *latest.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
}

fn edit(c: &mut Protocol, generation: u64, request: &Edit) -> Result<(), Error> {
    if request.generation != generation {
        return Err(Error::OwnerChanged);
    }
    if c.get(&request.path)? != request.expected {
        return Err(Error::Invalid("setting changed since observation"));
    }
    match &request.next {
        Some(v) => c.set(&request.path, v.clone()),
        None => c.reset(&request.path, false),
    }
}

fn worker(name: String, latest: Latest, rx: Receiver<Edit>) {
    let mut generation = 0;
    'connect: loop {
        let mut c = match Protocol::connect_session(&name).and_then(|mut c| {
            c.refresh()?;
            Ok(c)
        }) {
            Ok(c) => c,
            Err(_) => {
                match rx.recv_timeout(Duration::from_millis(350)) {
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Ok(req) => {
                        let _ = req.done.send(Err(Error::OwnerChanged));
                    }
                    _ => {}
                }
                continue;
            }
        };
        generation += 1;
        publish(&latest, Some(&c), generation);
        loop {
            match rx.recv_timeout(Duration::from_millis(80)) {
                Err(mpsc::RecvTimeoutError::Disconnected) => break 'connect,
                Ok(req) => {
                    let result = edit(&mut c, generation, &req);
                    // Refresh even on rejection. Never apply the same request to a replacement.
                    if c.refresh().is_err() {
                        publish(&latest, None, generation);
                        let _ = req
                            .done
                            .send(Err(result.err().unwrap_or(Error::OwnerChanged)));
                        break;
                    }
                    publish(&latest, Some(&c), generation);
                    let _ = req.done.send(result);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            let mut changed = false;
            for _ in 0..32 {
                match c.poll(Duration::ZERO) {
                    Ok(Some(_)) => changed = true,
                    Ok(None) => break,
                    Err(_) => {
                        publish(&latest, None, generation);
                        continue 'connect;
                    }
                }
            }
            if changed {
                publish(&latest, Some(&c), generation);
            }
        }
    }
}

#[derive(Clone)]
pub struct Channel {
    inner: Arc<Worker>,
    base: String,
}
impl Channel {
    /// Shared within the current process and session bus.
    pub fn shared(name: &str) -> Result<Self, Error> {
        let key = (
            std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default(),
            name.to_owned(),
        );
        let mut pool = POOL
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pool.retain(|_, w| w.strong_count() != 0);
        if let Some(inner) = pool.get(&key).and_then(Weak::upgrade) {
            return Ok(Self {
                inner,
                base: String::new(),
            });
        }
        let channel = Self::independent(name)?;
        pool.insert(key, Arc::downgrade(&channel.inner));
        Ok(channel)
    }
    pub fn independent(name: &str) -> Result<Self, Error> {
        if name.is_empty()
            || name.len() > 255
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        {
            return Err(Error::Invalid("channel name"));
        }
        let (tx, rx) = mpsc::sync_channel(64);
        let latest = Latest::default();
        let state = latest.clone();
        let name = name.to_owned();
        std::thread::Builder::new()
            .name(format!("config-{name}"))
            .spawn(move || worker(name, state, rx))
            .map_err(|_| Error::Invalid("configuration worker"))?;
        Ok(Self {
            inner: Arc::new(Worker { latest, tx }),
            base: String::new(),
        })
    }
    pub fn shares_connection(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
    pub fn with_base(&self, base: &str) -> Result<Self, Error> {
        if base == "/" || base.is_empty() {
            return Ok(self.clone());
        }
        Ok(Self {
            inner: self.inner.clone(),
            base: self.absolute(base.strip_suffix('/').unwrap_or(base))?,
        })
    }
    fn absolute(&self, path: &str) -> Result<String, Error> {
        let relative = path.strip_prefix('/').unwrap_or(path);
        if relative.is_empty()
            || relative.starts_with('/')
            || relative.split('/').any(|s| matches!(s, "." | ".."))
        {
            return Err(Error::Invalid("property path"));
        }
        let full = format!("{}/{relative}", self.base);
        Key::new("config", &full, Scope::Property).map_err(|_| Error::Invalid("property path"))?;
        Ok(full)
    }
    fn relative<'a>(&self, path: &'a str) -> Option<&'a str> {
        path.strip_prefix(&self.base).filter(|p| p.starts_with('/'))
    }
    fn snapshot(&self) -> Option<Arc<Snapshot>> {
        self.inner
            .latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub fn ready(&self) -> bool {
        self.snapshot().is_some()
    }
    /// Unavailable or still loading returns OwnerChanged, never a false removal.
    pub fn get(&self, path: &str) -> Result<Option<V>, Error> {
        let path = self.absolute(path)?;
        Ok(self
            .snapshot()
            .ok_or(Error::OwnerChanged)?
            .values
            .get(&path)
            .cloned())
    }
    pub fn get_or<T: Setting>(&self, path: &str, default: T) -> Result<T, Error> {
        Ok(self
            .get(path)?
            .as_ref()
            .and_then(T::decode)
            .unwrap_or(default))
    }
    fn submit(&self, path: String, next: Option<V>, seen: &Snapshot) -> Result<EditResult, Error> {
        let (done, rx) = mpsc::channel();
        let request = Edit {
            generation: seen.generation,
            expected: seen.values.get(&path).cloned(),
            path,
            next,
            done,
        };
        self.inner
            .tx
            .try_send(request)
            .map_err(|_| Error::Invalid("configuration queue full or closed"))?;
        Ok(rx)
    }
    pub fn set<T: Setting>(&self, path: &str, value: T) -> Result<EditResult, Error> {
        let seen = self.snapshot().ok_or(Error::OwnerChanged)?;
        self.submit(self.absolute(path)?, Some(value.encode()?), &seen)
    }
    pub fn reset(&self, path: &str) -> Result<EditResult, Error> {
        let seen = self.snapshot().ok_or(Error::OwnerChanged)?;
        self.submit(self.absolute(path)?, None, &seen)
    }
    pub fn subscribe(&self) -> Subscription {
        Subscription {
            channel: self.clone(),
            previous: self.snapshot(),
        }
    }
}

/// Each subscriber has a separate cursor. Delivery is coalesced to current
/// values between UI ticks. Dropping the cursor releases its worker handle.
pub struct Subscription {
    channel: Channel,
    previous: Option<Arc<Snapshot>>,
}
impl Subscription {
    pub fn drain(&mut self) -> Vec<XfconfChange> {
        let Some(snapshot) = self.channel.snapshot() else {
            return Vec::new();
        };
        let previous = self.previous.replace(snapshot.clone());
        if previous.as_ref().is_some_and(|s| Arc::ptr_eq(s, &snapshot)) {
            return Vec::new();
        }
        let old = previous.as_ref().map(|s| &s.values);
        let mut changes = BTreeMap::new();
        for path in snapshot
            .values
            .keys()
            .chain(old.into_iter().flat_map(|m| m.keys()))
        {
            let Some(relative) = self.channel.relative(path) else {
                continue;
            };
            let value = snapshot.values.get(path);
            if old.and_then(|m| m.get(path)) != value {
                changes.insert(
                    relative.to_string(),
                    XfconfChange {
                        property: relative.into(),
                        removed: value.is_none(),
                        value: value.cloned(),
                    },
                );
            }
        }
        changes.into_values().collect()
    }
}

mod binding;
pub use binding::Binding;
