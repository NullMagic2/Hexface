use super::{Error, Key, Value};
use hextk::xfconf::MAX_XFCONF_PROPERTIES;
use std::{collections::BTreeMap, io, time::Instant};

/// Storage operations take validated names and values, independent of D-Bus.
pub trait Store {
    fn channels(&self) -> Vec<String>;
    /// One deadline per provider. Memory-only providers never schedule I/O.
    fn next_save(&self) -> Option<Instant> {
        None
    }
    /// On failure the provider retains its dirty state for retry.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn get(&mut self, key: Key<'_>) -> Result<Option<&Value>, Error>;
    fn tree(&mut self, base: Key<'_>) -> Result<Vec<(&str, &Value)>, Error>;
    fn locked(&mut self, key: Key<'_>) -> Result<bool, Error>;
    /// Return whether the effective value changed.
    fn set(&mut self, key: Key<'_>, value: Value) -> Result<bool, Error>;
    fn reset(&mut self, key: Key<'_>, recursive: bool) -> Result<Vec<String>, Error>;
}

// Keep full-channel replies under the SDK's 4 MiB message and 262144 node limits.
pub(super) const CHANNEL_BUDGET: usize = 2 * 1024 * 1024;
pub(super) const TOTAL_BUDGET: usize = 32 * 1024 * 1024;
pub(super) const MAX_CHANNELS: usize = 1024;

#[derive(Default)]
struct Channel {
    values: indexmap::IndexMap<String, Value>,
    used: usize,
}

#[derive(Default)]
pub struct MemoryStore {
    channels: BTreeMap<String, Channel>,
    used: usize,
}

pub(super) fn cost(path: &str, value: &Value) -> usize {
    64 + path.len() + value.cost()
}

impl Store for MemoryStore {
    fn channels(&self) -> Vec<String> {
        self.channels.keys().cloned().collect()
    }

    fn get(&mut self, key: Key<'_>) -> Result<Option<&Value>, Error> {
        Ok(self
            .channels
            .get(key.channel)
            .and_then(|c| c.values.get(key.path)))
    }

    fn tree(&mut self, base: Key<'_>) -> Result<Vec<(&str, &Value)>, Error> {
        let entries: Vec<_> = self
            .channels
            .get(base.channel)
            .into_iter()
            .flat_map(|c| &c.values)
            .filter(|(path, _)| base.includes(path))
            .map(|(path, value)| (path.as_str(), value))
            .collect();
        if entries.is_empty() && base.path != "/" {
            return Err(Error::PropertyNotFound);
        }
        Ok(entries)
    }

    fn locked(&mut self, _: Key<'_>) -> Result<bool, Error> {
        Ok(false)
    }

    fn set(&mut self, key: Key<'_>, value: Value) -> Result<bool, Error> {
        if key.path == "/" {
            return Err(Error::InvalidProperty);
        }
        let channel = self.channels.get(key.channel);
        let old = channel.and_then(|c| c.values.get(key.path));
        if old == Some(&value) {
            return Ok(false);
        }
        let previous = old.map_or(0, |v| cost(key.path, v));
        let next = cost(key.path, &value);
        let used = channel.map_or(0, |c| c.used) - previous + next;
        let total = self.used - previous + next;
        if used > CHANNEL_BUDGET
            || total > TOTAL_BUDGET
            || (channel.is_none() && self.channels.len() >= MAX_CHANNELS)
            || (old.is_none() && channel.is_some_and(|c| c.values.len() >= MAX_XFCONF_PROPERTIES))
        {
            return Err(Error::WriteFailure);
        }
        let channel = self.channels.entry(key.channel.to_owned()).or_default();
        channel.values.insert(key.path.to_owned(), value);
        channel.used = used;
        self.used = total;
        Ok(true)
    }

    fn reset(&mut self, key: Key<'_>, recursive: bool) -> Result<Vec<String>, Error> {
        if !recursive && key.path == "/" {
            return Err(Error::InvalidProperty);
        }
        let channel = self
            .channels
            .get_mut(key.channel)
            .ok_or(Error::PropertyNotFound)?;
        let mut removed = Vec::new();
        channel.values.retain(|path, value| {
            if path == key.path || (recursive && key.includes(path)) {
                let freed = cost(path, value);
                channel.used -= freed;
                self.used -= freed;
                removed.push(path.clone());
                false
            } else {
                true
            }
        });
        if removed.is_empty() {
            return Err(Error::PropertyNotFound);
        }
        if channel.values.is_empty() {
            self.channels.remove(key.channel);
        }
        Ok(removed)
    }
}
