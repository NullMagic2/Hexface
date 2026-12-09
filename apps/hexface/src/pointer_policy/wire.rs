//! Module: hexface.pointer_policy.wire
//! Purpose: Bound XI2 property and XI1 pointer feedback requests absent from SDK setters.
//! Created: 2026-12-07
//! Architecture: One authenticated wire owner checks fresh device identity under a short server
//! grab. Protocol layouts follow installed XI2proto.h/XIproto.h; no raw pointers or C linkage.
use super::*;
use crate::native_wire::{NativeWire, put16, put32, u16_at};
const XI_NAME: &[u8] = b"XInputExtension";
const QUERY_DEVICE: u8 = 48;
const GET_PROPERTY: u8 = 59;
const CHANGE_PROPERTY: u8 = 57;
const MAX_ITEMS: usize = 256;

const QUERY_EXTENSION: u8 = 98;
const EXTENSION_PRESENT: usize = 8;
const EXTENSION_OPCODE: usize = 9;
const XI_VERSION: u8 = 47;
const XI_MAJOR: u16 = 2;
const XI_MINOR: u16 = 0;
const XI_SELECT_EVENTS: u8 = 46;
const XI_DELETE_PROPERTY: u8 = 58;
const INTERN_ATOM: u8 = 16;
const ATOM_RESULT: usize = 8;
const GET_FOCUS: u8 = 43;
const GET_MODIFIERS: u8 = 119;
const MODIFIER_SLOTS: usize = 8;
const MODIFIER_WIDTH: usize = 1;
const GENERIC_EVENT: u8 = 35;
const EVENT_EXTENSION: usize = 1;
const EVENT_KIND: usize = 8;
const EVENT_DETAIL: usize = 16;
const RAW_KEY_PRESS: u16 = 13;
const RAW_KEY_RELEASE: u16 = 14;
const ALL_MASTER_DEVICES: u16 = 1;
const ONE_MASK_WORD: u16 = 1;
const HEADER: usize = 32;
const WORD: usize = 4;
const PROPERTY_KIND: usize = 8;
const PROPERTY_REMAINING: usize = 12;
const PROPERTY_COUNT: usize = 16;
const PROPERTY_FORMAT: usize = 20;
pub(super) const INTEGER: u32 = 19;
pub(super) const STRING: u32 = 31;
pub(super) const BYTE_BITS: u8 = 8;
const HALF_BITS: u8 = 16;
const WORD_BITS: u8 = 32;
const PRODUCT_BYTES: usize = 8;
const DEVICE_COUNT: usize = 8;
const DEVICE_ID: usize = 32;
const DEVICE_ROLE: usize = 34;
const DEVICE_CLASSES: usize = 38;
const DEVICE_NAME_LENGTH: usize = 40;
const DEVICE_ENABLED: usize = 42;
const DEVICE_NAME: usize = 44;
const SLAVE_POINTER: u16 = 3;
const FLOATING_DEVICE: u16 = 5;
const XI1_ID_LIMIT: u8 = 128;
const OPEN_DEVICE: u8 = 3;
const SET_DEVICE_MODE: u8 = 5;
const GET_BUTTONS: u8 = 28;
const SET_BUTTONS: u8 = 29;
const GET_FEEDBACK: u8 = 22;
const SET_FEEDBACK: u8 = 23;
const LEGACY_RESULT: usize = 8;
const CLASS_KIND: usize = 0;
const CLASS_LENGTH: usize = 2;
const VALUATOR_CLASS: u16 = 2;
const VALUATOR_BYTES: usize = 44;
const VALUATOR_MODE: usize = 40;
const POINTER_FEEDBACK_CLASS: u8 = 1;
const POINTER_FEEDBACK_BYTES: usize = 12;
const ALL_POINTER_FEEDBACK: u32 = 7;
pub(super) const ACCEL_NUMERATOR: usize = 6;
pub(super) const ACCEL_DENOMINATOR: usize = 8;
pub(super) const ACCEL_THRESHOLD: usize = 10;
pub(super) const CONTROL_HALF: usize = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Property {
    pub kind: u32,
    pub format: u8,
    pub data: Vec<u8>,
}

pub(super) struct Wire {
    pub wire: NativeWire,
    opcode: u8,
    float: u32,
}
impl Wire {
    pub fn connect(display: &str) -> io::Result<Self> {
        let mut wire = NativeWire::connect(display)?;
        let mut body = Vec::new();
        put16(&mut body, XI_NAME.len() as u16);
        put16(&mut body, 0);
        body.extend(XI_NAME);
        let extension = wire.request(QUERY_EXTENSION, 0, body)?;
        if extension.0[EXTENSION_PRESENT] == 0 {
            return Err(invalid("XInput extension unavailable"));
        }
        let opcode = extension.0[EXTENSION_OPCODE];
        let mut version = Vec::new();
        put16(&mut version, XI_MAJOR);
        put16(&mut version, XI_MINOR);
        wire.request(opcode, XI_VERSION, version)?;
        let mut result = Self {
            wire,
            opcode,
            float: 0,
        };
        result.float = result.atom("FLOAT")?;
        Ok(result)
    }

    pub fn select_typing(&mut self) -> io::Result<()> {
        self.wire.captured_events = Some(Vec::new());
        let mut body = Vec::new();
        put32(&mut body, self.wire.root);
        put16(&mut body, 1);
        put16(&mut body, 0);
        put16(&mut body, ALL_MASTER_DEVICES);
        put16(&mut body, ONE_MASK_WORD);
        put32(&mut body, (1 << RAW_KEY_PRESS) | (1 << RAW_KEY_RELEASE));
        self.wire.send(self.opcode, XI_SELECT_EVENTS, body)?;
        self.wire.request(GET_FOCUS, 0, vec![])?;
        Ok(())
    }

    pub fn typing(&mut self) -> io::Result<bool> {
        let modifiers = self.wire.request(GET_MODIFIERS, 0, vec![])?;
        let count = usize::from(modifiers.0[MODIFIER_WIDTH]) * MODIFIER_SLOTS;
        let ignored = modifiers
            .0
            .get(HEADER..HEADER + count)
            .ok_or_else(|| invalid("Typing modifier map extent"))?;
        self.wire.request(GET_FOCUS, 0, vec![])?;
        let events = std::mem::take(
            self.wire
                .captured_events
                .as_mut()
                .ok_or_else(|| invalid("Typing events are not selected"))?,
        );
        Ok(events.iter().any(|e| {
            e.first() == Some(&GENERIC_EVENT)
                && e.get(EVENT_EXTENSION) == Some(&self.opcode)
                && matches!(u16_at(e, EVENT_KIND), Ok(RAW_KEY_PRESS | RAW_KEY_RELEASE))
                && crate::native_wire::u32_at(e, EVENT_DETAIL)
                    .ok()
                    .is_some_and(|code| {
                        code > 0 && code <= u32::from(u8::MAX) && !ignored.contains(&(code as u8))
                    })
        }))
    }

    pub fn atom(&mut self, name: &str) -> io::Result<u32> {
        let mut b = Vec::new();
        put16(&mut b, u16::try_from(name.len()).map_err(io::Error::other)?);
        put16(&mut b, 0);
        b.extend(name.as_bytes());
        self.wire.request(INTERN_ATOM, 1, b)?.u32(ATOM_RESULT)
    }

    pub fn create_atom(&mut self, name: &str) -> io::Result<u32> {
        let mut b = Vec::new();
        put16(&mut b, name.len() as u16);
        put16(&mut b, 0);
        b.extend(name.as_bytes());
        self.wire.request(INTERN_ATOM, 0, b)?.u32(ATOM_RESULT)
    }

    pub fn delete(&mut self, device: u16, atom: u32) -> io::Result<()> {
        let mut b = Vec::new();
        put16(&mut b, device);
        put16(&mut b, 0);
        put32(&mut b, atom);
        self.wire.send(self.opcode, XI_DELETE_PROPERTY, b)?;
        self.wire.request(GET_FOCUS, 0, vec![])?;
        Ok(())
    }

    pub fn property(&mut self, device: u16, atom: u32) -> io::Result<Option<Property>> {
        if atom == 0 {
            return Ok(None);
        }
        let mut b = Vec::new();
        put16(&mut b, device);
        put16(&mut b, 0);
        put32(&mut b, atom);
        put32(&mut b, 0);
        put32(&mut b, 0);
        put32(&mut b, MAX_ITEMS as u32);
        let r = self.wire.request(self.opcode, GET_PROPERTY, b)?;
        let kind = r.u32(PROPERTY_KIND)?;
        if kind == 0 {
            return Ok(None);
        }
        let format = r.0[PROPERTY_FORMAT];
        let count = r.u32(PROPERTY_COUNT)? as usize;
        if ![BYTE_BITS, HALF_BITS, WORD_BITS].contains(&format)
            || count > MAX_ITEMS
            || r.u32(PROPERTY_REMAINING)? != 0
        {
            return Err(invalid("Pointer property size/format bound"));
        }
        let length = count * usize::from(format) / usize::from(BYTE_BITS);
        let data =
            r.0.get(HEADER..HEADER + length)
                .ok_or_else(|| invalid("Truncated pointer property"))?
                .to_vec();
        Ok(Some(Property { kind, format, data }))
    }

    pub fn set(&mut self, device: u16, atom: u32, p: &Property) -> io::Result<()> {
        let mut b = Vec::new();
        put16(&mut b, device);
        b.extend([0, p.format]);
        put32(&mut b, atom);
        put32(&mut b, p.kind);
        put32(
            &mut b,
            (p.data.len() * usize::from(BYTE_BITS) / usize::from(p.format)) as u32,
        );
        b.extend(&p.data);
        self.wire.send(self.opcode, CHANGE_PROPERTY, b)?;
        if self.property(device, atom)?.as_ref() != Some(p) {
            return Err(invalid("Pointer property write did not read back"));
        }
        Ok(())
    }

    pub fn matches(&mut self, d: &InputDevice) -> io::Result<()> {
        let mut b = Vec::new();
        put16(&mut b, d.id);
        put16(&mut b, 0);
        let r = self.wire.request(self.opcode, QUERY_DEVICE, b)?;
        let role = match d.role {
            DeviceRole::Pointer => SLAVE_POINTER,
            DeviceRole::Floating => FLOATING_DEVICE,
            _ => {
                return Err(invalid(
                    "Only physical/slave pointer profiles may be written",
                ));
            }
        };
        let length = r.u16(DEVICE_NAME_LENGTH)? as usize;
        if r.u16(DEVICE_COUNT)? != 1
            || r.u16(DEVICE_ID)? != d.id
            || r.u16(DEVICE_ROLE)? != role
            || r.0.get(DEVICE_ENABLED).copied() != Some(u8::from(d.enabled))
            || r.0.get(DEVICE_NAME..DEVICE_NAME + length) != Some(d.name.as_bytes())
        {
            return Err(invalid("Pointer identity changed before mutation"));
        }
        let atom = self.atom("Device Product ID")?;
        let product = self.property(d.id, atom)?;
        let current = product
            .filter(|p| p.kind == INTEGER && p.format == WORD_BITS && p.data.len() == PRODUCT_BYTES)
            .map(|p| {
                [
                    u32::from_le_bytes(p.data[..WORD].try_into().unwrap()),
                    u32::from_le_bytes(p.data[WORD..].try_into().unwrap()),
                ]
            });
        if current != d.product {
            return Err(invalid("Pointer product identity changed"));
        }
        Ok(())
    }

    pub fn encode(&mut self, name: &str, value: &V, current: &Property) -> io::Result<Property> {
        if self.float == 0 {
            self.float = self.atom("FLOAT")?;
        }
        let values = match value {
            V::Array(v) => v.clone(),
            v => vec![v.clone()],
        };
        let count = current.data.len() * usize::from(BYTE_BITS) / usize::from(current.format);
        if values.len() != count || count == 0 {
            return Err(invalid("Pointer property element count mismatch"));
        }
        let mut data = Vec::new();
        for value in values {
            if current.kind == INTEGER {
                let n = match value {
                    V::Bool(b) => i64::from(b),
                    V::I32(n) => i64::from(n),
                    _ => return Err(invalid("Pointer integer property type")),
                };
                match current.format {
                    BYTE_BITS => data.push(u8::try_from(n).map_err(io::Error::other)?),
                    HALF_BITS => {
                        data.extend(i16::try_from(n).map_err(io::Error::other)?.to_le_bytes())
                    }
                    WORD_BITS => {
                        data.extend(i32::try_from(n).map_err(io::Error::other)?.to_le_bytes())
                    }
                    _ => return Err(invalid("Pointer integer format")),
                }
            } else if self.float != 0 && current.kind == self.float && current.format == WORD_BITS {
                let V::Double(n) = value else {
                    return Err(invalid("Pointer FLOAT requires a finite double"));
                };
                if !n.is_finite()
                    || !(n as f32).is_finite()
                    || (name == "libinput Accel Speed" && !(-1.0..=1.0).contains(&n))
                {
                    return Err(invalid("Pointer FLOAT range"));
                }
                data.extend((n as f32).to_le_bytes());
            } else {
                return Err(invalid("Unsupported pointer property type"));
            }
        }
        if name.contains("Enabled")
            && current.kind == INTEGER
            && (current.format != BYTE_BITS || data.iter().any(|n| *n > 1))
        {
            return Err(invalid("Enabled properties require boolean bytes"));
        }
        Ok(Property {
            kind: current.kind,
            format: current.format,
            data,
        })
    }

    fn legacy(&mut self, device: u16) -> io::Result<u8> {
        let id = u8::try_from(device)
            .ok()
            .filter(|id| *id < XI1_ID_LIMIT)
            .ok_or_else(|| invalid("Device cannot be addressed by XI1 fallback"))?;
        self.wire
            .request(self.opcode, OPEN_DEVICE, vec![id, 0, 0, 0])?;
        Ok(id)
    }

    pub fn mode(&mut self, device: u16) -> io::Result<PointerMode> {
        let mut b = Vec::new();
        put16(&mut b, device);
        put16(&mut b, 0);
        let r = self.wire.request(self.opcode, QUERY_DEVICE, b)?;
        let mut at = DEVICE_NAME + (r.u16(DEVICE_NAME_LENGTH)? as usize).div_ceil(WORD) * WORD;
        let mut mode = None;
        for _ in 0..r.u16(DEVICE_CLASSES)? {
            let kind = r.u16(at + CLASS_KIND)?;
            let size = usize::from(r.u16(at + CLASS_LENGTH)?) * WORD;
            if size < WORD || at + size > r.0.len() {
                return Err(invalid("Pointer class extent"));
            }
            if kind == VALUATOR_CLASS && size >= VALUATOR_BYTES {
                let value = match r.0[at + VALUATOR_MODE] {
                    0 => PointerMode::Relative,
                    1 => PointerMode::Absolute,
                    _ => return Err(invalid("Pointer valuator mode")),
                };
                if mode.is_some_and(|old| old != value) {
                    return Err(invalid("Mixed pointer modes cannot be changed by XI1"));
                }
                mode = Some(value);
            }
            at += size;
        }
        mode.ok_or_else(|| invalid("Pointer mode unavailable"))
    }

    pub fn set_mode(&mut self, device: u16, mode: PointerMode) -> io::Result<()> {
        let id = self.legacy(device)?;
        let reply =
            self.wire
                .request(self.opcode, SET_DEVICE_MODE, vec![id, mode.value(), 0, 0])?;
        if reply.0[LEGACY_RESULT] != 0 || self.mode(device)? != mode {
            return Err(invalid("Driver refused pointer mode"));
        }
        Ok(())
    }

    pub fn buttons(&mut self, device: u16) -> io::Result<Vec<u8>> {
        let id = self.legacy(device)?;
        let r = self
            .wire
            .request(self.opcode, GET_BUTTONS, vec![id, 0, 0, 0])?;
        let count = usize::from(r.0[LEGACY_RESULT]);
        Ok(r.0
            .get(HEADER..HEADER + count)
            .ok_or_else(|| invalid("Pointer button map extent"))?
            .to_vec())
    }

    pub fn set_buttons(&mut self, device: u16, buttons: &[u8]) -> io::Result<()> {
        let id = self.legacy(device)?;
        let mut b = vec![
            id,
            u8::try_from(buttons.len()).map_err(io::Error::other)?,
            0,
            0,
        ];
        b.extend(buttons);
        let r = self.wire.request(self.opcode, SET_BUTTONS, b)?;
        if r.0[LEGACY_RESULT] != 0 || self.buttons(device)? != buttons {
            return Err(invalid("Pointer button mapping is busy or refused"));
        }
        Ok(())
    }

    pub fn feedback(&mut self, device: u16) -> io::Result<Vec<u8>> {
        let id = self.legacy(device)?;
        let r = self
            .wire
            .request(self.opcode, GET_FEEDBACK, vec![id, 0, 0, 0])?;
        let mut at = HEADER;
        for _ in 0..r.u16(LEGACY_RESULT)? {
            let length = usize::from(u16_at(&r.0, at + CLASS_LENGTH)?);
            if length < WORD {
                return Err(invalid("Pointer feedback length"));
            }
            let data =
                r.0.get(at..at + length)
                    .ok_or_else(|| invalid("Pointer feedback extent"))?;
            if data[CLASS_KIND] == POINTER_FEEDBACK_CLASS && length == POINTER_FEEDBACK_BYTES {
                return Ok(data.to_vec());
            }
            at += length;
        }
        Err(invalid("Pointer acceleration feedback unavailable"))
    }

    pub fn set_feedback(&mut self, device: u16, state: &[u8]) -> io::Result<()> {
        let id = self.legacy(device)?;
        let mut b = Vec::new();
        put32(&mut b, ALL_POINTER_FEEDBACK);
        b.extend([id, state[CLASS_KIND], 0, 0]);
        b.extend(state);
        self.wire.send(self.opcode, SET_FEEDBACK, b)?;
        if self.feedback(device)? != state {
            return Err(invalid("Pointer feedback did not read back"));
        }
        Ok(())
    }
}
