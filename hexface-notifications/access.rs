//! Notification-only AT-SPI application. Keep the independent accessibility
//! socket off both the window loop and the freedesktop notification bus.
//! The worker receives only visible text and revision-bound action handles.
use super::*;
use hex_toolkit::desktop_bus::{BusMessage, BusValue as B, DesktopBusConnection as Bus};
use std::sync::{Arc, Mutex};

const ROOT: &str = "/org/a11y/atspi/accessible/root";
const APP: &str = "org.a11y.atspi.Application";
const ACC: &str = "org.a11y.atspi.Accessible";
const ACT: &str = "org.a11y.atspi.Action";
const PROPS: &str = "org.freedesktop.DBus.Properties";
const REG: &str = "org.a11y.atspi.Registry";
const EVENT: &str = "org.a11y.atspi.Event.Object";
const MAX_NAME: usize = 128;
const MAX_DESCRIPTION: usize = 300;
const MAX_LABEL: usize = 80;

#[derive(Clone, PartialEq)]
pub(super) struct Alert {
    ticket: Ticket,
    name: String,
    description: String,
    actions: Vec<(String, Option<String>)>,
}
fn action_label(index: usize, key: &str, caption: &str) -> String {
    match (caption, key) {
        ("", "default") => "Open".into(),
        ("", _) => format!("Action {}", index + 1),
        _ => caption.chars().take(MAX_LABEL).collect(),
    }
}
impl Alert {
    /// The notice as a screen reader tells it, unless it is a silent one.
    pub fn new(live: &live::Live) -> Option<Self> {
        let [name, description] = live.words.as_ref()?;
        let named = live.actions.iter().enumerate();
        let mut actions: Vec<_> = named
            .map(|(i, (key, caption))| (action_label(i, key, caption), Some(key.clone())))
            .collect();
        actions.push(("Dismiss".into(), None));
        let short = |text: &str, most| text.chars().take(most).collect::<String>();
        Some(Self {
            ticket: live.ticket,
            name: match name.as_str() {
                "" => "Notification".into(),
                name => short(name, MAX_NAME),
            },
            description: short(&content::plain_text(description), MAX_DESCRIPTION),
            actions,
        })
    }
    fn path(&self) -> String {
        format!(
            "/org/a11y/atspi/accessible/n{}_{}",
            self.ticket.0, self.ticket.1
        )
    }
}
type Snapshot = Arc<Vec<Alert>>;
#[derive(Default)]
pub(super) struct Bridge {
    state: Arc<Mutex<Snapshot>>,
    started: Cell<bool>,
}
impl Bridge {
    pub fn update(&self, next: Vec<Alert>, send: &Sender<Command>) {
        if next.is_empty() && !self.started.get() {
            return;
        }
        if let Ok(mut current) = self.state.lock() {
            *current = Arc::new(next)
        }
        if !self.started.get() {
            let weak = Arc::downgrade(&self.state);
            let send = send.clone();
            let thread = std::thread::Builder::new()
                .name("notification-access".into())
                .spawn(move || {
                    let mut peer = None;
                    let mut retry = Instant::now();
                    loop {
                        let Some(snapshot) = weak
                            .upgrade()
                            .and_then(|s| s.lock().ok().map(|v| v.clone()))
                        else {
                            break;
                        };
                        if peer.is_none() && Instant::now() >= retry && !snapshot.is_empty() {
                            peer = Peer::open().ok();
                            retry = Instant::now() + Duration::from_secs(3);
                        }
                        if let Some(p) = &mut peer {
                            if p.poll(&weak, &send).is_err() {
                                peer = None
                            }
                        } else {
                            std::thread::sleep(Duration::from_millis(200));
                        }
                    }
                });
            self.started.set(thread.is_ok());
        }
    }
}
fn reference(owner: &str, path: &str) -> B {
    B::Struct(vec![B::String(owner.into()), B::ObjectPath(path.into())])
}
fn array(sig: &str, values: Vec<B>) -> B {
    B::Array {
        element_signature: sig.into(),
        values,
    }
}
fn strings(names: &[&str]) -> B {
    array(
        "s",
        names.iter().map(|s| B::String(s.to_string())).collect(),
    )
}
fn variant(v: B) -> B {
    B::Variant(Box::new(v))
}
fn string(s: &str) -> B {
    B::String(s.into())
}
fn address() -> Result<String> {
    if let Ok(a) = std::env::var("AT_SPI_BUS_ADDRESS")
        && !a.is_empty()
    {
        return Ok(a);
    }
    let mut session = Bus::connect_session()?;
    // Do not start an accessibility session when none was requested.
    let owner = session.get_name_owner("org.a11y.Bus")?;
    let reply = session.call(
        &owner,
        "/org/a11y/bus",
        "org.a11y.Bus",
        "GetAddress",
        vec![],
    )?;
    if let [B::String(a)] = reply.body.as_slice() {
        Ok(a.clone())
    } else {
        Err("Invalid accessibility bus".into())
    }
}
struct Peer {
    bus: Bus,
    parent: B,
    old: Snapshot,
    id: i32,
}
impl Peer {
    fn open() -> Result<Self> {
        let mut bus = Bus::connect_address(&address()?)?;
        let root = reference(bus.unique_name(), ROOT);
        let reply = bus.call(REG, ROOT, "org.a11y.atspi.Socket", "Embed", vec![root])?;
        let parent = reply.body.first().cloned().ok_or("No AT-SPI registry")?;
        Ok(Self {
            bus,
            parent,
            old: Default::default(),
            id: 0,
        })
    }
    fn event(&mut self, path: &str, member: &str, detail: &str, index: i32, data: B) {
        let _ = self.bus.signal(
            path,
            EVENT,
            member,
            vec![
                string(detail),
                B::I32(index),
                B::I32(0),
                variant(data),
                array("{sv}", vec![]),
            ],
        );
    }
    fn poll(
        &mut self,
        state: &std::sync::Weak<Mutex<Snapshot>>,
        send: &Sender<Command>,
    ) -> Result<()> {
        let message = self.bus.receive(Duration::from_millis(40))?;
        // Read after the blocking receive so a preference change or replacement
        // during the wait cannot serve a stale name or action.
        let items = state
            .upgrade()
            .and_then(|s| s.lock().ok().map(|v| v.clone()))
            .ok_or("notification host closed")?;
        if !Arc::ptr_eq(&self.old, &items) {
            let old = std::mem::replace(&mut self.old, items.clone());
            for (i, n) in old.iter().enumerate().rev() {
                if !items.iter().any(|item| item.ticket == n.ticket) {
                    self.event(
                        ROOT,
                        "ChildrenChanged",
                        "remove",
                        i as i32,
                        reference(self.bus.unique_name(), &n.path()),
                    )
                }
            }
            for (i, n) in items.iter().enumerate() {
                // An alert that lost its actions is not a new one.
                if !old.iter().any(|item| item.ticket == n.ticket) {
                    self.event(
                        ROOT,
                        "ChildrenChanged",
                        "add",
                        i as i32,
                        reference(self.bus.unique_name(), &n.path()),
                    );
                    let text = format!("{} {}", n.name, n.description);
                    self.event(&n.path(), "Announcement", "", 1, string(text.trim()));
                }
            }
        }
        if let Some(m) = message
            && m.kind == BusMessageKind::MethodCall
        {
            match self.answer(&m, send) {
                Some(body) => {
                    self.bus.reply(&m, body)?;
                }
                None => {
                    self.bus.reply_error(
                        &m,
                        "org.freedesktop.DBus.Error.UnknownMethod",
                        vec![string("Unknown notification object or operation")],
                    )?;
                }
            }
        }
        Ok(())
    }
    fn answer(&mut self, m: &BusMessage, send: &Sender<Command>) -> Option<Vec<B>> {
        let path = m.path.as_deref()?;
        let owner = self.bus.unique_name();
        let method = m.member.as_deref()?;
        let interface = m.interface.as_deref()?;
        if path == "/org/a11y/atspi/cache" && method == "GetItems" {
            // No remote caching of private text. Clients query the current revision.
            return Some(vec![array("((so)(so)(so)iiassusau)", vec![])]);
        }
        let index = if path == ROOT {
            None
        } else {
            Some(self.old.iter().position(|n| n.path() == path)?)
        };
        let alert = index.map(|i| &self.old[i]);
        let actions = alert.map(|n| n.actions.as_slice()).unwrap_or_default();
        let child = |i: usize| reference(owner, &self.old[i].path());
        let state = if alert.is_some() {
            (1 << 28) | (1 << 30) | (1 << 25)
        } else {
            0
        };
        let properties = |iface: &str| -> Option<Vec<(&str, B)>> {
            Some(match iface {
                ACC => vec![
                    (
                        "Name",
                        string(alert.map_or("Hexface Notifications", |n| n.name.as_str())),
                    ),
                    (
                        "Description",
                        string(alert.map_or("", |n| n.description.as_str())),
                    ),
                    (
                        "Parent",
                        if alert.is_some() {
                            reference(owner, ROOT)
                        } else {
                            self.parent.clone()
                        },
                    ),
                    (
                        "ChildCount",
                        B::I32(if alert.is_some() {
                            0
                        } else {
                            self.old.len() as i32
                        }),
                    ),
                    ("AccessibleId", string(path)),
                    ("Locale", string("C")),
                ],
                ACT if alert.is_some() => vec![("NActions", B::I32(actions.len() as i32))],
                APP if alert.is_none() => vec![
                    ("ToolkitName", string("HexTk")),
                    ("Version", string(env!("CARGO_PKG_VERSION"))),
                    ("AtspiVersion", string("2.1")),
                    ("Id", B::I32(self.id)),
                ],
                _ => return None,
            })
        };
        let action = |i: i32| actions.get(usize::try_from(i).ok()?);
        let result = match (interface, method, m.body.as_slice()) {
            (PROPS, "Get", [B::String(iface), B::String(name)]) => {
                variant(properties(iface)?.into_iter().find(|(k, _)| k == name)?.1)
            }
            (PROPS, "GetAll", [B::String(iface)]) => array(
                "{sv}",
                properties(iface)?
                    .into_iter()
                    .map(|(k, v)| B::DictEntry(Box::new(string(k)), Box::new(variant(v))))
                    .collect(),
            ),
            (PROPS, "Set", [B::String(iface), B::String(name), B::Variant(v)])
                if path == ROOT && iface == APP && name == "Id" =>
            {
                if let B::I32(id) = v.as_ref() {
                    self.id = *id
                }
                return Some(vec![]);
            }
            (ACC, "GetApplication", []) => reference(owner, ROOT),
            (ACC, "GetAttributes", []) => array("{ss}", vec![]),
            (ACC, "GetInterfaces", []) => strings(if alert.is_some() {
                &[ACC, ACT]
            } else {
                &[ACC, APP]
            }),
            (ACC, "GetChildren", []) => array(
                "(so)",
                if alert.is_some() {
                    vec![]
                } else {
                    (0..self.old.len()).map(child).collect()
                },
            ),
            (ACC, "GetChildAtIndex", [B::I32(i)])
                if path == ROOT && (*i as usize) < self.old.len() =>
            {
                child(*i as usize)
            }
            (ACC, "GetIndexInParent", []) => B::I32(index.map_or(-1, |n| n as i32)),
            (ACC, "GetRole", []) => B::U32(if alert.is_some() { 101 } else { 75 }),
            (ACC, "GetRoleName" | "GetLocalizedRoleName", []) => string(if alert.is_some() {
                "notification"
            } else {
                "application"
            }),
            (ACC, "GetState", []) => {
                array("u", vec![B::U32(state | (1 << 8) | (1 << 24)), B::U32(0)])
            }
            (ACC, "GetRelationSet", []) => array("(ua(so))", vec![]),
            (ACT, "GetActions", []) => array(
                "(sss)",
                actions
                    .iter()
                    .map(|(label, _)| B::Struct(vec![string(label), string(label), string("")]))
                    .collect(),
            ),
            (ACT, "GetName" | "GetLocalizedName" | "GetDescription", [B::I32(i)]) => {
                string(&action(*i)?.0)
            }
            (ACT, "GetKeyBinding", [B::I32(_)]) => string(""),
            (ACT, "DoAction", [B::I32(i)]) => {
                let t = alert?.ticket;
                B::Bool(
                    send.send(match &action(*i)?.1 {
                        Some(key) => Command::Action(t, key.clone()),
                        None => Command::Dismiss(t),
                    })
                    .is_ok(),
                )
            }
            _ => return None,
        };
        Some(vec![result])
    }
}
