//! Shared shortcut channel. Readers validate an entire provider before replacing
//! its last good generation. Writers work on one reviewed set of paths at a time.
mod features;
pub use features::WM_FEATURES;
mod editor;
pub mod x11;
pub use editor::*;
pub mod capture;
pub mod portal;

use crate::config::{Key, Scope, Setting, XfconfChannel, XfconfValue as V};
use hextk::accelerator::{ACCEL_RELEASE, AcceleratorKey, AcceleratorPolicy};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

pub const CHANNEL: &str = "xfce4-keyboard-shortcuts";
pub const COMMANDS: &str = "commands";
pub const WM: &str = "xfwm4";
const PROVIDERS: &str = "/providers";
pub type Properties = BTreeMap<String, V>;
fn bad(s: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s.to_string())
}
fn provider_name(name: &str) -> io::Result<()> {
    if name.contains('/') || name == "providers" {
        return Err(bad("Invalid shortcut provider"));
    }
    Key::new(
        CHANNEL,
        &format!("/{name}/custom/override"),
        Scope::Property,
    )
    .map_err(|_| bad("Invalid shortcut provider"))?;
    Ok(())
}
pub fn providers(values: &Properties) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    if let Some(value) = values.get(PROVIDERS) {
        for name in
            Vec::<String>::decode(value).ok_or_else(|| bad("Invalid shortcut provider list"))?
        {
            provider_name(&name)?;
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    // Older profiles can have bindings without an explicit provider list.
    if values.contains_key(PROVIDERS) {
        return Ok(names);
    }
    for name in [COMMANDS, WM] {
        if !names.iter().any(|n| n == name)
            && values.keys().any(|k| k.starts_with(&format!("/{name}/")))
        {
            names.push(name.into());
        }
    }
    Ok(names)
}
pub fn accelerator(text: &str) -> io::Result<AcceleratorKey> {
    if text.len() > 256 || text.contains('/') || text.contains('\0') {
        return Err(bad("Invalid shortcut name"));
    }
    let key = AcceleratorPolicy::default()
        .parse(text)
        .map_err(|_| bad(format!("Invalid shortcut {text}")))?;
    if key.keyval == 0
        || key.modifiers & ACCEL_RELEASE != 0
        || matches!(key.keyval, 0xffe1..=0xffee | 0xff7f | 0xfe03)
    {
        return Err(bad("Expected a press with a non-modifier key"));
    }
    Ok(key)
}
pub fn canonical(text: &str) -> io::Result<String> {
    Ok(AcceleratorPolicy::default().name(accelerator(text)?))
}
pub fn command_argv(command: &str) -> io::Result<Vec<String>> {
    if command.len() > 16384 || command.contains('\0') {
        return Err(bad("Shortcut command limit"));
    }
    let argv = crate::utils::desktop::parse_arguments(command, None)?;
    if argv.len() > 1024 || argv.first().is_none_or(String::is_empty) {
        return Err(bad("Invalid shortcut executable"));
    }
    Ok(argv)
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub accelerator: String,
    pub action: String,
    pub startup_notify: bool,
}
impl Binding {
    pub fn label(&self, provider: &str) -> &str {
        if provider == WM {
            if let Some((_, label)) = WM_FEATURES.iter().find(|(id, _)| *id == self.action) {
                return label;
            }
        }
        &self.action
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Provider {
    pub custom: bool,
    pub has_defaults: bool,
    /// Indexed by canonical spelling. Keep the stored spelling for edits and ModN handling.
    pub bindings: BTreeMap<String, Binding>,
}
impl Provider {
    /// An explicit removal releases grants without erasing the saved profile.
    pub fn active(values: &Properties, name: &str) -> io::Result<Self> {
        if values.contains_key(PROVIDERS) && !providers(values)?.iter().any(|p| p == name) {
            return Ok(Self {
                custom: true,
                ..Self::default()
            });
        }
        Self::read(values, name)
    }
    pub fn read(values: &Properties, name: &str) -> io::Result<Self> {
        provider_name(name)?;
        let custom = format!("/{name}/custom/");
        let defaults = format!("/{name}/default/");
        let active = match values.get(&format!("{custom}override")) {
            Some(V::Bool(b)) => *b,
            None => values.keys().any(|k| {
                k.strip_prefix(&custom)
                    .is_some_and(|s| !s.is_empty() && !s.contains('/'))
            }),
            _ => return Err(bad("Shortcut override requires a boolean")),
        };
        let prefix = if active { &custom } else { &defaults };
        let mut bindings = BTreeMap::new();
        for (path, value) in values {
            let Some(text) = path.strip_prefix(prefix) else {
                continue;
            };
            if text == "override" || text.contains('/') {
                continue;
            }
            let V::String(action) = value else {
                return Err(bad("Expected a shortcut action string"));
            };
            if action.is_empty() {
                continue;
            }
            if name == COMMANDS {
                command_argv(action)?;
            }
            if action.contains('\0') || action.len() > 16384 {
                return Err(bad("Invalid shortcut action"));
            }
            let key = canonical(text)?;
            let startup_notify = match values.get(&format!("{path}/startup-notify")) {
                None => false,
                Some(V::Bool(b)) => *b,
                _ => return Err(bad("Invalid startup notification flag")),
            };
            if bindings
                .insert(
                    key,
                    Binding {
                        accelerator: text.into(),
                        action: action.clone(),
                        startup_notify,
                    },
                )
                .is_some()
            {
                return Err(bad("Duplicate accelerator"));
            }
            if bindings.len() > 256 {
                return Err(bad("Shortcut count limit"));
            }
        }
        Ok(Self {
            custom: active,
            has_defaults: values.keys().any(|k| k.starts_with(&defaults)),
            bindings,
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub provider: String,
    pub key: String,
    pub before: Option<Binding>,
    pub after: Option<Binding>,
}
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub revision: u64,
    pub providers: BTreeMap<String, Provider>,
}
impl Snapshot {
    pub fn update(&mut self, values: &Properties) -> io::Result<Vec<Change>> {
        let mut next = BTreeMap::new();
        for name in providers(values)? {
            next.insert(name.clone(), Provider::read(values, &name)?);
        }
        if self.providers == next {
            return Ok(vec![]);
        }
        let mut changes = vec![];
        for name in self
            .providers
            .keys()
            .chain(next.keys())
            .collect::<BTreeSet<_>>()
        {
            let old = self.providers.get(name);
            let new = next.get(name);
            let keys = old
                .into_iter()
                .chain(new)
                .flat_map(|p| p.bindings.keys())
                .collect::<BTreeSet<_>>();
            for key in keys {
                let before = old.and_then(|p| p.bindings.get(key)).cloned();
                let after = new.and_then(|p| p.bindings.get(key)).cloned();
                if before != after {
                    changes.push(Change {
                        provider: name.clone(),
                        key: key.clone(),
                        before,
                        after,
                    });
                }
            }
        }
        self.providers = next;
        self.revision += 1;
        Ok(changes)
    }
}
pub struct Registry {
    channel: XfconfChannel,
    snapshot: Snapshot,
}
impl Registry {
    pub fn session() -> io::Result<Self> {
        Self::open(XfconfChannel::connect_session(CHANNEL).map_err(bad)?)
    }
    pub fn at(address: &str) -> io::Result<Self> {
        Self::open(XfconfChannel::connect_address(address, CHANNEL).map_err(bad)?)
    }
    fn open(channel: XfconfChannel) -> io::Result<Self> {
        let mut this = Self {
            channel,
            snapshot: Snapshot::default(),
        };
        this.refresh()?;
        Ok(this)
    }
    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }
    fn drain(&mut self) -> io::Result<()> {
        // Each write can queue a notification while the method reply is pending.
        // Drain bounded bursts before the next snapshot, including our own writes.
        for _ in 0..64 {
            if self
                .channel
                .poll(std::time::Duration::ZERO)
                .map_err(bad)?
                .is_none()
            {
                break;
            }
        }
        Ok(())
    }
    pub fn refresh(&mut self) -> io::Result<Vec<Change>> {
        self.drain()?;
        self.channel.refresh().map_err(bad)?;
        self.snapshot.update(self.channel.cached_properties())
    }
    /// Wait for external notification, then coalesce metadata and action into one diff.
    pub fn poll(&mut self, timeout: std::time::Duration) -> io::Result<Vec<Change>> {
        self.channel.poll(timeout).map_err(bad)?;
        self.refresh()
    }
}
