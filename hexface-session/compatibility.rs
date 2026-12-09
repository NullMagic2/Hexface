//! Module: hexface.session_manager.compatibility
//! Purpose: Own optional source-audited GNOME/KDE startup adapters and conditional cleanup.
//! Created: 2026-12-08
//! Architecture: SDK-authenticated X11/D-Bus and foreground external helpers implement the
//! selected service boundaries. Foreign bus owners and proxy markers are preserved.
//! Reference: xfce4-session 4.20.4 startup/compat adapters, Benedikt Meurer (GPL-2.0-or-later).
use super::runtime::{HELPER_TIMEOUT, HelperProcess, helper_probe};
use super::startup::resolve_program;
use super::*;
use crate::desktop_bus::{BusMessageKind, BusValue as B, DesktopBusConnection};
use std::process::Command;
use std::time::Instant;

const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
const SECRETS: &str = "org.freedesktop.secrets";
const KEYRING: &str = "org.gnome.keyring";
const KLAUNCHER: &str = "org.kde.klauncher";
const KLAUNCHER_PATH: &str = "/KLauncher";
const KLAUNCHER_INTERFACE: &str = "org.kde.KLauncher";
const CALL_TIMEOUT: Duration = Duration::from_millis(200);
const READY_STEP: Duration = Duration::from_millis(20);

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
            if reply.error_name.as_deref() == Some("org.freedesktop.DBus.Error.NameHasNoOwner") =>
        {
            Ok(None)
        }
        _ => Err(invalid("Compatibility owner query failed")),
    }
}

fn owned_owner(
    bus: &mut DesktopBusConnection,
    name: &str,
    child: &mut HelperProcess,
) -> io::Result<Option<String>> {
    let Some(unique) = owner(bus, name)? else {
        return Ok(None);
    };
    let reply = bus
        .call_timeout(
            BUS,
            BUS_PATH,
            BUS,
            "GetConnectionUnixProcessID",
            vec![B::String(unique.clone())],
            CALL_TIMEOUT,
        )
        .map_err(other)?;
    let (BusMessageKind::MethodReturn, [B::U32(pid)]) = (reply.kind, reply.body.as_slice()) else {
        return Err(invalid("Compatibility process identity query failed"));
    };
    if !child.owns_pid(*pid)? || owner(bus, name)?.as_deref() != Some(&unique) {
        return Err(invalid("Foreign compatibility service owner preserved"));
    }
    Ok(Some(unique))
}

pub struct CompatibilityServices {
    bus: DesktopBusConnection,
    gnome: Option<HelperProcess>,
    kde: Option<HelperProcess>,
    control: Option<crate::platform_command::Scratch>,
    proxy: Option<GnomeProxy>,
    kde_owner: Option<String>,
    status: BTreeMap<String, Value>,
}

impl CompatibilityServices {
    pub fn start(
        settings: &SessionSettings,
        environment: &mut SessionEnvironment,
        display: &str,
        screens: usize,
    ) -> io::Result<Self> {
        if environment.get("DISPLAY").and_then(|value| value.to_str()) != Some(display) {
            return Err(invalid(
                "Compatibility display differs from selected environment",
            ));
        }
        let address = environment
            .get("DBUS_SESSION_BUS_ADDRESS")
            .and_then(|v| v.to_str())
            .ok_or_else(|| invalid("Missing compatibility session bus"))?;
        let mut services = Self {
            bus: DesktopBusConnection::connect_address(address).map_err(other)?,
            gnome: None,
            kde: None,
            control: None,
            proxy: None,
            kde_owner: None,
            status: BTreeMap::new(),
        };
        if settings.booleans["/compat/LaunchKDE"] {
            let result = services.start_kde(environment, screens);
            services.status.insert(
                "kde".into(),
                match result {
                    Ok(value) => value,
                    Err(error) => json!({"state":"unavailable","error":error.to_string()}),
                },
            );
        } else {
            services
                .status
                .insert("kde".into(), json!({"state":"disabled"}));
        }
        if settings.booleans["/compat/LaunchGNOME"] {
            let proxy = GnomeProxy::claim(display);
            let marker = match proxy {
                Ok(Some(proxy)) => {
                    let id = proxy.window;
                    services.proxy = Some(proxy);
                    json!({"state":"owned","window":id})
                }
                Ok(None) => json!({"state":"foreign-preserved"}),
                Err(error) => json!({"state":"unavailable","error":error.to_string()}),
            };
            let result = services.start_gnome(environment);
            services.status.insert("gnome".into(),json!({"proxy":marker,"keyring":match result{Ok(value)=>value,Err(error)=>json!({"state":"unavailable","error":error.to_string()})}}));
        } else {
            services
                .status
                .insert("gnome".into(), json!({"state":"disabled"}));
        }
        Ok(services)
    }

    fn start_gnome(&mut self, environment: &mut SessionEnvironment) -> io::Result<Value> {
        for name in [SECRETS, KEYRING] {
            if let Some(unique) = owner(&mut self.bus, name)? {
                return Ok(
                    json!({"state":"borrowed-preserved","owner":unique,"service":name,"started":false,"cleanup":"none"}),
                );
            }
        }
        if let Some(control) = environment.get("GNOME_KEYRING_CONTROL") {
            if fs::symlink_metadata(Path::new(control).join("control")).is_ok() {
                return Ok(
                    json!({"state":"inherited-control-preserved","started":false,"cleanup":"none"}),
                );
            }
        }
        let helper = resolve_program("gnome-keyring-daemon", environment)
            .ok_or_else(|| invalid("GNOME keyring helper unavailable"))?;
        let mut command = Command::new(&helper);
        environment.apply(&mut command);
        command.arg("--help");
        let (_, help) = helper_probe(&mut command)?;
        for option in ["--foreground", "--components", "--control-directory"] {
            if !help.contains(option) {
                return Err(invalid("GNOME foreground/control capability unavailable"));
            }
        }
        let scratch = crate::platform_command::Scratch::new()?;
        let mut command = Command::new(helper);
        environment.apply(&mut command);
        command
            .args([
                "--foreground",
                "--components=pkcs11,secrets",
                "--control-directory",
            ])
            .arg(&scratch.0);
        let mut child = HelperProcess::spawn(&mut command)?;
        let end = Instant::now() + HELPER_TIMEOUT;
        let unique = loop {
            if !child.running()? {
                return Err(invalid("GNOME foreground helper exited before readiness"));
            }
            if let Some(unique) = owned_owner(&mut self.bus, SECRETS, &mut child)? {
                break unique;
            }
            if Instant::now() >= end {
                return Err(invalid("GNOME keyring readiness deadline"));
            }
            std::thread::sleep(READY_STEP);
        };
        let output = child.output()?;
        let parsed = AgentEnvironment::parse(&output)?;
        for (key, value) in parsed.values {
            match key.as_str() {
                "GNOME_KEYRING_CONTROL" if Path::new(&value) == scratch.0 => (),
                "GNOME_KEYRING_PID" if value == child.id().to_string() => (),
                _ => return Err(invalid("GNOME helper returned unverified environment")),
            }
        }
        environment.set("GNOME_KEYRING_CONTROL", &scratch.0)?;
        let pid = child.id();
        self.control = Some(scratch);
        self.gnome = Some(child);
        Ok(
            json!({"state":"owned","pid":pid,"owner":unique,"components":["pkcs11","secrets"],"ssh_provider":"not-assumed","cleanup":"direct-child-handle"}),
        )
    }

    fn start_kde(&mut self, environment: &SessionEnvironment, screens: usize) -> io::Result<Value> {
        if let Some(unique) = owner(&mut self.bus, KLAUNCHER)? {
            return Ok(
                json!({"state":"foreign-preserved","owner":unique,"started":false,"cleanup":"none"}),
            );
        }
        // This adapter is specifically the downloaded KDE4 ABI. Later helpers are not guessed.
        let helper = resolve_program("kdeinit4", environment).ok_or_else(|| {
            invalid("Downloaded adapter requires kdeinit4; KDE5/6 are not silently substituted")
        })?;
        let mut command = Command::new(&helper);
        environment.apply(&mut command);
        command.arg("--help");
        let (_, help) = helper_probe(&mut command)?;
        if !help.contains("--no-fork") {
            return Err(invalid("KDE foreground capability unavailable"));
        }
        let mut command = Command::new(helper);
        environment.apply(&mut command);
        command
            .arg("--no-fork")
            .env("SESSION_MANAGER", "")
            .env("LD_BIND_NOW", "true")
            .env("DYLD_FORCE_FLAT_NAMESPACE", "");
        let mut child = HelperProcess::spawn(&mut command)?;
        let end = Instant::now() + HELPER_TIMEOUT;
        let unique = loop {
            if !child.running()? {
                return Err(invalid("KDE foreground helper exited before readiness"));
            }
            if let Some(unique) = owned_owner(&mut self.bus, KLAUNCHER, &mut child)? {
                break unique;
            }
            if Instant::now() >= end {
                return Err(invalid("KDE launcher readiness deadline"));
            }
            std::thread::sleep(READY_STEP);
        };
        let session = environment
            .get("SESSION_MANAGER")
            .and_then(|v| v.to_str())
            .unwrap_or("");
        for (name, value) in std::iter::once(("SESSION_MANAGER", session))
            .chain((screens > 1).then_some(("KDE_MULTIHEAD", "true")))
        {
            if owned_owner(&mut self.bus, KLAUNCHER, &mut child)?.as_deref() != Some(&unique) {
                return Err(invalid("KDE launcher owner changed"));
            }
            let reply = self
                .bus
                .call_timeout(
                    &unique,
                    KLAUNCHER_PATH,
                    KLAUNCHER_INTERFACE,
                    "setLaunchEnv",
                    vec![B::String(name.into()), B::String(value.into())],
                    CALL_TIMEOUT,
                )
                .map_err(other)?;
            if reply.kind != BusMessageKind::MethodReturn || !reply.body.is_empty() {
                return Err(invalid("KDE launch environment update failed"));
            }
        }
        let pid = child.id();
        self.kde_owner = Some(unique.clone());
        self.kde = Some(child);
        Ok(
            json!({"state":"owned","pid":pid,"owner":unique,"multihead":screens>1,"cleanup":"pinned-owned-launcher-then-child-handle"}),
        )
    }

    pub fn poll(&mut self) -> io::Result<()> {
        for (name, child) in [("gnome", &mut self.gnome), ("kde", &mut self.kde)] {
            if let Some(child) = child {
                if !child.running()? {
                    self.status.insert(
                        name.into(),
                        json!({"state":"owned-exited","pid":child.id()}),
                    );
                }
            }
        }
        Ok(())
    }

    pub fn value(&self) -> Value {
        json!(self.status)
    }
}

impl Drop for CompatibilityServices {
    fn drop(&mut self) {
        if let (Some(child), Some(unique)) = (&mut self.kde, &self.kde_owner) {
            if owned_owner(&mut self.bus, KLAUNCHER, child)
                .ok()
                .flatten()
                .as_ref()
                == Some(unique)
            {
                let _ = self.bus.call_timeout(
                    unique,
                    KLAUNCHER_PATH,
                    KLAUNCHER_INTERFACE,
                    "terminate_kdeinit",
                    vec![],
                    CALL_TIMEOUT,
                );
            }
        }
        self.kde.take();
        self.gnome.take();
        self.proxy.take();
        self.control.take();
    }
}

// Short server grabs make proxy claim/removal conditional on one atomic root observation.
// No GTK/GObject or Xlib binding is introduced; NativeWire uses installed SDK authentication.
struct GnomeProxy {
    wire: crate::native_wire::NativeWire,
    atom: u32,
    window: u32,
}
const OP_CREATE_WINDOW: u8 = 1;
const OP_DESTROY_WINDOW: u8 = 4;
const OP_INTERN_ATOM: u8 = 16;
const OP_CHANGE_PROPERTY: u8 = 18;
const OP_DELETE_PROPERTY: u8 = 19;
const OP_GET_PROPERTY: u8 = 20;
const OP_GRAB_SERVER: u8 = 36;
const OP_UNGRAB_SERVER: u8 = 37;
const OP_GET_INPUT_FOCUS: u8 = 43;
const CARDINAL: u32 = 6;
const WORD_FORMAT: u8 = 32;
const ATOM_REPLY_VALUE: usize = 8;
const PROPERTY_PAYLOAD: usize = 32;
const EDGE: u16 = 1;
const INPUT_OUTPUT: u16 = 1;

impl GnomeProxy {
    fn current(wire: &mut crate::native_wire::NativeWire, atom: u32) -> io::Result<Option<u32>> {
        use crate::native_wire::put32;
        let mut body = vec![];
        for value in [wire.root, atom, 0, 0, 1] {
            put32(&mut body, value);
        }
        let reply = wire.request(OP_GET_PROPERTY, 0, body)?;
        if reply.u32(8)? == 0 {
            return Ok(None);
        }
        if reply.0[1] != WORD_FORMAT
            || reply.u32(8)? != CARDINAL
            || reply.u32(12)? != 0
            || reply.u32(16)? != 1
        {
            return Err(invalid("Foreign malformed GNOME proxy preserved"));
        }
        Ok(Some(reply.u32(PROPERTY_PAYLOAD)?))
    }

    fn property(
        wire: &mut crate::native_wire::NativeWire,
        window: u32,
        atom: u32,
        value: u32,
    ) -> io::Result<()> {
        use crate::native_wire::put32;
        let mut body = vec![];
        for value in [window, atom, CARDINAL] {
            put32(&mut body, value);
        }
        body.extend([WORD_FORMAT, 0, 0, 0]);
        put32(&mut body, 1);
        put32(&mut body, value);
        wire.send(OP_CHANGE_PROPERTY, 0, body)?;
        Ok(())
    }

    fn claim(display: &str) -> io::Result<Option<Self>> {
        use crate::native_wire::{NativeWire, put16, put32};
        let mut wire = NativeWire::connect(display)?;
        let name = b"GNOME_SM_PROXY";
        let mut body = vec![];
        put16(&mut body, name.len() as u16);
        put16(&mut body, 0);
        body.extend(name);
        let atom = wire
            .request(OP_INTERN_ATOM, 0, body)?
            .u32(ATOM_REPLY_VALUE)?;
        wire.send(OP_GRAB_SERVER, 0, vec![])?;
        let result = (|| -> io::Result<Option<u32>> {
            if Self::current(&mut wire, atom)?.is_some() {
                return Ok(None);
            }
            let window = wire.resource_base | (1 & wire.resource_mask);
            let mut body = vec![];
            put32(&mut body, window);
            put32(&mut body, wire.root);
            for value in [0, 0, EDGE, EDGE, 0, INPUT_OUTPUT] {
                put16(&mut body, value);
            }
            put32(&mut body, 0);
            put32(&mut body, 0);
            wire.send(OP_CREATE_WINDOW, 0, body)?;
            Self::property(&mut wire, window, atom, window)?;
            let root = wire.root;
            Self::property(&mut wire, root, atom, window)?;
            wire.request(OP_GET_INPUT_FOCUS, 0, vec![])?;
            Ok(Some(window))
        })();
        let ungrab = wire.send(OP_UNGRAB_SERVER, 0, vec![]);
        wire.request(OP_GET_INPUT_FOCUS, 0, vec![])?;
        ungrab?;
        Ok(result?.map(|window| Self { wire, atom, window }))
    }
}

impl Drop for GnomeProxy {
    fn drop(&mut self) {
        use crate::native_wire::put32;
        if self.wire.send(OP_GRAB_SERVER, 0, vec![]).is_err() {
            return;
        }
        if Self::current(&mut self.wire, self.atom).ok().flatten() == Some(self.window) {
            let mut body = vec![];
            put32(&mut body, self.wire.root);
            put32(&mut body, self.atom);
            let _ = self.wire.send(OP_DELETE_PROPERTY, 0, body);
        }
        let _ = self
            .wire
            .send(OP_DESTROY_WINDOW, 0, self.window.to_le_bytes().to_vec());
        let _ = self.wire.send(OP_UNGRAB_SERVER, 0, vec![]);
        let _ = self.wire.request(OP_GET_INPUT_FOCUS, 0, vec![]);
    }
}
