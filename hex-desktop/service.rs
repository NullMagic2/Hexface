//! Module: hexface.hex_desktop.service
//! Purpose: Keep one current desktop owner and a bounded typed GApplication-facing adapter.
//! Created: 2026-12-09
//! Architecture: SDK D-Bus framing supplies authentication and budgets. A remote call is pinned
//! to one unique owner and never retried on a replacement; the primary requalifies its lease.
use super::{Action, Invocation, Options, Result, parse};
use crate::desktop_bus::{
    BUS_NO_REPLY_EXPECTED, BusMessage, BusMessageKind as K, BusValue as V, DesktopBusConnection,
};
use std::collections::VecDeque;
use std::time::Duration;
pub const SERVICE: &str = "org.xfce.xfdesktop";
pub const PATH: &str = "/org/xfce/xfdesktop";
pub const INTERFACE: &str = "org.hexface.Desktop";
const LEGACY_HOST: &str = "org.hextk.DesktopComponents";
const GTK_ACTIONS: &str = "org.gtk.Actions";
const GTK_APPLICATION: &str = "org.gtk.Application";
const ACTIONS: [&str; 6] = ["reload", "next", "quit", "menu", "arrange", "debug"];
const MAX_REQUESTS: usize = 16;
const MAX_QUEUE: usize = 64;

pub enum Startup {
    Remote,
    Primary { options: Options, service: Service },
}
pub struct Service {
    bus: DesktopBusConnection,
    pending: VecDeque<BusMessage>,
}
fn owner(bus: &mut DesktopBusConnection) -> Result<Option<String>> {
    match bus.get_name_owner(SERVICE) {
        Ok(name) => Ok(Some(name)),
        Err(ref err)
            if err
                .dbus_remote_error()
                .is_some_and(|message| {
                    message.error_name.as_deref()
                        == Some("org.freedesktop.DBus.Error.NameHasNoOwner")
                }) =>
        {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}
/// Remote-only requests do not register a new service or consult display/config paths.
pub fn acquire(options: Options) -> Result<Startup> {
    let mut bus = DesktopBusConnection::connect_session()?;
    if let Some(current) = owner(&mut bus)? {
        let action = options.action.ok_or("hex-desktop is already running")?;
        let parameters = action
            .parameter()
            .map(|b| vec![V::Variant(Box::new(V::Bool(b)))])
            .unwrap_or_default();
        let reply = bus.call(
            &current,
            PATH,
            GTK_ACTIONS,
            "Activate",
            vec![
                V::String(action.name().into()),
                array("v", parameters),
                array("{sv}", vec![]),
            ],
        )?;
        if reply.kind == K::Error {
            return Err(format!(
                "{}: {}",
                reply.error_name.unwrap_or_default(),
                reply
                    .body
                    .first()
                    .and_then(|v| if let V::String(s) = v {
                        Some(s.as_str())
                    } else {
                        None
                    })
                    .unwrap_or("desktop action failed")
            )
            .into());
        }
        if reply.kind != K::MethodReturn || !reply.body.is_empty() {
            return Err("Malformed desktop action reply".into());
        }
        if action != Action::Quit && owner(&mut bus)?.as_deref() != Some(current.as_str()) {
            return Err("Desktop owner changed during command; command was not retried".into());
        }
        return Ok(Startup::Remote);
    }
    if options.action.is_some_and(Action::remote_only) {
        return Err("hex-desktop is not running".into());
    }
    // No queueing or replacement: a second simultaneous startup cannot create another desktop.
    if bus.request_name(SERVICE, 4)? != 1 {
        return Err("hex-desktop is already running".into());
    }
    if bus.request_name(LEGACY_HOST, 4)? != 1 {
        return Err("Another Hexface desktop host is already running; release it before starting hex-desktop".into());
    }
    bus.add_match("type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.xfce.xfdesktop'")?;
    bus.add_match("type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.hextk.DesktopComponents'")?;
    Ok(Startup::Primary {
        options,
        service: Service {
            bus,
            pending: VecDeque::new(),
        },
    })
}
fn array(signature: &str, values: Vec<V>) -> V {
    V::Array {
        element_signature: signature.into(),
        values,
    }
}
fn signature(action: &str) -> &'static str {
    if matches!(action, "menu" | "debug") {
        "b"
    } else {
        ""
    }
}
fn description(action: &str) -> V {
    V::Struct(vec![
        V::Bool(true),
        V::Signature(signature(action).into()),
        array("v", vec![]),
    ])
}
fn typed_action(name: &str, parameters: &V) -> Result<Action> {
    let V::Array {
        element_signature,
        values,
    } = parameters
    else {
        return Err("Action parameters must be av".into());
    };
    if element_signature != "v" {
        return Err("Action parameters must be av".into());
    }
    let boolean = || -> Result<bool> {
        match values.as_slice() {
            [V::Variant(value)] => match value.as_ref() {
                V::Bool(b) => Ok(*b),
                _ => Err("Action requires one boolean".into()),
            },
            _ => Err("Action requires one boolean".into()),
        }
    };
    match name {
        "menu" => Ok(Action::Menu(boolean()?)),
        "debug" => Ok(Action::Debug(boolean()?)),
        "reload" | "next" | "quit" | "arrange" if values.is_empty() => Ok(match name {
            "reload" => Action::Reload,
            "next" => Action::Next,
            "quit" => Action::Quit,
            _ => Action::Arrange,
        }),
        "reload" | "next" | "quit" | "arrange" => Err("Action has no parameter".into()),
        _ => Err("Unknown desktop action".into()),
    }
}
fn vardict(value: &V) -> bool {
    matches!(value,V::Array{element_signature,values}if element_signature=="{sv}" && values.len()<=64 && values.iter().all(|v|matches!(v,V::DictEntry(k,v)if matches!(k.as_ref(),V::String(_))&&matches!(v.as_ref(),V::Variant(_)))))
}
fn arguments(value: &V) -> Result<Vec<String>> {
    let V::Array {
        element_signature,
        values,
    } = value
    else {
        return Err("CommandLine arguments must be aay".into());
    };
    if element_signature != "ay" || values.is_empty() || values.len() > 65 {
        return Err("Invalid CommandLine argument count/type".into());
    }
    values
        .iter()
        .map(|value| {
            let V::ByteArray(bytes) = value else {
                return Err("CommandLine argument must be a bytestring".into());
            };
            if bytes.len() > 4097
                || bytes.last() != Some(&0)
                || bytes[..bytes.len() - 1].contains(&0)
            {
                return Err("Invalid CommandLine bytestring".into());
            }
            Ok(std::str::from_utf8(&bytes[..bytes.len() - 1])?.to_owned())
        })
        .collect()
}
impl Service {
    pub fn unique_name(&self) -> &str {
        self.bus.unique_name()
    }
    // Process ownership signals before callbacks. Preserve method calls for
    // dispatch, where we still verify both leases synchronously.
    pub fn check_owner(&mut self) -> Result<()> {
        while let Some(message) = self.bus.receive(Duration::ZERO)? {
            if message.kind == K::Signal {
                if message.sender.as_deref() == Some("org.freedesktop.DBus")
                    && message.interface.as_deref() == Some("org.freedesktop.DBus")
                    && message.member.as_deref() == Some("NameOwnerChanged")
                    && let [V::String(name), V::String(old), V::String(new)] = message.body.as_slice()
                    && matches!(name.as_str(), SERVICE | LEGACY_HOST)
                    && old == self.bus.unique_name() && new != old
                {
                    return Err("Desktop service ownership was lost".into());
                }
            } else {
                self.pending.push_back(message);
                if self.pending.len() > MAX_QUEUE {
                    return Err("Desktop request queue exceeded its budget".into());
                }
            }
        }
        Ok(())
    }

    fn verify_owner(&mut self) -> Result<()> {
        if owner(&mut self.bus)?.as_deref() != Some(self.bus.unique_name()) {
            return Err("Desktop service ownership was lost".into());
        }
        if self.bus.get_name_owner(LEGACY_HOST)? != self.bus.unique_name() {
            return Err("Desktop host ownership was lost".into());
        }
        Ok(())
    }
    /// At most sixteen requests per UI tick. The callback completes before the reply; unsupported
    /// later milestones return an error instead of accepting a no-op as desktop implementation.
    pub fn poll<T>(
        &mut self,
        host: &mut T,
        mut execute: impl FnMut(&mut T, Action) -> Result<()>,
        state: impl Fn(&T) -> String,
    ) -> Result<()> {
        self.check_owner()?;
        for _ in 0..MAX_REQUESTS {
            let Some(message) = self.pending.pop_front() else { break };
            if message.kind != K::MethodCall {
                continue;
            }
            self.verify_owner()?;
            let reply = self.dispatch(&message, host, &mut execute, &state);
            if message.flags & BUS_NO_REPLY_EXPECTED == 0 {
                match reply {
                    Ok(body) => {
                        self.bus.reply(&message, body)?;
                    }
                    Err(error) => {
                        self.bus.reply_error(
                            &message,
                            "org.hexface.Desktop.Error.Rejected",
                            vec![V::String(error.to_string())],
                        )?;
                    }
                }
            }
        }
        Ok(())
    }
    fn dispatch<T>(
        &mut self,
        message: &BusMessage,
        host: &mut T,
        execute: &mut impl FnMut(&mut T, Action) -> Result<()>,
        state: &impl Fn(&T) -> String,
    ) -> Result<Vec<V>> {
        if message.path.as_deref() != Some(PATH) {
            return Err("Unknown desktop object path".into());
        }
        let interface = message.interface.as_deref().unwrap_or("");
        let member = message.member.as_deref().unwrap_or("");
        match (interface, member, message.body.as_slice()) {
            ("org.freedesktop.DBus.Introspectable", "Introspect", []) => {
                Ok(vec![V::String(introspection().into())])
            }
            ("org.freedesktop.DBus.Peer", "Ping", []) => Ok(vec![]),
            (INTERFACE, "Status", []) => Ok(vec![V::String(state(host))]),
            (GTK_ACTIONS, "List", []) => Ok(vec![array(
                "s",
                ACTIONS.iter().map(|s| V::String((*s).into())).collect(),
            )]),
            (GTK_ACTIONS, "DescribeAll", []) => Ok(vec![array(
                "{s(bgav)}",
                ACTIONS
                    .iter()
                    .map(|s| {
                        V::DictEntry(Box::new(V::String((*s).into())), Box::new(description(s)))
                    })
                    .collect(),
            )]),
            (GTK_ACTIONS, "Describe", [V::String(name)]) if ACTIONS.contains(&name.as_str()) => {
                Ok(vec![description(name)])
            }
            (GTK_ACTIONS, "Activate", [V::String(name), parameters, platform])
                if vardict(platform) =>
            {
                execute(host, typed_action(name, parameters)?)?;
                Ok(vec![])
            }
            (GTK_APPLICATION, "CommandLine", [V::ObjectPath(output), args, platform])
                if vardict(platform) =>
            {
                let args = arguments(args)?;
                let outcome = match parse(args.into_iter().skip(1)) {
                    Ok(Invocation::Run(options)) => {
                        super::capabilities::validate_start(options.backend, &options.required)
                            .and_then(|_| match options.action {
                                Some(action) => execute(host, action).map(|_| String::new()),
                                None => Err("hex-desktop is already running".into()),
                            })
                    }
                    Ok(Invocation::Help) => Ok(super::HELP.to_owned()),
                    Ok(Invocation::Capabilities(backend)) => {
                        Ok(super::capabilities::Manifest::pure(backend)
                            .value()
                            .to_string())
                    }
                    Ok(Invocation::Version) => Ok(format!(
                        "Hex-desktop {}\nNative backend: Linux/X11; native Wayland not implemented\n",
                        super::VERSION
                    )),
                    Err(error) => Err(error),
                };
                let (member, text, status) = match outcome {
                    Ok(text) => ("Print", text, 0),
                    Err(error) => ("PrintError", format!("{error}\n"), 1),
                };
                if !text.is_empty() {
                    let mut print = BusMessage::new(K::MethodCall, vec![V::String(text)]);
                    print.flags = BUS_NO_REPLY_EXPECTED;
                    print.destination = message.sender.clone();
                    print.path = Some(output.clone());
                    print.interface = Some("org.gtk.private.CommandLine".into());
                    print.member = Some(member.into());
                    self.bus.send(print)?;
                }
                Ok(vec![V::I32(status)])
            }
            _ => Err("Unknown desktop method or invalid argument signature".into()),
        }
    }
}
pub fn introspection() -> &'static str {
    r#"<node><interface name="org.freedesktop.DBus.Introspectable"><method name="Introspect"><arg type="s" direction="out"/></method></interface><interface name="org.freedesktop.DBus.Peer"><method name="Ping"/></interface><interface name="org.hexface.Desktop"><method name="Status"><arg type="s" direction="out"/></method></interface><interface name="org.gtk.Application"><method name="CommandLine"><arg type="o" direction="in"/><arg type="aay" direction="in"/><arg type="a{sv}" direction="in"/><arg type="i" direction="out"/></method></interface><interface name="org.gtk.Actions"><method name="List"><arg type="as" direction="out"/></method><method name="Describe"><arg type="s" direction="in"/><arg type="(bgav)" direction="out"/></method><method name="DescribeAll"><arg type="a{s(bgav)}" direction="out"/></method><method name="Activate"><arg type="s" direction="in"/><arg type="av" direction="in"/><arg type="a{sv}" direction="in"/></method></interface></node>"#
}
