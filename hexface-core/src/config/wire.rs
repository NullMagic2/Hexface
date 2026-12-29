//! Synchronous, owner-pinned operations for protocol clients. Unlike a view
//! snapshot, a monitor needs the actual signal payload (including string
//! vectors) even when another edit has already superseded it.
use super::{
    Key, MAX_XFCONF_PROPERTIES, Scope, Value, XFCONF_PATH as PATH, XFCONF_SERVICE as SERVICE,
    XfconfError as Error, service,
};
use hextk::desktop_bus::{
    BusMessageKind as Kind, BusValue as B, DesktopBusConnection as Bus,
};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use crate::dbus::{PATH as BUS_PATH, SERVICE as DBUS};
type Result<T> = std::result::Result<T, Error>;

pub(super) struct Connection {
    bus: Bus,
    owner: String,
    name: String,
}
pub(super) struct Event {
    pub path: String,
    pub value: Option<Value>,
}
fn decode(raw: &B) -> Result<Value> {
    let B::Variant(v) = raw else {
        return Err(Error::Invalid("expected variant"));
    };
    service::decode(v).map_err(|_| Error::Invalid("invalid property value"))
}
fn missing(e: &Error) -> bool {
    matches!(e,Error::Remote{name:Some(name),..} if matches!(name.as_str(),"org.xfce.Xfconf.Error.PropertyNotFound"|"org.xfce.Xfconf.Error.ChannelNotFound"))
}

impl Connection {
    pub fn open(name: &str, watch: bool) -> Result<Self> {
        Key::new(name, "/", Scope::Tree).map_err(|_| Error::Invalid("channel name"))?;
        let mut bus = Bus::connect_session()?;
        let owner = match bus.get_name_owner(SERVICE) {
            Ok(owner) => owner,
            Err(ref err)
                if err
                    .dbus_remote_error()
                    .is_some_and(|e| {
                        e.error_name.as_deref() == Some("org.freedesktop.DBus.Error.NameHasNoOwner")
                    }) =>
            {
                bus.call(
                    DBUS,
                    BUS_PATH,
                    DBUS,
                    "StartServiceByName",
                    vec![B::String(SERVICE.into()), B::U32(0)],
                )?;
                bus.get_name_owner(SERVICE)?
            }
            Err(e) => return Err(e.into()),
        };
        if watch {
            bus.add_match(&format!("type='signal',sender='{DBUS}',interface='{DBUS}',path='{BUS_PATH}',member='NameOwnerChanged',arg0='{SERVICE}'"))?;
            bus.add_match(&format!(
                "type='signal',sender='{owner}',path='{PATH}',interface='{SERVICE}',arg0='{name}'"
            ))?;
        }
        let mut c = Self {
            bus,
            owner,
            name: name.into(),
        };
        c.check_owner()?;
        Ok(c)
    }
    fn check_owner(&mut self) -> Result<()> {
        if self.bus.get_name_owner(SERVICE)? != self.owner {
            return Err(Error::OwnerChanged);
        }
        Ok(())
    }
    fn call(&mut self, method: &str, path: Option<&str>, tail: Option<B>) -> Result<Vec<B>> {
        let mut args = vec![];
        if let Some(path) = path {
            let scope = match method {
                "GetAllProperties" => Scope::Tree,
                "ResetProperty" if matches!(tail, Some(B::Bool(true))) => Scope::RecursiveReset,
                _ => Scope::Property,
            };
            Key::new(&self.name, path, scope).map_err(|_| Error::Invalid("property path"))?;
            args.extend([B::String(self.name.clone()), B::String(path.into())]);
            args.extend(tail);
        }
        self.check_owner()?;
        let reply = self.bus.call(&self.owner, PATH, SERVICE, method, args)?;
        self.check_owner()?;
        match reply.kind {
            Kind::MethodReturn => Ok(reply.body),
            Kind::Error => Err(Error::Remote {
                name: reply.error_name,
                body: reply.body,
            }),
            _ => Err(Error::Invalid("method response")),
        }
    }
    pub fn channels(&mut self) -> Result<Vec<String>> {
        let reply = self.call("ListChannels", None, None)?;
        let [
            B::Array {
                element_signature,
                values,
            },
        ] = reply.as_slice()
        else {
            return Err(Error::Invalid("channel list"));
        };
        if element_signature != "s" {
            return Err(Error::Invalid("channel list type"));
        }
        let mut names = Vec::new();
        for item in values {
            let B::String(name) = item else {
                return Err(Error::Invalid("channel name"));
            };
            names.push(name.clone());
        }
        names.sort();
        Ok(names)
    }
    pub fn get(&mut self, path: &str) -> Result<Option<Value>> {
        let reply = match self.call("GetProperty", Some(path), None) {
            Err(e) if missing(&e) => return Ok(None),
            r => r?,
        };
        let [value] = reply.as_slice() else {
            return Err(Error::Invalid("property response"));
        };
        decode(value).map(Some)
    }
    pub fn tree(&mut self, path: &str) -> Result<BTreeMap<String, Value>> {
        let reply = match self.call("GetAllProperties", Some(path), None) {
            Err(e) if missing(&e) => return Ok(BTreeMap::new()),
            r => r?,
        };
        let [
            B::Array {
                element_signature,
                values,
            },
        ] = reply.as_slice()
        else {
            return Err(Error::Invalid("property map"));
        };
        if element_signature != "{sv}" || values.len() > MAX_XFCONF_PROPERTIES {
            return Err(Error::Invalid("property map size or type"));
        }
        let mut entries = BTreeMap::new();
        for entry in values {
            let B::DictEntry(k, v) = entry else {
                return Err(Error::Invalid("property entry"));
            };
            let B::String(k) = k.as_ref() else {
                return Err(Error::Invalid("property key"));
            };
            Key::new(&self.name, k, Scope::Property).map_err(|_| Error::Invalid("property key"))?;
            if entries.insert(k.clone(), decode(v)?).is_some() {
                return Err(Error::Invalid("duplicate property"));
            }
        }
        Ok(entries)
    }
    pub fn locked(&mut self, path: &str) -> Result<bool> {
        match self.call("IsPropertyLocked", Some(path), None)?.as_slice() {
            [B::Bool(v)] => Ok(*v),
            _ => Err(Error::Invalid("lock response")),
        }
    }
    pub fn preflight(&mut self, path: &str, recursive: bool) -> Result<()> {
        if path != "/" && self.locked(path)? {
            return Err(Error::Locked(path.into()));
        }
        if recursive {
            for key in self.tree(path)?.keys() {
                if key != path && self.locked(key)? {
                    return Err(Error::Locked(key.clone()));
                }
            }
        }
        Ok(())
    }
    pub fn write(&mut self, path: &str, value: Option<&Value>, recursive: bool) -> Result<()> {
        self.preflight(path, recursive)?;
        let (method, arg) = match value {
            Some(v) => (
                "SetProperty",
                service::variant(v).map_err(|_| Error::Invalid("property value"))?,
            ),
            None => ("ResetProperty", B::Bool(recursive)),
        };
        if !self.call(method, Some(path), Some(arg))?.is_empty() {
            return Err(Error::Invalid("write response"));
        }
        Ok(())
    }
    pub fn receive(&mut self, timeout: Duration) -> Result<Option<Event>> {
        let until = Instant::now()
            .checked_add(timeout)
            .ok_or(Error::Invalid("monitor timeout"))?;
        for _ in 0..64 {
            let Some(m) = self
                .bus
                .receive(until.saturating_duration_since(Instant::now()))?
            else {
                return Ok(None);
            };
            if m.kind != Kind::Signal {
                continue;
            }
            if m.sender.as_deref() == Some(DBUS)
                && m.interface.as_deref() == Some(DBUS)
                && m.path.as_deref() == Some(BUS_PATH)
                && m.member.as_deref() == Some("NameOwnerChanged")
                && matches!(m.body.as_slice(),[B::String(n),B::String(old),_] if n==SERVICE && old==&self.owner)
            {
                return Err(Error::OwnerChanged);
            }
            if m.sender.as_deref() != Some(&self.owner)
                || m.path.as_deref() != Some(PATH)
                || m.interface.as_deref() != Some(SERVICE)
            {
                continue;
            }
            let (path, value) = match (m.member.as_deref(), m.body.as_slice()) {
                (Some("PropertyRemoved"), [B::String(name), B::String(p)])
                    if name == &self.name =>
                {
                    (p, None)
                }
                (Some("PropertyChanged"), [B::String(name), B::String(p), v])
                    if name == &self.name =>
                {
                    (p, Some(decode(v)?))
                }
                _ => continue,
            };
            Key::new(&self.name, path, Scope::Property)
                .map_err(|_| Error::Invalid("signal path"))?;
            return Ok(Some(Event {
                path: path.clone(),
                value,
            }));
        }
        Ok(None)
    }
}
