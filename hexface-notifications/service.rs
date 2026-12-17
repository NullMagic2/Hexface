//! One private session connection owns both interfaces and all active IDs.
use super::*;
#[path = "history/mod.rs"]
mod history;
use hex_toolkit::desktop_bus::{BUS_NO_REPLY_EXPECTED, BusMessage, DesktopBusError};

const PRIVATE: &str = "org.xfce.Notifyd";
const PRIVATE_OBJECT: &str = "/org/xfce/Notifyd";
const REPLACE_EXISTING: u32 = 2;
// Optional capabilities are added only when their backend is available.
const CAPABILITIES: [&str; 6] = [
    "body",
    "actions",
    "icon-static",
    "action-icons",
    "body-markup",
    "body-hyperlinks",
];

pub(super) fn acquire(embedded: bool, activation: bool) -> Result<Option<DesktopBusConnection>> {
    claim(
        embedded,
        activation,
        if activation || embedded {
            DO_NOT_QUEUE
        } else {
            REPLACE_EXISTING | DO_NOT_QUEUE
        },
    )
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

const REASON_UNKNOWN: u32 = 4;
#[derive(Default)]
struct Active {
    history: Option<history::History>,
    tickets: BTreeMap<u32, (Ticket, bool)>,
    next: u32,
    generation: u64,
}
impl Active {
    fn issue(&mut self, requested: u32) -> Ticket {
        let mut id = requested;
        if id == 0 {
            loop {
                self.next = self.next.wrapping_add(1).max(1);
                if !self.tickets.contains_key(&self.next) {
                    id = self.next;
                    break;
                }
            }
        }
        self.generation = self.generation.wrapping_add(1);
        Ticket(id, self.generation)
    }
    fn current(&self, t: Ticket) -> bool {
        self.tickets.get(&t.0).is_some_and(|(live, _)| *live == t)
    }
    fn finish(
        &mut self,
        t: Ticket,
        reason: u32,
        bus: &mut DesktopBusConnection,
        events: Option<&Events>,
    ) {
        if !self.current(t) {
            return;
        }
        self.tickets.remove(&t.0);
        if let Some(h) = &self.history {
            h.close(t, reason == REASON_DISMISSED);
        }
        if let Some(events) = events {
            let _ = events.send(UiEvent::Closed(t.0));
        }
        let _ = bus.signal(
            OBJECT,
            SERVICE,
            "NotificationClosed",
            vec![BusValue::U32(t.0), BusValue::U32(reason)],
        );
    }
    fn refresh(
        &mut self,
        policy: &mut policy::Policy,
        force: bool,
        bus: &mut DesktopBusConnection,
        events: &Events,
    ) {
        let was_quiet = policy.quiet;
        let old = policy.appearance.clone();
        policy.refresh(force);
        if let Some(h) = &mut self.history {
            h.update_limit(policy);
        }
        if old != policy.appearance {
            let _ = events.send(UiEvent::Appearance(policy.appearance.clone()));
        }
        if policy.quiet && !was_quiet {
            let ordinary: Vec<_> = self
                .tickets
                .values()
                .filter_map(|(t, critical)| (!critical).then_some(*t))
                .collect();
            for t in ordinary {
                self.finish(t, REASON_UNKNOWN, bus, Some(events));
            }
        }
    }
}

pub(super) fn serve(
    bus: &mut DesktopBusConnection,
    commands: Receiver<Command>,
    events: Events,
) {
    let mut active = Active {
        history: history::History::start(),
        ..Default::default()
    };
    let mut pending = 0usize;
    let mut policy = policy::Policy::new();
    let mut audio = sound::Audio::new();
    loop {
        audio.reap();
        if let Some(h) = &active.history {
            h.pump(bus);
        }
        if !active.tickets.is_empty() {
            active.refresh(&mut policy, false, bus, &events);
        }
        while let Ok(command) = commands.try_recv() {
            match command {
                Command::Stop => return,
                Command::Consumed => pending = pending.saturating_sub(1),
                Command::Close(t, reason) => active.finish(t, reason, bus, Some(&events)),
                Command::Action(t, action) => {
                    if !active.current(t) {
                        continue;
                    }
                    let _ = bus.signal(
                        OBJECT,
                        SERVICE,
                        "ActionInvoked",
                        vec![BusValue::U32(t.0), BusValue::String(action)],
                    );
                    active.finish(t, REASON_DISMISSED, bus, Some(&events));
                }
            }
        }
        // Incoming D-Bus traffic interrupts this wait immediately. Keep a
        // bounded shutdown/history deadline for the separate command queue.
        let wait = if active.tickets.is_empty() { Duration::from_millis(250) } else { BUS_POLL };
        let message = match bus.receive(wait) {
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
        if message.interface.as_deref() == Some(history::LOG)
            && message.path.as_deref() == Some(PRIVATE_OBJECT)
        {
            history::History::call(active.history.as_ref(), bus, message);
            continue;
        }
        let mut quit = false;
        let mut suppressed = None;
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
                Some("org.hexface.Notifications")
                    if !public && member == Some("FocusLatest") && message.body.is_empty() =>
                {
                    let ticket = active
                        .tickets
                        .values()
                        .map(|v| v.0)
                        .max_by_key(|t| t.1)
                        .ok_or("no current notification")?;
                    events.send(UiEvent::Focus(ticket))?;
                    return Ok(Vec::new());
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
                        .into_iter()
                        .chain(audio.enabled().then_some("sound"))
                        .map(|capability| BusValue::String(capability.into()))
                        .collect(),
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
                    active.refresh(&mut policy, true, bus, &events);
                    let visible = policy.route(&mut notice);
                    let replacing = active.tickets.contains_key(&notice.id);
                    if !replacing && visible && active.tickets.len() >= MAX_NOTIFICATIONS {
                        error_name = "org.freedesktop.DBus.Error.LimitsExceeded";
                        return Err("too many active notifications".into());
                    }
                    let t = active.issue(notice.id);
                    notice.id = t.0;
                    notice.ticket = t;
                    active.tickets.insert(t.0, (t, notice.hints.urgency == 2));
                    if let Some(h) = &active.history {
                        h.append(&policy, &notice, replacing);
                    }
                    if !visible && !replacing {
                        // A hidden arrival is acknowledged before its synthetic closure.
                        suppressed = Some(t);
                    } else {
                        if !visible {
                            notice.timeout = 500;
                        }
                        if visible && !policy.silent {
                            audio.play(&notice.hints);
                        }
                        events.send(UiEvent::Notify(notice))?;
                        pending += 1;
                    }
                    Ok(vec![BusValue::U32(t.0)])
                }
                (Some("CloseNotification"), [BusValue::U32(id)]) => {
                    if let Some(&(t, _)) = active.tickets.get(id) {
                        active.finish(t, REASON_CLOSED, bus, Some(&events));
                    }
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
        if let Some(t) = suppressed {
            active.finish(t, REASON_UNKNOWN, bus, None);
        }
        if quit {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrap_skips_live_ids_and_replacement_invalidates_callbacks() {
        let mut active = Active {
            next: u32::MAX,
            ..Default::default()
        };
        let first = active.issue(1);
        active.tickets.insert(1, (first, false));
        assert_eq!(active.issue(0).0, 2);
        let replacement = active.issue(1);
        active.tickets.insert(1, (replacement, true));
        assert!(!active.current(first));
        assert!(active.current(replacement));
    }
}
