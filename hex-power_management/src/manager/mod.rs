//! Opt-in power daemon. All service and device state belongs to one bus
//! generation. Releasing the connection also unwinds partial name acquisition.
mod alerts;
pub mod authority;
mod bus;
mod controls;
pub mod deployment;
mod hardware;
mod input;
mod light;
mod policy;
pub mod preferences;
pub mod saver;
mod service;
mod shortcuts;
pub mod sleep;
use sleep::Cause;
mod wayland;
mod xdisplay;

use crate::{Endpoint, POWER, Profile, SCREENSAVER};
use alerts::Alerts;
use bus::*;
use hardware::{Device, Inventory, Level, PROFILES, ProfileSelection, UPOWER};
use hexface_core::{
    config::{XFCONF_PATH, XFCONF_SERVICE, XfconfError, XfconfValue},
    services::power::Operation as Op,
};
use hextk::desktop_bus::{
    BusMessage, BusMessageKind as Kind, BusValue as B, DesktopBusConnection as Bus, DesktopBusError,
};
use policy::Policy;
use service::Inhibitors;
use std::{
    collections::BTreeMap,
    io,
    time::{Duration, Instant},
};

// Reuse installed translations when available, with the source text as fallback.
// Protocol keys and machine-readable status values always stay stable.
fn translated(message: &'static str) -> &'static str {
    use hexface_core::utils::locale::{Languages, TextDomain};
    use std::{path::Path, sync::LazyLock};
    static MESSAGES: LazyLock<TextDomain> = LazyLock::new(|| {
        Languages::from_environment()
            .textdomain("xfce4-power-manager", Path::new("/usr/share/locale"))
    });
    MESSAGES.gettext(message)
}

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}
fn invalid(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s.to_owned())
}
const OWNERS: &str = "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged'";
const RETRY: Duration = Duration::from_secs(2);

enum Exit {
    Quit,
    Restart,
}
struct Manager {
    session: Bus,
    sleep: sleep::Sleep,
    deferred: std::collections::VecDeque<BusMessage>,
    address: String,
    system: Option<Bus>,
    exit: Option<Exit>,
    inhibitors: Inhibitors,
    settings: Option<Profile>,
    policy: Policy,
    valid: bool,
    config_due: Instant,
    controls: controls::Controls,
    saver_present: bool,
    saver_coordinator: Option<bool>,
    inventory_current: bool,
    inventory: Inventory,
    low: bool,
    profiles: ProfileSelection,
    alerts: Alerts,
    devices_due: Instant,
}

fn system_bus() -> io::Result<Bus> {
    let mut bus = Bus::connect_system().map_err(other)?;
    for name in [input::LOGIN, UPOWER, PROFILES[0].0, PROFILES[1].0] {
        bus.add_match(&format!("{OWNERS},arg0='{name}'"))
            .map_err(other)?;
        bus.add_match(&format!(
            "type='signal',sender='{name}',interface='{PROPERTIES}',member='PropertiesChanged'"
        ))
        .map_err(other)?;
    }
    bus.add_match(&format!(
        "type='signal',sender='{UPOWER}',interface='{UPOWER}'"
    ))
    .map_err(other)?;
    bus.add_match(&format!(
        "type='signal',sender='{}',path='{}',interface='{}',member='PrepareForSleep'",
        input::LOGIN,
        sleep::PATH,
        sleep::INTERFACE
    ))
    .map_err(other)?;
    Ok(bus)
}

impl Manager {
    fn start() -> io::Result<Self> {
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").map_err(other)?;
        let mut session = Bus::connect_address(&address).map_err(other)?;
        session.add_match(OWNERS).map_err(other)?;
        for ep in &POWER.endpoints[..2] {
            if session.request_name(ep.service, 4).map_err(other)? != 1 {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} already has an owner", ep.service),
                ));
            }
        }
        session.add_match(&format!("type='signal',sender='{XFCONF_SERVICE}',interface='{XFCONF_SERVICE}',path='{XFCONF_PATH}'")).map_err(other)?;
        session
            .add_match(&format!(
                "type='signal',sender='{}',interface='{}',path='{}'",
                NOTIFY.service, NOTIFY.interface, NOTIFY.path
            ))
            .map_err(other)?;
        let now = Instant::now();
        let saver_present = owner(&mut session, SCREENSAVER.endpoints[0].service)?.is_some();
        Ok(Self {
            session,
            sleep: sleep::Sleep::default(),
            deferred: Default::default(),
            saver_present,
            saver_coordinator: None,
            address,
            system: None,
            exit: None,
            inhibitors: Inhibitors::default(),
            settings: None,
            policy: Policy::default(),
            valid: false,
            config_due: now,
            controls: controls::Controls::default(),
            inventory_current: false,
            inventory: Inventory::default(),
            low: false,
            profiles: ProfileSelection::default(),
            alerts: Alerts::default(),
            devices_due: now,
        })
    }
    fn configuration(&mut self) {
        let result = Profile::read(&self.address).and_then(|p| Ok((Policy::read(&p)?, p)));
        let now = Instant::now();
        match result {
            Ok((policy, snapshot)) => {
                if !self.valid || self.policy != policy {
                    self.devices_due = now
                }
                self.settings = Some(snapshot);
                self.policy = policy;
                self.valid = true;
                self.config_due = now + Duration::from_secs(30);
            }
            Err(e) => {
                if self.valid {
                    eprintln!("Settings unavailable, retaining last valid values: {e}");
                    self.devices_due = now;
                }
                self.valid = false;
                self.config_due = now + RETRY;
            }
        }
    }
    fn signals(&mut self, msg: &BusMessage) -> io::Result<()> {
        if let Some((name, old, new)) = ownership(msg) {
            if name.starts_with(':') && new.is_empty() && old == name {
                self.inhibitors.lost(&mut self.session, old)?
            }
            if name == XFCONF_SERVICE {
                self.alerts.cancel_pending();
                self.valid = false;
                self.config_due = Instant::now()
            }
            if name == sleep::COORDINATOR || name == SCREENSAVER.endpoints[0].service {
                self.saver_coordinator = None;
            }
            if name == SCREENSAVER.endpoints[0].service {
                self.saver_present = !new.is_empty()
            }
            if name == NOTIFY.service {
                self.alerts.notify_replaced();
                self.devices_due = Instant::now()
            }
            if POWER.endpoints[..2].iter().any(|ep| ep.service == name)
                && old == self.session.unique_name()
            {
                self.exit = Some(Exit::Quit)
            }
        } else if msg.interface.as_deref() == Some(XFCONF_SERVICE)
            && msg.path.as_deref() == Some(XFCONF_PATH)
            && matches!(
                msg.member.as_deref(),
                Some("PropertyChanged" | "PropertyRemoved")
            )
        {
            if matches!(msg.body.first(),Some(B::String(channel)) if channel==POWER.channel||channel==SCREENSAVER.channel)
                && (!self.valid
                    || self.settings.as_ref().map(|p| p.owner()) == msg.sender.as_deref())
            {
                self.config_due = Instant::now()
            }
        } else if let Some(op) = self.alerts.action(msg) {
            self.critical(op, false)
        }
        Ok(())
    }
    fn system_events(&mut self) {
        let Some(bus) = self.system.as_mut() else {
            return;
        };
        let mut events = Vec::new();
        for _ in 0..64 {
            let msg = match bus.receive(Duration::ZERO) {
                Ok(Some(msg)) => msg,
                Ok(None) => break,
                Err(_) => {
                    self.controls.invalidate();
                    self.system = None;
                    self.sleep.lost();
                    events.clear();
                    self.profiles = ProfileSelection::default();
                    self.devices_due = Instant::now();
                    break;
                }
            };
            if msg.kind != Kind::Signal {
                continue;
            }
            if msg.interface.as_deref() == Some(sleep::INTERFACE)
                && msg.path.as_deref() == Some(sleep::PATH)
                && msg.member.as_deref() == Some("PrepareForSleep")
            {
                if let (Some(id), [B::Bool(value)]) = (msg.sender.as_deref(), msg.body.as_slice()) {
                    if check(bus, input::LOGIN, id).is_ok() {
                        events.push((id.to_owned(), *value))
                    }
                }
                continue;
            }
            if msg.interface.as_deref() == Some(PROPERTIES)
                && matches!(msg.body.first(),Some(B::String(s)) if s=="org.freedesktop.login1.Session")
            {
                self.controls.reprobe();
            }
            if let Some((name, _, _)) = ownership(&msg) {
                if name == input::LOGIN {
                    self.sleep.lost();
                    events.clear();
                }
                if name == input::LOGIN || name == UPOWER {
                    self.controls.invalidate()
                }
                if PROFILES.iter().any(|(service, _)| *service == name) {
                    self.profiles = ProfileSelection::default()
                }
            } else if msg.interface.as_deref() != Some(PROPERTIES)
                && msg.interface.as_deref() != Some(UPOWER)
            {
                continue;
            }
            self.devices_due = Instant::now();
        }
        for (id, value) in events {
            self.prepare(&id, value)
        }
    }
    fn refresh(&mut self) -> io::Result<()> {
        if self.system.is_none() {
            self.system = system_bus().ok()
        }
        let now = Instant::now();
        let next = self
            .system
            .as_mut()
            .and_then(|bus| Inventory::read(bus).ok());
        // An interrupted enumeration must not produce a critical action.
        self.devices_due = now
            + if next.as_ref().is_some_and(|v| v.owner.is_some()) {
                Duration::from_secs(30)
            } else {
                RETRY
            };
        self.inventory_current = next.is_some();
        let next = match next {
            Some(snapshot) => snapshot,
            None if self.system.is_some() => {
                // A device may vanish between EnumerateDevices and GetAll.
                // Retry without inventing a transition to AC or acting on stale data.
                self.alerts.cancel_pending();
                return Ok(());
            }
            None => Inventory::default(),
        };
        let low = next.level(self.policy.threshold) == Level::Critical;
        let ep = POWER.endpoints[1];
        for (name, old, value) in [
            ("OnBatteryChanged", self.inventory.battery, next.battery),
            ("LowBatteryChanged", self.low, low),
        ] {
            if old != value {
                self.session
                    .signal(ep.path, ep.interface, name, vec![B::Bool(value)])
                    .map_err(other)?;
            }
        }
        self.inventory = next;
        self.low = low;
        self.alerts
            .update(&mut self.session, &self.inventory, &self.policy, self.valid);
        if self.valid {
            if let Some(bus) = self.system.as_mut() {
                if let Err(e) = self.profiles.refresh(bus, &self.policy, &self.inventory) {
                    eprintln!("Power profile: {e}");
                    self.devices_due = now + RETRY;
                }
            }
        }
        Ok(())
    }
    fn critical(&mut self, op: Op, automatic: bool) {
        let result = policy::dispatch(self, op, Cause::Critical(automatic));
        let Some(system) = self.system.as_mut() else {
            return;
        };
        self.devices_due = Instant::now();
        if let Err(e) = result {
            eprintln!("Critical request cancelled: {e}");
            if Inventory::read(system)
                .is_ok_and(|i| i.level(self.policy.threshold) == Level::Critical)
            {
                self.alerts.failed(&mut self.session)
            }
        }
    }
    fn run(&mut self, stop: &impl Fn() -> bool) -> io::Result<Exit> {
        loop {
            if stop() {
                return Ok(Exit::Quit);
            }
            if let Some(exit) = self.exit.take() {
                return Ok(exit);
            }
            if self.config_due <= Instant::now() {
                self.configuration()
            }
            self.system_events();
            if self.devices_due <= Instant::now() {
                self.refresh()?
            }
            if !self.sleep.entered {
                self.controls_tick();
            }
            self.sleep_tick();
            if let Some(op) = self.alerts.due() {
                self.critical(op, true)
            }
            let Some(msg) = (if let Some(msg) = self.deferred.pop_front() {
                Some(msg)
            } else {
                self.session
                    .receive(Duration::from_millis(75))
                    .map_err(other)?
            }) else {
                continue;
            };
            match msg.kind {
                Kind::MethodCall => self.handle(&msg)?,
                Kind::Signal => self.signals(&msg)?,
                _ => (),
            }
        }
    }
}

/// A restart intentionally opens a new unique name. Existing clients can
/// observe the transition and bind again. Old inhibitor cookies are retired.
pub fn serve(stop: impl Fn() -> bool) -> Result<(), Box<dyn std::error::Error>> {
    loop {
        let mut manager = Manager::start()?;
        let result = manager.run(&stop);
        manager.controls.finish(manager.system.as_mut());
        manager.alerts.reset(&mut manager.session);
        if matches!(result?, Exit::Quit) || stop() {
            return Ok(());
        }
    }
}
