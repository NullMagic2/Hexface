//! Xfce, freedesktop PowerManagement and inhibition contracts.
//! Hexface controls are separate from the original wire API.
use super::*;

const STATUS: &str = "org.hexface.Power.Status";
const INTROSPECT: &str = "org.freedesktop.DBus.Introspectable";
const PEER: &str = "org.freedesktop.DBus.Peer";
const METHODS: [&[(&str, &str, &str)]; 4] = [
    &[
        ("Quit", "", ""),
        ("Restart", "", ""),
        ("GetConfig", "", "a{ss}"),
        ("GetInfo", "", "sss"),
    ],
    &[
        ("Shutdown", "", ""),
        ("Reboot", "", ""),
        ("Hibernate", "", ""),
        ("Suspend", "", ""),
        ("HybridSleep", "", ""),
        ("CanShutdown", "", "b"),
        ("CanReboot", "", "b"),
        ("CanHibernate", "", "b"),
        ("CanSuspend", "", "b"),
        ("CanHybridSleep", "", "b"),
        ("GetOnBattery", "", "b"),
        ("GetLowBattery", "", "b"),
    ],
    &[
        ("Inhibit", "ss", "u"),
        ("UnInhibit", "u", ""),
        ("HasInhibit", "", "b"),
        ("GetInhibitors", "", "as"),
    ],
    &[
        ("GetDevices", "", "aa{sv}"),
        ("GetPolicy", "", "a{sv}"),
        ("GetControls", "", "a{sv}"),
        ("SetPresentation", "b", ""),
        ("SetBrightness", "u", "i"),
        ("StepBrightness", "s", "i"),
    ],
];
const SIGNALS: [&[&str]; 4] = [
    &[],
    &["OnBatteryChanged", "LowBatteryChanged"],
    &["HasInhibitChanged"],
    &[],
];

fn describe(path: usize) -> String {
    let mut xml = format!(
        r#"<node><interface name="{INTROSPECT}"><method name="Introspect"><arg type="s" direction="out"/></method></interface><interface name="{PEER}"><method name="Ping"/></interface>"#
    );
    for i in [path, 3] {
        if i == 3 && path != 0 {
            continue;
        }
        let iface = POWER.endpoints.get(i).map_or(STATUS, |ep| ep.interface);
        xml.push_str(&format!("<interface name=\"{iface}\">"));
        for (name, input, output) in METHODS[i] {
            xml.push_str(&format!("<method name=\"{name}\">"));
            for (dir, sig) in [("in", *input), ("out", *output)] {
                if sig.is_empty() {
                    continue;
                }
                let args = if sig.starts_with('a') {
                    vec![sig.to_owned()]
                } else {
                    sig.chars().map(|c| c.to_string()).collect()
                };
                for arg in args {
                    xml.push_str(&format!("<arg type=\"{arg}\" direction=\"{dir}\"/>"))
                }
            }
            xml.push_str("</method>");
        }
        for name in SIGNALS[i] {
            xml.push_str(&format!(
                "<signal name=\"{name}\"><arg type=\"b\"/></signal>"
            ))
        }
        xml.push_str("</interface>");
    }
    if path == 1 {
        xml.push_str("<node name=\"Inhibit\"/>")
    }
    xml.push_str("</node>");
    xml
}

#[derive(Default)]
pub struct Inhibitors {
    next: u32,
    entries: BTreeMap<u32, (String, String)>,
}
impl Inhibitors {
    pub fn active(&self) -> bool {
        !self.entries.is_empty()
    }
    fn acquire(&mut self, sender: &str, app: &str) -> io::Result<u32> {
        if app.len() > 1024 || self.entries.len() >= 1024 {
            return Err(io::Error::other("inhibitor limit"));
        }
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| io::Error::other("cookie limit"))?;
        self.entries.insert(self.next, (sender.into(), app.into()));
        Ok(self.next)
    }
    fn release(&mut self, sender: &str, cookie: u32) -> io::Result<()> {
        if !self
            .entries
            .get(&cookie)
            .is_some_and(|(owner, _)| owner == sender)
        {
            return Err(invalid("unknown or foreign cookie"));
        }
        self.entries.remove(&cookie);
        Ok(())
    }
    fn changed(&self, bus: &mut Bus) -> io::Result<()> {
        let ep = POWER.endpoints[2];
        bus.signal(
            ep.path,
            ep.interface,
            "HasInhibitChanged",
            vec![B::Bool(!self.entries.is_empty())],
        )
        .map_err(other)?;
        Ok(())
    }
    pub fn lost(&mut self, bus: &mut Bus, sender: &str) -> io::Result<()> {
        let active = !self.entries.is_empty();
        self.entries.retain(|_, (owner, _)| owner != sender);
        if active && self.entries.is_empty() {
            self.changed(bus)?
        }
        Ok(())
    }
}

impl Manager {
    fn config(&mut self) -> B {
        let mut items = Vec::new();
        let mut add = |key: &str, value: bool| {
            items.push(entry(key, text(if value { "TRUE" } else { "FALSE" })))
        };
        for (name, value) in [
            "power-button",
            "sleep-button",
            "hibernate-button",
            "battery-button",
        ]
        .into_iter()
        .zip(self.controls.buttons)
        {
            add(name, value)
        }
        add("has-brightness", self.controls.lights.available());
        add("has-lid", self.inventory.lid);
        add(
            "has-battery",
            self.inventory.devices.values().any(Device::system),
        );
        for (key, op) in [
            ("suspend", Op::Suspend),
            ("hibernate", Op::Hibernate),
            ("hybrid-sleep", Op::HybridSleep),
            ("shutdown", Op::Shutdown),
        ] {
            let (supported, allowed) =
                policy::capability(&mut self.session, self.system.as_mut(), op);
            add(
                &format!("can-{key}"),
                if op == Op::Shutdown {
                    allowed
                } else {
                    supported
                },
            );
            if op != Op::Shutdown {
                add(&format!("auth-{key}"), allowed)
            }
        }
        list("{ss}", items)
    }
    fn status(&self) -> B {
        let p = &self.policy;
        fields([
            (
                "DisplayDevice",
                self.inventory
                    .display
                    .as_ref()
                    .map(Device::export)
                    .unwrap_or_else(|| fields([])),
            ),
            (
                "Profiles",
                list("s", self.profiles.choices.iter().map(|s| text(s)).collect()),
            ),
            ("Available", B::Bool(self.inventory.owner.is_some())),
            ("SettingsCurrent", B::Bool(self.valid)),
            ("OnBattery", B::Bool(self.inventory.battery)),
            ("LowBattery", B::Bool(self.low)),
            ("CriticalLevel", B::U32(p.threshold)),
            (
                "CriticalAction",
                text(p.action.map_or("Ask", policy::method)),
            ),
            ("Notifications", B::Bool(p.notify)),
            ("Presentation", B::Bool(p.presentation)),
            ("PowerLock", B::Bool(p.lock.power)),
            ("SaverLock", B::Bool(p.lock.screensaver)),
            (
                "ActiveProfile",
                text(self.profiles.active.as_deref().unwrap_or("")),
            ),
            (
                "PreferredProfile",
                text(if self.inventory.battery {
                    &p.battery
                } else {
                    &p.ac
                }),
            ),
        ])
    }
    fn execute(
        &mut self,
        index: usize,
        member: &str,
        sender: &str,
        body: &[B],
    ) -> io::Result<Vec<B>> {
        let mut reply = vec![];
        match (index, member, body) {
            (0, "GetInfo", []) => {
                reply = vec![
                    text("hex-power_management"),
                    text(env!("CARGO_PKG_VERSION")),
                    text("Hexface"),
                ]
            }
            (0, "GetConfig", []) => reply.push(self.config()),
            (0, "Quit", []) => self.exit = Some(Exit::Quit),
            (0, "Restart", []) => self.exit = Some(Exit::Restart),
            (1, "GetOnBattery", []) => reply.push(B::Bool(self.inventory.battery)),
            (1, "GetLowBattery", []) => reply.push(B::Bool(self.low)),
            (1, method, []) => {
                let query = method.strip_prefix("Can");
                let op = policy::ACTIONS
                    .iter()
                    .find(|(name, _)| *name == query.unwrap_or(method))
                    .ok_or_else(|| invalid("unknown action"))?
                    .1;
                if query.is_some() {
                    reply.push(B::Bool(
                        policy::capability(&mut self.session, self.system.as_mut(), op).1,
                    ))
                } else {
                    let bus = self
                        .system
                        .as_mut()
                        .ok_or_else(|| io::Error::other("no system connection"))?;
                    policy::dispatch(&mut self.session, bus, op, |_| Ok(()))?;
                }
            }
            (2, "Inhibit", [B::String(app), B::String(_)]) => {
                let id = self.inhibitors.acquire(sender, app)?;
                if self.inhibitors.entries.len() == 1 {
                    self.inhibitors.changed(&mut self.session)?
                }
                reply.push(B::U32(id))
            }
            (2, "UnInhibit", [B::U32(id)]) => {
                self.inhibitors.release(sender, *id)?;
                if self.inhibitors.entries.is_empty() {
                    self.inhibitors.changed(&mut self.session)?
                }
            }
            (2, "HasInhibit", []) => reply.push(B::Bool(!self.inhibitors.entries.is_empty())),
            (2, "GetInhibitors", []) => reply.push(list(
                "s",
                self.inhibitors
                    .entries
                    .values()
                    .map(|(_, name)| text(name))
                    .collect(),
            )),
            (3, "GetDevices", []) => reply.push(list(
                "a{sv}",
                self.inventory
                    .devices
                    .values()
                    .map(Device::export)
                    .collect(),
            )),
            (3, "SetPresentation", [B::Bool(value)]) => {
                let mut channel = hexface_core::config::XfconfChannel::connect_address(
                    &self.address,
                    POWER.channel,
                )
                .map_err(other)?;
                channel
                    .set(
                        "/xfce4-power-manager/presentation-mode",
                        XfconfValue::Bool(*value),
                    )
                    .map_err(other)?;
                self.configuration();
                if !self.valid || self.policy.presentation != *value {
                    return Err(other("presentation mode not applied"));
                }
            }
            (3, "GetControls", []) => reply.push(self.controls.status()),
            (3, "SetBrightness", [B::U32(level)]) => {
                if !self.valid || !self.controls.active {
                    return Err(other("inactive brightness policy"));
                }
                reply.push(B::I32(self.controls.lights.absolute(
                    self.system.as_mut(),
                    &self.policy.display,
                    *level,
                )?))
            }
            (3, "StepBrightness", [B::String(action)]) => {
                reply.push(B::I32(self.step(action, false)?))
            }
            (3, "GetPolicy", []) => reply.push(self.status()),
            _ => return Err(invalid("method arguments")),
        }
        Ok(reply)
    }
    pub fn handle(&mut self, msg: &BusMessage) -> io::Result<()> {
        let no_reply = msg.flags & 1 != 0;
        let Some(sender) = msg.sender.as_deref().filter(|id| id.starts_with(':')) else {
            return Ok(());
        };
        let fail = |bus: &mut Bus, name: &str, reason: &str| -> io::Result<()> {
            if !no_reply {
                bus.reply_error(
                    msg,
                    &format!("org.freedesktop.DBus.Error.{name}"),
                    vec![text(reason)],
                )
                .map_err(other)?;
            }
            Ok(())
        };
        let Some(path) = POWER
            .endpoints
            .iter()
            .position(|ep| Some(ep.path) == msg.path.as_deref())
        else {
            return fail(&mut self.session, "UnknownObject", "power object path");
        };
        let interface = msg.interface.as_deref().unwrap_or("");
        let member = msg.member.as_deref().unwrap_or("");
        let reply = match (interface, member) {
            (INTROSPECT, "Introspect") if msg.body.is_empty() => vec![text(&describe(path))],
            (PEER, "Ping") if msg.body.is_empty() => vec![],
            _ => {
                let index = if path == 0 && interface == STATUS {
                    3
                } else if interface.is_empty() || interface == POWER.endpoints[path].interface {
                    path
                } else {
                    return fail(&mut self.session, "UnknownInterface", "power interface");
                };
                let Some((_, signature, _)) =
                    METHODS[index].iter().find(|(name, _, _)| *name == member)
                else {
                    return fail(&mut self.session, "UnknownMethod", "power method");
                };
                if msg.body_signature().map_err(other)? != *signature {
                    return fail(&mut self.session, "InvalidArgs", "wrong signature");
                }
                match self.execute(index, member, sender, &msg.body) {
                    Ok(body) => body,
                    Err(e) => {
                        return fail(
                            &mut self.session,
                            match e.kind() {
                                io::ErrorKind::PermissionDenied => "AccessDenied",
                                io::ErrorKind::InvalidData if index == 2 => "InvalidArgs",
                                _ => "Failed",
                            },
                            &e.to_string(),
                        );
                    }
                }
            }
        };
        if !no_reply {
            self.session.reply(msg, reply).map_err(other)?;
        }
        Ok(())
    }
}
