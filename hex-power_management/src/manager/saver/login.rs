//! Track only this process's logind session. A Login1 Unlock signal is
//! deliberately never a credential or a command to the native worker.
use super::*;
const SESSION_IFACE: &str = "org.freedesktop.login1.Session";
#[derive(Default)]
pub(super) struct Login {
    bus: Option<Bus>,
    id: Option<String>,
    path: Option<String>,
    active: bool,
    hint: bool,
    probe: Option<Instant>,
    delay: Option<sleep::Delay>,
    retry: Option<Instant>,
    entering: bool,
    deadline: Option<Instant>,
    pub(super) failure: bool,
    pub(super) requested: u32,
}
impl Login {
    fn connect() -> io::Result<Bus> {
        let mut bus = system_bus()?;
        bus.add_match(&format!(
            "type='signal',sender='{}',interface='{SESSION_IFACE}',member='Lock'",
            input::LOGIN
        ))
        .map_err(other)?;
        Ok(bus)
    }
    fn refresh(&mut self) -> io::Result<()> {
        if self.bus.is_none() {
            self.bus = Some(Self::connect()?)
        }
        let bus = self.bus.as_mut().unwrap();
        let id = require(bus, input::LOGIN)?;
        let reply = call(
            bus,
            &id,
            sleep::PATH,
            sleep::INTERFACE,
            "GetSessionByPID",
            vec![B::U32(std::process::id())],
        )
        .or_else(|_| {
            call(
                bus,
                &id,
                sleep::PATH,
                sleep::INTERFACE,
                "GetSession",
                vec![text("auto")],
            )
        })?;
        let [B::ObjectPath(path)] = reply.as_slice() else {
            return Err(invalid("logind session path"));
        };
        if !path.starts_with("/org/freedesktop/login1/session/") {
            return Err(invalid("invalid session"));
        }
        check(bus, input::LOGIN, &id)?;
        if self.id.as_ref() != Some(&id) || self.path.as_ref() != Some(path) {
            self.delay = None;
            self.hint = false;
            self.entering = false;
            self.retry = None;
        }
        self.active = controls::session_active(bus, &id);
        self.id = Some(id);
        self.path = Some(path.clone());
        Ok(())
    }
    fn events(&mut self) -> io::Result<Vec<bool>> {
        let mut events = vec![];
        let Some(bus) = self.bus.as_mut() else {
            return Ok(events);
        };
        for _ in 0..64 {
            let Some(msg) = bus.receive(Duration::ZERO).map_err(other)? else {
                break;
            };
            if msg.kind != Kind::Signal {
                continue;
            }
            if ownership(&msg).is_some_and(|(n, _, _)| n == input::LOGIN) {
                // Resolve the new owner before consuming its queued signals.
                *self = Self {
                    bus: self.bus.take(),
                    requested: self.requested,
                    ..Self::default()
                };
                return Ok(vec![]);
            }
            if msg.sender != self.id || self.id.is_none() {
                continue;
            }
            let event = match (
                msg.interface.as_deref(),
                msg.member.as_deref(),
                msg.body.as_slice(),
            ) {
                (Some(SESSION_IFACE), Some("Lock"), []) if msg.path == self.path => true,
                (Some(sleep::INTERFACE), Some("PrepareForSleep"), [B::Bool(v)])
                    if msg.path.as_deref() == Some(sleep::PATH) =>
                {
                    if self.entering == *v {
                        continue;
                    }
                    *v
                }
                (Some(PROPERTIES), Some("PropertiesChanged"), _) => {
                    self.probe = None;
                    continue;
                }
                _ => continue,
            };
            let id = self.id.as_deref().unwrap();
            check(bus, input::LOGIN, id)?;
            if msg.interface.as_deref() == Some(SESSION_IFACE) {
                // Lock requests also apply to an inactive VT.
                events.push(false)
            } else {
                self.entering = event;
                if event {
                    self.active = controls::session_active(bus, id);
                    if self.active {
                        events.push(true)
                    } else {
                        self.delay = None
                    }
                } else {
                    self.delay = None;
                    self.deadline = None;
                    self.retry = None;
                    self.probe = None;
                }
            }
        }
        Ok(events)
    }
    fn report(&mut self, confirmed: bool) {
        if confirmed == self.hint {
            return;
        }
        let (Some(bus), Some(id), Some(path)) = (&mut self.bus, &self.id, &self.path) else {
            return;
        };
        if check(bus, input::LOGIN, id).is_ok()
            && call(
                bus,
                id,
                path,
                SESSION_IFACE,
                "SetLockedHint",
                vec![B::Bool(confirmed)],
            )
            .is_ok()
        {
            self.hint = confirmed;
        }
    }
    pub(super) fn delaying(&self) -> bool {
        self.delay.is_some()
    }
}
impl Saver {
    fn relinquish(&mut self) {
        self.login.delay = None;
        if self.coordinator {
            let _ = call(
                &mut self.bus,
                DBUS,
                "/org/freedesktop/DBus",
                DBUS,
                "ReleaseName",
                vec![text(sleep::COORDINATOR)],
            );
            self.coordinator = false;
        }
    }
    pub(super) fn login_tick(&mut self) {
        let now = Instant::now();
        if self.login.probe.is_none_or(|t| now >= t) {
            self.login.probe = Some(now + RETRY);
            if self.login.refresh().is_err() {
                self.relinquish();
                self.login = Login {
                    probe: Some(now + RETRY),
                    requested: self.login.requested,
                    ..Login::default()
                };
                return;
            }
            if !self.coordinator {
                self.coordinator =
                    matches!(self.bus.request_name(sleep::COORDINATOR, 4), Ok(1 | 4));
            }
        }
        let events = match self.login.events() {
            Ok(events) => events,
            Err(_) => {
                self.relinquish();
                self.login = Login {
                    requested: self.login.requested,
                    ..Login::default()
                };
                return;
            }
        };
        let required = !self.valid || self.prefs.sleep_lock;
        for sleep in events {
            if sleep && !required {
                self.login.delay = None;
                continue;
            }
            if sleep && self.login.entering {
                self.login.deadline = Some(now + Duration::from_secs(3));
            }
            if !self.confirmed() && self.native.is_none() && self.delegated.is_none() {
                self.login.requested = self.login.requested.saturating_add(1);
                if let Err(e) = self.lock() {
                    eprintln!("Session lock unconfirmed: {e}")
                }
            }
            self.login.failure = !self.confirmed() && self.native.is_none();
            if self.login.failure && self.delegated.is_none() {
                self.failed = true
            }
        }
        let confirmed = self.confirmed();
        if confirmed {
            self.login.failure = false
        }
        if let Some(deadline) = self.login.deadline {
            if confirmed || self.native.is_none() || Instant::now() >= deadline {
                self.login.failure = !confirmed;
                self.login.delay = None;
                self.login.deadline = None;
                if !confirmed {
                    eprintln!("Sleep protection could not confirm native coverage")
                }
            }
        }
        if !self.login.entering {
            if !required || !self.login.active || !self.coordinator {
                self.login.delay = None;
            } else if self.login.delay.is_none() && self.login.retry.is_none_or(|t| now >= t) {
                if let Some(id) = &self.login.id {
                    self.login.retry = Some(now + Duration::from_millis(500));
                    match sleep::Delay::acquire(&self.address, id) {
                        Ok(delay) => self.login.delay = Some(delay),
                        Err(e) => eprintln!("Saver sleep delay unavailable: {e}"),
                    }
                }
            }
        }
        self.login.report(confirmed)
    }
}
