//! Module: hexface.hex_appfinder.service
//! Purpose: Own or call the Xfce-compatible application finder service.
//! Created: 2026-12-12
//! Architecture: RequestName without queueing elects the sole receiver. Forwarding
//! is always to one unique name, never retried across an ambiguous delivery.
use super::{Request, Result, cli::Options};
use hex_toolkit::desktop_bus::{
    BUS_NO_REPLY_EXPECTED, BusMessage, BusMessageKind as K, BusValue as V,
    DesktopBusConnection as Bus, DesktopBusError,
};
use std::time::Duration;

const NAME: &str = "org.xfce.Appfinder";
const PATH: &str = "/org/xfce/Appfinder";
const DO_NOT_QUEUE: u32 = 4;
const INTERFACES: &str = r#"<node>
<interface name="org.xfce.Appfinder">
<method name="OpenWindow"><arg name="expanded" type="b" direction="in"/><arg name="startup_id" type="s" direction="in"/></method>
<method name="ToggleWindow"><arg name="expanded" type="b" direction="in"/><arg name="startup_id" type="s" direction="in"/></method>
<method name="Quit"/>
</interface>
<interface name="org.freedesktop.DBus.Introspectable"><method name="Introspect"><arg type="s" direction="out"/></method></interface>
<interface name="org.freedesktop.DBus.Peer"><method name="Ping"/></interface>
</node>"#;

pub(super) enum Startup {
    Done,
    Local(Option<Service>),
}
pub(super) struct Service(Bus);

fn owner(bus: &mut Bus) -> Result<Option<String>> {
    match bus.get_name_owner(NAME) {
        Ok(unique) => Ok(Some(unique)),
        Err(DesktopBusError::RemoteError(msg))
            if msg.error_name.as_deref() == Some("org.freedesktop.DBus.Error.NameHasNoOwner") =>
        {
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

fn forward(bus: &mut Bus, unique: &str, request: Option<&Request>) -> Result<()> {
    let (method, body) = match request {
        Some(req) => (
            if req.toggle {
                "ToggleWindow"
            } else {
                "OpenWindow"
            },
            vec![V::Bool(req.expanded), V::String(req.startup_id.clone())],
        ),
        None => ("Quit", vec![]),
    };
    let reply = bus.call(unique, PATH, NAME, method, body)?;
    if reply.kind != K::MethodReturn
        || !reply.body.is_empty()
        || reply.sender.as_deref() != Some(unique)
    {
        return Err(format!(
            "Finder {method} failed: {}",
            reply
                .error_name
                .as_deref()
                .unwrap_or("invalid service reply")
        )
        .into());
    }
    Ok(())
}

pub(super) fn start(opts: &Options, request: &Request) -> Result<Startup> {
    if opts.independent && !opts.quit {
        return Ok(if opts.daemon {
            Startup::Done
        } else {
            Startup::Local(None)
        });
    }
    let mut bus = match Bus::connect_session() {
        Ok(b) => b,
        Err(e) if !opts.quit && !opts.daemon => {
            eprintln!("hex-appfinder: independent window, session bus unavailable ({e})");
            return Ok(Startup::Local(None));
        }
        Err(e) => return Err(e.into()),
    };
    if opts.quit {
        let unique = owner(&mut bus)?.ok_or("No application finder service is running")?;
        forward(&mut bus, &unique, None)?;
        return Ok(Startup::Done);
    }
    // Only retry election if no method has yet been sent and the winner vanished.
    for _ in 0..3 {
        match bus.request_name(NAME, DO_NOT_QUEUE)? {
            1 => {
                let mut service = Service(bus);
                service.verify()?;
                return Ok(Startup::Local(Some(service)));
            }
            3 => {
                if let Some(unique) = owner(&mut bus)? {
                    if !opts.daemon {
                        forward(&mut bus, &unique, Some(request))?;
                    }
                    return Ok(Startup::Done);
                }
            }
            _ => return Err("Unexpected application finder election result".into()),
        }
    }
    Err("Application finder owner changed repeatedly".into())
}

enum Call {
    Open(Request),
    Quit,
    Inspect,
    Ping,
}

fn decode(m: &BusMessage) -> std::result::Result<Call, &'static str> {
    if m.path.as_deref() != Some(PATH) {
        return Err("UnknownObject");
    }
    let member = m.member.as_deref().unwrap_or("");
    match (
        m.interface.as_deref().unwrap_or(NAME),
        member,
        m.body.as_slice(),
    ) {
        (NAME, "OpenWindow" | "ToggleWindow", [V::Bool(expanded), V::String(id)])
            if id.len() <= super::MAX_STARTUP_ID =>
        {
            Ok(Call::Open(Request {
                expanded: *expanded,
                toggle: member == "ToggleWindow",
                startup_id: id.clone(),
            }))
        }
        (NAME, "Quit", []) => Ok(Call::Quit),
        ("org.freedesktop.DBus.Introspectable", "Introspect", []) => Ok(Call::Inspect),
        ("org.freedesktop.DBus.Peer", "Ping", []) => Ok(Call::Ping),
        (NAME, "OpenWindow" | "ToggleWindow" | "Quit", _)
        | ("org.freedesktop.DBus.Introspectable", "Introspect", _)
        | ("org.freedesktop.DBus.Peer", "Ping", _) => Err("InvalidArgs"),
        _ => Err("UnknownMethod"),
    }
}

impl Service {
    pub fn verify(&mut self) -> Result<()> {
        if self.0.get_name_owner(NAME)? != self.0.unique_name() {
            return Err("Finder service ownership lost".into());
        }
        Ok(())
    }
    pub fn poll(&mut self, mut open: impl FnMut(Request) -> Result<()>) -> Result<bool> {
        // Never starve native input or issue a second reply on a failing UI callback.
        for _ in 0..16 {
            let Some(m) = self.0.receive(Duration::ZERO)? else {
                break;
            };
            if m.kind == K::Signal
                && m.sender.as_deref() == Some("org.freedesktop.DBus")
                && m.member.as_deref() == Some("NameLost")
                && matches!(m.body.as_slice(), [V::String(s)] if s==NAME)
            {
                return Err("Application finder service name lost".into());
            }
            if m.kind != K::MethodCall {
                continue;
            }
            self.verify()?;
            let mut quit = false;
            let result = match decode(&m) {
                Ok(Call::Inspect) => Ok(vec![V::String(INTERFACES.into())]),
                Ok(Call::Ping) => Ok(vec![]),
                Ok(Call::Quit) => {
                    quit = true;
                    Ok(vec![])
                }
                Ok(Call::Open(req)) => open(req)
                    .map(|_| vec![])
                    .map_err(|e| ("org.xfce.Appfinder.Error.Failed".to_owned(), e.to_string())),
                Err(kind) => Err((
                    format!("org.freedesktop.DBus.Error.{kind}"),
                    format!("Invalid finder request ({kind})"),
                )),
            };
            if m.flags & BUS_NO_REPLY_EXPECTED == 0 {
                match result {
                    Ok(body) => {
                        self.0.reply(&m, body)?;
                    }
                    Err((name, detail)) => {
                        self.0.reply_error(&m, &name, vec![V::String(detail)])?;
                    }
                }
            }
            if quit {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
