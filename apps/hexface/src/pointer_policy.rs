//! Module: hexface.pointer_policy
//! Purpose: Apply isolated pointer profiles and restore only values still owned by this service.
//! Created: 2026-12-07
//! Architecture: Installed SDK XI2 discovery supplies ephemeral identities. A bounded native
//! adapter writes existing typed driver properties or XI1 button/acceleration feedback after
//! identity validation. Unsupported controls are diagnostic; ambiguous devices are never changed.
pub mod typing;
mod wire;
use crate::device_policy::{DeviceInventory, DeviceRole, InputDevice};
use crate::xfconf::{XfconfChannel, XfconfValue as V};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::{Duration, Instant};
pub use wire::Property;
const WRITABLE: &[&str] = &[
    "libinput Left Handed Enabled",
    "libinput Natural Scrolling Enabled",
    "libinput Accel Speed",
    "libinput Tapping Enabled",
    "libinput Tapping Drag Enabled",
    "libinput Tapping Drag Lock Enabled",
    "libinput Disable While Typing Enabled",
    "libinput Scroll Method Enabled",
    "libinput Click Method Enabled",
    "libinput Accel Profile Enabled",
    "libinput Middle Emulation Enabled",
    "libinput Horizontal Scroll Enabled",
    "Synaptics Tap Action",
    "Synaptics Scrolling Distance",
    "Synaptics Edge Scrolling",
    "Synaptics Two-Finger Scrolling",
    "Synaptics Palm Detection",
    "Synaptics Off",
    MATRIX,
];
const MATRIX: &str = "Coordinate Transformation Matrix";
const MAX_THRESHOLD: u16 = i16::MAX as u16;
const MAX_ACCELERATION: f64 = 100.0;
const LIBINPUT_ACCELERATION_SCALE: f64 = 5.0;
const DEFAULT_LIBINPUT_ACCEL_SPEED: f64 = 0.35;
const FEEDBACK_DENOMINATOR: u16 = 100;
const BATCH_TIMEOUT: Duration = Duration::from_secs(5);
const GRAB_SERVER: u8 = 36;
const UNGRAB_SERVER: u8 = 37;
const GET_FOCUS: u8 = 43;
fn invalid(s: &str) -> io::Error {
    io::Error::other(s)
}

pub fn device_key(name: &str) -> String {
    name.bytes()
        .filter_map(|b| {
            if b == b' ' {
                Some('_')
            } else if b.is_ascii_alphanumeric() || b"_-".contains(&b) {
                Some(char::from(b))
            } else {
                None
            }
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerMode {
    Relative,
    Absolute,
}
impl PointerMode {
    fn value(self) -> u8 {
        match self {
            Self::Relative => 0,
            Self::Absolute => 1,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PointerPreferences {
    pub right_handed: Option<bool>,
    pub reverse_scrolling: Option<bool>,
    pub acceleration: Option<f64>,
    pub threshold: Option<u16>,
    pub mode: Option<PointerMode>,
    pub properties: BTreeMap<String, V>,
}
impl PointerPreferences {
    pub fn from_values(name: &str, values: &BTreeMap<String, V>) -> io::Result<Self> {
        let prefix = format!("/{}/", device_key(name));
        let boolean = |key: &str| match values.get(&format!("{prefix}{key}")) {
            None => Ok(None),
            Some(V::Bool(b)) => Ok(Some(*b)),
            _ => Err(invalid("Pointer boolean type")),
        };
        let acceleration = match values.get(&format!("{prefix}Acceleration")) {
            None | Some(V::Double(-1.0)) => None,
            Some(V::Double(n)) if n.is_finite() && (0.0..=MAX_ACCELERATION).contains(n) => Some(*n),
            _ => return Err(invalid("Pointer acceleration must be -1 or 0–100")),
        };
        let threshold = match values.get(&format!("{prefix}Threshold")) {
            None | Some(V::I32(-1)) => None,
            Some(V::I32(n)) if (0..=i32::from(MAX_THRESHOLD)).contains(n) => Some(*n as u16),
            _ => return Err(invalid("Pointer threshold must be -1 or 0–32767")),
        };
        let mut properties = BTreeMap::new();
        for (key, value) in values {
            if let Some(name) = key.strip_prefix(&format!("{prefix}Properties/")) {
                let name = name.replace('_', " ");
                if !WRITABLE.contains(&name.as_str()) {
                    return Err(invalid(&format!("Unsupported pointer property: {name}")));
                }
                properties.insert(name, value.clone());
            }
        }
        let mode = match values.get(&format!("{prefix}Mode")) {
            None => None,
            Some(V::String(s)) if s == "RELATIVE" || s == "relative" => Some(PointerMode::Relative),
            Some(V::String(s)) if s == "ABSOLUTE" || s == "absolute" => Some(PointerMode::Absolute),
            _ => return Err(invalid("Pointer Mode must be relative or absolute")),
        };
        Ok(Self {
            right_handed: boolean("RightHanded")?,
            reverse_scrolling: boolean("ReverseScrolling")?,
            acceleration,
            threshold,
            mode,
            properties,
        })
    }
}

pub fn button_mapping(
    current: &[u8],
    handed: Option<bool>,
    reverse: Option<bool>,
) -> io::Result<Vec<u8>> {
    let mut result = current.to_vec();
    for (pair, wanted) in [
        ([1, 3], handed.map(|right| !right)),
        ([4, 5], reverse),
        ([6, 7], reverse),
    ] {
        let Some(swap) = wanted else { continue };
        let positions: Vec<_> = pair
            .iter()
            .map(|button| result.iter().position(|n| n == button))
            .collect();
        if let [Some(a), Some(b)] = positions.as_slice() {
            if (*a > *b) != swap {
                result.swap(*a, *b);
            }
        } else if pair == [1, 3] {
            return Err(invalid("Pointer lacks an unambiguous primary button pair"));
        }
    }
    Ok(result)
}

#[derive(Clone)]
struct Edit {
    atom: u32,
    before: Property,
    after: Property,
}
#[derive(Clone)]
struct Applied {
    device: InputDevice,
    edits: Vec<Edit>,
    buttons: Option<(Vec<u8>, Vec<u8>)>,
    feedback: Option<(Vec<u8>, Vec<u8>)>,
    mode: Option<(PointerMode, PointerMode)>,
}

pub struct PointerControl {
    display: String,
    wire: wire::Wire,
    owned: BTreeMap<u16, Applied>,
    pub diagnostics: Vec<String>,
}
impl PointerControl {
    pub fn connect(display: &str) -> io::Result<Self> {
        Ok(Self {
            display: display.into(),
            wire: wire::Wire::connect(display)?,
            owned: BTreeMap::new(),
            diagnostics: Vec::new(),
        })
    }

    pub fn property(&mut self, id: u16, name: &str) -> io::Result<Option<Property>> {
        let atom = self.wire.atom(name)?;
        self.wire.property(id, atom)
    }

    fn locked<T>(&mut self, operation: impl FnOnce(&mut Self) -> io::Result<T>) -> io::Result<T> {
        self.wire.wire.batch_deadline = Some(Instant::now() + BATCH_TIMEOUT);
        self.wire.wire.send(GRAB_SERVER, 0, vec![])?;
        let result = operation(self);
        self.wire.wire.batch_deadline = None;
        let cleanup = self
            .wire
            .wire
            .send(UNGRAB_SERVER, 0, vec![])
            .and_then(|_| self.wire.wire.request(GET_FOCUS, 0, vec![]).map(drop));
        match result {
            Err(e) => Err(e),
            Ok(v) => {
                cleanup?;
                Ok(v)
            }
        }
    }

    fn restore(&mut self, previous: &Applied) -> io::Result<()> {
        self.wire.matches(&previous.device)?;
        for edit in previous.edits.iter().rev() {
            if self.wire.property(previous.device.id, edit.atom)?.as_ref() == Some(&edit.after) {
                self.wire.set(previous.device.id, edit.atom, &edit.before)?;
            }
        }
        if let Some((before, after)) = &previous.buttons {
            if self.wire.buttons(previous.device.id)? == *after {
                self.wire.set_buttons(previous.device.id, before)?;
            }
        }
        if let Some((before, after)) = &previous.feedback {
            if self.wire.feedback(previous.device.id)? == *after {
                self.wire.set_feedback(previous.device.id, before)?;
            }
        }
        if let Some((before, after)) = previous.mode {
            if self.wire.mode(previous.device.id)? == after {
                self.wire.set_mode(previous.device.id, before)?;
            }
        }
        Ok(())
    }

    pub fn remove(&mut self, device: &InputDevice) -> io::Result<()> {
        if let Some(previous) = self.owned.remove(&device.id) {
            if same_device(&previous.device, device) {
                self.locked(|this| this.restore(&previous))?;
            }
        }
        Ok(())
    }

    pub fn apply(
        &mut self,
        device: &InputDevice,
        preferences: &PointerPreferences,
    ) -> io::Result<()> {
        if device.ambiguous_identity
            || !device.enabled
            || !matches!(device.role, DeviceRole::Pointer | DeviceRole::Floating)
            || device.capabilities.buttons == 0
        {
            return Err(invalid("Pointer is ambiguous, disabled or lacks buttons"));
        }
        if preferences
            .acceleration
            .is_some_and(|a| !a.is_finite() || !(0.0..=MAX_ACCELERATION).contains(&a))
            || preferences.threshold.is_some_and(|t| t > MAX_THRESHOLD)
        {
            return Err(invalid("Pointer control out of range"));
        }
        self.diagnostics.clear();
        let mut recovery = None;
        let result = self.locked(|this| {
            this.wire.matches(device)?;
            let mut applied = Applied {
                device: device.clone(),
                edits: Vec::new(),
                buttons: None,
                feedback: None,
                mode: None,
            };
            // Validate the complete property plan before its first write.
            let mut plan = preferences.properties.clone();
            if let Some(right) = preferences.right_handed {
                plan.insert("libinput Left Handed Enabled".into(), V::Bool(!right));
            }
            if let Some(reverse) = preferences.reverse_scrolling {
                plan.insert(
                    "libinput Natural Scrolling Enabled".into(),
                    V::Bool(reverse),
                );
            }
            if let Some(accel) = preferences.acceleration {
                plan.insert(
                    "libinput Accel Speed".into(),
                    V::Double((accel / LIBINPUT_ACCELERATION_SCALE - 1.0).clamp(-1.0, 1.0)),
                );
            }
            let mut supported = BTreeSet::new();
            for (name, value) in plan {
                if !WRITABLE.contains(&name.as_str()) {
                    return Err(invalid("Pointer property is not writable by policy"));
                }
                let atom = this.wire.atom(&name)?;
                match this.wire.property(device.id, atom)? {
                    Some(before) => {
                        let after = this.wire.encode(&name, &value, &before)?;
                        applied.edits.push(Edit {
                            atom,
                            before,
                            after,
                        });
                        supported.insert(name);
                    }
                    None => this
                        .diagnostics
                        .push(format!("{}: {name} is unsupported", device.name)),
                }
            }
            let handed = preferences
                .right_handed
                .filter(|_| !supported.contains("libinput Left Handed Enabled"));
            let scrolling = preferences
                .reverse_scrolling
                .filter(|_| !supported.contains("libinput Natural Scrolling Enabled"));
            if handed.is_some() || scrolling.is_some() {
                let before = this.wire.buttons(device.id)?;
                let after = button_mapping(&before, handed, scrolling)?;
                applied.buttons = Some((before, after));
            }
            let accel = preferences
                .acceleration
                .filter(|_| !supported.contains("libinput Accel Speed"));
            if accel.is_some() || preferences.threshold.is_some() {
                let before = this.wire.feedback(device.id)?;
                let mut after = before.clone();
                if let Some(a) = accel {
                    let num = (a * f64::from(FEEDBACK_DENOMINATOR)).round() as u16;
                    after[wire::ACCEL_NUMERATOR..wire::ACCEL_NUMERATOR + wire::CONTROL_HALF]
                        .copy_from_slice(&num.to_le_bytes());
                    after[wire::ACCEL_DENOMINATOR..wire::ACCEL_DENOMINATOR + wire::CONTROL_HALF]
                        .copy_from_slice(&FEEDBACK_DENOMINATOR.to_le_bytes());
                }
                if let Some(t) = preferences.threshold {
                    after[wire::ACCEL_THRESHOLD..wire::ACCEL_THRESHOLD + wire::CONTROL_HALF]
                        .copy_from_slice(&t.to_le_bytes());
                }
                applied.feedback = Some((before, after));
            }
            if let Some(mode) = preferences.mode {
                applied.mode = Some((this.wire.mode(device.id)?, mode));
            }
            // Keep the previous profile intact if validation of the new profile fails.
            // Once validation succeeds, release only previously acknowledged values and
            // capture the real baseline for the new profile before its first write.
            if let Some(previous) = this.owned.get(&device.id).cloned() {
                if same_device(&previous.device, device) {
                    this.restore(&previous)?;
                }
            }
            for edit in &mut applied.edits {
                edit.before = this
                    .wire
                    .property(device.id, edit.atom)?
                    .ok_or_else(|| invalid("Pointer property disappeared"))?;
            }
            if let Some((before, after)) = &mut applied.buttons {
                *before = this.wire.buttons(device.id)?;
                *after = button_mapping(before, handed, scrolling)?;
            }
            if let Some((before, after)) = &mut applied.feedback {
                let wanted = after.clone();
                *before = this.wire.feedback(device.id)?;
                *after = before.clone();
                if accel.is_some() {
                    after[wire::ACCEL_NUMERATOR..wire::ACCEL_THRESHOLD]
                        .copy_from_slice(&wanted[wire::ACCEL_NUMERATOR..wire::ACCEL_THRESHOLD]);
                }
                if preferences.threshold.is_some() {
                    after[wire::ACCEL_THRESHOLD..wire::ACCEL_THRESHOLD + wire::CONTROL_HALF]
                        .copy_from_slice(
                            &wanted
                                [wire::ACCEL_THRESHOLD..wire::ACCEL_THRESHOLD + wire::CONTROL_HALF],
                        );
                }
            }
            if let Some((before, _)) = &mut applied.mode {
                *before = this.wire.mode(device.id)?;
            }
            let result = (|| {
                for edit in &applied.edits {
                    this.wire.set(device.id, edit.atom, &edit.after)?;
                }
                if let Some((_, after)) = &applied.buttons {
                    this.wire.set_buttons(device.id, after)?;
                }
                if let Some((_, after)) = &applied.feedback {
                    this.wire.set_feedback(device.id, after)?;
                }
                if let Some((_, after)) = applied.mode {
                    this.wire.set_mode(device.id, after)?;
                }
                Ok(())
            })();
            if result.is_err() {
                recovery = Some(applied);
            } else {
                this.owned.insert(device.id, applied);
            }
            result
        });
        if let Some(applied) = recovery {
            // A protocol rejection closes the bounded wire and releases its server grab.
            // Recover through a new authenticated connection, comparing fresh property values.
            let _ = self.wire.wire.stream.shutdown(std::net::Shutdown::Both);
            let restored = (|| {
                self.wire = wire::Wire::connect(&self.display)?;
                self.locked(|this| this.restore(&applied))
            })();
            self.owned.remove(&device.id);
            if let Err(error) = restored {
                return Err(invalid(&format!(
                    "{}; pointer rollback failed: {error}",
                    result.unwrap_err()
                )));
            }
        }
        result
    }
}

fn same_device(a: &InputDevice, b: &InputDevice) -> bool {
    a.id == b.id
        && a.name == b.name
        && a.product == b.product
        && a.role == b.role
        && a.capabilities.buttons == b.capabilities.buttons
        && a.capabilities.relative_axes + a.capabilities.absolute_axes
            == b.capabilities.relative_axes + b.capabilities.absolute_axes
        && a.capabilities.touch == b.capabilities.touch
}

pub struct PointerService {
    display: String,
    inventory: DeviceInventory,
    control: PointerControl,
    channel: XfconfChannel,
    previous: BTreeMap<u16, (InputDevice, PointerPreferences)>,
    notes: BTreeMap<u16, Vec<String>>,
    pub diagnostics: Vec<String>,
    typing: Option<typing::TypingWorker>,
    scale: f64,
}
impl PointerService {
    pub fn connect(display: &str) -> io::Result<Self> {
        Ok(Self {
            display: display.into(),
            inventory: DeviceInventory::connect(display).map_err(|e| invalid(&e.to_string()))?,
            control: PointerControl::connect(display)?,
            channel: XfconfChannel::connect_session("pointers").map_err(io::Error::other)?,
            previous: BTreeMap::new(),
            notes: BTreeMap::new(),
            diagnostics: Vec::new(),
            typing: None,
            scale: 1.0,
        })
    }

    /// Wayland compositors move the pointer in logical pixels, so a 1.5x screen moves it
    /// 1.5 times as far. Scale relative pointers by the exact desktop scale to match on X11.
    pub fn set_scale(&mut self, scale: f64) -> io::Result<()> {
        let scale = if scale.is_finite() { scale.clamp(1.0, 4.0) } else { 1.0 };
        if (scale - self.scale).abs() < 0.001 {
            return Ok(());
        }
        self.scale = scale;
        self.update(true)
    }

    pub fn refresh(&mut self) -> io::Result<()> {
        self.update(true)
    }

    pub(crate) fn update(&mut self, force: bool) -> io::Result<()> {
        let changed = self.channel.update();
        if matches!(changed, Ok(false)) && !force {
            return Ok(());
        }
        if changed.is_err() {
            self.channel = XfconfChannel::connect_session("pointers").map_err(io::Error::other)?;
            self.channel.refresh().map_err(io::Error::other)?;
        }
        if self
            .control
            .wire
            .wire
            .request(GET_FOCUS, 0, vec![])
            .is_err()
        {
            self.control.wire = wire::Wire::connect(&self.display)?;
        }
        let snapshot = self
            .inventory
            .refresh()
            .map_err(|e| invalid(&e.to_string()))?;
        self.diagnostics.clear();
        let typing_policy =
            typing::TypingPreferences::from_values(self.channel.cached_properties())?;
        let mut needs_typing_worker = false;
        if typing_policy.enabled {
            for device in snapshot
                .devices
                .iter()
                .filter(|d| d.enabled && !d.ambiguous_identity && d.role == DeviceRole::Pointer)
            {
                if self.control.property(device.id, "Synaptics Off")?.is_some() {
                    needs_typing_worker = true;
                }
            }
        }
        if needs_typing_worker {
            if self.typing.as_mut().is_some_and(|worker| !worker.running()) {
                self.typing = None;
            }
            if self.typing.is_none() {
                self.typing = Some(typing::TypingWorker::start(&self.display)?);
            }
        } else {
            self.typing = None;
        }
        let mut next = BTreeMap::new();
        for d in snapshot.devices.iter().filter(|d| {
            matches!(d.role, DeviceRole::Pointer | DeviceRole::Floating)
                && d.capabilities.buttons > 0
        }) {
            if d.ambiguous_identity
                || snapshot
                    .devices
                    .iter()
                    .filter(|other| device_key(&other.name) == device_key(&d.name))
                    .count()
                    != 1
            {
                self.diagnostics
                    .push(format!("{}: ambiguous profile identity", d.name));
                continue;
            }
            let mut preferences =
                match PointerPreferences::from_values(&d.name, self.channel.cached_properties()) {
                    Ok(p) => p,
                    Err(e) => {
                        self.diagnostics.push(format!("{}: {e}", d.name));
                        continue;
                    }
                };
            if let Some(value) = self.channel.cached("/DisableTouchpadWhileTyping") {
                if self
                    .control
                    .property(d.id, "libinput Disable While Typing Enabled")?
                    .is_some()
                {
                    preferences
                        .properties
                        .entry("libinput Disable While Typing Enabled".into())
                        .or_insert(value.clone());
                }
            }
            // Identity at 1x, so going back to 1x also undoes an earlier scale.
            if self.control.property(d.id, "libinput Accel Speed")?.is_some() {
                if preferences.acceleration.is_none() {
                    preferences
                        .properties
                        .entry("libinput Accel Speed".into())
                        .or_insert(V::Double(DEFAULT_LIBINPUT_ACCEL_SPEED));
                }
                let (s, o) = (V::Double(self.scale), V::Double(0.0));
                preferences.properties.entry(MATRIX.into()).or_insert(V::Array(vec![
                    s.clone(),
                    o.clone(),
                    o.clone(),
                    o.clone(),
                    s,
                    o.clone(),
                    o.clone(),
                    o,
                    V::Double(1.0),
                ]));
            }
            let changed = self.previous.get(&d.id).is_none_or(|(old, p)| {
                !same_device(old, d) || old.enabled != d.enabled || *p != preferences
            });
            if preferences == PointerPreferences::default() {
                self.notes.remove(&d.id);
                if self.previous.contains_key(&d.id) {
                    if let Err(e) = self.control.remove(d) {
                        self.diagnostics.push(e.to_string());
                    }
                }
            } else if changed {
                if let Err(e) = self.control.apply(d, &preferences) {
                    self.diagnostics.push(format!("{}: {e}", d.name));
                    continue;
                }
                self.notes.insert(d.id, self.control.diagnostics.clone());
            }
            if let Some(notes) = self.notes.get(&d.id) {
                self.diagnostics.extend(notes.clone());
            }
            next.insert(d.id, (d.clone(), preferences));
        }
        // Disappeared IDs are never restored to a replacement device.
        self.control.owned.retain(|_, old| {
            snapshot
                .devices
                .iter()
                .any(|d| !d.ambiguous_identity && same_device(&old.device, d))
        });
        self.notes.retain(|id, _| next.contains_key(id));
        self.previous = next;
        Ok(())
    }
}
