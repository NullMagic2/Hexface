//! Module: hexface.color_policy.calibration
//! Purpose: Validate calibration curves and own absolute, readback-checked CRTC gamma changes.
//! Created: 2026-12-08
//! Architecture: Profile curves are separate from ICC pixel transforms. The color-policy lease
//! guards one cooperative calibration selection; foreign ramp changes relinquish native writes.
//! VCGT record layout/formula verified against Little CMS 2.16, Marti Maria Saguer (MIT).
use super::*;
use crate::display_modes::Snapshot;
use crate::native_wire::{NativeWire, Reply, WireRequestError, put16};
const VCGT_ENCODING: usize = 8;
const VCGT_CHANNELS: usize = 12;
const VCGT_COUNT: usize = 14;
const VCGT_ENTRY_BYTES: usize = 16;
const VCGT_FORMULA_START: usize = 12;
const VCGT_FORMULA_STRIDE: usize = 12;
const FIXED_BYTES: usize = 4;
const EXTENSION_PRESENT: usize = 8;
const EXTENSION_OPCODE: usize = 9;
const REPLY_VALUE: usize = 8;
const WORD_BYTES: usize = 4;
const SHORT_BYTES: usize = 2;
const RGB_CHANNELS: usize = 3;
const BYTE_TO_SHORT: u16 = u16::MAX / u8::MAX as u16;
const VCGT_TABLE_HEADER: usize = 18;
const VCGT_FORMULA_BYTES: usize = 48;
const MAX_SAMPLES: usize = 4096;
const FIXED_ONE: f64 = 65536.0;
const MAX_GAMMA: f64 = 16.0;
const MAX_RAMP: f64 = u16::MAX as f64;
const QUERY_EXTENSION: u8 = 98;
const GET_SELECTION: u8 = 23;
const SET_SELECTION: u8 = 22;
const INTERN_ATOM: u8 = 16;
const GET_GAMMA_SIZE: u8 = 22;
const GET_GAMMA: u8 = 23;
const SET_GAMMA: u8 = 24;
const GET_FOCUS: u8 = 43;
const REPLY_SIZE: usize = 8;
const DATA: usize = 32;
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CalibrationMode {
    #[default]
    External,
    Native,
}
impl CalibrationMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::External => "external",
            Self::Native => "native",
        }
    }
    pub fn parse(s: &str) -> io::Result<Self> {
        match s {
            "external" => Ok(Self::External),
            "native" => Ok(Self::Native),
            _ => Err(invalid("Calibration requires native or external")),
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CalibrationCurve {
    pub channels: [Vec<u16>; 3],
}
fn half(bytes: &[u8], at: usize) -> io::Result<u16> {
    Ok(u16::from_be_bytes(
        bytes
            .get(at..at + 2)
            .ok_or_else(|| invalid("Truncated calibration table"))?
            .try_into()
            .unwrap(),
    ))
}
impl CalibrationCurve {
    pub fn from_icc(bytes: &[u8]) -> io::Result<Option<Self>> {
        for n in 0..word(bytes, PROFILE_HEADER)? as usize {
            let at = PROFILE_HEADER + TAG_COUNT_BYTES + n * TAG_RECORD_BYTES;
            if &bytes[at..at + 4] != b"vcgt" {
                continue;
            }
            let start = word(bytes, at + 4)? as usize;
            let length = word(bytes, at + 8)? as usize;
            let tag = bytes
                .get(
                    start
                        ..start
                            .checked_add(length)
                            .ok_or_else(|| invalid("Calibration size overflow"))?,
                )
                .ok_or_else(|| invalid("Calibration outside profile"))?;
            return Self::parse(tag).map(Some);
        }
        Ok(None)
    }
    pub fn parse(tag: &[u8]) -> io::Result<Self> {
        if tag.get(..8) != Some(b"vcgt\0\0\0\0".as_slice()) {
            return Err(invalid("Invalid calibration tag"));
        }
        let channels = match word(tag, VCGT_ENCODING)? {
            0 => {
                let channels = usize::from(half(tag, VCGT_CHANNELS)?);
                let count = usize::from(half(tag, VCGT_COUNT)?);
                let width = usize::from(half(tag, VCGT_ENTRY_BYTES)?);
                if ![1, 3].contains(&channels)
                    || !(2..=MAX_SAMPLES).contains(&count)
                    || ![1, 2].contains(&width)
                    || tag.len() != VCGT_TABLE_HEADER + channels * count * width
                {
                    return Err(invalid("Unsupported or truncated calibration table"));
                }
                let mut data: [Vec<u16>; 3] = std::array::from_fn(|_| Vec::new());
                for (channel, values) in data.iter_mut().enumerate() {
                    let source = if channels == 1 { 0 } else { channel };
                    for n in 0..count {
                        let at = VCGT_TABLE_HEADER + (source * count + n) * width;
                        values.push(if width == 1 {
                            u16::from(tag[at]) * BYTE_TO_SHORT
                        } else {
                            half(tag, at)?
                        });
                    }
                }
                data
            }
            1 => {
                if tag.len() != VCGT_FORMULA_BYTES {
                    return Err(invalid("Truncated calibration formula"));
                }
                let mut data: [Vec<u16>; 3] = std::array::from_fn(|_| Vec::new());
                for (c, values) in data.iter_mut().enumerate() {
                    let at = VCGT_FORMULA_START + c * VCGT_FORMULA_STRIDE;
                    let gamma = f64::from(word(tag, at)?) / FIXED_ONE;
                    let min = f64::from(word(tag, at + FIXED_BYTES)?) / FIXED_ONE;
                    let max = f64::from(word(tag, at + 2 * FIXED_BYTES)?) / FIXED_ONE;
                    if gamma <= 0.0 || gamma > MAX_GAMMA || min >= max || max > 1.0 {
                        return Err(invalid("Unsupported calibration formula"));
                    }
                    for n in 0..MAX_SAMPLES {
                        let x = n as f64 / (MAX_SAMPLES - 1) as f64;
                        values
                            .push(((min + (max - min) * x.powf(gamma)) * MAX_RAMP).round() as u16);
                    }
                }
                data
            }
            _ => return Err(invalid("Unsupported calibration encoding")),
        };
        let result = Self { channels };
        result.validate()?;
        Ok(result)
    }
    pub fn validate(&self) -> io::Result<()> {
        let n = self.channels[0].len();
        if !(2..=MAX_SAMPLES).contains(&n)
            || self
                .channels
                .iter()
                .any(|c| c.len() != n || c.windows(2).any(|p| p[0] > p[1]))
        {
            return Err(invalid(
                "Calibration curves must be bounded monotonic RGB tables",
            ));
        }
        Ok(())
    }
    pub fn resample(&self, size: usize) -> io::Result<Self> {
        self.validate()?;
        if !(2..=MAX_SAMPLES).contains(&size) {
            return Err(invalid("Unsupported native gamma ramp size"));
        }
        let mut result = Self {
            channels: std::array::from_fn(|_| Vec::with_capacity(size)),
        };
        for (c, out) in result.channels.iter_mut().enumerate() {
            let input = &self.channels[c];
            for n in 0..size {
                let position = n * (input.len() - 1);
                let index = position / (size - 1);
                let fraction = position % (size - 1);
                let next = (index + 1).min(input.len() - 1);
                let value = (u64::from(input[index]) * (size - 1 - fraction) as u64
                    + u64::from(input[next]) * fraction as u64
                    + (size - 1) as u64 / 2)
                    / (size - 1) as u64;
                out.push(value as u16);
            }
        }
        Ok(result)
    }
}
#[derive(Clone)]
struct Applied {
    before: CalibrationCurve,
    after: CalibrationCurve,
}
#[derive(Default)]
pub(crate) struct GammaManager {
    opcode: Option<u8>,
    selection: Option<u32>,
    slots: BTreeMap<u32, Applied>,
    blocked: BTreeSet<u32>,
}
fn body(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|n| n.to_le_bytes()).collect()
}
fn request(w: &mut NativeWire, op: u8, minor: u8, b: Vec<u8>) -> io::Result<Reply> {
    let sequence = w.send(op, minor, b)?;
    let result = w.reply(sequence);
    if result.as_ref().is_err_and(|e| {
        e.get_ref()
            .is_none_or(|cause| !cause.is::<WireRequestError>())
    }) {
        let _ = w.stream.shutdown(std::net::Shutdown::Both);
    }
    result
}
impl GammaManager {
    fn initialize(&mut self, w: &mut NativeWire) -> io::Result<()> {
        if self.opcode.is_some() {
            return Ok(());
        }
        let mut b = Vec::new();
        put16(&mut b, 5);
        put16(&mut b, 0);
        b.extend(b"RANDR");
        let r = request(w, QUERY_EXTENSION, 0, b)?;
        if r.0[EXTENSION_PRESENT] == 0 {
            return Err(invalid("RandR gamma unavailable"));
        }
        self.opcode = Some(r.0[EXTENSION_OPCODE]);
        let name = format!("_HEXFACE_CALIBRATION_S{}", w.screen);
        let mut b = Vec::new();
        put16(&mut b, name.len() as u16);
        put16(&mut b, 0);
        b.extend(name.as_bytes());
        self.selection = Some(request(w, INTERN_ATOM, 0, b)?.u32(REPLY_VALUE)?);
        Ok(())
    }
    fn owner(&self, w: &mut NativeWire) -> io::Result<u32> {
        request(w, GET_SELECTION, 0, body(&[self.selection.unwrap()]))?.u32(8)
    }
    fn read(&self, w: &mut NativeWire, crtc: u32) -> io::Result<CalibrationCurve> {
        let op = self.opcode.unwrap();
        let size = usize::from(request(w, op, GET_GAMMA_SIZE, body(&[crtc]))?.u16(REPLY_SIZE)?);
        if !(2..=MAX_SAMPLES).contains(&size) {
            return Err(invalid("Unsupported CRTC gamma capacity"));
        }
        let r = request(w, op, GET_GAMMA, body(&[crtc]))?;
        if usize::from(r.u16(REPLY_SIZE)?) != size
            || r.0.len() != (DATA + size * RGB_CHANNELS * SHORT_BYTES).next_multiple_of(WORD_BYTES)
        {
            return Err(invalid("Invalid CRTC gamma readback"));
        }
        let channels = std::array::from_fn(|c| {
            (0..size)
                .map(|n| {
                    u16::from_le_bytes(
                        r.0[DATA + (c * size + n) * SHORT_BYTES
                            ..DATA + (c * size + n) * SHORT_BYTES + SHORT_BYTES]
                            .try_into()
                            .unwrap(),
                    )
                })
                .collect()
        });
        Ok(CalibrationCurve { channels })
    }
    fn write(&self, w: &mut NativeWire, crtc: u32, curve: &CalibrationCurve) -> io::Result<()> {
        let size = curve.channels[0].len();
        let mut b = body(&[crtc]);
        put16(&mut b, size as u16);
        put16(&mut b, 0);
        for c in &curve.channels {
            for n in c {
                put16(&mut b, *n);
            }
        }
        w.send(self.opcode.unwrap(), SET_GAMMA, b)?;
        request(w, GET_FOCUS, 0, vec![])?;
        if self.read(w, crtc)? != *curve {
            return Err(invalid("CRTC gamma write was not retained"));
        }
        Ok(())
    }
    pub(crate) fn reconcile(
        &mut self,
        w: &mut NativeWire,
        owner: u32,
        plan: &ColorPlan,
        topology: &Snapshot,
    ) -> io::Result<Value> {
        let mut desired: BTreeMap<u32, CalibrationCurve> = BTreeMap::new();
        let mut conflicts = BTreeSet::new();
        for output in &plan.outputs {
            if output.calibration != CalibrationMode::Native {
                continue;
            }
            let Some(curve) = output
                .profile
                .and_then(|id| plan.profiles.get(&id))
                .and_then(|p| p.calibration.as_ref())
            else {
                continue;
            };
            let Some(native) = topology
                .outputs
                .iter()
                .find(|o| o.id == output.output.id && o.crtc != 0)
            else {
                continue;
            };
            if desired
                .get(&native.crtc)
                .is_some_and(|previous| previous != curve)
            {
                conflicts.insert(native.crtc);
            }
            desired.insert(native.crtc, curve.clone());
        }
        for native in &topology.outputs {
            if let Some(curve) = desired.get(&native.crtc) {
                let policy = plan.outputs.iter().find(|o| o.output.id == native.id);
                if policy.is_none_or(|p| {
                    p.calibration != CalibrationMode::Native
                        || p.profile
                            .and_then(|id| plan.profiles.get(&id))
                            .and_then(|p| p.calibration.as_ref())
                            != Some(curve)
                }) {
                    conflicts.insert(native.crtc);
                }
            }
        }
        if desired.is_empty() && self.slots.is_empty() && self.selection.is_none() {
            return Ok(json!({"owner":null,"crtcs":[]}));
        }
        if let Err(e) = self.initialize(w) {
            return Ok(json!({"owner":null,"error":e.to_string(),"crtcs":[]}));
        }
        let current = self.owner(w)?;
        if current != 0 && current != owner {
            self.slots.clear();
            return Ok(json!({"owner":current,"state":"foreign-owner","crtcs":[]}));
        }
        if desired
            .keys()
            .any(|crtc| !self.blocked.contains(crtc) && !conflicts.contains(crtc))
            && current == 0
        {
            w.send(SET_SELECTION, 0, body(&[owner, self.selection.unwrap(), 0]))?;
            if self.owner(w)? != owner {
                return Err(invalid("Calibration ownership changed"));
            }
        }
        let mut states = Vec::new();
        for crtc in self.slots.keys().copied().collect::<Vec<_>>() {
            let slot = self.slots.get(&crtc).unwrap().clone();
            let read = self.read(w, crtc);
            if read.as_ref().is_ok_and(|c| *c != slot.after) {
                self.slots.remove(&crtc);
                self.blocked.insert(crtc);
                states.push(
                    json!({"crtc":crtc,"state":"external-change; native writes relinquished"}),
                );
            } else if !desired.contains_key(&crtc) || conflicts.contains(&crtc) {
                if read.as_ref().is_ok_and(|c| *c == slot.after) {
                    self.write(w, crtc, &slot.before)?;
                }
                self.slots.remove(&crtc);
            }
        }
        self.blocked.retain(|crtc| desired.contains_key(crtc));
        for (crtc, curve) in desired {
            if conflicts.contains(&crtc) {
                states.push(json!({"crtc":crtc,"state":"conflicting cloned-output calibration"}));
                continue;
            }
            if self.blocked.contains(&crtc) {
                states.push(json!({"crtc":crtc,"state":"external-change; switch external then native to reclaim"}));
                continue;
            }
            let action = (|| {
                let current = self.read(w, crtc)?;
                let target = curve.resample(current.channels[0].len())?;
                if current != target {
                    if let Err(error) = self.write(w, crtc, &target) {
                        // Server-grab ownership excludes an external writer during this rollback.
                        let rollback = self.write(w, crtc, &current);
                        return Err(invalid(format!(
                            "Calibration was not activated: {error}; baseline restoration: {}",
                            if rollback.is_ok() {
                                "confirmed"
                            } else {
                                "unavailable"
                            }
                        )));
                    }
                }
                let before = self
                    .slots
                    .get(&crtc)
                    .map_or(current, |slot| slot.before.clone());
                self.slots.insert(
                    crtc,
                    Applied {
                        before,
                        after: target,
                    },
                );
                Ok::<_, io::Error>(())
            })();
            states.push(json!({"crtc":crtc,"state":match action{Ok(())=>"applied absolute curve once".to_owned(),Err(e)=>format!("unavailable: {e}")}}));
        }
        if self.slots.is_empty() && self.owner(w)? == owner {
            w.send(SET_SELECTION, 0, body(&[0, self.selection.unwrap(), 0]))?;
        }
        Ok(json!({"owner":if self.owner(w)?==owner{Some(owner)}else{None},"crtcs":states}))
    }
    pub(crate) fn release(&mut self, w: &mut NativeWire, owner: u32) -> io::Result<()> {
        if self.selection.is_none() || self.owner(w)? != owner {
            return Ok(());
        }
        for (crtc, slot) in std::mem::take(&mut self.slots) {
            if self
                .read(w, crtc)
                .is_ok_and(|current| current == slot.after)
            {
                let _ = self.write(w, crtc, &slot.before);
            }
        }
        w.send(SET_SELECTION, 0, body(&[0, self.selection.unwrap(), 0]))?;
        Ok(())
    }
}
