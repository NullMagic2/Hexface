//! Module: hexface.color_policy.external
//! Purpose: Publish an owned working-space ICC target without duplicating the desktop final pass.
//! Created: 2026-12-08
//! Architecture: The policy lease serializes conditional root/RandR property writes. Device ICC
//! stays private to final composition; external applications target working sRGB, awareness unknown.
use super::*;
use crate::native_wire::{NativeWire, Reply, WireRequestError, put16, put32};
const QUERY_EXTENSION: u8 = 98;
const INTERN_ATOM: u8 = 16;
const GET_SELECTION: u8 = 23;
const SET_SELECTION: u8 = 22;
const GET_PROPERTY: u8 = 20;
const CHANGE_PROPERTY: u8 = 18;
const DELETE_PROPERTY: u8 = 19;
const RR_CHANGE: u8 = 13;
const RR_DELETE: u8 = 14;
const RR_GET: u8 = 15;
const REPLY_VALUE: usize = 8;
const REPLY_AFTER: usize = 12;
const REPLY_ITEMS: usize = 16;
const DATA: usize = 32;
const EXT_PRESENT: usize = 8;
const EXT_OPCODE: usize = 9;
const WORD: usize = 4;
const BYTE_BITS: usize = 8;
const REPLY_FORMAT: usize = 1;
const MAX_PROPERTY_WORDS: u32 = 4096;
const FORMAT_BYTE: u8 = 8;
const ICC_SPEC_VERSION: &[u8] = b"4";
const ICC_NAME: &str = "_ICC_PROFILE";
const ICC_VERSION: &str = "_ICC_PROFILE_IN_X_VERSION";
const PRIVATE_SELECTION: &str = "_HEXFACE_ICC_PUBLICATION_S";
pub use hexface_display::profile::working_srgb_icc;
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Target {
    Root(String),
    Output(u32),
}
impl Target {
    fn name(&self) -> String {
        match self {
            Self::Root(s) => s.clone(),
            Self::Output(id) => format!("RandR {id}: {ICC_NAME}"),
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
struct Property {
    kind: u32,
    format: u8,
    after: u32,
    bytes: Vec<u8>,
}
fn body(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|n| n.to_le_bytes()).collect()
}
fn request(w: &mut NativeWire, major: u8, minor: u8, body: Vec<u8>) -> io::Result<Reply> {
    let sequence = w.send(major, minor, body)?;
    let result = w.reply(sequence);
    if result
        .as_ref()
        .is_err_and(|e| e.get_ref().is_none_or(|e| !e.is::<WireRequestError>()))
    {
        let _ = w.stream.shutdown(std::net::Shutdown::Both);
    }
    result
}
fn atom(w: &mut NativeWire, name: &str) -> io::Result<u32> {
    let mut b = Vec::new();
    put16(&mut b, name.len() as u16);
    put16(&mut b, 0);
    b.extend(name.as_bytes());
    request(w, INTERN_ATOM, 0, b)?.u32(REPLY_VALUE)
}
#[derive(Default)]
pub(crate) struct ExternalPublisher {
    opcode: Option<u8>,
    selection: Option<u32>,
    cardinal: u32,
    string: u32,
    owned: BTreeMap<Target, Vec<u8>>,
    blocked: BTreeSet<Target>,
}
impl ExternalPublisher {
    fn initialize(&mut self, w: &mut NativeWire) -> io::Result<()> {
        if self.opcode.is_some() {
            return Ok(());
        }
        let mut b = Vec::new();
        put16(&mut b, b"RANDR".len() as u16);
        put16(&mut b, 0);
        b.extend(b"RANDR");
        let r = request(w, QUERY_EXTENSION, 0, b)?;
        if r.0[EXT_PRESENT] == 0 {
            return Err(invalid("RandR ICC publication unavailable"));
        }
        self.opcode = Some(r.0[EXT_OPCODE]);
        self.cardinal = atom(w, "CARDINAL")?;
        self.string = atom(w, "STRING")?;
        self.selection = Some(atom(w, &format!("{PRIVATE_SELECTION}{}", w.screen))?);
        Ok(())
    }
    fn owner(&self, w: &mut NativeWire) -> io::Result<u32> {
        request(w, GET_SELECTION, 0, body(&[self.selection.unwrap()]))?.u32(REPLY_VALUE)
    }
    fn read(&self, w: &mut NativeWire, target: &Target) -> io::Result<Property> {
        let property = atom(
            w,
            match target {
                Target::Root(s) => s,
                Target::Output(_) => ICC_NAME,
            },
        )?;
        let r = match target {
            Target::Root(_) => request(
                w,
                GET_PROPERTY,
                0,
                body(&[w.root, property, 0, 0, MAX_PROPERTY_WORDS]),
            )?,
            Target::Output(id) => {
                let mut b = body(&[*id, property, 0, 0, MAX_PROPERTY_WORDS]);
                b.extend([0; WORD]);
                request(w, self.opcode.unwrap(), RR_GET, b)?
            }
        };
        let format = r.0[REPLY_FORMAT];
        let count = r.u32(REPLY_ITEMS)? as usize;
        let length = count
            .checked_mul(usize::from(format) / BYTE_BITS)
            .filter(|n| *n <= MAX_PROPERTY_WORDS as usize * WORD)
            .ok_or_else(|| invalid("External ICC property bound"))?;
        let bytes =
            r.0.get(DATA..DATA + length)
                .ok_or_else(|| invalid("Truncated external ICC property"))?
                .to_vec();
        Ok(Property {
            kind: r.u32(REPLY_VALUE)?,
            format,
            after: r.u32(REPLY_AFTER)?,
            bytes,
        })
    }
    fn expected_type(&self, target: &Target) -> u32 {
        if matches!(target,Target::Root(s) if s==ICC_VERSION) {
            self.string
        } else {
            self.cardinal
        }
    }
    fn matches(&self, target: &Target, p: &Property, bytes: &[u8]) -> bool {
        p.kind == self.expected_type(target)
            && p.format == FORMAT_BYTE
            && p.after == 0
            && p.bytes == bytes
    }
    fn delete(&self, w: &mut NativeWire, target: &Target) -> io::Result<()> {
        let property = atom(
            w,
            match target {
                Target::Root(s) => s,
                Target::Output(_) => ICC_NAME,
            },
        )?;
        match target {
            Target::Root(_) => w.send(DELETE_PROPERTY, 0, body(&[w.root, property]))?,
            Target::Output(id) => {
                w.send(self.opcode.unwrap(), RR_DELETE, body(&[*id, property]))?
            }
        };
        Ok(())
    }
    fn write(&self, w: &mut NativeWire, target: &Target, bytes: &[u8]) -> io::Result<()> {
        let property = atom(
            w,
            match target {
                Target::Root(s) => s,
                Target::Output(_) => ICC_NAME,
            },
        )?;
        let mut b = match target {
            Target::Root(_) => body(&[w.root, property, self.expected_type(target)]),
            Target::Output(id) => body(&[*id, property, self.expected_type(target)]),
        };
        b.extend([FORMAT_BYTE, 0, 0, 0]);
        put32(&mut b, bytes.len() as u32);
        b.extend(bytes);
        match target {
            Target::Root(_) => w.send(CHANGE_PROPERTY, 0, b)?,
            Target::Output(_) => w.send(self.opcode.unwrap(), RR_CHANGE, b)?,
        };
        let check = self.read(w, target)?;
        if !self.matches(target, &check, bytes) {
            return Err(invalid("External ICC property write was not retained"));
        }
        Ok(())
    }
    fn withdraw(&mut self, w: &mut NativeWire) -> io::Result<()> {
        for (target, bytes) in std::mem::take(&mut self.owned) {
            if self
                .read(w, &target)
                .is_ok_and(|p| self.matches(&target, &p, &bytes))
            {
                self.delete(w, &target)?;
            }
        }
        Ok(())
    }
    pub(crate) fn release(&mut self, w: &mut NativeWire, owner: u32) -> io::Result<()> {
        if self.selection.is_some() && self.owner(w)? == owner {
            self.withdraw(w)?;
            w.send(SET_SELECTION, 0, body(&[0, self.selection.unwrap(), 0]))?;
        }
        self.blocked.clear();
        Ok(())
    }
    pub(crate) fn reconcile(
        &mut self,
        w: &mut NativeWire,
        owner: u32,
        plan: &ColorPlan,
        monitors: &[PixelRect],
    ) -> io::Result<Value> {
        if !plan.external_metadata {
            self.release(w, owner)?;
            return Ok(
                json!({"state":"disabled","target":"working-srgb","application_awareness":"unknown"}),
            );
        }
        self.initialize(w)?;
        let current = self.owner(w)?;
        if current != 0 && current != owner {
            self.owned.clear();
            return Ok(
                json!({"state":"foreign-owner","owner":current,"application_awareness":"unknown"}),
            );
        }
        if current == 0 {
            w.send(SET_SELECTION, 0, body(&[owner, self.selection.unwrap(), 0]))?;
            if self.owner(w)? != owner {
                return Err(invalid("External ICC publication ownership changed"));
            }
        }
        let profile = working_srgb_icc();
        IccProfile::parse(&profile).map_err(io::Error::other)?;
        let mut desired = BTreeMap::new();
        let mut invalid_outputs = Vec::new();
        for output in &plan.outputs {
            if output.state.starts_with("unavailable:") || output.state.starts_with("ambiguous:") {
                invalid_outputs.push(output.output.id);
            } else {
                desired.insert(Target::Output(output.output.id), profile.clone());
            }
        }
        for (index, bounds) in monitors.iter().enumerate() {
            let outputs = plan
                .outputs
                .iter()
                .filter(|o| o.output.bounds.intersection(*bounds).is_some())
                .collect::<Vec<_>>();
            if !outputs.is_empty()
                && outputs
                    .iter()
                    .all(|o| !invalid_outputs.contains(&o.output.id))
            {
                desired.insert(
                    Target::Root(if index == 0 {
                        ICC_NAME.into()
                    } else {
                        format!("{ICC_NAME}_{index}")
                    }),
                    profile.clone(),
                );
            }
        }
        if !desired.is_empty() {
            desired.insert(Target::Root(ICC_VERSION.into()), ICC_SPEC_VERSION.to_vec());
        }
        let mut conflicts = Vec::new();
        for (target, bytes) in &desired {
            let observed = self.read(w, target)?;
            if let Some(old) = self.owned.get(target) {
                if !self.matches(target, &observed, old) {
                    self.blocked.insert(target.clone());
                    self.owned.remove(target);
                }
            } else if observed.kind != 0 {
                if matches!(target,Target::Root(s) if s==ICC_VERSION)
                    && self.matches(target, &observed, bytes)
                {
                    continue;
                }
                self.blocked.insert(target.clone());
            }
            if self.blocked.contains(target) {
                let classification = if observed.kind == 0 {
                    "foreign-deletion"
                } else if observed.kind != self.expected_type(target)
                    || observed.format != FORMAT_BYTE
                {
                    "foreign-unsupported-property"
                } else if observed.after != 0 {
                    "foreign-present-over-read-bound"
                } else if matches!(target,Target::Root(s) if s==ICC_VERSION) {
                    "foreign-version"
                } else if IccProfile::parse(&observed.bytes).is_err() {
                    "foreign-rejected-profile"
                } else {
                    "foreign-profile"
                };
                conflicts.push(json!({"property":target.name(),"state":classification}));
            }
        }
        if !conflicts.is_empty() {
            self.withdraw(w)?;
            return Ok(
                json!({"state":"blocked","conflicts":conflicts,"target":"working-srgb","application_awareness":"unknown","retry":"disable then enable publication after external handoff"}),
            );
        }
        for target in self
            .owned
            .keys()
            .filter(|t| !desired.contains_key(*t))
            .cloned()
            .collect::<Vec<_>>()
        {
            if let Some(bytes) = self.owned.remove(&target) {
                if self
                    .read(w, &target)
                    .is_ok_and(|p| self.matches(&target, &p, &bytes))
                {
                    self.delete(w, &target)?;
                }
            }
        }
        for (target, bytes) in &desired {
            let present = self.read(w, target)?;
            if self.matches(target, &present, bytes) {
                continue;
            }
            self.write(w, target, bytes)?;
            self.owned.insert(target.clone(), bytes.clone());
        }
        Ok(
            json!({"state":if invalid_outputs.is_empty(){"published"}else{"incomplete-native-profile"},"owner":owner,"target":"working-srgb","device_encoding":"native final stage only; independently encoded clients must normalize first","application_awareness":"unknown; publication is not acknowledgement","properties":desired.keys().map(Target::name).collect::<Vec<_>>(),"invalid_outputs":invalid_outputs,"root_indexing":if monitors.is_empty(){"unavailable; RandR output metadata only"}else{"Xinerama order; no _ICC_PROFILE_0"}}),
        )
    }
}
