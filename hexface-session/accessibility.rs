//! Module: hexface.session_manager.accessibility
//! Purpose: Gate ordinary startup behind bounded external assistive-service readiness.
//! Created: 2026-12-08
//! Architecture: One selected session bus discovers the modern accessibility bus and registry;
//! installed SDK X11 observes the legacy root marker. UI accessibility and GTK modules are separate.
use super::*;
use crate::desktop_bus::{BusMessageKind, BusValue as B, DesktopBusConnection};
use crate::x11::X11AtomName;
use std::time::Instant;

pub const ACCESSIBILITY_TIMEOUT: Duration = Duration::from_secs(2);
const PROBE_INTERVAL: Duration = Duration::from_millis(100);
const CALL_TIMEOUT: Duration = Duration::from_millis(100);
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
const A11Y_SERVICE: &str = "org.a11y.Bus";
const A11Y_PATH: &str = "/org/a11y/bus";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const MAX_ADDRESS_BYTES: usize = 4096;
const LEGACY_PROPERTY_WORDS: u32 = 1024;
const LEGACY_PROPERTY_FORMAT: u8 = 8;
const SERVICE_STARTED: u32 = 1;
const SERVICE_ALREADY_RUNNING: u32 = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessibilityState {
    Disabled,
    Waiting,
    Ready,
    TimedOut,
}

pub struct AccessibilityGate {
    state: AccessibilityState,
    deadline: Instant,
    next_probe: Instant,
    bus: Option<DesktopBusConnection>,
    registry: Option<DesktopBusConnection>,
    provider: Option<String>,
    address: Option<String>,
    x11: Option<X11Connection>,
    method: Option<String>,
    diagnostic: Option<String>,
    launches: Value,
    last: Instant,
}

impl AccessibilityGate {
    pub fn new(
        enabled: bool,
        environment: &SessionEnvironment,
        display: &str,
        launches: Value,
        now: Instant,
    ) -> io::Result<Self> {
        let mut gate = Self {
            state: if enabled {
                AccessibilityState::Waiting
            } else {
                AccessibilityState::Disabled
            },
            deadline: now + ACCESSIBILITY_TIMEOUT,
            next_probe: now,
            bus: None,
            registry: None,
            provider: None,
            address: None,
            x11: None,
            method: None,
            diagnostic: None,
            launches,
            last: now,
        };
        if enabled {
            let address = environment
                .get("DBUS_SESSION_BUS_ADDRESS")
                .and_then(|v| v.to_str())
                .ok_or_else(|| invalid("Missing accessibility bootstrap session bus"))?;
            gate.bus = Some(DesktopBusConnection::connect_address(address).map_err(other)?);
            gate.x11 = Some(
                X11Connection::connect(
                    X11Display::parse(display).map_err(other)?,
                    crate::toolkit_init::xauthority_cookie(display).as_ref(),
                    CALL_TIMEOUT,
                )
                .map_err(other)?,
            );
        }
        Ok(gate)
    }

    fn owner(bus: &mut DesktopBusConnection, name: &str) -> io::Result<Option<String>> {
        let reply = bus
            .call_timeout(
                BUS,
                BUS_PATH,
                BUS,
                "GetNameOwner",
                vec![B::String(name.into())],
                CALL_TIMEOUT,
            )
            .map_err(other)?;
        match (reply.kind, reply.body.as_slice()) {
            (BusMessageKind::MethodReturn, [B::String(owner)]) if owner.starts_with(':') => {
                Ok(Some(owner.clone()))
            }
            (BusMessageKind::Error, _)
                if reply.error_name.as_deref()
                    == Some("org.freedesktop.DBus.Error.NameHasNoOwner") =>
            {
                Ok(None)
            }
            _ => Err(io::Error::other("Accessibility owner query failed")),
        }
    }

    fn probe(&mut self) -> io::Result<bool> {
        let x11 = self.x11.as_mut().unwrap();
        if let Some(property) = x11
            .intern_atom(
                &X11AtomName::new(b"AT_SPI_IOR".to_vec()).map_err(other)?,
                true,
            )
            .map_err(other)?
        {
            let root = x11.peer_window(x11.screen().root).map_err(other)?;
            let reply = x11
                .get_property(root, property, None, 0, LEGACY_PROPERTY_WORDS, false)
                .map_err(other)?;
            if reply.format == LEGACY_PROPERTY_FORMAT
                && reply.bytes_after == 0
                && reply.data.is_some_and(|data| !data.encoded().is_empty())
            {
                self.method = Some("legacy-root-marker".into());
                return Ok(true);
            }
        }
        let bus = self.bus.as_mut().unwrap();
        let Some(owner) = Self::owner(bus, A11Y_SERVICE)? else {
            self.registry = None;
            self.provider = None;
            self.address = None;
            return Ok(false);
        };
        if self.provider.as_deref() != Some(&owner) {
            self.registry = None;
            self.address = None;
            self.provider = Some(owner.clone());
        }
        if self.registry.is_none() {
            let reply = bus
                .call_timeout(
                    &owner,
                    A11Y_PATH,
                    A11Y_SERVICE,
                    "GetAddress",
                    vec![],
                    CALL_TIMEOUT,
                )
                .map_err(other)?;
            let (BusMessageKind::MethodReturn, [B::String(address)]) =
                (reply.kind, reply.body.as_slice())
            else {
                return Err(io::Error::other("Accessibility GetAddress failed"));
            };
            if address.len() > MAX_ADDRESS_BYTES
                || !address.starts_with("unix:")
                || address.contains(';')
            {
                return Err(invalid("Unsupported accessibility bus address"));
            }
            if Self::owner(bus, A11Y_SERVICE)?.as_deref() != Some(&owner) {
                return Err(invalid("Accessibility provider changed"));
            }
            let mut registry = DesktopBusConnection::connect_address(address).map_err(other)?;
            if Self::owner(&mut registry, REGISTRY)?.is_none() {
                let started = registry
                    .call_timeout(
                        BUS,
                        BUS_PATH,
                        BUS,
                        "StartServiceByName",
                        vec![B::String(REGISTRY.into()), B::U32(0)],
                        CALL_TIMEOUT,
                    )
                    .map_err(other)?;
                if started.kind != BusMessageKind::MethodReturn
                    || !matches!(
                        started.body.as_slice(),
                        [B::U32(SERVICE_STARTED | SERVICE_ALREADY_RUNNING)]
                    )
                {
                    return Err(io::Error::other("Accessibility registry activation failed"));
                }
            }
            self.address = Some(address.clone());
            self.registry = Some(registry);
        }
        if Self::owner(self.registry.as_mut().unwrap(), REGISTRY)?.is_some()
            && Self::owner(bus, A11Y_SERVICE)?.as_deref() == Some(&owner)
        {
            self.method = Some("accessibility-bus-and-registry".into());
            return Ok(true);
        }
        Ok(false)
    }

    pub fn poll(&mut self, now: Instant) -> io::Result<bool> {
        if now < self.last {
            return Err(invalid("Accessibility clock moved backwards"));
        }
        self.last = now;
        if self.state != AccessibilityState::Waiting {
            return Ok(true);
        }
        if now >= self.deadline {
            self.state = AccessibilityState::TimedOut;
            self.diagnostic.get_or_insert_with(|| {
                "Accessibility provider did not become ready before deadline".into()
            });
            return Ok(true);
        }
        if now < self.next_probe {
            return Ok(false);
        }
        self.next_probe = now + PROBE_INTERVAL;
        match self.probe() {
            Ok(true) => {
                self.state = AccessibilityState::Ready;
                self.diagnostic = None;
                Ok(true)
            }
            Ok(false) => Ok(false),
            Err(e) => {
                self.diagnostic = Some(e.to_string());
                Ok(false)
            }
        }
    }

    pub fn state(&self) -> AccessibilityState {
        self.state
    }

    pub fn value(&self) -> Value {
        json!({"state":format!("{:?}",self.state),"method":self.method,"diagnostic":self.diagnostic,"launches":self.launches,"gtk_modules_bridge":"not-injected; native UI accessibility stays SDK-owned"})
    }
}
