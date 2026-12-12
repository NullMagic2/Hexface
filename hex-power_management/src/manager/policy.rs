//! Configuration snapshots are all-or-nothing. Authentication, locking and
//! final system dispatch stay with the installed session manager.
use super::*;
use hexface_core::services::power::{self, Backend, Operation as Op, SystemCapability as Cap};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub threshold: u32,
    pub action: Option<Op>,
    pub notify: bool,
    pub presentation: bool,
    pub ac: String,
    pub battery: String,
    pub lock: crate::SleepLockPreferences,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            threshold: 10,
            action: None,
            notify: true,
            presentation: false,
            ac: "balanced".into(),
            battery: "balanced".into(),
            lock: crate::SleepLockPreferences {
                power: true,
                screensaver: true,
            },
        }
    }
}
impl Policy {
    pub fn read(p: &Profile) -> Result<Self, XfconfError> {
        use XfconfValue as V;
        let get = |key: &str| p.power.get(&format!("/xfce4-power-manager/{key}"));
        let boolean = |key: &str, default| match get(key) {
            None => Ok(default),
            Some(V::Bool(v)) => Ok(*v),
            _ => Err(XfconfError::TypeMismatch(key.into())),
        };
        let uint = |key: &str, default| match get(key) {
            None => Ok(default),
            Some(V::U32(v)) => Ok(*v),
            Some(V::I32(v)) if *v >= 0 => Ok(*v as u32),
            _ => Err(XfconfError::TypeMismatch(key.into())),
        };
        let profile = |key: &str| match get(key) {
            None => Ok("balanced".to_owned()),
            Some(V::String(s)) if !s.is_empty() && s.len() <= 256 => Ok(s.clone()),
            _ => Err(XfconfError::TypeMismatch(key.into())),
        };
        let threshold = uint("critical-power-level", 10)?;
        if !(1..=70).contains(&threshold) {
            return Err(XfconfError::Invalid("critical-power-level"));
        }
        let action = match uint("critical-power-action", 0)? {
            0 | 3 => None,
            1 => Some(Op::Suspend),
            2 => Some(Op::Hibernate),
            4 => Some(Op::Shutdown),
            5 => Some(Op::HybridSleep),
            _ => return Err(XfconfError::Invalid("critical-power-action")),
        };
        Ok(Self {
            threshold,
            action,
            notify: boolean("general-notification", true)?,
            presentation: boolean("presentation-mode", false)?,
            ac: profile("profile-on-ac")?,
            battery: profile("profile-on-battery")?,
            lock: p.sleep_lock()?,
        })
    }
}

pub const ACTIONS: [(&str, Op); 5] = [
    ("Shutdown", Op::Shutdown),
    ("Reboot", Op::Restart),
    ("Suspend", Op::Suspend),
    ("Hibernate", Op::Hibernate),
    ("HybridSleep", Op::HybridSleep),
];
pub fn method(op: Op) -> &'static str {
    match op {
        Op::Shutdown => "Shutdown",
        Op::Restart => "Restart",
        Op::Suspend => "Suspend",
        Op::Hibernate => "Hibernate",
        Op::HybridSleep => "HybridSleep",
    }
}
#[derive(PartialEq)]
struct Authorization {
    owner: String,
    backend: Backend,
    capability: Cap,
}
fn authority(bus: &mut Bus, op: Op) -> io::Result<Authorization> {
    for backend in [Backend::Logind, Backend::ConsoleKit] {
        if let Some((owner, capability)) = power::query(bus, backend, op)? {
            return Ok(Authorization {
                owner,
                backend,
                capability,
            });
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no power authority",
    ))
}
fn permits(bus: &mut Bus, id: &str, op: Op) -> io::Result<bool> {
    let reply = call(
        bus,
        id,
        SESSION.path,
        SESSION.interface,
        &format!("Can{}", method(op)),
        vec![],
    )?;
    check(bus, SESSION.service, id)?;
    match reply.as_slice() {
        [B::Bool(value)] => Ok(*value),
        _ => Err(invalid("invalid session permission")),
    }
}
/// Separate backend support from current authorization for the settings UI.
pub fn capability(session: &mut Bus, system: Option<&mut Bus>, op: Op) -> (bool, bool) {
    let Some(auth) = system.and_then(|bus| authority(bus, op).ok()) else {
        return (false, false);
    };
    let allowed = auth.capability.permits()
        && require(session, SESSION.service)
            .and_then(|id| permits(session, &id, op))
            .unwrap_or(false);
    (auth.capability != Cap::Unavailable, allowed)
}
pub fn dispatch(
    session: &mut Bus,
    system: &mut Bus,
    op: Op,
    guard: impl FnOnce(&mut Bus) -> io::Result<()>,
) -> io::Result<()> {
    let id = require(session, SESSION.service)?;
    let first = authority(system, op)?;
    if !first.capability.permits() || !permits(session, &id, op)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "power action denied",
        ));
    }
    guard(system)?;
    let current = authority(system, op)?;
    if first.backend != current.backend
        || first.owner != current.owner
        || !current.capability.permits()
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "power authority changed",
        ));
    }
    check(session, SESSION.service, &id)?;
    let args = if matches!(op, Op::Restart | Op::Shutdown) {
        vec![B::Bool(true)]
    } else {
        vec![]
    };
    let result = call(
        session,
        &id,
        SESSION.path,
        SESSION.interface,
        method(op),
        args,
    )?;
    if !result.is_empty() {
        return Err(invalid("unexpected action reply"));
    }
    Ok(())
}
