//! Configuration snapshots are all-or-nothing. Authentication, locking and
//! final system dispatch stay with the installed session manager.
use super::*;
use hexface_core::services::power::{self, Backend, Operation as Op, SystemCapability as Cap};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub display: DisplayPolicy,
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
            display: DisplayPolicy::read(&Profile {
                owner: String::new(),
                power: BTreeMap::new(),
                screensaver: BTreeMap::new(),
            })
            .expect("valid built-in defaults"),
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
            display: DisplayPolicy::read(p)?,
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
    let endpoint = authority::endpoint(op);
    let reply = call(
        bus,
        id,
        endpoint.path,
        endpoint.interface,
        &format!("Can{}", method(op)),
        vec![],
    )?;
    check(bus, endpoint.service, id)?;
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
    if matches!(op, Op::Suspend | Op::Hibernate | Op::HybridSleep)
        && auth.backend != Backend::Logind
    {
        return (false, false);
    }
    let endpoint = authority::endpoint(op);
    let allowed = auth.capability.permits()
        && require(session, endpoint.service)
            .and_then(|id| permits(session, &id, op))
            .unwrap_or(false);
    (auth.capability != Cap::Unavailable, allowed)
}
pub fn dispatch(manager: &mut Manager, op: Op, cause: Cause) -> io::Result<()> {
    let endpoint = authority::endpoint(op);
    let managed = endpoint.service == authority::ENDPOINT.service;
    if managed && manager.inhibitors.active() {
        return Err(other("sleep inhibited"));
    }
    let sleeping = matches!(op, Op::Suspend | Op::Hibernate | Op::HybridSleep);
    if sleeping && manager.sleep.busy() {
        return Err(other("sleep in progress"));
    }
    let id = require(&mut manager.session, endpoint.service)?;
    let first = authority(
        manager
            .system
            .as_mut()
            .ok_or_else(|| other("no system bus"))?,
        op,
    )?;
    if !first.capability.permits() || !permits(&mut manager.session, &id, op)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "power action denied",
        ));
    }
    if sleeping && first.backend != Backend::Logind {
        return Err(other("sleep observation unavailable"));
    }
    if sleeping || !matches!(cause, Cause::Request) {
        manager.validate_cause(op, cause)?
    }
    let idle = matches!(cause, Cause::Idle);
    if sleeping {
        manager.check_queue(idle || managed)?
    }
    let lock = manager.policy.lock;
    let confirmed = if sleeping && (lock.power || lock.screensaver) {
        Some(sleep::confirm_lock(&mut manager.session)?)
    } else {
        None
    };
    let current = authority(
        manager
            .system
            .as_mut()
            .ok_or_else(|| other("no system bus"))?,
        op,
    )?;
    if first.backend != current.backend
        || first.owner != current.owner
        || !current.capability.permits()
        || !permits(&mut manager.session, &id, op)?
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "power authority changed",
        ));
    }
    if sleeping {
        manager.validate_cause(op, cause)?;
        if let Some(owner) = confirmed {
            sleep::verify_lock(&mut manager.session, &owner)?
        }
        check(&mut manager.session, endpoint.service, &id)?;
        check(
            manager
                .system
                .as_mut()
                .ok_or_else(|| other("system disconnected"))?,
            input::LOGIN,
            &first.owner,
        )?;
        manager.check_queue(idle || managed)?;
        if idle && !manager.controls.still_idle()? {
            return Err(other("activity before sleep"));
        }
    } else {
        check(&mut manager.session, endpoint.service, &id)?;
    }
    let args = if managed {
        vec![text(&first.owner)]
    } else if sleeping {
        vec![]
    } else {
        vec![B::Bool(true)]
    };
    let result = call(
        &mut manager.session,
        &id,
        endpoint.path,
        endpoint.interface,
        method(op),
        args,
    );
    if sleeping {
        // Even when a reply is lost, competing calls queued during the
        // blocking request must never become a second transition.
        if result.is_ok() {
            manager.sleep.accepted(first.owner);
        }
        manager.check_queue(false)?;
    }
    if !result?.is_empty() {
        return Err(invalid("unexpected action reply"));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timers {
    pub inactivity: u32,
    pub sleep_action: u32,
    pub dim: u32,
    pub percent: u32,
    pub sleep: u32,
    pub off: u32,
    pub lid: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayPolicy {
    pub source: [Timers; 2],
    pub blank: u32,
    pub dpms: bool,
    pub suspend: bool,
    pub minimum: Option<u32>,
    pub steps: u32,
    pub exponential: bool,
    pub keys: bool,
    pub popup: bool,
    pub buttons: [u32; 4],
    pub logind: [bool; 4],
}
impl DisplayPolicy {
    fn read(p: &Profile) -> Result<Self, XfconfError> {
        use XfconfValue as V;
        let get = |key: &str| {
            if key.starts_with('/') {
                p.screensaver.get(key)
            } else {
                p.power.get(&format!("/xfce4-power-manager/{key}"))
            }
        };
        let boolean = |key: &str, default| match get(key) {
            None => Ok(default),
            Some(V::Bool(v)) => Ok(*v),
            _ => Err(XfconfError::TypeMismatch(key.into())),
        };
        let number = |key: &str, default, min, max| {
            let v = match get(key) {
                None => default,
                Some(V::U32(v)) => *v,
                Some(V::I32(v)) if *v >= 0 => *v as u32,
                _ => return Err(XfconfError::TypeMismatch(key.into())),
            };
            if (min..=max).contains(&v) {
                Ok(v)
            } else {
                Err(XfconfError::Invalid("display policy range"))
            }
        };
        // Both backends use millisecond deadlines. Never wrap a long timeout
        // into an immediate off request.
        let minutes = |k: &str, d| number(k, d, 0, u32::MAX / 60000).map(|n| n * 60000);
        let timers = |source: &str, dim, percent, sleep, off| -> Result<Timers, XfconfError> {
            let seconds = number(&format!("brightness-on-{source}"), dim, 9, u32::MAX / 1000)?;
            Ok(Timers {
                inactivity: minutes(&format!("inactivity-on-{source}"), 0)?,
                sleep_action: number(&format!("inactivity-sleep-mode-on-{source}"), 1, 0, 5)?,
                dim: if seconds == 9 { 0 } else { seconds * 1000 },
                percent: number(&format!("brightness-level-on-{source}"), percent, 1, 100)?,
                sleep: minutes(&format!("dpms-on-{source}-sleep"), sleep)?,
                off: minutes(&format!("dpms-on-{source}-off"), off)?,
                lid: number(&format!("lid-action-on-{source}"), 3, 0, 6)?,
            })
        };
        let button = |name: &str| number(&format!("{name}-button-action"), 0, 0, 5);
        let minimum = match get("brightness-slider-min-level") {
            None | Some(V::I32(-1)) => None,
            _ => Some(number(
                "brightness-slider-min-level",
                0,
                0,
                i32::MAX as u32,
            )?),
        };
        Ok(Self {
            source: [
                timers("ac", 9, 80, 10, 15)?,
                timers("battery", 300, 20, 5, 10)?,
            ],
            blank: if boolean("/saver/enabled", true)?
                && boolean("/saver/idle-activation/enabled", true)?
            {
                minutes("/saver/idle-activation/delay", 5)?
            } else {
                0
            },
            dpms: boolean("dpms-enabled", true)?,
            suspend: match get("dpms-sleep-mode") {
                None => false,
                Some(V::String(s)) if s == "Standby" || s == "Suspend" => s == "Suspend",
                _ => return Err(XfconfError::Invalid("dpms-sleep-mode")),
            },
            minimum,
            steps: number("brightness-step-count", 10, 2, 100)?,
            exponential: boolean("brightness-exponential", false)?,
            keys: boolean("handle-brightness-keys", true)?,
            popup: boolean("show-brightness-popup", true)?,
            buttons: [
                button("power")?,
                button("sleep")?,
                button("hibernate")?,
                button("battery")?,
            ],
            logind: [
                boolean("logind-handle-power-key", false)?,
                boolean("logind-handle-suspend-key", false)?,
                boolean("logind-handle-hibernate-key", false)?,
                boolean("logind-handle-lid-switch", false)?,
            ],
        })
    }
}
