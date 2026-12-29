//! Optional session services. Call blocking bus methods on a worker.
pub mod power;
pub mod saver;
pub mod signals;

use hextk::desktop_bus::{
    BusMessageKind, BusValue as B, DesktopBusConnection as Bus,
};
use std::{
    io,
    time::{Duration, Instant},
};
fn invalid(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s.to_owned())
}
fn owner(bus: &mut Bus, name: &str) -> io::Result<Option<String>> {
    match bus.get_name_owner(name) {
        Ok(id) if id.starts_with(':') => Ok(Some(id)),
        Ok(_) => Err(invalid("non-unique bus owner")),
        Err(ref err)
            if err
                .dbus_remote_error()
                .is_some_and(|e| {
                    e.error_name.as_deref() == Some("org.freedesktop.DBus.Error.NameHasNoOwner")
                }) =>
        {
            Ok(None)
        }
        Err(e) => Err(io::Error::other(e.to_string())),
    }
}
fn check(bus: &mut Bus, name: &str, id: &str) -> io::Result<()> {
    if owner(bus, name)?.as_deref() != Some(id) {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "service owner changed",
        ));
    }
    Ok(())
}
fn pinned(
    bus: &mut Bus,
    id: &str,
    path: &str,
    interface: &str,
    member: &str,
    args: Vec<B>,
) -> io::Result<Vec<B>> {
    let reply = bus
        .call_timeout(
            id,
            path,
            interface,
            member,
            args,
            Duration::from_millis(500),
        )
        .map_err(|e| io::Error::other(e.to_string()))?;
    if reply.sender.as_deref() != Some(id) {
        return Err(invalid("unexpected bus reply owner"));
    }
    if reply.kind == BusMessageKind::Error {
        let err = reply.error_name.unwrap_or_default();
        return Err(io::Error::new(
            match err.as_str() {
                "org.freedesktop.DBus.Error.UnknownMethod" => io::ErrorKind::Unsupported,
                "org.freedesktop.DBus.Error.AccessDenied" => io::ErrorKind::PermissionDenied,
                _ => io::ErrorKind::Other,
            },
            err,
        ));
    }
    if reply.kind != BusMessageKind::MethodReturn {
        return Err(invalid("unexpected bus reply"));
    }
    Ok(reply.body)
}
pub mod clipboard;
pub mod profile;
pub mod session;
