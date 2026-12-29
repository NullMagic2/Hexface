//! Bounded, unique-owner calls. A lost reply never causes an action to be replayed.
use super::*;
pub use hexface_core::dbus::{PROPERTIES, SERVICE as DBUS};
pub const SESSION: Endpoint = Endpoint {
    service: "org.xfce.SessionManager",
    path: "/org/xfce/SessionManager",
    interface: "org.xfce.Session.Manager",
};
pub const NOTIFY: Endpoint = Endpoint {
    service: "org.freedesktop.Notifications",
    path: "/org/freedesktop/Notifications",
    interface: "org.freedesktop.Notifications",
};

pub fn owner(bus: &mut Bus, service: &str) -> io::Result<Option<String>> {
    match bus.get_name_owner(service) {
        Ok(name) if name.starts_with(':') => Ok(Some(name)),
        Err(ref err)
            if err
                .dbus_remote_error()
                .is_some_and(|msg| {
                    msg.error_name.as_deref() == Some("org.freedesktop.DBus.Error.NameHasNoOwner")
                }) =>
        {
            Ok(None)
        }
        Err(e) => Err(io::Error::other(e.to_string())),
        _ => Err(invalid("service has no unique owner")),
    }
}
pub fn require(bus: &mut Bus, service: &str) -> io::Result<String> {
    owner(bus, service)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{service} unavailable")))
}
pub fn check(bus: &mut Bus, service: &str, id: &str) -> io::Result<()> {
    if require(bus, service)? != id {
        return Err(invalid("provider was replaced"));
    }
    Ok(())
}
pub fn call(
    bus: &mut Bus,
    id: &str,
    path: &str,
    iface: &str,
    member: &str,
    args: Vec<B>,
) -> io::Result<Vec<B>> {
    let timeout = if (iface == SESSION.interface || iface == authority::ENDPOINT.interface)
        && !member.starts_with("Can")
    {
        Duration::from_secs(30)
    } else {
        Duration::from_millis(900)
    };
    let reply = bus
        .call_timeout(id, path, iface, member, args, timeout)
        .map_err(|e| io::Error::other(e.to_string()))?;
    if reply.sender.as_deref() != Some(id) {
        return Err(invalid("wrong reply owner"));
    }
    if reply.kind != Kind::MethodReturn {
        return Err(io::Error::other(
            reply
                .error_name
                .unwrap_or_else(|| "unexpected reply".into()),
        ));
    }
    Ok(reply.body)
}
pub fn text(s: &str) -> B {
    B::String(s.into())
}
pub fn list(signature: &str, values: Vec<B>) -> B {
    B::Array {
        element_signature: signature.into(),
        values,
    }
}
pub fn entry(key: &str, value: B) -> B {
    B::DictEntry(Box::new(text(key)), Box::new(value))
}
pub fn fields(items: impl IntoIterator<Item = (&'static str, B)>) -> B {
    list(
        "{sv}",
        items
            .into_iter()
            .map(|(key, value)| entry(key, B::Variant(Box::new(value))))
            .collect(),
    )
}
pub fn dict(value: &B) -> io::Result<BTreeMap<&str, &B>> {
    let B::Array {
        element_signature,
        values,
    } = value
    else {
        return Err(invalid("missing property list"));
    };
    if element_signature != "{sv}" {
        return Err(invalid("invalid property signature"));
    }
    let mut out = BTreeMap::new();
    for value in values {
        let B::DictEntry(k, v) = value else {
            return Err(invalid("invalid dictionary entry"));
        };
        let (B::String(key), B::Variant(v)) = (&**k, &**v) else {
            return Err(invalid("invalid property type"));
        };
        if out.insert(key.as_str(), v.as_ref()).is_some() {
            return Err(invalid("duplicate property"));
        }
    }
    Ok(out)
}
pub fn get_all(bus: &mut Bus, id: &str, path: &str, interface: &str) -> io::Result<B> {
    let mut body = call(bus, id, path, PROPERTIES, "GetAll", vec![text(interface)])?;
    if body.len() != 1 {
        return Err(invalid("invalid GetAll reply"));
    }
    Ok(body.remove(0))
}
pub fn ownership(msg: &BusMessage) -> Option<(&str, &str, &str)> {
    if msg.kind != Kind::Signal
        || msg.sender.as_deref() != Some(DBUS)
        || msg.path.as_deref() != Some("/org/freedesktop/DBus")
        || msg.interface.as_deref() != Some(DBUS)
        || msg.member.as_deref() != Some("NameOwnerChanged")
    {
        return None;
    }
    match msg.body.as_slice() {
        [B::String(name), B::String(old), B::String(new)] => Some((name, old, new)),
        _ => None,
    }
}
