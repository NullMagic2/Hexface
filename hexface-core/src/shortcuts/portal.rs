//! GlobalShortcuts portal client for a Wayland session. Each generation uses
//! a private bus connection and a new portal session. Only approved IDs can fire.
use super::*;
use hextk::desktop_bus::{
    BusMessage, BusMessageKind as Kind, BusValue as B, DesktopBusConnection as Bus,
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::Duration,
};
const DEST: &str = "org.freedesktop.portal.Desktop";
const ROOT: &str = "/org/freedesktop/portal/desktop";
const API: &str = "org.freedesktop.portal.GlobalShortcuts";
const REQUEST: &str = "org.freedesktop.portal.Request";
const SESSION: &str = "org.freedesktop.portal.Session";

fn options(items: &[(&str, &str)]) -> B {
    B::Array {
        element_signature: "{sv}".into(),
        values: items
            .iter()
            .map(|(k, v)| {
                B::DictEntry(
                    Box::new(B::String((*k).into())),
                    Box::new(B::Variant(Box::new(B::String((*v).into())))),
                )
            })
            .collect(),
    }
}
fn field<'a>(options: &'a B, key: &str) -> Option<&'a B> {
    let B::Array { values, .. } = options else {
        return None;
    };
    values.iter().find_map(|item| {
        let B::DictEntry(k, v) = item else {
            return None;
        };
        if !matches!(&**k,B::String(s) if s==key) {
            return None;
        }
        let B::Variant(inner) = &**v else { return None };
        Some(inner.as_ref())
    })
}
pub fn trigger(text: &str) -> io::Result<String> {
    use hextk::accelerator::*;
    let key = accelerator(text)?;
    let mut bits = key.modifiers;
    let mut result = String::new();
    for (flag, name) in [
        (ACCEL_CONTROL, "CTRL+"),
        (ACCEL_ALT, "ALT+"),
        (ACCEL_SHIFT, "SHIFT+"),
        (ACCEL_SUPER, "LOGO+"),
    ] {
        if bits & flag != 0 {
            bits &= !flag;
            result.push_str(name);
        }
    }
    if bits != 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "No portable mapping for these modifiers",
        ));
    }
    let symbol = hextk::keysym::keyval_name(key.keyval).ok_or_else(|| bad("Unknown key"))?;
    if (0x1008ff00..=0x1008ffff).contains(&key.keyval) && !symbol.starts_with("XF86") {
        result.push_str("XF86")
    }
    result.push_str(&symbol);
    Ok(result)
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum Status {
    Creating,
    Requesting,
    Active,
    Denied,
    Closed,
}
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Activation {
    pub binding: Binding,
    pub token: Option<String>,
}
pub struct Portal {
    bus: Bus,
    owner: String,
    session: Option<String>,
    request: String,
    status: Status,
    requested: BTreeMap<String, Binding>,
    granted: BTreeMap<String, String>,
    parent: String,
}
fn handle(reply: &BusMessage) -> io::Result<String> {
    match reply.body.as_slice() {
        [B::ObjectPath(path)] if path.starts_with(&format!("{ROOT}/request/")) => Ok(path.clone()),
        _ => Err(bad("Invalid shortcut request handle")),
    }
}
impl Portal {
    /// Start only on user or session request. An absent portal is explicit and
    /// never causes an XWayland fallback. Pump poll() on a worker while active.
    pub fn begin(provider: &Provider, parent: &str) -> io::Result<Self> {
        let mut bus = Bus::connect_session().map_err(io::Error::other)?;
        for iface in [REQUEST, API, SESSION] {
            bus.add_match(&format!(
                "type='signal',sender='{DEST}',interface='{iface}'"
            ))
            .map_err(bad)?;
        }
        bus.add_match(&format!("type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{DEST}'")).map_err(bad)?;
        let mut requested = BTreeMap::new();
        for (key, b) in &provider.bindings {
            let mut hash = DefaultHasher::new();
            (key, &b.action).hash(&mut hash);
            let id = format!("hexface-{:016x}", hash.finish());
            if requested.insert(id, b.clone()).is_some() {
                return Err(bad("Duplicate portal shortcut identifier"));
            }
        }
        let reply = bus
            .call(
                DEST,
                ROOT,
                API,
                "CreateSession",
                vec![options(&[
                    ("handle_token", "hexface_create"),
                    ("session_handle_token", "hexface_keys"),
                ])],
            )
            .map_err(|e| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("Global shortcuts unavailable through the desktop portal: {e}"),
                )
            })?;
        let request = handle(&reply)?;
        let owner = bus.get_name_owner(DEST).map_err(bad)?;
        if reply.sender.as_deref() != Some(&owner) {
            return Err(bad("Shortcut portal changed owner"));
        }
        Ok(Self {
            bus,
            session: None,
            owner,
            request,
            status: Status::Creating,
            requested,
            granted: BTreeMap::new(),
            parent: parent.into(),
        })
    }
    pub fn status(&self) -> &Status {
        &self.status
    }
    pub fn grants(&self) -> &BTreeMap<String, String> {
        &self.granted
    }
    fn bind(&mut self, path: &str) -> io::Result<()> {
        if !path.starts_with(&format!("{ROOT}/session/")) {
            return Err(bad("Invalid shortcut session handle"));
        }
        self.session = Some(path.into());
        let mut values = vec![];
        for (id, b) in &self.requested {
            let preferred = trigger(&b.accelerator).ok();
            let mut fields = vec![("description", b.action.as_str())];
            if let Some(ref name) = preferred {
                fields.push(("preferred_trigger", name.as_str()));
            }
            values.push(B::Struct(vec![B::String(id.clone()), options(&fields)]));
        }
        let reply = self
            .bus
            .call(
                &self.owner,
                ROOT,
                API,
                "BindShortcuts",
                vec![
                    B::ObjectPath(path.into()),
                    B::Array {
                        element_signature: "(sa{sv})".into(),
                        values,
                    },
                    B::String(self.parent.clone()),
                    options(&[("handle_token", "hexface_bind")]),
                ],
            )
            .map_err(bad)?;
        self.request = handle(&reply)?;
        self.status = Status::Requesting;
        Ok(())
    }
    fn grants_changed(&mut self, list: &B) -> io::Result<()> {
        self.granted.clear();
        let B::Array {
            element_signature,
            values,
        } = list
        else {
            return Err(bad("Invalid portal grants"));
        };
        if element_signature != "(sa{sv})" {
            return Err(bad("Invalid shortcut type"));
        }
        let mut grants = BTreeMap::new();
        for value in values {
            let B::Struct(parts) = value else {
                return Err(bad("Invalid grant"));
            };
            let [B::String(id), dict] = parts.as_slice() else {
                return Err(bad("Invalid shortcut ID"));
            };
            if !self.requested.contains_key(id) {
                continue;
            }
            let label = match field(dict, "trigger_description") {
                Some(B::String(s)) => s.clone(),
                _ => String::new(),
            };
            grants.insert(id.clone(), label);
        }
        self.granted = grants;
        self.status = Status::Active;
        Ok(())
    }
    pub fn poll(&mut self, timeout: Duration) -> io::Result<Option<Activation>> {
        if matches!(self.status, Status::Closed | Status::Denied) {
            return Ok(None);
        }
        let Some(m) = self.bus.receive(timeout).map_err(io::Error::other)? else {
            return Ok(None);
        };
        if m.kind != Kind::Signal {
            return Ok(None);
        }
        if m.sender.as_deref() == Some("org.freedesktop.DBus")
            && m.member.as_deref() == Some("NameOwnerChanged")
            && matches!(m.body.as_slice(),[B::String(name),B::String(old),_] if name==DEST&&old==&self.owner)
        {
            self.status = Status::Closed;
            self.granted.clear();
            return Ok(None);
        }
        if m.sender.as_deref() != Some(self.owner.as_str()) {
            return Ok(None);
        }
        let path = m.path.as_deref().unwrap_or_default();
        match (
            m.interface.as_deref(),
            m.member.as_deref(),
            m.body.as_slice(),
        ) {
            (Some(REQUEST), Some("Response"), [B::U32(code), results])
                if path == self.request
                    && matches!(self.status, Status::Creating | Status::Requesting) =>
            {
                self.request.clear();
                if *code != 0 {
                    self.status = Status::Denied;
                    return Ok(None);
                }
                if self.status == Status::Creating {
                    let Some(B::String(handle)) = field(results, "session_handle") else {
                        return Err(bad("Missing portal session"));
                    };
                    self.bind(handle)?;
                } else {
                    self.grants_changed(
                        field(results, "shortcuts")
                            .ok_or_else(|| bad("Missing shortcut grants"))?,
                    )?;
                }
            }
            (Some(SESSION), Some("Closed"), _) if self.session.as_deref() == Some(path) => {
                self.status = Status::Closed;
                self.granted.clear();
            }
            (Some(API), Some("ShortcutsChanged"), [B::ObjectPath(session), list])
                if path == ROOT
                    && self.session.as_ref() == Some(session)
                    && self.status == Status::Active =>
            {
                self.grants_changed(list)?
            }
            (
                Some(API),
                Some("Activated"),
                [B::ObjectPath(session), B::String(id), B::U64(_), dict],
            ) if path == ROOT
                && self.session.as_ref() == Some(session)
                && self.status == Status::Active
                && self.granted.contains_key(id) =>
            {
                let token = match field(dict, "activation_token") {
                    Some(B::String(s)) => Some(s.clone()),
                    _ => None,
                };
                return Ok(Some(Activation {
                    binding: self.requested[id].clone(),
                    token,
                }));
            }
            _ => (),
        }
        Ok(None)
    }
}
impl Drop for Portal {
    fn drop(&mut self) {
        for (path, iface) in [
            (Some(&self.request), REQUEST),
            (self.session.as_ref(), SESSION),
        ] {
            if let Some(path) = path.filter(|s| !s.is_empty()) {
                let mut m = BusMessage::new(Kind::MethodCall, vec![]);
                m.flags = 1;
                m.destination = Some(self.owner.clone());
                m.path = Some(path.clone());
                m.interface = Some(iface.into());
                m.member = Some("Close".into());
                let _ = self.bus.send(m);
            }
        }
    }
}
