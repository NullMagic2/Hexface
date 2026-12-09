//! Module: hexface.session_manager.system
//! Purpose: Own typed logind capability/action calls and ordered external locking.
//! Created: 2026-12-09
//! Architecture: Installed SDK D-Bus transport targets a pinned unique owner; capability hints
//! never substitute for fresh backend authorization. No ConsoleKit, helper or shell fallback runs.
use super::*;
use crate::desktop_bus::{BusMessage, BusMessageKind, BusValue as B, DesktopBusConnection};

pub const LOGIND_SERVICE: &str = "org.freedesktop.login1";
pub const LOGIND_PATH: &str = "/org/freedesktop/login1";
pub const LOGIND_INTERFACE: &str = "org.freedesktop.login1.Manager";
pub const LOCK_SERVICE: &str = "org.freedesktop.ScreenSaver";
pub const LOCK_PATH: &str = "/org/freedesktop/ScreenSaver";
pub const SYSTEM_TIMEOUT: Duration = Duration::from_millis(500);
pub const SYSTEM_ACTION_TIMEOUT: Duration = Duration::from_secs(30);
pub const LOCK_TIMEOUT: Duration = Duration::from_secs(2);
const LOCK_POLL: Duration = Duration::from_millis(20);
const SIGNAL_BATCH: usize = 16;
const SWITCH_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SystemAction {
    Restart,
    Shutdown,
    Suspend,
    Hibernate,
    HybridSleep,
}
impl SystemAction {
    pub fn method(self) -> &'static str {
        match self {
            Self::Restart => "Reboot",
            Self::Shutdown => "PowerOff",
            Self::Suspend => "Suspend",
            Self::Hibernate => "Hibernate",
            Self::HybridSleep => "HybridSleep",
        }
    }
    pub fn capability(self) -> &'static str {
        match self {
            Self::Restart => "CanReboot",
            Self::Shutdown => "CanPowerOff",
            Self::Suspend => "CanSuspend",
            Self::Hibernate => "CanHibernate",
            Self::HybridSleep => "CanHybridSleep",
        }
    }
    pub fn operation(self) -> PolicyOperation {
        match self {
            Self::Restart => PolicyOperation::Restart,
            Self::Shutdown => PolicyOperation::Shutdown,
            Self::Suspend => PolicyOperation::Suspend,
            Self::Hibernate => PolicyOperation::Hibernate,
            Self::HybridSleep => PolicyOperation::HybridSleep,
        }
    }
    pub fn sleep(self) -> bool {
        matches!(self, Self::Suspend | Self::Hibernate | Self::HybridSleep)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SystemCapability {
    Yes,
    Challenge,
    No,
    Unavailable,
}
impl SystemCapability {
    pub fn parse(value: &str) -> io::Result<Self> {
        match value {
            "yes" => Ok(Self::Yes),
            "challenge" => Ok(Self::Challenge),
            "no" => Ok(Self::No),
            "na" => Ok(Self::Unavailable),
            _ => Err(invalid("Invalid logind capability reply")),
        }
    }
    pub fn permits(self) -> bool {
        matches!(self, Self::Yes | Self::Challenge)
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SystemObservation {
    pub action: SystemAction,
    pub owner: String,
    pub capability: SystemCapability,
}

fn failure(reply: BusMessage) -> io::Error {
    let name = reply.error_name.unwrap_or_else(|| "invalid-reply".into());
    io::Error::new(
        if name.ends_with("AccessDenied") || name.contains("NotAuthorized") {
            io::ErrorKind::PermissionDenied
        } else {
            io::ErrorKind::Other
        },
        format!("System service rejected operation: {name}"),
    )
}
fn method(
    bus: &mut DesktopBusConnection,
    owner: &str,
    path: &str,
    interface: &str,
    name: &str,
    args: Vec<B>,
) -> io::Result<BusMessage> {
    let reply = bus
        .call_timeout(owner, path, interface, name, args, SYSTEM_TIMEOUT)
        .map_err(other)?;
    if reply.kind == BusMessageKind::Error {
        return Err(failure(reply));
    }
    if reply.kind != BusMessageKind::MethodReturn || reply.sender.as_deref() != Some(owner) {
        return Err(invalid("System service reply owner changed"));
    }
    Ok(reply)
}
fn owner(bus: &mut DesktopBusConnection, name: &str) -> io::Result<String> {
    let owner = bus.get_name_owner(name).map_err(other)?;
    if !owner.starts_with(':') {
        return Err(invalid("System service has no unique owner"));
    }
    Ok(owner)
}

pub struct SystemBackend {
    bus: DesktopBusConnection,
}
impl SystemBackend {
    pub fn new(mut bus: DesktopBusConnection) -> io::Result<Self> {
        bus.add_match(&format!("type='signal',sender='{LOGIND_SERVICE}',path='{LOGIND_PATH}',interface='{LOGIND_INTERFACE}',member='PrepareForSleep'")).map_err(other)?;
        Ok(Self { bus })
    }
    pub fn connect() -> io::Result<Self> {
        Self::new(DesktopBusConnection::connect_system().map_err(other)?)
    }
    pub fn owner(&mut self) -> io::Result<String> {
        owner(&mut self.bus, LOGIND_SERVICE)
    }
    pub fn observe(&mut self, action: SystemAction) -> io::Result<SystemObservation> {
        let current = self.owner()?;
        let reply = method(
            &mut self.bus,
            &current,
            LOGIND_PATH,
            LOGIND_INTERFACE,
            action.capability(),
            vec![],
        )?;
        let [B::String(value)] = reply.body.as_slice() else {
            return Err(invalid("Logind capability signature"));
        };
        let capability = SystemCapability::parse(value)?;
        if self.owner().ok().as_ref() != Some(&current) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Logind owner changed during capability query",
            ));
        }
        Ok(SystemObservation {
            action,
            owner: current,
            capability,
        })
    }
    pub fn dispatch(&mut self, observed: &SystemObservation) -> io::Result<()> {
        let current = self.observe(observed.action)?;
        if current.owner != observed.owner {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Logind changed; action not redirected",
            ));
        }
        if !current.capability.permits() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Logind denies this action",
            ));
        }
        let reply = self
            .bus
            .call_timeout(
                &current.owner,
                LOGIND_PATH,
                LOGIND_INTERFACE,
                current.action.method(),
                vec![B::Bool(true)],
                SYSTEM_ACTION_TIMEOUT,
            )
            .map_err(other)?;
        if reply.kind == BusMessageKind::Error {
            return Err(failure(reply));
        }
        if reply.kind != BusMessageKind::MethodReturn
            || reply.sender.as_deref() != Some(&current.owner)
        {
            return Err(invalid("Logind action reply owner changed"));
        }
        if !reply.body.is_empty() {
            return Err(invalid("Logind action reply signature"));
        }
        Ok(())
    }
    pub fn sleep_signals(&mut self, expected: &str) -> io::Result<Vec<bool>> {
        if self.owner()?.as_str() != expected {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Logind owner disappeared during sleep",
            ));
        }
        let mut signals = Vec::new();
        for _ in 0..SIGNAL_BATCH {
            let Some(message) = self.bus.receive(Duration::ZERO).map_err(other)? else {
                break;
            };
            if message.kind == BusMessageKind::Signal
                && message.sender.as_deref() == Some(expected)
                && message.path.as_deref() == Some(LOGIND_PATH)
                && message.interface.as_deref() == Some(LOGIND_INTERFACE)
                && message.member.as_deref() == Some("PrepareForSleep")
            {
                if let [B::Bool(sleeping)] = message.body.as_slice() {
                    signals.push(*sleeping);
                }
            }
        }
        Ok(signals)
    }
}

/// The external locker owns secure locking. A qualified Lock plus GetActive acknowledgement
/// is required; this is an authority check, not optical/security certification of the locker.
pub fn lock_before_sleep(bus: &mut DesktopBusConnection) -> io::Result<String> {
    let current = owner(bus, LOCK_SERVICE)?;
    let reply = method(bus, &current, LOCK_PATH, LOCK_SERVICE, "Lock", vec![])?;
    if !reply.body.is_empty() {
        return Err(invalid("Locker Lock reply signature"));
    }
    let deadline = std::time::Instant::now() + LOCK_TIMEOUT;
    loop {
        if owner(bus, LOCK_SERVICE)? != current {
            return Err(invalid("Locker owner changed"));
        }
        let reply = method(bus, &current, LOCK_PATH, LOCK_SERVICE, "GetActive", vec![])?;
        if owner(bus, LOCK_SERVICE)? != current {
            return Err(invalid("Locker owner changed after acknowledgement"));
        }
        match reply.body.as_slice() {
            [B::Bool(true)] => return Ok(current),
            [B::Bool(false)] => (),
            _ => return Err(invalid("Locker active reply signature")),
        }
        if std::time::Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Required locker did not acknowledge active state",
            ));
        }
        std::thread::sleep(LOCK_POLL);
    }
}

pub const DISPLAY_MANAGER_SERVICE: &str = "org.freedesktop.DisplayManager";
pub const DISPLAY_MANAGER_SEAT: &str = "org.freedesktop.DisplayManager.Seat";
pub const DISPLAY_MANAGER_PREFIX: &str = "/org/freedesktop/DisplayManager/";
pub const PACKAGEKIT_SERVICE: &str = "org.freedesktop.PackageKit";
pub const PACKAGEKIT_PATH: &str = "/org/freedesktop/PackageKit";
pub const PACKAGEKIT_OFFLINE: &str = "org.freedesktop.PackageKit.Offline";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SwitchObservation {
    pub owner: String,
    pub seat: String,
    pub can_switch: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OfflineObservation {
    pub owner: Option<String>,
    pub prepared: bool,
}

impl OfflineObservation {
    pub fn caption(&self, action: EndSessionAction) -> &'static str {
        match (action, self.prepared) {
            (EndSessionAction::Restart, true) => "Restart and update",
            (EndSessionAction::Shutdown, true) => "Update and shut down",
            _ => action.caption(),
        }
    }
}

fn bool_property(
    bus: &mut DesktopBusConnection,
    owner: &str,
    path: &str,
    interface: &str,
    property: &str,
) -> io::Result<bool> {
    let reply = method(
        bus,
        owner,
        path,
        PROPERTIES,
        "Get",
        vec![B::String(interface.into()), B::String(property.into())],
    )?;
    match reply.body.as_slice() {
        [B::Variant(value)] => match value.as_ref() {
            B::Bool(value) => Ok(*value),
            _ => Err(invalid("System property is not boolean")),
        },
        _ => Err(invalid("System property reply signature")),
    }
}

pub fn lock_capability(bus: &mut DesktopBusConnection) -> io::Result<String> {
    let current = owner(bus, LOCK_SERVICE)?;
    let reply = method(bus, &current, LOCK_PATH, LOCK_SERVICE, "GetActive", vec![])?;
    if !matches!(reply.body.as_slice(), [B::Bool(_)]) || owner(bus, LOCK_SERVICE)? != current {
        return Err(invalid("Locker capability signature or owner changed"));
    }
    Ok(current)
}

impl SystemBackend {
    pub fn observe_switch(&mut self, seat: &str) -> io::Result<SwitchObservation> {
        let suffix = seat
            .strip_prefix(DISPLAY_MANAGER_PREFIX)
            .ok_or_else(|| invalid("Unqualified display-manager seat"))?;
        if suffix.is_empty()
            || suffix.len() > MAX_NAME_BYTES
            || suffix.split('/').any(|part| {
                part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
        {
            return Err(invalid("Invalid display-manager seat path"));
        }
        let current = owner(&mut self.bus, DISPLAY_MANAGER_SERVICE)?;
        let can_switch = bool_property(
            &mut self.bus,
            &current,
            seat,
            DISPLAY_MANAGER_SEAT,
            "CanSwitch",
        )?;
        if owner(&mut self.bus, DISPLAY_MANAGER_SERVICE)? != current {
            return Err(invalid("Display-manager owner changed"));
        }
        Ok(SwitchObservation {
            owner: current,
            seat: seat.into(),
            can_switch,
        })
    }

    pub fn switch_user(&mut self, observed: &SwitchObservation) -> io::Result<()> {
        let fresh = self.observe_switch(&observed.seat)?;
        if fresh.owner != observed.owner || !fresh.can_switch {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Switch authority changed or denied",
            ));
        }
        let reply = self
            .bus
            .call_timeout(
                &fresh.owner,
                &fresh.seat,
                DISPLAY_MANAGER_SEAT,
                "SwitchToGreeter",
                vec![],
                SWITCH_TIMEOUT,
            )
            .map_err(other)?;
        if reply.kind == BusMessageKind::Error {
            return Err(failure(reply));
        }
        if reply.kind != BusMessageKind::MethodReturn
            || reply.sender.as_deref() != Some(&fresh.owner)
            || !reply.body.is_empty()
            || owner(&mut self.bus, DISPLAY_MANAGER_SERVICE)? != fresh.owner
        {
            return Err(invalid("Switch reply signature or authority changed"));
        }
        Ok(())
    }

    pub fn offline(&mut self) -> io::Result<OfflineObservation> {
        let current = match self.bus.get_name_owner(PACKAGEKIT_SERVICE) {
            Ok(value) if value.starts_with(':') => value,
            Ok(_) => return Err(invalid("PackageKit owner is not unique")),
            Err(error)
                if error.to_string().contains("NameHasNoOwner")
                    || error.to_string().contains("ServiceUnknown") =>
            {
                return Ok(OfflineObservation {
                    owner: None,
                    prepared: false,
                });
            }
            Err(error) => return Err(other(error)),
        };
        let prepared = bool_property(
            &mut self.bus,
            &current,
            PACKAGEKIT_PATH,
            PACKAGEKIT_OFFLINE,
            "UpdatePrepared",
        )?;
        if owner(&mut self.bus, PACKAGEKIT_SERVICE)? != current {
            return Err(invalid("PackageKit owner changed"));
        }
        Ok(OfflineObservation {
            owner: Some(current),
            prepared,
        })
    }

    pub fn validate_offline(&mut self, observed: &OfflineObservation) -> io::Result<()> {
        if &self.offline()? != observed {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Prepared updates or PackageKit owner changed; choose again",
            ));
        }
        Ok(())
    }

    pub fn trigger_offline(
        &mut self,
        observed: &OfflineObservation,
        action: EndSessionAction,
    ) -> io::Result<()> {
        self.validate_offline(observed)?;
        if !observed.prepared {
            return Err(invalid("No offline update was admitted"));
        }
        let action = match action {
            EndSessionAction::Restart => "reboot",
            EndSessionAction::Shutdown => "power-off",
            EndSessionAction::Logout => {
                return Err(invalid("Logout cannot trigger offline updates"));
            }
        };
        let current = observed
            .owner
            .as_deref()
            .ok_or_else(|| invalid("PackageKit unavailable"))?;
        let reply = self
            .bus
            .call_timeout(
                current,
                PACKAGEKIT_PATH,
                PACKAGEKIT_OFFLINE,
                "Trigger",
                vec![B::String(action.into())],
                SYSTEM_ACTION_TIMEOUT,
            )
            .map_err(other)?;
        if reply.kind == BusMessageKind::Error {
            return Err(failure(reply));
        }
        if reply.kind != BusMessageKind::MethodReturn
            || reply.sender.as_deref() != Some(current)
            || !reply.body.is_empty()
            || owner(&mut self.bus, PACKAGEKIT_SERVICE)? != current
        {
            return Err(invalid("Offline trigger acknowledgement or owner changed"));
        }
        Ok(())
    }
}
