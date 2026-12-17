//! Module: hexface.keyboard_accessibility
//! Purpose: Own typed AccessX policy, observed XKB state and checked settings publication.
//! Created: 2026-12-07
//! Architecture: The existing SDK-authenticated keyboard adapter supplies bounded wire ownership.
//! Masks follow downloaded Xfce accessibility.c and installed XKBproto.h. Repeat, NumLock, layout
//! and unrelated accessibility options remain independent; observed gesture/timeout state is not
//! continuously overwritten by unchanged configuration.
use crate::keyboard_policy::KeyboardControl;
use crate::native_wire::{WORD, put16, u16_at, u32_at};
use crate::xfconf::{XfconfChannel, XfconfValue as V};
use std::collections::BTreeMap;
use std::io;
use std::time::{Duration, Instant};
pub const SLOW: u32 = 1 << 1;
pub const BOUNCE: u32 = 1 << 2;
pub const STICKY: u32 = 1 << 3;
pub const MOUSE: u32 = 1 << 4;
const MOUSE_ACCEL: u32 = 1 << 5;
pub const ACCESS_X: u32 = 1 << 6;
const TIMEOUT: u32 = 1 << 7;
const ENABLE: u32 = 1 << 31;
pub const MODES: u32 = SLOW | BOUNCE | STICKY | MOUSE | ACCESS_X;
const TWO_KEYS: u16 = 1 << 6;
const LATCH_TO_LOCK: u16 = 1 << 7;
const OPTIONS: u16 = TWO_KEYS | LATCH_TO_LOCK;
const CORE_KEYBOARD: u16 = 0x100;
const GET_CONTROLS: u8 = 6;
const SET_CONTROLS: u8 = 7;
const GRAB_SERVER: u8 = 36;
const UNGRAB_SERVER: u8 = 37;
const GET_FOCUS: u8 = 43;
const CONTROL_BODY: usize = 96;
const SNAPSHOT_BYTES: usize = 92;
const ENABLED: usize = 56;
const AX_OPTIONS: usize = 38;
const AX_TIMEOUT: usize = 40;
const TIMEOUT_OPTIONS_MASK: usize = 42;
const TIMEOUT_OPTIONS_VALUES: usize = 44;
const TIMEOUT_CONTROLS_MASK: usize = 48;
const TIMEOUT_CONTROLS_VALUES: usize = 52;
const SET_OPTIONS: usize = 16;
const SET_AFFECT: usize = 20;
const SET_ENABLED: usize = 24;
const SET_CHANGE: usize = 28;
const SET_TIMEOUT: usize = 50;
const SET_TIMEOUT_MASK: usize = 52;
const SET_TIMEOUT_VALUES: usize = 56;
const SET_TIMEOUT_OPTIONS_MASK: usize = 60;
const SET_TIMEOUT_OPTIONS_VALUES: usize = 62;
const BATCH_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_KEY_DELAY: i32 = 100;
const DEFAULT_MOUSE_DELAY: i32 = 160;
const DEFAULT_INTERVAL: i32 = 20;
const DEFAULT_TIME_TO_MAX: i32 = 3000;
const DEFAULT_SPEED: i32 = 1000;
const MILLIS: i64 = 1000;
const CURVE_LIMIT: i32 = 1000;
pub const BOOL_FIELDS: &[(&str, &str)] = &[
    ("/StickyKeys", "Sticky keys"),
    (
        "/StickyKeys/LatchToLock",
        "Lock modifiers after two presses",
    ),
    ("/StickyKeys/TwoKeysDisable", "Two keys disable sticky keys"),
    ("/SlowKeys", "Slow keys"),
    ("/BounceKeys", "Bounce keys"),
    ("/MouseKeys", "Mouse keys"),
    ("/AccessXKeys", "Enable accessibility shortcuts"),
];
pub const NUMBER_FIELDS: &[(&str, &str, i32)] = &[
    ("/SlowKeys/Delay", "Slow key delay (ms)", DEFAULT_KEY_DELAY),
    (
        "/BounceKeys/Delay",
        "Bounce key delay (ms)",
        DEFAULT_KEY_DELAY,
    ),
    (
        "/MouseKeys/Delay",
        "Mouse key delay (ms)",
        DEFAULT_MOUSE_DELAY,
    ),
    (
        "/MouseKeys/Interval",
        "Mouse key interval (ms)",
        DEFAULT_INTERVAL,
    ),
    (
        "/MouseKeys/TimeToMax",
        "Mouse key acceleration time (ms)",
        DEFAULT_TIME_TO_MAX,
    ),
    (
        "/MouseKeys/MaxSpeed",
        "Mouse key speed (pixels/sec)",
        DEFAULT_SPEED,
    ),
    ("/MouseKeys/Curve", "Mouse key curve (-1000–1000)", 0),
    ("/AccessXTimeout", "Idle timeout in seconds (0 disables)", 0),
];
const NUMERIC_LAYOUT: &[(&str, usize, usize)] = &[
    ("/SlowKeys/Delay", 24, 36),
    ("/BounceKeys/Delay", 26, 38),
    ("/MouseKeys/Delay", 28, 40),
    ("/MouseKeys/Interval", 30, 42),
    ("/MouseKeys/TimeToMax", 32, 44),
    ("/MouseKeys/MaxSpeed", 34, 46),
    ("/MouseKeys/Curve", 36, 48),
];
fn invalid(s: &str) -> io::Error {
    io::Error::other(s)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessibilityPreferences {
    pub enabled: u32,
    pub options: u16,
    pub numbers: BTreeMap<String, i32>,
}
impl AccessibilityPreferences {
    pub fn from_values(v: &BTreeMap<String, V>) -> io::Result<Self> {
        let boolean = |key: &str| match v.get(key) {
            None => Ok(false),
            Some(V::Bool(b)) => Ok(*b),
            _ => Err(invalid("Accessibility boolean type")),
        };
        let mut enabled = 0;
        for (key, flag) in [
            ("/StickyKeys", STICKY),
            ("/SlowKeys", SLOW),
            ("/BounceKeys", BOUNCE),
            ("/MouseKeys", MOUSE),
            ("/AccessXKeys", ACCESS_X),
        ] {
            if boolean(key)? {
                enabled |= flag;
            }
        }
        let mut options = 0;
        if boolean("/StickyKeys/LatchToLock")? {
            options |= LATCH_TO_LOCK;
        }
        if boolean("/StickyKeys/TwoKeysDisable")? {
            options |= TWO_KEYS;
        }
        let mut numbers = BTreeMap::new();
        for (path, _, default) in NUMBER_FIELDS {
            let n = match v.get(*path) {
                None => *default,
                Some(V::I32(n)) => *n,
                _ => return Err(invalid("Accessibility numeric values require int32")),
            };
            let valid = if *path == "/MouseKeys/Curve" {
                (-CURVE_LIMIT..=CURVE_LIMIT).contains(&n)
            } else if *path == "/AccessXTimeout" {
                (0..=i32::from(u16::MAX)).contains(&n)
            } else {
                (1..=i32::from(u16::MAX)).contains(&n)
            };
            if !valid {
                return Err(invalid(&format!(
                    "Accessibility value out of range: {path}"
                )));
            }
            numbers.insert((*path).into(), n);
        }
        Ok(Self {
            enabled,
            options,
            numbers,
        })
    }

    fn wire_number(&self, path: &str) -> u16 {
        let n = i64::from(self.numbers[path]);
        let interval = i64::from(self.numbers["/MouseKeys/Interval"]);
        match path {
            "/MouseKeys/TimeToMax" => {
                ((n + interval / 2) / interval).clamp(1, i64::from(u16::MAX)) as u16
            }
            "/MouseKeys/MaxSpeed" => ((n * interval) / MILLIS).clamp(1, i64::from(u16::MAX)) as u16,
            _ => n as u16,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessibilitySnapshot {
    pub enabled: u32,
    pub options: u16,
    pub timeout: u16,
    pub numbers: BTreeMap<String, u16>,
}
impl AccessibilitySnapshot {
    fn decode(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() < SNAPSHOT_BYTES {
            return Err(invalid("Short XKB controls snapshot"));
        }
        Ok(Self {
            enabled: u32_at(bytes, ENABLED)?,
            options: u16_at(bytes, AX_OPTIONS)?,
            timeout: u16_at(bytes, AX_TIMEOUT)?,
            numbers: NUMERIC_LAYOUT
                .iter()
                .map(|(key, at, _)| Ok(((*key).into(), u16_at(bytes, *at)?)))
                .collect::<io::Result<_>>()?,
        })
    }

    pub fn description(&self) -> String {
        let state = |flag| {
            if self.enabled & flag != 0 {
                "enabled"
            } else {
                "disabled"
            }
        };
        format!(
            "Sticky keys: {}\nSlow keys: {} ({} ms)\nBounce keys: {} ({} ms)\nMouse keys: {}\nKeyboard accessibility shortcuts: {}\nIdle timeout: {}",
            state(STICKY),
            state(SLOW),
            self.numbers["/SlowKeys/Delay"],
            state(BOUNCE),
            self.numbers["/BounceKeys/Delay"],
            state(MOUSE),
            state(ACCESS_X),
            if self.enabled & TIMEOUT == 0 {
                "disabled".into()
            } else {
                format!("{} seconds", self.timeout)
            }
        )
    }

    pub fn value(&self) -> serde_json::Value {
        serde_json::json!({"sticky":self.enabled&STICKY!=0,"slow":self.enabled&SLOW!=0,"bounce":self.enabled&BOUNCE!=0,"mouse":self.enabled&MOUSE!=0,"accessx":self.enabled&ACCESS_X!=0,"timeout":self.timeout,"numbers":self.numbers,"options":self.options})
    }
}

pub struct AccessibilityControl {
    control: KeyboardControl,
}
impl AccessibilityControl {
    pub fn connect(display: &str) -> io::Result<Self> {
        Ok(Self {
            control: KeyboardControl::connect(display)?,
        })
    }

    fn read(&mut self) -> io::Result<Vec<u8>> {
        let mut body = Vec::new();
        put16(&mut body, CORE_KEYBOARD);
        put16(&mut body, 0);
        Ok(self
            .control
            .wire
            .request(self.control.opcode, GET_CONTROLS, body)?
            .0)
    }

    pub fn snapshot(&mut self) -> io::Result<AccessibilitySnapshot> {
        AccessibilitySnapshot::decode(&self.read()?)
    }

    pub fn apply(&mut self, p: &AccessibilityPreferences) -> io::Result<AccessibilitySnapshot> {
        if p.enabled & !MODES != 0 || p.options & !OPTIONS != 0 {
            return Err(invalid("Invalid accessibility control mask"));
        }
        // Public models are revalidated before any server request.
        let mut values: BTreeMap<_, _> = p
            .numbers
            .iter()
            .map(|(k, n)| (k.clone(), V::I32(*n)))
            .collect();
        for (key, flag) in [
            ("/StickyKeys", STICKY),
            ("/SlowKeys", SLOW),
            ("/BounceKeys", BOUNCE),
            ("/MouseKeys", MOUSE),
            ("/AccessXKeys", ACCESS_X),
        ] {
            values.insert(key.into(), V::Bool(p.enabled & flag != 0));
        }
        values.insert(
            "/StickyKeys/LatchToLock".into(),
            V::Bool(p.options & LATCH_TO_LOCK != 0),
        );
        values.insert(
            "/StickyKeys/TwoKeysDisable".into(),
            V::Bool(p.options & TWO_KEYS != 0),
        );
        if AccessibilityPreferences::from_values(&values)? != *p {
            return Err(invalid("Incomplete accessibility preferences"));
        }
        self.control.wire.batch_deadline = Some(Instant::now() + BATCH_TIMEOUT);
        self.control.wire.send(GRAB_SERVER, 0, vec![])?;
        let result = (|| {
            let before = self.read()?;
            let current = AccessibilitySnapshot::decode(&before)?;
            let timeout = p.numbers["/AccessXTimeout"] as u16;
            let timeout_value = if timeout == 0 {
                current.timeout.max(1)
            } else {
                timeout
            };
            let mut b = vec![0; CONTROL_BODY];
            b[..2].copy_from_slice(&CORE_KEYBOARD.to_le_bytes());
            let options = (current.options & !OPTIONS) | p.options;
            b[SET_OPTIONS..SET_OPTIONS + 2].copy_from_slice(&options.to_le_bytes());
            for (at, n) in [
                (SET_AFFECT, MODES | TIMEOUT),
                (
                    SET_ENABLED,
                    p.enabled | if timeout > 0 { TIMEOUT } else { 0 },
                ),
                (SET_CHANGE, MODES | MOUSE_ACCEL | TIMEOUT | ENABLE),
            ] {
                b[at..at + WORD].copy_from_slice(&n.to_le_bytes());
            }
            for (key, _, at) in NUMERIC_LAYOUT {
                b[*at..*at + 2].copy_from_slice(&p.wire_number(key).to_le_bytes());
            }
            b[SET_TIMEOUT..SET_TIMEOUT + 2].copy_from_slice(&timeout_value.to_le_bytes());
            let mask = (u32_at(&before, TIMEOUT_CONTROLS_MASK)? & !MODES)
                | if timeout > 0 {
                    MODES
                } else {
                    MODES & !p.enabled
                };
            let vals = u32_at(&before, TIMEOUT_CONTROLS_VALUES)? & !MODES;
            for (at, n) in [(SET_TIMEOUT_MASK, mask), (SET_TIMEOUT_VALUES, vals)] {
                b[at..at + WORD].copy_from_slice(&n.to_le_bytes());
            }
            for (from, to) in [
                (TIMEOUT_OPTIONS_MASK, SET_TIMEOUT_OPTIONS_MASK),
                (TIMEOUT_OPTIONS_VALUES, SET_TIMEOUT_OPTIONS_VALUES),
            ] {
                b[to..to + 2].copy_from_slice(&u16_at(&before, from)?.to_le_bytes());
            }
            self.control
                .wire
                .send(self.control.opcode, SET_CONTROLS, b)?;
            let after = self.snapshot()?;
            if after.enabled & (MODES | TIMEOUT)
                != (p.enabled | if timeout > 0 { TIMEOUT } else { 0 })
                || after.options & OPTIONS != p.options
                || after.timeout != timeout_value
                || NUMERIC_LAYOUT
                    .iter()
                    .any(|(k, _, _)| after.numbers[*k] != p.wire_number(k))
            {
                return Err(invalid("XKB accessibility controls did not read back"));
            }
            Ok(after)
        })();
        self.control.wire.batch_deadline = None;
        let release = self
            .control
            .wire
            .send(UNGRAB_SERVER, 0, vec![])
            .and_then(|_| self.control.wire.request(GET_FOCUS, 0, vec![]).map(drop));
        match result {
            Err(e) => Err(e),
            Ok(s) => {
                release?;
                Ok(s)
            }
        }
    }
}

pub struct AccessibilityService {
    display: String,
    control: AccessibilityControl,
    channel: XfconfChannel,
    previous: Option<AccessibilityPreferences>,
    topology: Vec<u16>,
    pub observed: Option<AccessibilitySnapshot>,
    pub feedback: Vec<String>,
    notifications: Option<crate::desktop_notifications::NotificationClient>,
}
impl AccessibilityService {
    pub fn connect(display: &str) -> io::Result<Self> {
        Ok(Self {
            display: display.into(),
            control: AccessibilityControl::connect(display)?,
            channel: XfconfChannel::connect_session("accessibility").map_err(io::Error::other)?,
            previous: None,
            topology: Vec::new(),
            observed: None,
            feedback: Vec::new(),
            notifications: crate::desktop_notifications::NotificationClient::new(
                crate::desktop_notifications::NotificationPolicy::new(),
            )
            .ok(),
        })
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
            self.channel =
                XfconfChannel::connect_session("accessibility").map_err(io::Error::other)?;
            self.channel.refresh().map_err(io::Error::other)?;
        }
        let preferences = AccessibilityPreferences::from_values(self.channel.cached_properties())?;
        let topology = crate::device_policy::DeviceInventory::connect(&self.display)
            .map_err(|e| invalid(&e.to_string()))?
            .refresh()
            .map_err(|e| invalid(&e.to_string()))?
            .devices
            .into_iter()
            .filter(|d| {
                matches!(
                    d.role,
                    crate::device_policy::DeviceRole::Keyboard
                        | crate::device_policy::DeviceRole::MasterKeyboard
                )
            })
            .map(|d| d.id)
            .collect::<Vec<_>>();
        let next = if self.previous.as_ref() != Some(&preferences) || self.topology != topology {
            self.control.apply(&preferences)?
        } else {
            self.control.snapshot()?
        };
        self.feedback.clear();
        if self
            .observed
            .as_ref()
            .is_none_or(|old| old.enabled & MODES != next.enabled & MODES)
        {
            self.feedback.push(format!(
                "Keyboard accessibility: sticky {}, slow {}, bounce {}, mouse {}",
                next.enabled & STICKY != 0,
                next.enabled & SLOW != 0,
                next.enabled & BOUNCE != 0,
                next.enabled & MOUSE != 0
            ));
        }
        if self.observed.is_some() || next.enabled & MODES != 0 {
            if let Some(client) = &self.notifications {
                for message in &self.feedback {
                    use crate::desktop_notifications::{
                        NotificationExpiration, NotificationRequest, ProductId,
                    };
                    if let Ok(mut request) = ProductId::new("hexface.accessibility")
                        .and_then(|id| NotificationRequest::new(id, message.clone()))
                    {
                        request.app_name = "Hexface".into();
                        request.icon = "preferences-desktop-accessibility".into();
                        request.expiration = NotificationExpiration::Milliseconds(2000);
                        let _ = client.send(request);
                    }
                }
            }
        }
        self.observed = Some(next);
        self.previous = Some(preferences);
        self.topology = topology;
        Ok(())
    }
}

/// Preflight all typed properties and locks before publishing. Xfconf has no multi-key CAS;
/// a backend failure after a successful prefix is reported for explicit reload.
pub fn save(
    channel: &mut XfconfChannel,
    expected: &BTreeMap<String, V>,
    next: &BTreeMap<String, V>,
) -> io::Result<()> {
    AccessibilityPreferences::from_values(next)?;
    channel.refresh().map_err(io::Error::other)?;
    if owned(channel.cached_properties()) != owned(expected) {
        return Err(invalid(
            "Accessibility preferences changed; Reload before applying",
        ));
    }
    for (key, _) in BOOL_FIELDS
        .iter()
        .map(|(k, l)| (*k, *l))
        .chain(NUMBER_FIELDS.iter().map(|(k, l, _)| (*k, *l)))
    {
        if channel.is_locked(key).map_err(io::Error::other)? {
            return Err(invalid(&format!(
                "Accessibility preference is locked: {key}"
            )));
        }
    }
    for (key, value) in owned(next) {
        if channel.cached(&key) != Some(&value) {
            channel.set(&key, value).map_err(|e| {
                invalid(&format!(
                    "Accessibility publication may be partial; Reload: {e}"
                ))
            })?;
        }
    }
    Ok(())
}

pub fn owned(values: &BTreeMap<String, V>) -> BTreeMap<String, V> {
    values
        .iter()
        .filter(|(k, _)| {
            BOOL_FIELDS.iter().any(|(p, _)| *p == k.as_str())
                || NUMBER_FIELDS.iter().any(|(p, _, _)| *p == k.as_str())
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}
