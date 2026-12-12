use super::{Error, Key, Scope, Store, Value};
use hextk::desktop_bus::{
    BUS_NO_REPLY_EXPECTED, BusMessage, BusMessageKind, BusValue as B, DesktopBusConnection as Bus,
    DesktopBusError,
};
use hextk::xfconf::{MAX_XFCONF_VALUE_NODES, XFCONF_PATH, XFCONF_SERVICE, XfconfValue};
use std::time::Duration;

const BUS: &str = "org.freedesktop.DBus";
const INTROSPECT: &str = "org.freedesktop.DBus.Introspectable";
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

fn decode(raw: &B) -> Result<Value, Error> {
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

fn variant(value: &Value) -> Result<B, Error> {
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
    signals: Vec<(&'static str, Vec<B>)>,
}

impl Response {
    fn one(value: B) -> Self {
        Self {
            body: vec![value],
            signals: Vec::new(),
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
            let value = decode(raw)?;
            let mut reply = Response::default();
            if store.set(key, value)? {
                reply.signals.push((
                    "PropertyChanged",
                    vec![
                        B::String(key.channel.into()),
                        B::String(key.path.into()),
                        B::Variant(raw.clone()),
                    ],
                ));
            }
            Ok(reply)
        }
        ("ResetProperty", [B::Bool(recursive)]) => {
            let mut reply = Response::default();
            for path in store.reset(key, *recursive)? {
                let mut args = vec![B::String(key.channel.into()), B::String(path.clone())];
                let property = Key::new(key.channel, &path, Scope::Property)?;
                if let Some(value) = store.get(property)? {
                    args.push(variant(value)?);
                    reply.signals.push(("PropertyChanged", args));
                } else {
                    reply.signals.push(("PropertyRemoved", args));
                }
            }
            Ok(reply)
        }
        _ => Err(Error::InternalError),
    }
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
            for (name, args) in response.signals {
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

/// Own the configuration name exclusively. Never queue behind an existing provider.
pub fn serve(mut store: impl Store) -> Result<(), Box<dyn std::error::Error>> {
    const DO_NOT_QUEUE: u32 = 4;
    const PRIMARY_OWNER: u32 = 1;
    let mut bus = Bus::connect_session()?;
    if bus.request_name(XFCONF_SERVICE, DO_NOT_QUEUE)? != PRIMARY_OWNER {
        return Err("org.xfce.Xfconf already has an owner".into());
    }
    loop {
        let result = match bus.receive(Duration::from_secs(30)) {
            Ok(Some(m)) if lost_name(&m) => break,
            Ok(Some(m)) if m.kind == BusMessageKind::MethodCall => handle(&mut bus, &mut store, &m),
            Ok(_) => continue,
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => {}
            Err(DesktopBusError::Closed) => break,
            Err(DesktopBusError::Io { source, .. })
                if matches!(
                    source.kind(),
                    std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe
                ) =>
            {
                break;
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
