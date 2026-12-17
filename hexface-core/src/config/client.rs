//! Blocking API for workers and command line users. Each protocol connection is
//! pinned to one provider. Only reads can establish a replacement generation.
use super::Setting;
use crate::xfconf::{
    XfconfChange, XfconfChannel as Protocol, XfconfError as Error, XfconfResolvedValue,
    XfconfValue as V,
};
use hextk::desktop_bus::DesktopBusConnection as Bus;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    time::Duration,
};

enum Source {
    Session,
    Address(String),
    Pinned,
}

pub struct XfconfChannel {
    name: String,
    source: Source,
    client: Protocol,
    invalid: bool,
    initialized: bool,
    defaults: BTreeMap<String, V>,
    changes: VecDeque<String>,
    empty: BTreeMap<String, V>,
}

impl XfconfChannel {
    fn new(client: Protocol, name: &str, source: Source) -> Self {
        Self {
            name: name.into(),
            source,
            client,
            invalid: false,
            initialized: false,
            defaults: BTreeMap::new(),
            changes: VecDeque::new(),
            empty: BTreeMap::new(),
        }
    }
    pub fn connect_session(name: &str) -> Result<Self, Error> {
        Ok(Self::new(
            Protocol::connect_session(name)?,
            name,
            Source::Session,
        ))
    }
    pub fn connect_address(address: &str, name: &str) -> Result<Self, Error> {
        Ok(Self::new(
            Protocol::connect(Bus::connect_address(address)?, name)?,
            name,
            Source::Address(address.into()),
        ))
    }
    /// A caller-supplied connection must never fall back to the session bus.
    pub fn connect(bus: Bus, name: &str) -> Result<Self, Error> {
        Ok(Self::new(
            Protocol::connect(bus, name)?,
            name,
            Source::Pinned,
        ))
    }
    pub fn owner(&self) -> &str {
        self.client.owner()
    }
    pub fn cached_properties(&self) -> &BTreeMap<String, V> {
        if self.invalid {
            &self.empty
        } else {
            self.client.cached_properties()
        }
    }
    pub fn cached(&self, path: &str) -> Option<&V> {
        if self.invalid {
            None
        } else {
            self.client.cached(path)
        }
    }

    fn reconnect(&mut self) -> Result<(), Error> {
        self.invalid = true;
        self.changes.clear();
        let mut next = match &self.source {
            Source::Session => Protocol::connect_session(&self.name)?,
            Source::Address(a) => Protocol::connect(Bus::connect_address(a)?, &self.name)?,
            Source::Pinned => return Err(Error::OwnerChanged),
        };
        next.refresh()?;
        for (path, value) in &self.defaults {
            next.bind(path, value.clone())?;
        }
        let old = self.client.cached_properties();
        let new = next.cached_properties();
        self.changes = old
            .keys()
            .chain(new.keys())
            .filter(|p| old.get(*p) != new.get(*p))
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        self.client = next;
        self.invalid = false;
        Ok(())
    }

    fn read<T>(&mut self, op: impl Fn(&mut Protocol) -> Result<T, Error>) -> Result<T, Error> {
        if self.invalid {
            self.reconnect()?;
        }
        match op(&mut self.client) {
            Err(Error::OwnerChanged | Error::Bus(_)) if !matches!(self.source, Source::Pinned) => {
                self.reconnect()?;
                op(&mut self.client)
            }
            other => other,
        }
    }
    pub fn get(&mut self, path: &str) -> Result<Option<V>, Error> {
        self.read(|c| c.get(path))
    }
    pub fn refresh(&mut self) -> Result<(), Error> {
        self.read(Protocol::refresh)?;
        self.initialized = true;
        Ok(())
    }

    /// Subscribe before taking the first snapshot. Subsequent calls apply only
    /// queued changes. Bound the drain so busy writers cannot starve input.
    pub fn update(&mut self) -> Result<bool, Error> {
        if !self.initialized {
            self.refresh()?;
            return Ok(true);
        }
        let mut changed = false;
        for _ in 0..64 {
            if self.poll(Duration::ZERO)?.is_none() {
                break;
            }
            changed = true;
        }
        Ok(changed)
    }
    pub fn is_locked(&mut self, path: &str) -> Result<bool, Error> {
        self.read(|c| c.is_locked(path))
    }
    pub fn bind(&mut self, path: &str, default: V) -> Result<XfconfResolvedValue, Error> {
        let result = self.read(|c| c.bind(path, default.clone()))?;
        self.defaults.insert(path.into(), default);
        Ok(result)
    }
    pub fn unbind(&mut self, path: &str) {
        self.defaults.remove(path);
        self.client.unbind(path);
    }
    pub fn resolved(&mut self, path: &str) -> Result<Option<XfconfResolvedValue>, Error> {
        self.read(|c| c.resolved(path))
    }
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<XfconfChange>, Error> {
        if self.invalid {
            self.reconnect()?;
        }
        if self.changes.is_empty() {
            match self.client.poll(timeout) {
                Err(Error::OwnerChanged | Error::Bus(_))
                    if !matches!(self.source, Source::Pinned) =>
                {
                    self.reconnect()?
                }
                result => return result,
            }
        }
        let Some(property) = self.changes.pop_front() else {
            return Ok(None);
        };
        let value = self.get(&property)?;
        Ok(Some(XfconfChange {
            property,
            removed: value.is_none(),
            value,
        }))
    }

    // A rejected or uncertain edit is never replayed. Re-observe the service
    // before exposing cache entries, even when a different writer won the race.
    fn edit(&mut self, op: impl FnOnce(&mut Protocol) -> Result<(), Error>) -> Result<(), Error> {
        if self.invalid {
            return Err(Error::OwnerChanged);
        }
        let result = op(&mut self.client);
        if result.is_err() && self.client.refresh().is_err() {
            self.invalid = true;
            self.changes.clear();
        }
        result
    }
    pub fn set(&mut self, path: &str, value: V) -> Result<(), Error> {
        self.edit(|c| c.set(path, value))
    }
    pub fn reset(&mut self, path: &str, recursive: bool) -> Result<(), Error> {
        self.edit(|c| c.reset(path, recursive))
    }
    pub fn get_or<T: Setting>(&mut self, path: &str, default: T) -> Result<T, Error> {
        Ok(self
            .get(path)?
            .as_ref()
            .and_then(T::decode)
            .unwrap_or(default))
    }
    pub fn set_typed<T: Setting>(&mut self, path: &str, value: T) -> Result<(), Error> {
        self.set(path, value.encode()?)
    }
}
