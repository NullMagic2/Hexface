//! One private session connection owns both interfaces and all active IDs.
use super::*;
use hex_toolkit::desktop_bus::{BUS_NO_REPLY_EXPECTED, BusMessage, DesktopBusError};

const PRIVATE: &str = "org.xfce.Notifyd";
const PRIVATE_OBJECT: &str = "/org/xfce/Notifyd";
const REPLACE_EXISTING: u32 = 2;
// Only paths handled by the live bubble renderer. Sound, links and markup
// must not be advertised until their respective backends are available.
const CAPABILITIES: [&str; 3] = ["body", "actions", "icon-static"];

pub(super) fn acquire(embedded: bool, activation: bool) -> Result<Option<DesktopBusConnection>> {
    claim(embedded, activation, REPLACE_EXISTING | DO_NOT_QUEUE)
}

fn claim(embedded: bool, activation: bool, flags: u32) -> Result<Option<DesktopBusConnection>> {
    let mut bus = DesktopBusConnection::connect_session()?;
    // Claim the private name first. D-Bus may deliver the first Notify as
    // soon as we claim the public name. Any early return drops both leases.
    for name in [PRIVATE, SERVICE] {
        if bus.request_name(name, flags)? != PRIMARY_OWNER {
            if embedded {
                return Ok(None);
            }
            if activation && name == PRIVATE {
                // A simultaneous login may still be between its two requests.
                let owner = bus.get_name_owner(PRIVATE)?;
                for _ in 0..10 {
                    if let Ok(public) = bus.get_name_owner(SERVICE) {
                        if owner == public {
                            return Ok(None);
                        }
                        break;
                    }
                    std::thread::sleep(BUS_POLL);
                }
            }
            return Err(format!("another provider owns {name}").into());
        }
    }
    Ok(Some(bus))
}

fn lost_name(message: &BusMessage) -> bool {
    message.kind == BusMessageKind::Signal
        && message.sender.as_deref() == Some("org.freedesktop.DBus")
        && message.interface.as_deref() == Some("org.freedesktop.DBus")
        && message.path.as_deref() == Some("/org/freedesktop/DBus")
        && message.member.as_deref() == Some("NameLost")
        && matches!(message.body.as_slice(), [BusValue::String(name)] if name == SERVICE || name == PRIVATE)
}

pub(super) fn serve(
    bus: &mut DesktopBusConnection,
    commands: Receiver<Command>,
    events: Sender<UiEvent>,
) {
    let mut ids = BTreeSet::new();
    let mut pending = 0usize;
    let mut next = 1u32;
    let mut resident = BTreeSet::new();
    loop {
        while let Ok(command) = commands.try_recv() {
            let (id, reason) = match command {
                Command::Stop => return,
                Command::Consumed => {
                    pending = pending.saturating_sub(1);
                    continue;
                }
                Command::Close(id, reason) => (id, reason),
                Command::Action(id, action) => {
                    if !ids.contains(&id) {
                        continue;
                    }
                    let _ = bus.signal(
                        OBJECT,
                        SERVICE,
                        "ActionInvoked",
                        vec![BusValue::U32(id), BusValue::String(action)],
                    );
                    if resident.contains(&id) {
                        continue;
                    }
                    (id, REASON_DISMISSED)
                }
            };
            if ids.remove(&id) {
                resident.remove(&id);
                let _ = bus.signal(
                    OBJECT,
                    SERVICE,
                    "NotificationClosed",
                    vec![BusValue::U32(id), BusValue::U32(reason)],
                );
                let _ = events.send(UiEvent::Closed(id));
            }
        }
        let message = match bus.receive(BUS_POLL) {
            Ok(Some(message)) => message,
            Ok(None) => continue,
            // The SDK discards the socket on a frame budget violation. A
            // reply is impossible on that connection. Recover only this
            // local decoder failure, never a disconnect or a lost lease.
            Err(DesktopBusError::Limit(_) | DesktopBusError::UnsupportedType(_)) => {
                match claim(false, false, DO_NOT_QUEUE) {
                    Ok(Some(connection)) => *bus = connection,
                    _ => return,
                }
                continue;
            }
            Err(_) => break,
        };
        if lost_name(&message) {
            return;
        }
        if message.kind != BusMessageKind::MethodCall {
            continue;
        }
        let mut quit = false;
        let mut error_name = "org.freedesktop.DBus.Error.InvalidArgs";
        let result = (|| -> Result<Vec<BusValue>> {
            let xml = match message.path.as_deref() {
                Some(OBJECT) => include_str!("public.xml"),
                Some(PRIVATE_OBJECT) => include_str!("private.xml"),
                _ => {
                    error_name = "org.freedesktop.DBus.Error.UnknownObject";
                    return Err("unknown notification object".into());
                }
            };
            let member = message.member.as_deref();
            let public = message.path.as_deref() == Some(OBJECT);
            match message.interface.as_deref() {
                Some("org.freedesktop.DBus.Introspectable") if member == Some("Introspect") => {
                    if !message.body.is_empty() {
                        return Err("Introspect takes no arguments".into());
                    }
                    return Ok(vec![BusValue::String(xml.into())]);
                }
                Some(PRIVATE) if member == Some("Quit") => {
                    if !message.body.is_empty() {
                        return Err("Quit takes no arguments".into());
                    }
                    quit = true;
                    return Ok(Vec::new());
                }
                Some(SERVICE)
                    if public
                        && matches!(
                            member,
                            Some(
                                "Notify"
                                    | "GetCapabilities"
                                    | "GetServerInformation"
                                    | "CloseNotification"
                            )
                        ) => {}
                Some(PRIVATE | "org.freedesktop.DBus.Introspectable") => {
                    error_name = "org.freedesktop.DBus.Error.UnknownMethod";
                    return Err("unknown notification method".into());
                }
                _ => {
                    error_name = if public && message.interface.as_deref() == Some(SERVICE) {
                        "org.freedesktop.DBus.Error.UnknownMethod"
                    } else {
                        "org.freedesktop.DBus.Error.UnknownInterface"
                    };
                    return Err("unsupported notification interface or method".into());
                }
            }
            match (message.member.as_deref(), message.body.as_slice()) {
                (Some("GetCapabilities"), []) => Ok(vec![BusValue::Array {
                    element_signature: "s".into(),
                    values: CAPABILITIES
                        .map(|capability| BusValue::String(capability.into()))
                        .into(),
                }]),
                (Some("GetServerInformation"), []) => Ok([
                    DESKTOP_SESSION_NAME,
                    "HexTk",
                    env!("CARGO_PKG_VERSION"),
                    "1.2",
                ]
                .map(|value| BusValue::String(value.into()))
                .into()),
                (Some("Notify"), body) => {
                    // Bound in-flight images even if a client reuses a single ID.
                    if pending >= 16 {
                        error_name = "org.freedesktop.DBus.Error.LimitsExceeded";
                        return Err("notification display queue full".into());
                    }
                    let mut notice = parse(body)?;
                    if notice.id == 0 || !ids.contains(&notice.id) {
                        if ids.len() >= MAX_NOTIFICATIONS {
                            return Err("too many active notifications".into());
                        }
                        notice.id = next;
                        next = next.checked_add(1).ok_or("notification IDs exhausted")?;
                    }
                    let id = notice.id;
                    ids.insert(id);
                    if notice.resident {
                        resident.insert(id);
                    } else {
                        resident.remove(&id);
                    }
                    events.send(UiEvent::Notify(notice))?;
                    pending += 1;
                    Ok(vec![BusValue::U32(id)])
                }
                (Some("CloseNotification"), [BusValue::U32(id)]) => {
                    if !ids.remove(id) {
                        return Err("notification does not exist".into());
                    }
                    resident.remove(id);
                    bus.signal(
                        OBJECT,
                        SERVICE,
                        "NotificationClosed",
                        vec![BusValue::U32(*id), BusValue::U32(REASON_CLOSED)],
                    )?;
                    events.send(UiEvent::Closed(*id))?;
                    Ok(Vec::new())
                }
                _ => Err("unsupported notification method or arguments".into()),
            }
        })();
        if message.flags & BUS_NO_REPLY_EXPECTED == 0 {
            let reply = match result {
                Ok(body) => bus.reply(&message, body),
                Err(error) => bus.reply_error(
                    &message,
                    error_name,
                    vec![BusValue::String(error.to_string())],
                ),
            };
            if reply.is_err() {
                return;
            }
        }
        if quit {
            return;
        }
    }
}
