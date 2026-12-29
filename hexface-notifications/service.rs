//! Module: hexface.notifications.service
//! Purpose: Own the notification bus names, answer programs and keep the list of notices.
//! Created: 2026-11-26
//! Architecture: One thread owns the connection. Notices go to the history, from which the
//! panel shows them. This thread itself only shows gauges, and takes them away again.
//! A notice stays live until it is dismissed or closed. NotificationClosed then tells why:
//! 2 when the user removed it from the list or ran an action, 3 when a program closed it,
//! 1 when it had to make room or a gauge ended, 4 when it was ignored or could not be saved.
use super::*;
#[path = "history/mod.rs"]
mod history;
use hex_toolkit::desktop_bus::{BUS_NO_REPLY_EXPECTED, BusMessage};
use std::time::{SystemTime, UNIX_EPOCH};

use hexface_core::dbus::{DO_NOT_QUEUE, INTROSPECTABLE, PRIMARY_OWNER};
const PRIVATE: &str = "org.xfce.Notifyd";
const PRIVATE_OBJECT: &str = "/org/xfce/Notifyd";
/// The interface for the popup of the panel.
const PANEL: &str = "org.hexface.Notifications";
const REPLACE_EXISTING: u32 = 2;
const REASON_EXPIRED: u32 = 1;
const REASON_DISMISSED: u32 = 2;
const REASON_CLOSED: u32 = 3;
const REASON_UNDEFINED: u32 = 4;
/// More live notices than this retire the oldest one. Its text stays in the list.
const MAX_NOTIFICATIONS: usize = 256;
/// A message interrupts these waits. They only delay orders and the end of a gauge.
const IDLE_POLL: Duration = Duration::from_millis(250);
const CLAIM_RETRIES: usize = 10;
/// Senders that leave the bus. This is not one rule for each sender, because one may leave
/// before its message is read.
const DEPARTURES: &str = "type='signal',sender='org.freedesktop.DBus',\
    interface='org.freedesktop.DBus',member='NameOwnerChanged',arg2=''";
// Optional capabilities are added only when their backend is available.
const CAPABILITIES: [&str; 5] = [
    "body",
    "actions",
    "icon-static",
    "body-markup",
    "persistence",
];
const INVALID: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const LIMITS: &str = "org.freedesktop.DBus.Error.LimitsExceeded";
const NO_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";
const NO_INTERFACE: &str = "org.freedesktop.DBus.Error.UnknownInterface";
const NO_OBJECT: &str = "org.freedesktop.DBus.Error.UnknownObject";

/// The name and the text of a D-Bus error.
type Refusal = (&'static str, String);
type Answer = std::result::Result<Vec<BusValue>, Refusal>;

fn refuse<T>(name: &'static str, reason: &str) -> std::result::Result<T, Refusal> {
    Err((name, reason.into()))
}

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
    bus.add_match(DEPARTURES)?;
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
                for _ in 0..CLAIM_RETRIES {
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

/// The arguments of this signal of the bus itself.
fn bus_signal<'a>(message: &'a BusMessage, member: &str) -> Option<&'a [BusValue]> {
    (message.kind == BusMessageKind::Signal
        && message.sender.as_deref() == Some("org.freedesktop.DBus")
        && message.interface.as_deref() == Some("org.freedesktop.DBus")
        && message.path.as_deref() == Some("/org/freedesktop/DBus")
        && message.member.as_deref() == Some(member))
    .then_some(message.body.as_slice())
}

fn lost_name(message: &BusMessage) -> bool {
    matches!(bus_signal(message, "NameLost"), Some([BusValue::String(name)])
        if name == SERVICE || name == PRIVATE)
}

/// The connection that this message says has left the bus.
fn departed(message: &BusMessage) -> Option<&str> {
    match bus_signal(message, "NameOwnerChanged")? {
        [BusValue::String(name), _, BusValue::String(new)] if new.is_empty() => Some(name),
        _ => None,
    }
}

struct Service<'a> {
    bus: &'a mut DesktopBusConnection,
    history: history::History,
    notices: live::Notices,
    /// The gauge on the screen and when it goes away.
    gauge: Option<(Ticket, Instant)>,
    policy: policy::Policy,
    audio: sound::Audio,
    access: access::Bridge,
    display: &'a Display,
    orders: &'a Sender<Command>,
}

pub(super) fn serve(
    bus: &mut DesktopBusConnection,
    commands: Receiver<Command>,
    orders: &Sender<Command>,
    display: &Display,
) -> Result<()> {
    let mut service = Service {
        bus,
        history: history::History::start()?,
        notices: Default::default(),
        gauge: None,
        policy: policy::Policy::new(),
        audio: sound::Audio::new(),
        access: Default::default(),
        display,
        orders,
    };
    while service.step(&commands)? {}
    Ok(())
}

impl Service<'_> {
    /// Do what is due, then wait for one message. False ends the service.
    fn step(&mut self, commands: &Receiver<Command>) -> Result<bool> {
        self.audio.reap();
        for (rows, reason) in self.history.pump(self.bus) {
            for row in rows {
                if let Some(ticket) = self.notices.by_row(&row).map(|live| live.ticket) {
                    self.finish(ticket, reason);
                }
            }
        }
        self.refresh(false);
        for command in commands.try_iter() {
            match command {
                Command::Stop => return Ok(false),
                Command::Dismiss(ticket) => self.dismiss(ticket),
                Command::Action(ticket, action) => self.invoke(ticket, action),
            }
        }
        self.end_gauge();
        let wait = if self.gauge.is_some() {
            BUS_POLL
        } else {
            IDLE_POLL
        };
        let message = match self.bus.receive(wait) {
            Ok(Some(message)) => message,
            Ok(None) => return Ok(true),
            // The SDK discards the socket on a frame budget violation. A
            // reply is impossible on that connection. Recover only this
            // local decoder failure, never a disconnect or a lost lease.
            Err(ref err)
                if err.is(hex_toolkit::ErrorKind::Overflow)
                    || err.is(hex_toolkit::ErrorKind::Unsupported)
                    || err.has_tag("desktop bus: limit")
                    || err.has_tag("desktop bus: unsupported type") =>
            {
                match claim(false, false, DO_NOT_QUEUE)? {
                    Some(connection) => *self.bus = connection,
                    None => return Ok(false),
                }
                return Ok(true);
            }
            Err(error) => return Err(error.into()),
        };
        if lost_name(&message) {
            return Ok(false);
        }
        if let Some(sender) = departed(&message) {
            for row in self.notices.depart(sender) {
                self.history.changed(self.bus, row);
            }
            self.announce();
        }
        if message.kind != BusMessageKind::MethodCall {
            return Ok(true);
        }
        if message.interface.as_deref() == Some(history::LOG)
            && message.path.as_deref() == Some(PRIVATE_OBJECT)
        {
            self.history.call(self.bus, message);
            return Ok(true);
        }
        self.answer(&message)
    }

    fn refresh(&mut self, force: bool) {
        self.policy.refresh(force);
        self.history.update_limit(&self.policy);
    }

    /// Tell screen readers which notices there are.
    fn announce(&self) {
        let alerts = self.notices.iter().filter_map(access::Alert::new);
        self.access.update(alerts.collect(), self.orders);
    }

    /// End a notice and tell its sender why. The entry in the history is not touched.
    fn finish(&mut self, ticket: Ticket, reason: u32) -> Option<String> {
        let live = self.notices.take(ticket)?;
        let args = vec![BusValue::U32(ticket.0), BusValue::U32(reason)];
        let _ = self.bus.signal(OBJECT, SERVICE, "NotificationClosed", args);
        self.announce();
        live.row
    }

    fn dismiss(&mut self, ticket: Ticket) {
        if let Some(row) = self.finish(ticket, REASON_DISMISSED) {
            self.history.delete(row);
        }
    }

    fn invoke(&mut self, ticket: Ticket, action: String) {
        if self
            .notices
            .get(ticket.0)
            .is_some_and(|live| live.ticket == ticket)
        {
            let args = vec![BusValue::U32(ticket.0), BusValue::String(action)];
            let _ = self.bus.signal(OBJECT, SERVICE, "ActionInvoked", args);
            self.dismiss(ticket);
        }
    }

    fn end_gauge(&mut self) {
        let Some((ticket, end)) = self.gauge else {
            return;
        };
        if Instant::now() >= end {
            self.finish(ticket, REASON_EXPIRED);
        }
        // It also ends when its program closes it or replaces it with something else.
        if self
            .notices
            .get(ticket.0)
            .is_none_or(|live| live.ticket != ticket)
        {
            self.gauge = None;
            self.display.show(None);
        }
    }

    fn notify(&mut self, message: &BusMessage) -> std::result::Result<(Ticket, bool), Refusal> {
        let notice = notice::parse(&message.body).map_err(|e| (INVALID, e.to_string()))?;
        self.refresh(true);
        let route = self.policy.route(&notice);
        let ticket = self.notices.issue(notice.id);
        let mut live = live::Live {
            ticket,
            row: None,
            sender: message.sender.clone(),
            actions: Vec::new(),
            words: None,
        };
        if route.heard {
            self.audio.play(&notice.hints);
        }
        if let Some(value) = notice.level().filter(|_| route.shown) {
            if let Some((old, _)) = self.gauge.replace((ticket, gauge::end(notice.timeout)))
                && old.0 != ticket.0
            {
                self.finish(old, REASON_EXPIRED);
            }
            self.display.show(Some(Gauge {
                id: ticket.0,
                name: notice.summary,
                icon: notice.hints.image_path.unwrap_or(notice.icon),
                value,
            }));
        } else if route.shown {
            let now = SystemTime::now().duration_since(UNIX_EPOCH);
            let time = now.unwrap_or_default().as_micros() as i64;
            let old = self.notices.get(ticket.0).and_then(|old| old.row.clone());
            // Time and generation make a name that no other entry has.
            let row = old.unwrap_or_else(|| format!("{time:016x}{:016x}", ticket.1));
            live.row = Some(row.clone());
            live.actions = notice.actions.clone();
            live.actions.retain(|(key, _)| !key.is_empty());
            live.words = route
                .heard
                .then(|| [notice.summary.clone(), notice.body.clone()]);
            if !self.history.append(row, notice, time) {
                return refuse(LIMITS, "notification queue full");
            }
        }
        self.notices.insert(live);
        if let Some(oldest) = self.notices.surplus(MAX_NOTIFICATIONS)
            && let Some(row) = self.finish(oldest, REASON_EXPIRED)
        {
            self.history.changed(self.bus, row);
        }
        self.announce();
        Ok((ticket, route.shown))
    }

    /// The entries whose senders can still be told about an action.
    fn live_rows(&self) -> BusValue {
        let answering = self.notices.iter().filter(|live| live.sender.is_some());
        BusValue::Array {
            element_signature: "s".into(),
            values: answering
                .filter_map(|live| live.row.clone().map(BusValue::String))
                .collect(),
        }
    }

    fn invoke_row(&mut self, row: &str, action: &str) -> Answer {
        let live = self
            .notices
            .by_row(row)
            .filter(|live| live.sender.is_some());
        let Some(live) = live else {
            return refuse(INVALID, "nobody waits for an answer to this notification");
        };
        if !live.actions.iter().any(|(key, _)| key == action) {
            return refuse(INVALID, "unknown notification action");
        }
        self.invoke(live.ticket, action.to_owned());
        Ok(Vec::new())
    }

    fn capabilities(&self) -> BusValue {
        let sound = self.audio.enabled().then_some("sound");
        BusValue::Array {
            element_signature: "s".into(),
            values: CAPABILITIES
                .into_iter()
                .chain(sound)
                .map(|name| BusValue::String(name.into()))
                .collect(),
        }
    }

    fn close(&mut self, id: u32) {
        if let Some(ticket) = self.notices.get(id).map(|live| live.ticket)
            && let Some(row) = self.finish(ticket, REASON_CLOSED)
        {
            self.history.mark_read(row);
        }
    }

    /// Answer a method call. False ends the service.
    fn answer(&mut self, message: &BusMessage) -> Result<bool> {
        let (path, interface) = (message.path.as_deref(), message.interface.as_deref());
        let member = message.member.as_deref().unwrap_or_default();
        let body = message.body.as_slice();
        let public = path == Some(OBJECT);
        let mut ignored = None;
        let mut quit = false;
        let answer = match (interface, member, body) {
            _ if !public && path != Some(PRIVATE_OBJECT) => {
                refuse(NO_OBJECT, "unknown notification object")
            }
            (Some(INTROSPECTABLE), "Introspect", []) => {
                let xml = if public {
                    include_str!("public.xml")
                } else {
                    include_str!("private.xml")
                };
                Ok(vec![BusValue::String(xml.into())])
            }
            (Some(PRIVATE), "Quit", []) => {
                quit = true;
                Ok(Vec::new())
            }
            (Some(PANEL), "LiveRows", []) if !public => Ok(vec![self.live_rows()]),
            (Some(PANEL), "Invoke", [BusValue::String(row), BusValue::String(action)])
                if !public =>
            {
                self.invoke_row(row, action)
            }
            (Some(SERVICE), "GetCapabilities", []) if public => Ok(vec![self.capabilities()]),
            (Some(SERVICE), "GetServerInformation", []) if public => Ok([
                DESKTOP_SESSION_NAME,
                "HexTk",
                env!("CARGO_PKG_VERSION"),
                "1.2",
            ]
            .map(|value| BusValue::String(value.into()))
            .into()),
            (Some(SERVICE), "CloseNotification", [BusValue::U32(id)]) if public => {
                self.close(*id);
                Ok(Vec::new())
            }
            (Some(SERVICE), "Notify", _) if public => {
                self.notify(message).map(|(ticket, shown)| {
                    ignored = (!shown).then_some(ticket);
                    vec![BusValue::U32(ticket.0)]
                })
            }
            (Some(INTROSPECTABLE), "Introspect", _) | (Some(PRIVATE), "Quit", _) => {
                refuse(INVALID, "unexpected arguments")
            }
            (Some(PANEL), "LiveRows" | "Invoke", _) if !public => {
                refuse(INVALID, "unexpected arguments")
            }
            (
                Some(SERVICE),
                "GetCapabilities" | "GetServerInformation" | "CloseNotification",
                _,
            ) if public => refuse(INVALID, "unexpected arguments"),
            (Some(INTROSPECTABLE | PRIVATE), ..) => refuse(NO_METHOD, "unknown method"),
            (Some(SERVICE), ..) if public => refuse(NO_METHOD, "unknown method"),
            (Some(PANEL), ..) if !public => refuse(NO_METHOD, "unknown method"),
            _ => refuse(NO_INTERFACE, "unsupported notification interface"),
        };
        if message.flags & BUS_NO_REPLY_EXPECTED == 0 {
            match answer {
                Ok(body) => self.bus.reply(message, body)?,
                Err((name, reason)) => {
                    let reason = vec![BusValue::String(reason)];
                    self.bus.reply_error(message, name, reason)?
                }
            };
        }
        // The sender has to know the number before it hears that the notice is over.
        if let Some(ticket) = ignored {
            self.finish(ticket, REASON_UNDEFINED);
        }
        Ok(!quit)
    }
}
