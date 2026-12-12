//! Rust client of the optional Xfconf GSettings backend. The native module
//! still owns the GIO ABI, schema defaults and GLib application callbacks.
//! Values here are GVariant text paired with a definite type signature.
mod variant;
use super::{
    Key, MAX_XFCONF_PROPERTIES, Scope, Value, XfconfError as Error,
    wire::{Connection, Event},
};
use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};
const CHANNEL: &str = "gsettings";
type Result<T> = std::result::Result<T, Error>;

/// None is a reset, including when it appears in a delayed tree.
pub struct Edit<'a> {
    pub key: &'a str,
    pub value: Option<(&'a str, &'a str)>,
}
#[derive(Debug, PartialEq)]
pub struct Change {
    pub key: String,
    /// The interested subscribers, excluding the initiating origin.
    pub recipients: Vec<u64>,
}

pub struct Backend {
    conn: Connection,
    subscriptions: BTreeMap<u64, String>,
    pending: VecDeque<Change>,
}
impl Backend {
    pub fn connect() -> Result<Self> {
        Ok(Self {
            conn: Connection::open(CHANNEL, true)?,
            subscriptions: BTreeMap::new(),
            pending: VecDeque::new(),
        })
    }
    /// None lets the schema supply its default. Transport failures are errors.
    pub fn read(
        &mut self,
        key: &str,
        signature: &str,
        default_value: bool,
    ) -> Result<Option<String>> {
        if default_value {
            return Ok(None);
        }
        Ok(self
            .conn
            .get(key)?
            .as_ref()
            .and_then(|v| variant::decode(signature, v)))
    }
    pub fn writable(&mut self, key: &str) -> Result<bool> {
        Ok(!self.conn.locked(key)?)
    }
    pub fn write(&mut self, key: &str, signature: &str, text: &str, origin: u64) -> Result<()> {
        self.write_tree(
            &[Edit {
                key,
                value: Some((signature, text)),
            }],
            origin,
        )
    }
    pub fn reset(&mut self, key: &str, origin: u64) -> Result<()> {
        self.write_tree(&[Edit { key, value: None }], origin)
    }
    /// Validate the full batch before any mutation. Xfconf has no transaction
    /// across keys. A provider failure can leave a committed prefix. Do not retry.
    pub fn write_tree(&mut self, edits: &[Edit<'_>], origin: u64) -> Result<()> {
        if edits.len() > MAX_XFCONF_PROPERTIES {
            return Err(Error::Invalid("GSettings tree size"));
        }
        let mut batch = BTreeMap::new();
        for edit in edits {
            Key::new(CHANNEL, edit.key, Scope::Property)
                .map_err(|_| Error::Invalid("GSettings key"))?;
            let v = edit
                .value
                .map(|(sig, text)| variant::encode(sig, text))
                .transpose()?;
            if batch.insert(edit.key, v).is_some() {
                return Err(Error::Invalid("duplicate GSettings key"));
            }
        }
        for (key, value) in &batch {
            self.conn.preflight(key, value.is_none())?
        }
        for (key, value) in batch {
            // A read orders earlier external changes before this operation.
            // Origin tags are local, never retained for a future equal value.
            let before = self.conn.get(key)?;
            self.drain(None)?;
            self.conn.write(key, value.as_ref(), value.is_none())?;
            let after = self.conn.get(key)?;
            let echo = if after != before && (value.is_none() || value == after) {
                Some((key, after.as_ref(), origin))
            } else {
                None
            };
            self.drain(echo)?;
        }
        Ok(())
    }

    /// A trailing slash subscribes to descendants. Each token owns one
    /// subscription, including when several consumers use the same prefix.
    pub fn subscribe(&mut self, token: u64, prefix: &str) -> Result<()> {
        let key = if prefix == "/" {
            prefix
        } else {
            prefix.strip_suffix('/').unwrap_or(prefix)
        };
        if key.is_empty() || Key::new(CHANNEL, key, Scope::Tree).is_err() {
            return Err(Error::Invalid("subscription prefix"));
        }
        if self.subscriptions.contains_key(&token)
            || self.subscriptions.len() >= MAX_XFCONF_PROPERTIES
        {
            return Err(Error::Invalid("subscription token or limit"));
        }
        self.sync()?;
        self.subscriptions.insert(token, prefix.into());
        Ok(())
    }
    pub fn unsubscribe(&mut self, token: u64) {
        self.subscriptions.remove(&token);
        self.pending.retain_mut(|change| {
            change.recipients.retain(|id| *id != token);
            !change.recipients.is_empty()
        });
    }
    fn enqueue(&mut self, event: Event, origin: Option<u64>) -> Result<()> {
        let recipients: Vec<_> = self
            .subscriptions
            .iter()
            .filter_map(|(&token, prefix)| {
                (Some(token) != origin && event.path.starts_with(prefix)).then_some(token)
            })
            .collect();
        if !recipients.is_empty() {
            if self.pending.len() >= MAX_XFCONF_PROPERTIES {
                return Err(Error::Invalid("pending GSettings change limit"));
            }
            self.pending.push_back(Change {
                key: event.path,
                recipients,
            })
        }
        Ok(())
    }
    fn drain(&mut self, mut echo: Option<(&str, Option<&Value>, u64)>) -> Result<()> {
        while let Some(event) = self.conn.receive(Duration::ZERO)? {
            let origin = if echo
                .is_some_and(|(key, value, _)| key == event.path && value == event.value.as_ref())
            {
                echo.take().map(|(_, _, id)| id)
            } else {
                None
            };
            self.enqueue(event, origin)?;
        }
        Ok(())
    }
    /// A synchronous round trip orders prior calls and signals. This does
    /// not force the service's deferred XML save.
    pub fn sync(&mut self) -> Result<()> {
        self.conn.channels()?;
        self.drain(None)
    }
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<Change>> {
        let until = Instant::now()
            .checked_add(timeout)
            .ok_or(Error::Invalid("poll timeout"))?;
        loop {
            if let Some(change) = self.pending.pop_front() {
                return Ok(Some(change));
            }
            let Some(event) = self
                .conn
                .receive(until.saturating_duration_since(Instant::now()))?
            else {
                return Ok(None);
            };
            self.enqueue(event, None)?;
            if self.pending.is_empty() && Instant::now() >= until {
                return Ok(None);
            }
        }
    }
}
