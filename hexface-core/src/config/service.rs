use super::{Error, Key, Scope, Store, Value};
use crate::xfconf::{MAX_XFCONF_VALUE_NODES, XFCONF_PATH, XFCONF_SERVICE, XfconfValue};
use hextk::desktop_bus::{
    BUS_NO_REPLY_EXPECTED, BusMessage, BusMessageKind, BusValue as B, DesktopBusConnection as Bus,
    DesktopBusError,
};
use indexmap::{IndexMap, IndexSet};
use std::time::{Duration, Instant};

use crate::dbus::{DO_NOT_QUEUE, INTROSPECTABLE as INTROSPECT, PRIMARY_OWNER, SERVICE as BUS};
const INVALID: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const UNKNOWN: &str = "org.freedesktop.DBus.Error.UnknownMethod";
const XML: &str = include_str!("xfconf.xml");

fn error_name(error: Error) -> &'static str {
    match error {
        Error::InvalidChannel => "org.xfce.Xfconf.Error.InvalidChannel",
        Error::InvalidProperty => "org.xfce.Xfconf.Error.InvalidProperty",
        Error::InvalidValue => INVALID,
        Error::PropertyNotFound => "org.xfce.Xfconf.Error.PropertyNotFound",
        Error::ReadFailure => "org.xfce.Xfconf.Error.ReadFailure",
        Error::PermissionDenied => "org.xfce.Xfconf.Error.PermissionDenied",
        Error::WriteFailure => "org.xfce.Xfconf.Error.WriteFailure",
        Error::InternalError => "org.xfce.Xfconf.Error.InternalError",
    }
}

pub(super) fn decode(raw: &B) -> Result<Value, Error> {
    if let B::Array {
        element_signature,
        values,
    } = raw
    {
        if values.len() >= MAX_XFCONF_VALUE_NODES {
            return Err(Error::InvalidValue);
        }
        if element_signature == "s" {
            let strings = values
                .iter()
                .map(|v| match v {
                    B::String(s) => Ok(s.clone()),
                    _ => Err(Error::InvalidValue),
                })
                .collect::<Result<_, _>>()?;
            return Value::strings(strings);
        }
    }
    Value::new(XfconfValue::try_from(raw.clone()).map_err(|_| Error::InvalidValue)?)
}

pub(super) fn variant(value: &Value) -> Result<B, Error> {
    let raw = if value.is_string_vector() {
        let XfconfValue::Array(items) = value.inner() else {
            return Err(Error::InvalidValue);
        };
        B::Array {
            element_signature: "s".into(),
            values: items
                .iter()
                .map(XfconfValue::to_bus)
                .collect::<Result<_, _>>()
                .map_err(|_| Error::InvalidValue)?,
        }
    } else {
        value.inner().to_bus().map_err(|_| Error::InvalidValue)?
    };
    Ok(B::Variant(Box::new(raw)))
}

#[derive(Default)]
struct Response {
    body: Vec<B>,
    changes: Vec<(String, String)>,
}

impl Response {
    fn one(value: B) -> Self {
        Self {
            body: vec![value],
            changes: Vec::new(),
        }
    }
}

fn dispatch(store: &mut impl Store, message: &BusMessage) -> Result<Response, &'static str> {
    if message.path.as_deref() != Some(XFCONF_PATH) {
        return Err("org.freedesktop.DBus.Error.UnknownObject");
    }
    let method = message.member.as_deref().ok_or(UNKNOWN)?;
    let args = message.body.as_slice();
    if message.interface.as_deref() == Some(INTROSPECT) && method == "Introspect" {
        if !args.is_empty() {
            return Err(INVALID);
        }
        return Ok(Response::one(B::String(XML.into())));
    }
    if message
        .interface
        .as_deref()
        .is_some_and(|i| i != XFCONF_SERVICE)
    {
        return Err(UNKNOWN);
    }
    if method == "ListChannels" {
        if !args.is_empty() {
            return Err(INVALID);
        }
        return Ok(Response::one(B::Array {
            element_signature: "s".into(),
            values: store.channels().into_iter().map(B::String).collect(),
        }));
    }
    let signature = match method {
        "GetProperty" | "GetAllProperties" | "PropertyExists" | "IsPropertyLocked" => "ss",
        "ResetProperty" => "ssb",
        "SetProperty" => "ssv",
        _ => return Err(UNKNOWN),
    };
    let [B::String(channel), B::String(path), rest @ ..] = args else {
        return Err(INVALID);
    };
    let scope = match (signature, rest) {
        ("ss", []) if method == "GetAllProperties" => Scope::Tree,
        ("ssb", [B::Bool(true)]) => Scope::RecursiveReset,
        ("ssb", [B::Bool(false)]) | ("ssv", [B::Variant(_)]) | ("ss", []) => Scope::Property,
        _ => return Err(INVALID),
    };
    // xfconfd reports failed nonempty preconditions separately from syntax errors.
    if method != "IsPropertyLocked"
        && (channel.is_empty() || (path.is_empty() && method != "GetAllProperties"))
    {
        return Err(error_name(Error::InternalError));
    }
    let key = Key::new(channel, path, scope).map_err(error_name)?;
    execute(store, method, key, rest).map_err(error_name)
}

fn execute(
    store: &mut impl Store,
    method: &str,
    key: Key<'_>,
    rest: &[B],
) -> Result<Response, Error> {
    match (method, rest) {
        ("GetProperty", []) => Ok(Response::one(variant(
            store.get(key)?.ok_or(Error::PropertyNotFound)?,
        )?)),
        ("PropertyExists", []) => Ok(Response::one(B::Bool(store.get(key)?.is_some()))),
        ("IsPropertyLocked", []) => Ok(Response::one(B::Bool(store.locked(key)?))),
        ("GetAllProperties", []) => {
            let values = store
                .tree(key)?
                .into_iter()
                .map(|(path, v)| {
                    Ok(B::DictEntry(
                        Box::new(B::String(path.into())),
                        Box::new(variant(v)?),
                    ))
                })
                .collect::<Result<_, Error>>()?;
            Ok(Response::one(B::Array {
                element_signature: "{sv}".into(),
                values,
            }))
        }
        ("SetProperty", [B::Variant(raw)]) => {
            let mut reply = Response::default();
            if store.set(key, decode(raw)?)? {
                reply.changes.push((key.channel.into(), key.path.into()));
            }
            Ok(reply)
        }
        ("ResetProperty", [B::Bool(recursive)]) => {
            let before: IndexMap<_, _> = store
                .tree(key)?
                .into_iter()
                .filter(|(path, _)| *recursive || *path == key.path)
                .map(|(path, v)| (path.to_owned(), v.clone()))
                .collect();
            let mut paths = store.reset(key, *recursive)?;
            post_order(&before, &mut paths);
            let mut reply = Response::default();
            for path in paths {
                let property = Key::new(key.channel, &path, Scope::Property)?;
                if before.get(&path) != store.get(property)? {
                    reply.changes.push((key.channel.to_owned(), path));
                }
            }
            Ok(reply)
        }
        _ => Err(Error::InternalError),
    }
}

// GNode visits siblings in insertion order and each parent after all its
// children. Rank implicit branches by the first child that created them.
fn post_order(before: &IndexMap<String, Value>, paths: &mut [String]) {
    if paths.len() < 2 {
        return;
    }
    fn prefixes(path: &str) -> impl Iterator<Item = &str> {
        path.match_indices('/')
            .skip(1)
            .map(|(i, _)| &path[..i])
            .chain(std::iter::once(path))
    }
    let order: IndexSet<_> = before.keys().flat_map(|path| prefixes(path)).collect();
    paths.sort_by_cached_key(|path| {
        prefixes(path)
            .map(|p| order.get_index_of(p).unwrap_or(usize::MAX))
            .chain(std::iter::once(usize::MAX))
            .collect::<Vec<_>>()
    });
}

fn lost_name(message: &BusMessage) -> bool {
    message.kind == BusMessageKind::Signal
        && message.sender.as_deref() == Some(BUS)
        && message.path.as_deref() == Some("/org/freedesktop/DBus")
        && message.interface.as_deref() == Some(BUS)
        && message.member.as_deref() == Some("NameLost")
        && matches!(message.body.as_slice(),[B::String(name)] if name == XFCONF_SERVICE)
}

fn handle(
    bus: &mut Bus,
    store: &mut impl Store,
    message: &BusMessage,
) -> Result<(), DesktopBusError> {
    let reply = message.flags & BUS_NO_REPLY_EXPECTED == 0;
    match dispatch(store, message) {
        Ok(response) => {
            if reply {
                bus.reply(message, response.body)?;
            }
            // The queue belongs to this dispatch. Drain it after the method
            // reply and before accepting a new call. No stale payloads survive.
            for (channel, path) in response.changes {
                let key = Key::new(&channel, &path, Scope::Property)
                    .map_err(|_| hextk::ToolkitError::new(hextk::ErrorDomain::Native, hextk::ErrorKind::Native, "desktop bus: protocol: invalid change path"))?;
                let value = store
                    .get(key)
                    .and_then(|v| v.map(variant).transpose())
                    .map_err(|_| hextk::ToolkitError::new(hextk::ErrorDomain::Native, hextk::ErrorKind::Native, "desktop bus: protocol: cannot resolve change"))?;
                let mut args = vec![B::String(channel), B::String(path)];
                let name = if let Some(value) = value {
                    args.push(value);
                    "PropertyChanged"
                } else {
                    "PropertyRemoved"
                };
                bus.signal(XFCONF_PATH, XFCONF_SERVICE, name, args)?;
            }
        }
        Err(name) if reply => {
            bus.reply_error(
                message,
                name,
                vec![B::String(format!(
                    "{}: {name}",
                    message.member.as_deref().unwrap_or("Xfconf")
                ))],
            )?;
        }
        Err(_) => {}
    }
    Ok(())
}

const IDLE: Duration = Duration::from_secs(300);
const SIGNAL_POLL: Duration = Duration::from_millis(200);

// Dispatch is single-threaded. A suspended deadline means the current
// request, including its ordered signal delivery, is still in progress.
struct Idle(Option<Instant>);
impl Idle {
    fn new(now: Instant) -> Self {
        Self(Some(now + IDLE))
    }
    fn begin(&mut self) {
        self.0 = None;
    }
    fn finish(&mut self, now: Instant) {
        self.0 = Some(now + IDLE);
    }
    fn expired(&self, now: Instant) -> bool {
        self.0.is_some_and(|end| now >= end)
    }
}

fn run(
    bus: &mut Bus,
    store: &mut impl Store,
    stop: impl Fn() -> bool,
) -> Result<(), DesktopBusError> {
    let mut idle = Idle::new(Instant::now());
    while !stop() {
        let now = Instant::now();
        if store.next_save().is_some_and(|deadline| now >= deadline) {
            if let Err(error) = store.flush() {
                eprintln!("hexconfd: save pending, will retry: {error}");
            }
        }
        // A failed save keeps its own retry deadline. Do not discard it just
        // because the last client has been idle for five minutes.
        if idle.expired(now) && store.next_save().is_none() {
            break;
        }
        let timeout = store
            .next_save()
            .into_iter()
            .chain(idle.0.filter(|end| *end > now))
            .map(|end| end.saturating_duration_since(Instant::now()))
            .fold(SIGNAL_POLL, Duration::min);
        let result = match bus.receive(timeout) {
            Ok(Some(m)) if lost_name(&m) => break,
            Ok(Some(m)) if m.kind == BusMessageKind::MethodCall => {
                idle.begin();
                let result = handle(bus, store, &m);
                idle.finish(Instant::now());
                result
            }
            Ok(_) => continue,
            Err(e) => Err(e),
        };
        match result {
            Ok(()) => {}
            Err(ref err) if err.has_tag("desktop bus: closed") => break,
            Err(ref err)
                if err.io_error().is_some_and(|source| {
                    matches!(
                        source.kind(),
                        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe
                    )
                }) =>
            {
                break;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Own the configuration name exclusively. Never queue behind an existing provider.
pub fn serve(store: impl Store) -> Result<(), Box<dyn std::error::Error>> {
    serve_until(store, || false)
}

/// Keep ownership through the final flush, including transport-error exits.
pub fn serve_until(
    mut store: impl Store,
    stop: impl Fn() -> bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut bus = Bus::connect_session()?;
    if bus.request_name(XFCONF_SERVICE, DO_NOT_QUEUE)? != PRIMARY_OWNER {
        return Err("org.xfce.Xfconf already has an owner".into());
    }
    let result = run(&mut bus, &mut store, stop);
    store
        .flush()
        .map_err(|e| format!("failed to save settings at shutdown: {e}"))?;
    result?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_call_suspends_idle_exit() {
        let start = Instant::now();
        let mut idle = Idle::new(start);
        assert!(!idle.expired(start + Duration::from_secs(299)));
        assert!(idle.expired(start + Duration::from_secs(300)));
        idle.begin();
        let completed = start + Duration::from_secs(405);
        assert!(!idle.expired(completed));
        idle.finish(completed);
        assert!(!idle.expired(completed + Duration::from_secs(299)));
        assert!(idle.expired(completed + Duration::from_secs(300)));
    }

    #[test]
    fn only_the_bus_can_report_our_name_lost() {
        let mut m = BusMessage::new(
            BusMessageKind::Signal,
            vec![B::String(XFCONF_SERVICE.into())],
        );
        m.sender = Some(":1.25".into());
        m.interface = Some(BUS.into());
        m.path = Some("/org/freedesktop/DBus".into());
        m.member = Some("NameLost".into());
        assert!(!lost_name(&m));
        m.sender = Some(BUS.into());
        assert!(lost_name(&m));
        m.body = vec![B::String("org.example.Other".into())];
        assert!(!lost_name(&m));
    }
}
