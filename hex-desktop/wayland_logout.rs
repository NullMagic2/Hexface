//! Module: desktop.wayland.logout
//! Purpose: End, restart, shut down or suspend the session that this Wayland login owns.
//! Created: 2026-12-22
//! Architecture: The panel's session sheet speaks the Xfce session protocol to the X11 manager.
//! One thread here answers the same calls under a private name, since nothing else of that
//! manager exists on Wayland. The supervisor ends the session; logind does everything else.
use super::Result;
use crate::{
    desktop_bus::{BusMessage, BusMessageKind, BusValue, DesktopBusConnection},
    session_actions::{INTERFACE, PATH, WAYLAND_SERVICE},
    session_manager::{
        KioskSource, PolicyOperation, SessionPolicy, SystemAction, SystemBackend,
        SystemObservation, lock_before_sleep,
    },
};
use hex_power_management::manager::sleep;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

/// Take the name now or fail, never wait for it.
const DO_NOT_QUEUE: u32 = 4;
const PRIMARY_OWNER: u32 = 1;
const NO_REPLY: u8 = 1;
/// How often the thread looks whether the login is over.
const WAKE: Duration = Duration::from_millis(500);
/// The inhibitor flag for switching to another user, which this session cannot do.
const SWITCH: u32 = 2;

/// What follows once the windows are closed.
pub(super) enum End {
    Logout,
    Power(SystemObservation),
}

impl End {
    /// Runs while the session is still the active one, or logind would refuse it.
    pub fn finish(&self) -> Result<()> {
        if let Self::Power(observed) = self {
            SystemBackend::connect()?.dispatch(observed)?;
        }
        Ok(())
    }
}

/// The calls that the session sheet makes.
#[derive(Debug, Eq, PartialEq)]
enum Request {
    Can(SystemAction),
    Inhibited(bool),
    Logout,
    Power(SystemAction),
    Sleep(SystemAction),
}

impl Request {
    fn parse(member: &str, body: &[BusValue]) -> Option<Self> {
        if let Some(name) = member.strip_prefix("Can") {
            return system_action(name).map(Self::Can);
        }
        match (member, body) {
            ("IsInhibited", [BusValue::U32(flags)]) => Some(Self::Inhibited(flags & SWITCH != 0)),
            ("Logout", [BusValue::Bool(_), BusValue::Bool(_)]) => Some(Self::Logout),
            ("Restart" | "Shutdown", [BusValue::Bool(_)]) => system_action(member).map(Self::Power),
            ("Suspend" | "Hibernate" | "HybridSleep", []) => system_action(member).map(Self::Sleep),
            _ => None,
        }
    }
}

/// Work that has to wait until the caller has its reply.
enum Next {
    End(End),
    Sleep(SystemAction),
}

struct Service {
    bus: DesktopBusConnection,
    policy: SessionPolicy,
    managed_power: bool,
}

pub(super) struct Logout {
    end: Arc<Mutex<Option<End>>>,
    stopping: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Logout {
    pub fn start(channel: &str, managed_power: bool) -> Result<Self> {
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")?;
        let mut service = Service {
            bus: DesktopBusConnection::connect_address(&address)?,
            policy: SessionPolicy::connect(&address, channel, KioskSource::system()?)?,
            managed_power,
        };
        if service.bus.request_name(WAYLAND_SERVICE, DO_NOT_QUEUE)? != PRIMARY_OWNER {
            return Err("Another Wayland session answers on this bus".into());
        }
        let end = Arc::new(Mutex::new(None));
        let stopping = Arc::new(AtomicBool::new(false));
        let (ending, stop) = (end.clone(), stopping.clone());
        let thread = thread::Builder::new()
            .name("hexface-wayland-logout".into())
            .spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if let Err(error) = service.answer(&ending) {
                        eprintln!("Session actions stopped: {error}");
                        return;
                    }
                }
            })?;
        Ok(Self {
            end,
            stopping,
            thread: Some(thread),
        })
    }

    pub fn requested(&self) -> bool {
        self.end.lock().unwrap().is_some()
    }

    pub fn finish(&self) -> Result<()> {
        match self.end.lock().unwrap().take() {
            Some(end) => end.finish(),
            None => Ok(()),
        }
    }
}

impl Drop for Logout {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Service {
    fn answer(&mut self, end: &Mutex<Option<End>>) -> Result<()> {
        let Some(message) = self.bus.receive(WAKE)? else {
            return Ok(());
        };
        if message.kind != BusMessageKind::MethodCall {
            return Ok(());
        }
        let quiet = message.flags & NO_REPLY != 0;
        let next = match self.call(&message) {
            Ok((body, next)) => {
                if !quiet {
                    self.bus.reply(&message, body)?;
                }
                next
            }
            Err((name, text)) => {
                if !quiet {
                    let name = format!("org.freedesktop.DBus.Error.{name}");
                    self.bus
                        .reply_error(&message, &name, vec![BusValue::String(text)])?;
                }
                None
            }
        };
        match next {
            Some(Next::End(what)) => {
                end.lock().unwrap().get_or_insert(what);
            }
            Some(Next::Sleep(action)) => {
                if let Err(error) = self.sleep(action) {
                    eprintln!("{} failed: {error}", action.method());
                }
            }
            None => (),
        }
        Ok(())
    }

    fn call(
        &mut self,
        message: &BusMessage,
    ) -> std::result::Result<(Vec<BusValue>, Option<Next>), (&'static str, String)> {
        let member = message.member.as_deref().unwrap_or("");
        let ours = message.path.as_deref() == Some(PATH)
            && message.interface.as_deref() == Some(INTERFACE);
        let request = ours
            .then(|| Request::parse(member, &message.body))
            .flatten();
        let Some(request) = request else {
            let text = format!("Not available on Wayland: {member}");
            return Err(("UnknownMethod", text));
        };
        self.serve(request)
            .map_err(|error| ("Failed", error.to_string()))
    }

    fn serve(&mut self, request: Request) -> Result<(Vec<BusValue>, Option<Next>)> {
        Ok(match request {
            Request::Can(action) => (vec![BusValue::Bool(self.observe(action).is_ok())], None),
            Request::Inhibited(inhibited) => (vec![BusValue::Bool(inhibited)], None),
            Request::Logout => {
                self.authorize(PolicyOperation::Logout)?;
                (vec![], Some(Next::End(End::Logout)))
            }
            Request::Power(action) => {
                let observed = self.observe(action)?;
                (vec![], Some(Next::End(End::Power(observed))))
            }
            Request::Sleep(action) => {
                self.observe(action)?;
                (vec![], Some(Next::Sleep(action)))
            }
        })
    }

    /// Whether the computer must be locked first.
    fn authorize(&mut self, operation: PolicyOperation) -> Result<bool> {
        let decision = self.policy.authorize(operation, true, None)?;
        Ok(decision.lock_before_sleep)
    }

    fn observe(&mut self, action: SystemAction) -> Result<SystemObservation> {
        self.authorize(action.operation())?;
        let observed = SystemBackend::connect()?.observe(action)?;
        if !observed.capability.permits() {
            return Err("The system does not allow this".into());
        }
        Ok(observed)
    }

    fn sleep(&mut self, action: SystemAction) -> Result<()> {
        let lock = self.authorize(action.operation())?
            || self.managed_power && self.policy.power_lock()?;
        if lock {
            if self.managed_power || sleep::native_required(&mut self.bus)? {
                sleep::confirm_lock(&mut self.bus)?;
            } else {
                lock_before_sleep(&mut self.bus)?;
            }
        }
        let observed = self.observe(action)?;
        Ok(SystemBackend::connect()?.dispatch(&observed)?)
    }
}

fn system_action(name: &str) -> Option<SystemAction> {
    Some(match name {
        "Restart" => SystemAction::Restart,
        "Shutdown" => SystemAction::Shutdown,
        "Suspend" => SystemAction::Suspend,
        "Hibernate" => SystemAction::Hibernate,
        "HybridSleep" => SystemAction::HybridSleep,
        _ => return None,
    })
}

#[cfg(test)]
#[test]
fn the_session_sheet_is_understood() {
    use crate::session_actions::SessionAction;
    let parse = |action: SessionAction| Request::parse(action.method(), &action.arguments(true));
    for (action, expected) in [
        (SessionAction::Logout, Request::Logout),
        (
            SessionAction::Restart,
            Request::Power(SystemAction::Restart),
        ),
        (
            SessionAction::Shutdown,
            Request::Power(SystemAction::Shutdown),
        ),
        (
            SessionAction::Suspend,
            Request::Sleep(SystemAction::Suspend),
        ),
        (
            SessionAction::Hibernate,
            Request::Sleep(SystemAction::Hibernate),
        ),
        (
            SessionAction::HybridSleep,
            Request::Sleep(SystemAction::HybridSleep),
        ),
    ] {
        assert_eq!(parse(action), Some(expected));
    }
    assert_eq!(parse(SessionAction::SwitchUser), None);
    assert_eq!(Request::parse("Logout", &[]), None);
}
