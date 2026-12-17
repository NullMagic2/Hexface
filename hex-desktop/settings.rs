//! Module: hexface.hex_desktop.settings
//! Purpose: Preserve the typed xfce4-desktop channel, locks and bounded source migrations.
//! Created: 2026-12-09
//! Architecture: A worker owns the existing Rust Xfconf transport over installed SDK D-Bus.
//! Defaults never become implicit writes. Cooperative compare/recheck and readback protect
//! user edits; Xfconf has no multi-property transaction or compare-and-swap primitive.
use super::Result;
use crate::xfconf::{XfconfChannel, XfconfValue as V};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
pub const CHANNEL: &str = "xfce4-desktop";
const MAX_PROPERTIES: usize = 4096;
const MAX_MIGRATIONS: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorName {
    pub screen: u32,
    pub index: usize,
    pub connector: String,
    pub model: Option<String>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Observation {
    pub value: V,
    pub explicit: bool,
    pub locked: bool,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub owner: String,
    pub values: BTreeMap<String, Observation>,
    pub raw_values: BTreeMap<String, V>,
    pub unsupported: Vec<String>,
    pub errors: Vec<String>,
}
pub fn json_value(value: &V) -> Value {
    match value {
        V::Bool(v) => json!(v),
        V::String(v) => json!(v),
        V::Double(v) => json!(v),
        V::Byte(v) => json!(v),
        V::I16(v) => json!(v),
        V::U16(v) => json!(v),
        V::I32(v) => json!(v),
        V::U32(v) => json!(v),
        V::I64(v) => json!(v),
        V::U64(v) => json!(v),
        V::Array(values) => Value::Array(values.iter().map(json_value).collect()),
    }
}
pub fn value_type(value: &V) -> &'static str {
    match value {
        V::Bool(_) => "bool",
        V::String(_) => "string",
        V::Double(_) => "double",
        V::Byte(_) => "byte",
        V::I16(_) => "int16",
        V::U16(_) => "uint16",
        V::I32(_) => "int",
        V::U32(_) => "uint",
        V::I64(_) => "int64",
        V::U64(_) => "uint64",
        V::Array(_) => "array",
    }
}
impl Snapshot {
    pub fn explicit(&self, property: &str) -> Option<&V> {
        self.values
            .get(property)
            .filter(|v| v.explicit)
            .map(|v| &v.value)
    }
    pub fn status(&self) -> Value {
        json!({"channel":CHANNEL,"owner":self.owner,"properties":self.values.iter().map(|(key,value)|
            (key.clone(),json!({"value":json_value(&value.value),"type":value_type(&value.value),"default":!value.explicit,"locked":value.locked}))).collect::<BTreeMap<_,_>>(),
            "unsupported_properties":self.unsupported,"errors":self.errors,"delegate_or_unset_defaults":delegated_schema().keys().collect::<Vec<_>>(),
            "consumer_scope":"Typed storage/defaults/locks cover the source schema. Delegate/optional defaults are left unset unless explicitly configured, rather than inventing a libxfce4windowing default. Native menu visibility, file-icon appearance and current wallpaper consume explicit values now; wallpaper catalog/random/scheduling and spanning now have native consumers; device, file-action and menu-tree policy remain separate."})
    }
}

#[derive(Clone, Debug)]
pub struct Spec {
    pub default: V,
    pub minimum: f64,
    pub maximum: f64,
    pub unsigned_enum: bool,
}
impl Spec {
    pub fn validate(&self, value: &V) -> Result<()> {
        value.validate()?;
        let valid = match (&self.default, value) {
            (V::Bool(_), V::Bool(_)) => true,
            (V::I32(_), V::U32(v)) if self.unsigned_enum => {
                (*v as f64) >= self.minimum && (*v as f64) <= self.maximum
            }
            (V::I32(_), V::I32(v)) => (*v as f64) >= self.minimum && (*v as f64) <= self.maximum,
            (V::U32(_), V::U32(v)) => (*v as f64) >= self.minimum && (*v as f64) <= self.maximum,
            (V::Double(_), V::Double(v)) => *v >= self.minimum && *v <= self.maximum,
            (V::String(_), V::String(v)) => v.len() <= 4096 && !v.chars().any(char::is_control),
            (V::Array(_), V::Array(values)) => {
                values.len() == 4
                    && values
                        .iter()
                        .all(|v| matches!(v,V::Double(n)if (0.0..=1.0).contains(n)))
            }
            _ => false,
        };
        if !valid {
            return Err("Property has an invalid source type, enum or range".into());
        }
        Ok(())
    }
}
fn spec(default: V, minimum: f64, maximum: f64) -> Spec {
    Spec {
        default,
        minimum,
        maximum,
        unsigned_enum: false,
    }
}
pub fn global_schema() -> BTreeMap<String, Spec> {
    let mut values = BTreeMap::new();
    for (path, default) in [
        ("/backdrop/single-workspace-mode", true),
        ("/desktop-menu/show", true),
        ("/desktop-menu/show-icons", true),
        ("/desktop-menu/show-delete", true),
        ("/windowlist-menu/show", true),
        ("/desktop-icons/use-custom-font-size", false),
        ("/desktop-icons/center-text", true),
        ("/desktop-icons/primary", false),
        ("/desktop-icons/single-click", false),
        ("/desktop-icons/single-click-underline-hover", false),
        ("/desktop-icons/show-thumbnails", true),
        ("/desktop-icons/show-hidden-files", false),
        ("/desktop-icons/show-tooltips", true),
        ("/desktop-icons/use-custom-label-text-color", false),
        ("/desktop-icons/use-custom-label-background-color", false),
        ("/desktop-icons/confirm-sorting", true),
        ("/desktop-icons/sort-folders-before-files", true),
        ("/desktop-icons/always-auto-assign-layouts", false),
        ("/desktop-icons/file-icons/show-filesystem", true),
        ("/desktop-icons/file-icons/show-home", false),
        ("/desktop-icons/file-icons/show-documents", true),
        ("/desktop-icons/file-icons/show-settings", true),
        ("/desktop-icons/file-icons/show-trash", true),
        ("/desktop-icons/file-icons/show-removable", false),
        ("/desktop-icons/file-icons/show-device-removable", true),
        ("/desktop-icons/file-icons/show-device-fixed", true),
        ("/desktop-icons/file-icons/show-network-removable", true),
        ("/desktop-icons/file-icons/show-unknown-removable", true),
    ] {
        values.insert(path.into(), spec(V::Bool(default), 0.0, 1.0));
    }
    for (path, value, min, max) in [
        ("/backdrop/single-workspace-number", V::I32(0), 0.0, 32767.0),
        ("/desktop-icons/style", V::I32(2), 0.0, 2.0),
        ("/desktop-icons/icon-size", V::U32(48), 16.0, 192.0),
        ("/desktop-icons/font-size", V::Double(12.0), 2.0, 144.0),
        ("/desktop-icons/tooltip-size", V::Double(64.0), 0.0, 256.0),
        ("/desktop-icons/gravity", V::I32(0), 0.0, 7.0),
        (
            "/last-settings-migration-version",
            V::U32(0),
            0.0,
            u32::MAX as f64,
        ),
    ] {
        values.insert(path.into(), spec(value, min, max));
    }
    values
}
pub fn backdrop_schema() -> BTreeMap<String, Spec> {
    let mut result = BTreeMap::new();
    for (name, value, min, max) in [
        ("backdrop-cycle-enable", V::Bool(false), 0.0, 1.0),
        ("backdrop-cycle-period", V::I32(1), 0.0, 6.0),
        ("backdrop-cycle-random-order", V::Bool(false), 0.0, 1.0),
        ("backdrop-cycle-timer", V::U32(10), 0.0, 65535.0),
        ("color-style", V::I32(3), 0.0, 3.0),
        ("image-style", V::I32(5), 0.0, 6.0),
        ("last-image", V::String(String::new()), 0.0, 4096.0),
    ] {
        let mut property = spec(value, min, max);
        // The source settings combobox binds INT; the runtime cycler binds UINT.
        property.unsigned_enum = name == "backdrop-cycle-period";
        result.insert(name.into(), property);
    }
    for name in ["rgba1", "rgba2"] {
        result.insert(
            name.into(),
            spec(
                V::Array(vec![
                    V::Double(1.0),
                    V::Double(1.0),
                    V::Double(1.0),
                    V::Double(1.0),
                ]),
                0.0,
                1.0,
            ),
        );
    }
    result
}
pub fn delegated_schema() -> BTreeMap<String, Spec> {
    let mut values = BTreeMap::new();
    for (path, default) in [
        ("/windowlist-menu/show-icons", true),
        ("/windowlist-menu/show-workspace-names", true),
        ("/windowlist-menu/show-sticky-once", false),
        ("/windowlist-menu/show-submenus", false),
        ("/windowlist-menu/show-add-remove-workspaces", true),
        ("/windowlist-menu/show-urgent-windows-section", false),
        ("/windowlist-menu/show-all-workspaces", true),
    ] {
        values.insert(path.into(), spec(V::Bool(default), 0.0, 1.0));
    }
    // These optional/legacy values have no source application default to write or invent.
    values.insert(
        "/desktop-menu/max-template-files".into(),
        spec(V::I32(0), 0.0, i32::MAX as f64),
    );
    for path in [
        "/desktop-icons/label-text-color",
        "/desktop-icons/label-background-color",
    ] {
        values.insert(path.into(), spec(V::Array(vec![]), 0.0, 1.0));
    }
    values
}
pub fn property_spec(path: &str) -> Option<Spec> {
    if let Some(spec) = global_schema().remove(path) {
        return Some(spec);
    }
    if let Some(spec) = delegated_schema().remove(path) {
        return Some(spec);
    }
    let pieces = path.split('/').collect::<Vec<_>>();
    if pieces.len() != 6
        || pieces[1] != "backdrop"
        || !valid_number(pieces[2], "screen", 65535)
        || !pieces[3].starts_with("monitor")
        || pieces[3].len() > 256
        || pieces[3].chars().any(char::is_control)
        || !valid_number(pieces[4], "workspace", 32767)
    {
        return None;
    }
    backdrop_schema().remove(pieces[5])
}
fn valid_number(text: &str, prefix: &str, max: u32) -> bool {
    text.strip_prefix(prefix).is_some_and(|v| {
        !v.is_empty()
            && v.bytes().all(|b| b.is_ascii_digit())
            && v.parse::<u32>().is_ok_and(|v| v <= max)
    })
}

/// Testable authority boundary; production uses Xfconf's typed, pinned-owner client.
pub trait Backend {
    fn owner(&self) -> String;
    fn all(&mut self) -> Result<BTreeMap<String, V>>;
    fn get(&mut self, path: &str) -> Result<Option<V>>;
    fn locked(&mut self, path: &str) -> Result<bool>;
    fn set(&mut self, path: &str, value: V) -> Result<()>;
    fn reset(&mut self, path: &str) -> Result<()>;
}
impl Backend for XfconfChannel {
    fn owner(&self) -> String {
        self.owner().into()
    }
    fn all(&mut self) -> Result<BTreeMap<String, V>> {
        self.refresh()?;
        Ok(self.cached_properties().clone())
    }
    fn get(&mut self, path: &str) -> Result<Option<V>> {
        Ok(self.get(path)?)
    }
    fn locked(&mut self, path: &str) -> Result<bool> {
        Ok(self.is_locked(path)?)
    }
    fn set(&mut self, path: &str, value: V) -> Result<()> {
        Ok(self.set(path, value)?)
    }
    fn reset(&mut self, path: &str) -> Result<()> {
        Ok(self.reset(path, false)?)
    }
}

pub struct Configuration<B: Backend> {
    pub backend: B,
    pub snapshot: Snapshot,
}
impl<B: Backend> Configuration<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            snapshot: Snapshot::default(),
        }
    }
    pub fn refresh(&mut self, monitors: &[MonitorName], workspaces: u32) -> Result<Snapshot> {
        self.refresh_scoped(monitors, workspaces, &[])
    }
    pub fn refresh_scoped(
        &mut self,
        monitors: &[MonitorName],
        workspaces: u32,
        paths: &[String],
    ) -> Result<Snapshot> {
        if monitors.len() > 64 || workspaces > 64 {
            return Err("Desktop configuration topology exceeds its budget".into());
        }
        let mut errors = vec![];
        if let Err(error) = if workspaces > 0 {
            self.migrate(monitors, workspaces)
        } else {
            Ok(())
        } {
            errors.push(format!("Settings migration: {error}"));
        }
        let all = self.backend.all()?;
        if all.len() > MAX_PROPERTIES {
            return Err("Desktop settings exceed their property budget".into());
        }
        let mut schema = global_schema();
        schema.extend(delegated_schema());
        if paths.len() > MAX_PROPERTIES {
            return Err("Desktop settings scope exceeds its budget".into());
        }
        for path in paths {
            schema.insert(
                path.clone(),
                property_spec(path).ok_or("Unsupported scoped desktop property")?,
            );
        }

        for monitor in monitors {
            if monitor.connector.len() > 249
                || monitor.connector.contains('/')
                || monitor.connector.chars().any(char::is_control)
            {
                continue;
            }
            for (name, spec) in backdrop_schema() {
                schema.insert(
                    format!(
                        "/backdrop/screen{}/monitor{}/workspace0/{name}",
                        monitor.screen, monitor.connector
                    ),
                    spec,
                );
            }
        }
        for path in all.keys() {
            if let Some(spec) = property_spec(path) {
                schema.insert(path.clone(), spec);
            }
        }
        if schema.len() > MAX_PROPERTIES {
            return Err("Desktop settings schema exceeds its property budget".into());
        }
        let mut next = Snapshot {
            owner: self.backend.owner(),
            values: BTreeMap::new(),
            raw_values: all.clone(),
            unsupported: vec![],
            errors,
        };
        for (path, spec) in schema {
            let locked = self.backend.locked(&path)?;
            let explicit = all.get(&path);
            let value = match explicit {
                Some(value) => match spec.validate(value) {
                    Ok(()) => value.clone(),
                    Err(error) => {
                        next.errors.push(format!(
                            "{path}: {error}; retaining the previous valid value/default"
                        ));
                        self.snapshot
                            .values
                            .get(&path)
                            .map(|v| v.value.clone())
                            .unwrap_or(spec.default)
                    }
                },
                None => spec.default,
            };
            next.values.insert(
                path,
                Observation {
                    value,
                    explicit: explicit.is_some(),
                    locked,
                },
            );
        }
        next.unsupported = all
            .keys()
            .filter(|p| property_spec(p).is_none())
            .cloned()
            .collect();
        self.snapshot = next.clone();
        Ok(next)
    }
    /// Cooperative guarded edit: locked/stale drafts fail visibly. No whole-channel rewrite.
    pub fn edit(
        &mut self,
        owner: &str,
        path: &str,
        expected: Option<&V>,
        value: Option<V>,
    ) -> Result<()> {
        self.guarded_edit(owner, path, expected, value, &[], &|| true)
    }
    pub fn guarded_edit(
        &mut self,
        owner: &str,
        path: &str,
        expected: Option<&V>,
        value: Option<V>,
        guards: &[(String, Option<V>)],
        current: &impl Fn() -> bool,
    ) -> Result<()> {
        let admitted = || {
            if current() {
                Ok(())
            } else {
                Err::<(), Box<dyn std::error::Error>>("Wallpaper settings request cancelled".into())
            }
        };
        admitted()?;
        for (key, value) in guards {
            if self.backend.get(key)?.as_ref() != value.as_ref() {
                return Err(format!("Wallpaper scheduling setting changed: {key}").into());
            }
            admitted()?;
        }
        let spec = property_spec(path).ok_or("Unsupported desktop property")?;
        if let Some(value) = &value {
            spec.validate(value)?;
        }
        if self.backend.owner() != owner {
            return Err("Desktop settings owner changed; reload the draft".into());
        }
        if self.backend.locked(path)? {
            return Err(format!("Desktop property is locked: {path}").into());
        }
        if self.backend.get(path)?.as_ref() != expected || self.backend.owner() != owner {
            return Err("Desktop property changed; reload the draft".into());
        }
        admitted()?;
        if let Some(value) = value.clone() {
            self.backend.set(path, value)?;
        } else {
            self.backend.reset(path)?;
        }
        admitted()?;
        let actual = self.backend.get(path)?;
        // A reset may reveal a system default, so only direct writes require exact readback.
        if self.backend.owner() != owner || (value.is_some() && actual != value) {
            return Err("Desktop property readback differs; an external edit may have won".into());
        }
        Ok(())
    }
    /// Preflight all selected controls before the first write. Xfconf has no transaction;
    /// later failure reports the committed prefix and never claims rollback.
    pub fn edit_batch(
        &mut self,
        owner: &str,
        edits: &[Edit],
        guards: &[(String, Option<V>)],
        current: &impl Fn() -> bool,
    ) -> Result<()> {
        if edits.is_empty() || edits.len() > 16 {
            return Err("Desktop edit batch bound".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        if self.backend.owner() != owner || !current() {
            return Err("Desktop edit owner/generation retired".into());
        }
        for edit in edits {
            if !seen.insert(&edit.path) {
                return Err("Duplicate desktop batch property".into());
            }
            let rule = property_spec(&edit.path).ok_or("Unsupported desktop property")?;
            if let Some(value) = &edit.value {
                rule.validate(value)?;
            }
            if self.backend.locked(&edit.path)? || self.backend.get(&edit.path)? != edit.expected {
                return Err(format!("Desktop property locked or changed: {}", edit.path).into());
            }
        }
        let mut guards = guards.to_vec();
        for (done, edit) in edits.iter().enumerate() {
            if let Err(e) = self.guarded_edit(
                owner,
                &edit.path,
                edit.expected.as_ref(),
                edit.value.clone(),
                &guards,
                current,
            ) {
                return Err(format!("Applied {done}/{} settings; {e}. Reload current values; no rollback was claimed.",edits.len()).into());
            }
            for (key, value) in &mut guards {
                if *key == edit.path {
                    *value = self.backend.get(key)?;
                }
            }
        }
        Ok(())
    }
    pub fn migrate(&mut self, monitors: &[MonitorName], workspaces: u32) -> Result<()> {
        if monitors.len() > 64 || !(1..=64).contains(&workspaces) {
            return Err("Desktop migration topology exceeds its budget".into());
        }
        let all = self.backend.all()?;
        let version = all.get("/last-settings-migration-version");
        match version {
            Some(V::U32(v)) if *v >= 1 => return Ok(()),
            Some(V::U32(_)) | None => (),
            _ => return Err("Invalid settings migration version".into()),
        }
        let mut jobs: Vec<(String, V, Vec<(String, V)>)> = vec![];
        let mut deferred = false;
        for (path, value) in &all {
            let parts = path.split('/').collect::<Vec<_>>();
            if parts.len() != 5
                || parts[1] != "backdrop"
                || !valid_number(parts[2], "screen", 65535)
            {
                continue;
            }
            let Some(index) = parts[3]
                .strip_prefix("monitor")
                .and_then(|n| n.parse::<usize>().ok())
            else {
                continue;
            };
            let screen = parts[2][6..].parse::<u32>()?;
            let Some(monitor) = monitors
                .iter()
                .find(|m| m.screen == screen && m.index == index)
            else {
                deferred = true;
                continue;
            };
            let identifier = monitor
                .model
                .as_deref()
                .filter(|m| !m.is_empty())
                .unwrap_or(&monitor.connector);
            if identifier.contains('/')
                || identifier.chars().any(char::is_control)
                || identifier.len() > 249
            {
                return Err("Invalid monitor name for settings migration".into());
            }
            let (name, new_value) = match parts[4] {
                "color1" | "color2" => {
                    let V::Array(values) = value else {
                        return Err(format!("Invalid legacy color: {path}").into());
                    };
                    if values.len() != 4 || !values.iter().all(|v| matches!(v, V::U16(_))) {
                        return Err(format!("Invalid legacy color: {path}").into());
                    }
                    (
                        if parts[4] == "color1" {
                            "rgba1"
                        } else {
                            "rgba2"
                        },
                        V::Array(
                            values
                                .iter()
                                .map(|v| match v {
                                    V::U16(n) => V::Double(f64::from(*n) / 65535.0),
                                    _ => unreachable!(),
                                })
                                .collect(),
                        ),
                    )
                }
                "image-show" => match value {
                    V::Bool(false) => ("image-style", V::I32(0)),
                    V::Bool(true) => {
                        jobs.push((path.clone(), value.clone(), vec![]));
                        continue;
                    }
                    _ => return Err("Invalid legacy image-show".into()),
                },
                "image-path" => ("last-image", value.clone()),
                name => (name, value.clone()),
            };
            let Some(rule) = backdrop_schema().remove(name) else {
                deferred = true;
                continue;
            };
            rule.validate(&new_value)?;
            let mut destinations = vec![];
            for workspace in 0..workspaces {
                let dest = format!(
                    "/backdrop/screen{screen}/monitor{identifier}/workspace{workspace}/{name}"
                );
                destinations.push((dest, new_value.clone()));
            }
            jobs.push((path.clone(), value.clone(), destinations));
        }
        if jobs.iter().map(|(_, _, d)| d.len() + 1).sum::<usize>() > MAX_MIGRATIONS {
            return Err("Desktop migration exceeds its write budget".into());
        }
        for (old, expected, destinations) in jobs {
            if self.backend.locked(&old)? {
                return Err(format!("Locked legacy property: {old}").into());
            }
            if self.backend.get(&old)?.as_ref() != Some(&expected) {
                return Err("Legacy settings changed during migration".into());
            }
            for (dest, value) in destinations {
                if self.backend.get(&dest)?.is_some() {
                    continue;
                } // existing user/system intent wins
                if self.backend.locked(&dest)? {
                    return Err(format!("Locked migration destination: {dest}").into());
                }
                if self.backend.get(&old)?.as_ref() != Some(&expected)
                    || self.backend.get(&dest)?.is_some()
                {
                    return Err("Concurrent settings migration edit; retry after refresh".into());
                }
                self.backend.set(&dest, value.clone())?;
                if self.backend.get(&dest)?.as_ref() != Some(&value) {
                    return Err("Migration readback differs; legacy value retained".into());
                }
            }
            if self.backend.get(&old)?.as_ref() != Some(&expected) {
                return Err("Legacy settings changed before cleanup".into());
            }
            self.backend.reset(&old)?;
        }
        for (path, value) in self.backend.all()? {
            if !path.ends_with("/last-image") {
                continue;
            }
            let V::String(filename) = &value else {
                continue;
            };
            if [
                "/usr/share/backgrounds/xfce/xfce-stripes.png",
                "/usr/share/backgrounds/xfce/xfce-teal.png",
                "/usr/share/backgrounds/xfce/xfce-verticals.png",
            ]
            .contains(&filename.as_str())
            {
                self.edit(
                    &self.backend.owner(),
                    &path,
                    Some(&value),
                    Some(V::String(format!("{}svg", &filename[..filename.len() - 3]))),
                )?;
            }
        }
        if !deferred {
            let owner = self.backend.owner();
            self.edit(
                &owner,
                "/last-settings-migration-version",
                version,
                Some(V::U32(1)),
            )?;
        }
        Ok(())
    }
}

struct LiveChannel {
    channel: XfconfChannel,
    stop: Arc<AtomicBool>,
    session: Arc<AtomicBool>,
}
impl LiveChannel {
    fn current(&self) -> Result<()> {
        if self.stop.load(Ordering::SeqCst)
            || self.session.load(Ordering::SeqCst)
            || super::signals::pending().is_some()
        {
            Err("Desktop configuration generation retired".into())
        } else {
            Ok(())
        }
    }
}
impl Backend for LiveChannel {
    fn owner(&self) -> String {
        self.channel.owner().into()
    }
    fn all(&mut self) -> Result<BTreeMap<String, V>> {
        self.current()?;
        self.channel.refresh()?;
        self.current()?;
        Ok(self.channel.cached_properties().clone())
    }
    fn get(&mut self, path: &str) -> Result<Option<V>> {
        self.current()?;
        let value = self.channel.get(path)?;
        self.current()?;
        Ok(value)
    }
    fn locked(&mut self, path: &str) -> Result<bool> {
        self.current()?;
        Ok(self.channel.is_locked(path)?)
    }
    fn set(&mut self, path: &str, value: V) -> Result<()> {
        self.current()?;
        self.channel.set(path, value)?;
        self.current()
    }
    fn reset(&mut self, path: &str) -> Result<()> {
        self.current()?;
        self.channel.reset(path, false)?;
        self.current()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub path: String,
    pub expected: Option<V>,
    pub value: Option<V>,
}
enum Request {
    Scope(Vec<String>),
    Batch {
        owner: String,
        edits: Vec<Edit>,
        guards: Vec<(String, Option<V>)>,
        reply: SyncSender<std::result::Result<(), String>>,
        cancellation: Arc<AtomicBool>,
    },
    Topology(Vec<MonitorName>, u32),
    Edit {
        owner: String,
        path: String,
        expected: Option<V>,
        value: Option<V>,
        reply: SyncSender<std::result::Result<(), String>>,
        guards: Vec<(String, Option<V>)>,
        cancellation: Option<Arc<AtomicBool>>,
    },
}
pub struct Worker {
    requests: SyncSender<Request>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    updates: Receiver<std::result::Result<Snapshot, String>>,
}
impl Worker {
    pub fn start() -> Self {
        Self::with_session(Arc::new(AtomicBool::new(false)))
    }
    pub fn with_session(session: Arc<AtomicBool>) -> Self {
        let (tx, rx) = mpsc::sync_channel(8);
        let (updates, results) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut config: Option<Configuration<LiveChannel>> = None;
            let mut monitors = vec![];
            let mut workspaces = 1;
            let mut paths = vec![];
            let mut next_full = std::time::Instant::now();
            loop {
                if stopping.load(Ordering::SeqCst) {
                    break;
                }
                match rx.recv_timeout(Duration::from_millis(350)) {
                    Ok(Request::Scope(next)) => paths = next,
                    Ok(Request::Batch {
                        owner,
                        edits,
                        guards,
                        reply,
                        cancellation,
                    }) => {
                        let result = config
                            .as_mut()
                            .ok_or("Desktop configuration unavailable".into())
                            .and_then(|c| {
                                c.edit_batch(&owner, &edits, &guards, &|| {
                                    !stopping.load(Ordering::SeqCst)
                                        && !cancellation.load(Ordering::SeqCst)
                                })
                                .map_err(|e| e.to_string())
                            });
                        let _ = reply.try_send(result);
                    }
                    Ok(Request::Topology(next, count)) => {
                        monitors = next;
                        workspaces = count;
                    }
                    Ok(Request::Edit {
                        owner,
                        path,
                        expected,
                        value,
                        reply,
                        guards,
                        cancellation,
                    }) => {
                        if stopping.load(Ordering::SeqCst) {
                            let _ = reply
                                .try_send(Err("Desktop configuration generation retired".into()));
                            break;
                        }
                        let result = config
                            .as_mut()
                            .ok_or("Desktop configuration is unavailable".into())
                            .and_then(|c| {
                                c.guarded_edit(
                                    &owner,
                                    &path,
                                    expected.as_ref(),
                                    value,
                                    &guards,
                                    &|| {
                                        !stopping.load(Ordering::SeqCst)
                                            && !cancellation
                                                .as_ref()
                                                .is_some_and(|c| c.load(Ordering::SeqCst))
                                    },
                                )
                                .map_err(|e| e.to_string())
                            });
                        let _ = reply.try_send(result);
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        // Read values in bulk. Lock-only policy changes still need a
                        // periodic reconciliation. Every edit checks locks directly.
                        if let Some(c) = config.as_mut() {
                            if std::time::Instant::now() < next_full
                                && c.backend.all().is_ok_and(|raw| raw == c.snapshot.raw_values)
                                && c.backend.owner() == c.snapshot.owner
                            {
                                continue;
                            }
                        }
                    }
                }
                if stopping.load(Ordering::SeqCst) {
                    break;
                }
                let result = (|| -> Result<Snapshot> {
                    if config.is_none() {
                        config = Some(Configuration::new(LiveChannel {
                            channel: XfconfChannel::connect_session(CHANNEL)?,
                            stop: stopping.clone(),
                            session: session.clone(),
                        }));
                    }
                    config
                        .as_mut()
                        .unwrap()
                        .refresh_scoped(&monitors, workspaces, &paths)
                })()
                .map_err(|e| e.to_string());
                if result.is_err() {
                    config = None;
                }
                // Bounded mailbox: keep draining UI-independent work if a window is busy.
                if !stopping.load(Ordering::SeqCst) {
                    if updates.try_send(result).is_ok() {
                        next_full = std::time::Instant::now() + Duration::from_secs(10);
                    } else {
                        next_full = std::time::Instant::now();
                    }
                }
            }
        });
        Self {
            requests: tx,
            updates: results,
            stop,
            thread: Some(thread),
        }
    }
    pub fn cancel(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
    pub fn shutdown(&mut self) -> Result<()> {
        self.cancel();
        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| "Desktop configuration worker panicked")?;
        }
        while self.updates.try_recv().is_ok() {}
        Ok(())
    }
    pub fn topology(&self, monitors: Vec<MonitorName>, workspaces: u32) -> Result<()> {
        self.requests
            .try_send(Request::Topology(monitors, workspaces))
            .map_err(|_| "Desktop configuration worker queue is busy".into())
    }
    pub fn scope(&self, paths: Vec<String>) -> Result<()> {
        self.requests
            .try_send(Request::Scope(paths))
            .map_err(|_| "Desktop settings queue busy".into())
    }
    pub fn batch(
        &self,
        owner: String,
        edits: Vec<Edit>,
        guards: Vec<(String, Option<V>)>,
    ) -> Result<EditTicket> {
        let (reply, result) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.requests
            .try_send(Request::Batch {
                owner,
                edits,
                guards,
                reply,
                cancellation: cancel.clone(),
            })
            .map_err(|_| "Desktop settings queue busy")?;
        Ok(EditTicket { result, cancel })
    }
    pub fn poll(&self) -> Option<std::result::Result<Snapshot, String>> {
        self.updates.try_iter().last()
    }
    pub fn edit(
        &self,
        owner: String,
        path: String,
        expected: Option<V>,
        value: Option<V>,
    ) -> Result<Receiver<std::result::Result<(), String>>> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.requests
            .try_send(Request::Edit {
                owner,
                path,
                expected,
                value,
                reply,
                guards: vec![],
                cancellation: None,
            })
            .map_err(|_| "Desktop configuration worker queue is busy")?;
        Ok(rx)
    }
    pub fn guarded_edit(
        &self,
        owner: String,
        path: String,
        expected: Option<V>,
        value: Option<V>,
        guards: Vec<(String, Option<V>)>,
    ) -> Result<EditTicket> {
        let (reply, result) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.requests
            .try_send(Request::Edit {
                owner,
                path,
                expected,
                value,
                reply,
                guards,
                cancellation: Some(cancel.clone()),
            })
            .map_err(|_| "Desktop configuration worker queue is busy")?;
        Ok(EditTicket { result, cancel })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

pub struct EditTicket {
    pub result: Receiver<std::result::Result<(), String>>,
    cancel: Arc<AtomicBool>,
}
impl Drop for EditTicket {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}
