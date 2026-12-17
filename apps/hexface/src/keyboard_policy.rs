//! Module: hexface.keyboard_policy
//! Purpose: Apply native repeat controls and restore/persist observed NumLock intent.
//! Created: 2026-12-07
//! Architecture: A bounded authenticated wire owner fills installed SDK setter gaps. Core/XKB
//! layouts follow installed X.Org XKBproto.h; only repeat and NumLock masks are mutated.

use crate::native_wire::{HEADER, NativeWire, WORD, put16, u32_at};
use crate::xfconf::{XfconfChannel, XfconfValue as V};
use std::collections::BTreeMap;
use std::io;
const BATCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const QUERY_EXTENSION: u8 = 98;
const XKB_NAME: &[u8] = b"XKEYBOARD";
const EXTENSION_PRESENT: usize = 8;
const EXTENSION_OPCODE: usize = 9;
const USE_EXTENSION: u8 = 0;
const GET_STATE: u8 = 4;
const LOCK_STATE: u8 = 5;
const GET_CONTROLS: u8 = 6;
const SET_CONTROLS: u8 = 7;
const CORE_KEYBOARD: u16 = 0x100;
const REPEAT_MASK: u32 = 1;
const ENABLE_MASK: u32 = 1 << 31;
const REPLY_DELAY: usize = 20;
const REPLY_INTERVAL: usize = 22;
const REPLY_ENABLED: usize = 56;
const LOCKED_MODS: usize = 11;
const SET_BODY: usize = 96;
const SET_AFFECT: usize = 20;
const SET_ENABLED: usize = 24;
const SET_CHANGE: usize = 28;
const SET_DELAY: usize = 32;
const SET_INTERVAL: usize = 34;
const LOCK_BODY: usize = 12;
const LOCK_AFFECT: usize = 2;
const LOCK_VALUE: usize = 3;
const GET_MAPPING: u8 = 101;
const GET_MODIFIERS: u8 = 119;
const GRAB_SERVER: u8 = 36;
const UNGRAB_SERVER: u8 = 37;
const GET_FOCUS: u8 = 43;
const NUM_LOCK: u32 = 0xff7f;
const MODIFIER_SLOTS: usize = 8;
const DEFAULT_DELAY: u16 = 500;
const DEFAULT_RATE: u16 = 20;
const MIN_DELAY: u16 = 1;
const MAX_RATE: u16 = 1000;
const MILLIS_PER_SECOND: u16 = 1000;
pub const REPEAT: &str = "/Default/KeyRepeat";
pub const DELAY: &str = "/Default/KeyRepeat/Delay";
pub const RATE: &str = "/Default/KeyRepeat/Rate";
pub const RESTORE: &str = "/Default/RestoreNumlock";
pub const NUMLOCK: &str = "/Default/Numlock";

fn invalid(s: &str) -> io::Error {
    io::Error::other(s)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyboardPreferences {
    pub repeat: bool,
    pub delay: u16,
    pub rate: u16,
    pub restore: bool,
    pub numlock: Option<bool>,
}

impl KeyboardPreferences {
    pub fn from_values(v: &BTreeMap<String, V>) -> io::Result<Self> {
        let boolean = |key, default| match v.get(key) {
            None => Ok(default),
            Some(V::Bool(b)) => Ok(*b),
            _ => Err(invalid("Keyboard boolean type")),
        };
        let number = |key, default| match v.get(key) {
            None => Ok(default),
            Some(V::I32(n)) => u16::try_from(*n).map_err(io::Error::other),
            _ => Err(invalid("Keyboard integer type")),
        };
        let result = Self {
            repeat: boolean(REPEAT, true)?,
            delay: number(DELAY, DEFAULT_DELAY)?,
            rate: number(RATE, DEFAULT_RATE)?,
            restore: boolean(RESTORE, true)?,
            numlock: match v.get(NUMLOCK) {
                None => None,
                Some(V::Bool(b)) => Some(*b),
                _ => return Err(invalid("NumLock boolean type")),
            },
        };
        if result.delay < MIN_DELAY || result.rate == 0 || result.rate > MAX_RATE {
            return Err(invalid(
                "Repeat delay must be 1–65535 ms and rate 1–1000 Hz",
            ));
        }
        Ok(result)
    }

    pub fn interval(&self) -> u16 {
        MILLIS_PER_SECOND / self.rate
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyboardSnapshot {
    pub repeat: bool,
    pub delay: u16,
    pub interval: u16,
    pub numlock: Option<bool>,
}

pub struct KeyboardControl {
    pub(crate) wire: NativeWire,
    pub(crate) opcode: u8,
}

impl KeyboardControl {
    pub fn connect(display: &str) -> io::Result<Self> {
        let mut wire = NativeWire::connect(display)?;
        let mut body = Vec::new();
        put16(&mut body, XKB_NAME.len() as u16);
        put16(&mut body, 0);
        body.extend(XKB_NAME);
        let extension = wire.request(QUERY_EXTENSION, 0, body)?;
        if extension.0[EXTENSION_PRESENT] == 0 {
            return Err(invalid("XKB keyboard controls are unavailable"));
        }
        let opcode = extension.0[EXTENSION_OPCODE];
        let mut version = Vec::new();
        put16(&mut version, 1);
        put16(&mut version, 0);
        let result = wire.request(opcode, USE_EXTENSION, version)?;
        if result.0[1] == 0 {
            return Err(invalid("XKB version unsupported"));
        }
        Ok(Self { wire, opcode })
    }

    fn device() -> Vec<u8> {
        let mut b = Vec::new();
        put16(&mut b, CORE_KEYBOARD);
        put16(&mut b, 0);
        b
    }

    fn numlock_mask(&mut self) -> io::Result<Option<u8>> {
        let first = self.wire.minimum_keycode;
        let count = self.wire.maximum_keycode - first + 1;
        let map = self
            .wire
            .request(GET_MAPPING, 0, vec![first, count, 0, 0])?;
        let width = usize::from(map.0[1]);
        if width == 0 || map.0.len() != HEADER + usize::from(count) * width * WORD {
            return Err(invalid("Keyboard symbol map extent"));
        }
        let modifiers = self.wire.request(GET_MODIFIERS, 0, vec![])?;
        let per = usize::from(modifiers.0[1]);
        let keys = modifiers
            .0
            .get(HEADER..HEADER + MODIFIER_SLOTS * per)
            .ok_or_else(|| invalid("Modifier map extent"))?;
        let mut mask = 0u8;
        for slot in 0..MODIFIER_SLOTS {
            for key in &keys[slot * per..(slot + 1) * per] {
                if *key < first || *key > self.wire.maximum_keycode {
                    continue;
                }
                let offset = HEADER + usize::from(*key - first) * width * WORD;
                if (0..width).any(|i| u32_at(&map.0, offset + i * WORD).ok() == Some(NUM_LOCK)) {
                    mask |= 1 << slot;
                }
            }
        }
        Ok((mask.count_ones() == 1).then_some(mask))
    }

    pub fn snapshot(&mut self) -> io::Result<KeyboardSnapshot> {
        let controls = self
            .wire
            .request(self.opcode, GET_CONTROLS, Self::device())?;
        let state = self.wire.request(self.opcode, GET_STATE, Self::device())?;
        let mask = self.numlock_mask()?;
        Ok(KeyboardSnapshot {
            repeat: controls.u32(REPLY_ENABLED)? & REPEAT_MASK != 0,
            delay: controls.u16(REPLY_DELAY)?,
            interval: controls.u16(REPLY_INTERVAL)?,
            numlock: mask.map(|m| state.0[LOCKED_MODS] & m != 0),
        })
    }

    /// Startup restoration compares a fresh lock observation under GrabServer. Later preference
    /// refreshes change repeat only, so a user's NumLock toggle is never reapplied continuously.
    pub fn apply(
        &mut self,
        p: &KeyboardPreferences,
        startup: Option<KeyboardSnapshot>,
    ) -> io::Result<KeyboardSnapshot> {
        if p.delay < MIN_DELAY || p.rate == 0 || p.rate > MAX_RATE {
            return Err(invalid("Repeat values out of range"));
        }
        self.wire.batch_deadline = Some(std::time::Instant::now() + BATCH_TIMEOUT);
        self.wire.send(GRAB_SERVER, 0, vec![])?;
        let result = (|| {
            let current = self.snapshot()?;
            let mut body = vec![0; SET_BODY];
            body[..2].copy_from_slice(&CORE_KEYBOARD.to_le_bytes());
            for (at, value) in [
                (SET_AFFECT, REPEAT_MASK),
                (SET_ENABLED, if p.repeat { REPEAT_MASK } else { 0 }),
                (SET_CHANGE, REPEAT_MASK | ENABLE_MASK),
            ] {
                body[at..at + WORD].copy_from_slice(&value.to_le_bytes());
            }
            body[SET_DELAY..SET_DELAY + 2].copy_from_slice(&p.delay.to_le_bytes());
            body[SET_INTERVAL..SET_INTERVAL + 2].copy_from_slice(&p.interval().to_le_bytes());
            self.wire.send(self.opcode, SET_CONTROLS, body)?;
            if p.restore && startup.is_some_and(|s| s.numlock == current.numlock) {
                if let (Some(wanted), Some(mask)) = (p.numlock, self.numlock_mask()?) {
                    let mut body = vec![0; LOCK_BODY];
                    body[..2].copy_from_slice(&CORE_KEYBOARD.to_le_bytes());
                    body[LOCK_AFFECT] = mask;
                    body[LOCK_VALUE] = if wanted { mask } else { 0 };
                    self.wire.send(self.opcode, LOCK_STATE, body)?;
                }
            }
            self.wire.request(GET_FOCUS, 0, vec![])?;
            let after = self.snapshot()?;
            if after.repeat != p.repeat || after.delay != p.delay || after.interval != p.interval()
            {
                return Err(invalid("Server did not accept keyboard repeat controls"));
            }
            Ok(after)
        })();
        self.wire.batch_deadline = None;
        let ungrab = self
            .wire
            .send(UNGRAB_SERVER, 0, vec![])
            .and_then(|_| self.wire.request(GET_FOCUS, 0, vec![]).map(drop));
        match result {
            Err(error) => Err(error),
            Ok(state) => {
                ungrab?;
                Ok(state)
            }
        }
    }
}

pub struct KeyboardService {
    control: KeyboardControl,
    channel: XfconfChannel,
    preferences: Option<KeyboardPreferences>,
    startup: Option<KeyboardSnapshot>,
    observed: Option<bool>,
}

impl KeyboardService {
    pub fn connect(display: &str) -> io::Result<Self> {
        let mut control = KeyboardControl::connect(display)?;
        let startup = Some(control.snapshot()?);
        let channel = XfconfChannel::connect_session("keyboards").map_err(io::Error::other)?;
        Ok(Self {
            control,
            channel,
            preferences: None,
            startup,
            observed: None,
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
            self.channel = XfconfChannel::connect_session("keyboards").map_err(io::Error::other)?;
            self.channel.refresh().map_err(io::Error::other)?;
        }
        let preferences = KeyboardPreferences::from_values(self.channel.cached_properties())?;
        let repeat_changed = self.preferences.as_ref().is_none_or(|p| {
            p.repeat != preferences.repeat
                || p.delay != preferences.delay
                || p.rate != preferences.rate
        });
        let state = if repeat_changed {
            self.control.apply(&preferences, self.startup.take())?
        } else {
            self.control.snapshot()?
        };
        self.startup = None;
        if self.observed != state.numlock {
            if let Some(value) = state.numlock {
                if !self.channel.is_locked(NUMLOCK).map_err(io::Error::other)?
                    && self.channel.cached(NUMLOCK) != Some(&V::Bool(value))
                {
                    self.channel
                        .set(NUMLOCK, V::Bool(value))
                        .map_err(io::Error::other)?;
                }
            }
            self.observed = state.numlock;
        }
        self.preferences = Some(preferences);
        Ok(())
    }
}
