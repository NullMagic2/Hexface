use super::*;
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
            _ => Err(invalid("Invalid power capability reply")),
        }
    }
    pub fn permits(self) -> bool {
        matches!(self, Self::Yes | Self::Challenge)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Restart,
    Shutdown,
    Suspend,
    Hibernate,
    HybridSleep,
}
impl Operation {
    pub fn capability(self) -> &'static str {
        match self {
            Self::Restart => "CanReboot",
            Self::Shutdown => "CanPowerOff",
            Self::Suspend => "CanSuspend",
            Self::Hibernate => "CanHibernate",
            Self::HybridSleep => "CanHybridSleep",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Logind,
    ConsoleKit,
}
/// Return the unique owner with the observation. Absence is distinct from denial.
pub fn query(
    bus: &mut Bus,
    provider: Backend,
    action: Operation,
) -> io::Result<Option<(String, SystemCapability)>> {
    let (name, path, interface) = match provider {
        Backend::Logind => (
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        ),
        Backend::ConsoleKit => (
            "org.freedesktop.ConsoleKit",
            "/org/freedesktop/ConsoleKit/Manager",
            "org.freedesktop.ConsoleKit.Manager",
        ),
    };
    let Some(id) = owner(bus, name)? else {
        return Ok(None);
    };
    let mut call = |method| pinned(bus, &id, path, interface, method, vec![]);
    let result = match call(action.capability()) {
        Ok(body) => match body.as_slice() {
            [B::String(s)] => SystemCapability::parse(s)?,
            _ => return Err(invalid("invalid capability signature")),
        },
        Err(e) if e.kind() == io::ErrorKind::Unsupported && provider == Backend::ConsoleKit => {
            let legacy = match action {
                Operation::Restart => "CanRestart",
                Operation::Shutdown => "CanStop",
                _ => return Err(e),
            };
            match call(legacy)?.as_slice() {
                [B::Bool(true)] => SystemCapability::Yes,
                [B::Bool(false)] => SystemCapability::No,
                _ => return Err(invalid("invalid ConsoleKit signature")),
            }
        }
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => SystemCapability::No,
        Err(e) => return Err(e),
    };
    check(bus, name, &id)?;
    Ok(Some((id, result)))
}
pub fn discover(bus: &mut Bus, action: Operation) -> io::Result<SystemCapability> {
    for backend in [Backend::Logind, Backend::ConsoleKit] {
        if let Some((_, cap)) = query(bus, backend, action)? {
            return Ok(cap);
        }
    }
    Ok(SystemCapability::Unavailable)
}
