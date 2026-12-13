//! Narrow session authority for the managed Wayland login. Do not claim the
//! Xfce session-manager name or expose a second public path to logind.
use super::*;
use hexface_core::services::power::{self, Backend, SystemCapability};
pub(super) const ENDPOINT: Endpoint = Endpoint {
    service: "org.hexface.Wayland.Sleep",
    path: "/org/hexface/Wayland/Sleep",
    interface: "org.hexface.Wayland.Sleep",
};
pub(super) fn endpoint(op: Op) -> Endpoint {
    if std::env::var("HEXFACE_MANAGED_WAYLAND").as_deref() == Ok("1")
        && matches!(op, Op::Suspend | Op::Hibernate | Op::HybridSleep)
    {
        ENDPOINT
    } else {
        SESSION
    }
}
pub struct Authority {
    session: Bus,
    system: Option<Bus>,
    address: String,
    pending: Option<(String, Instant)>,
    entered: bool,
}
impl Authority {
    pub fn open() -> io::Result<Self> {
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").map_err(other)?;
        let mut session = Bus::connect_address(&address).map_err(other)?;
        if session.request_name(ENDPOINT.service, 4).map_err(other)? != 1 {
            return Err(other("Wayland sleep service already owned"));
        }
        Ok(Self {
            session,
            system: None,
            address,
            pending: None,
            entered: false,
        })
    }
    fn allowed(bus: &mut Bus, op: Op) -> io::Result<String> {
        let Some((id, SystemCapability::Yes)) = power::query(bus, Backend::Logind, op)? else {
            return Err(other("unattended sleep not authorized"));
        };
        if !controls::session_active(bus, &id) {
            return Err(other("inactive login"));
        }
        let reply = call(
            bus,
            &id,
            sleep::PATH,
            PROPERTIES,
            "Get",
            vec![text(sleep::INTERFACE), text("BlockInhibited")],
        )?;
        if !matches!(reply.as_slice(),[B::Variant(s)] if matches!(&**s,B::String(v) if !v.split(':').any(|k|k=="sleep")))
        {
            return Err(other("sleep inhibited or state unavailable"));
        }
        check(bus, input::LOGIN, &id)?;
        Ok(id)
    }
    fn dispatch(&mut self, msg: &BusMessage) -> io::Result<Vec<B>> {
        if msg.path.as_deref() != Some(ENDPOINT.path)
            || msg.interface.as_deref() != Some(ENDPOINT.interface)
            || msg.flags & 1 != 0
        {
            return Err(invalid("invalid session action"));
        }
        let sender = msg
            .sender
            .as_deref()
            .ok_or_else(|| invalid("missing caller"))?;
        check(&mut self.session, POWER.endpoints[0].service, sender)?;
        let method = msg.member.as_deref().unwrap_or("");
        let op = match method.strip_prefix("Can").unwrap_or(method) {
            "Suspend" => Op::Suspend,
            "Hibernate" => Op::Hibernate,
            "HybridSleep" => Op::HybridSleep,
            _ => return Err(invalid("unsupported session action")),
        };
        if self.system.is_none() {
            self.system = Some(system_bus()?)
        }
        let system = self.system.as_mut().ok_or_else(|| other("no system bus"))?;
        if method.starts_with("Can") && msg.body.is_empty() {
            return Ok(vec![B::Bool(
                self.pending.is_none() && Self::allowed(system, op).is_ok(),
            )]);
        }
        let [B::String(expected)] = msg.body.as_slice() else {
            return Err(invalid("missing authority generation"));
        };
        if self.pending.is_some() || Self::allowed(system, op)? != *expected {
            return Err(other("sleep unavailable"));
        }
        let profile = Profile::read(&self.address).map_err(other)?;
        let lock = profile.sleep_lock().map_err(other)?;
        if lock.power || lock.screensaver {
            let id = require(&mut self.session, SCREENSAVER.endpoints[0].service)?;
            sleep::verify_lock(&mut self.session, &id)?;
        }
        check(&mut self.session, POWER.endpoints[0].service, sender)?;
        let own = self.session.unique_name().to_owned();
        check(&mut self.session, ENDPOINT.service, &own)?;
        if Self::allowed(system, op)? != *expected {
            return Err(other("logind replaced"));
        }
        // Commit before sending. Even a lost reply cannot cause a second call.
        self.entered = false;
        self.pending = Some((expected.clone(), Instant::now() + Duration::from_secs(300)));
        let out = call(
            system,
            expected,
            sleep::PATH,
            sleep::INTERFACE,
            method,
            vec![B::Bool(false)],
        )?;
        if !out.is_empty() {
            return Err(invalid("invalid logind acknowledgement"));
        }
        Ok(vec![])
    }
    pub fn poll(&mut self) -> io::Result<()> {
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, t)| Instant::now() >= *t)
        {
            self.pending = None
        }
        if let Some(bus) = self.system.as_mut() {
            for _ in 0..64 {
                let msg = match bus.receive(Duration::ZERO) {
                    Ok(Some(m)) => m,
                    Ok(None) => break,
                    Err(_) => {
                        self.system = None;
                        break;
                    }
                };
                if let Some((owner, _)) = &self.pending {
                    if msg.kind == Kind::Signal
                        && msg.sender.as_ref() == Some(owner)
                        && msg.path.as_deref() == Some(sleep::PATH)
                        && msg.interface.as_deref() == Some(sleep::INTERFACE)
                        && msg.member.as_deref() == Some("PrepareForSleep")
                        && matches!(msg.body.as_slice(), [B::Bool(_)])
                        && check(bus, input::LOGIN, owner).is_ok()
                    {
                        if msg.body == [B::Bool(true)] {
                            self.entered = true
                        } else if self.entered {
                            self.pending = None
                        }
                    }
                }
            }
        }
        for _ in 0..8 {
            let Some(msg) = self.session.receive(Duration::ZERO).map_err(other)? else {
                break;
            };
            if msg.kind != Kind::MethodCall {
                continue;
            }
            match self.dispatch(&msg) {
                Ok(out) => {
                    self.session.reply(&msg, out).map_err(other)?;
                }
                Err(e) => {
                    if msg.flags & 1 == 0 {
                        self.session
                            .reply_error(
                                &msg,
                                "org.freedesktop.DBus.Error.Failed",
                                vec![text(&e.to_string())],
                            )
                            .map_err(other)?;
                    }
                }
            }
        }
        Ok(())
    }
}
