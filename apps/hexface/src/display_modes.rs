//! Module: hexface.display_modes
//! Purpose: Plan coherent RandR output configurations and checked recovery choices.
//! Created: 2026-12-07
//! Architecture: Immutable capabilities feed a pure CRTC allocator. The wire adapter uses
//! installed SDK authentication/setup before exclusively owning its extension connection.

mod watch;
mod wire;
pub(crate) use watch::OutputWatch;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::io;
pub use wire::Randr;

pub const MAX_OUTPUTS: usize = 32;
pub const MAX_MODES: usize = 4096;
pub const ROTATE_NORMAL: u16 = 1;
pub const ROTATE_LEFT: u16 = 2;
pub const ROTATE_INVERTED: u16 = 4;
pub const ROTATE_RIGHT: u16 = 8;
pub const REFLECT_X: u16 = 16;
pub const REFLECT_Y: u16 = 32;
const ROTATION_MASK: u16 = 15;
const TRANSFORM_MASK: u16 = ROTATION_MASK | REFLECT_X | REFLECT_Y;
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Mode {
    pub id: u32,
    pub name: String,
    pub width: u16,
    pub height: u16,
    pub refresh_millihz: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Crtc {
    pub id: u32,
    pub x: i16,
    pub y: i16,
    pub mode: u32,
    pub rotation: u16,
    pub rotations: u16,
    pub outputs: Vec<u32>,
    pub transform_identity: bool,
    pub panning: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Output {
    pub id: u32,
    pub name: String,
    pub connected: bool,
    pub crtc: u32,
    pub crtcs: Vec<u32>,
    pub modes: Vec<u32>,
    pub clones: Vec<u32>,
    pub edid: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Snapshot {
    pub root: u32,
    pub config_time: u32,
    pub width: u16,
    pub height: u16,
    pub width_mm: u32,
    pub height_mm: u32,
    pub minimum: [u16; 2],
    pub maximum: [u16; 2],
    pub primary: u32,
    pub modes: BTreeMap<u32, Mode>,
    pub crtcs: Vec<Crtc>,
    pub outputs: Vec<Output>,
}

impl Snapshot {
    pub fn fingerprint(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.hash(&mut h);
        h.finish()
    }

    pub fn choices(&self) -> Vec<Choice> {
        self.outputs
            .iter()
            .filter(|o| o.connected)
            .map(|o| {
                let crtc = self.crtcs.iter().find(|c| c.id == o.crtc && c.mode != 0);
                Choice {
                    output: o.id,
                    mode: crtc.map(|c| c.mode),
                    x: crtc.map_or(0, |c| i32::from(c.x)),
                    y: crtc.map_or(0, |c| i32::from(c.y)),
                    rotation: crtc.map_or(ROTATE_NORMAL, |c| c.rotation),
                    primary: self.primary == o.id,
                }
            })
            .collect()
    }

    pub fn topology(&self) -> Vec<(u32, bool, Vec<u32>)> {
        self.outputs
            .iter()
            .map(|o| (o.id, o.connected, o.modes.clone()))
            .collect()
    }

    pub fn usable(&self) -> bool {
        self.outputs
            .iter()
            .any(|o| o.connected && self.crtcs.iter().any(|c| c.id == o.crtc && c.mode != 0))
    }

    pub fn matches(&self, plan: &Plan) -> bool {
        self.primary == plan.primary
            && self.width == plan.width
            && self.height == plan.height
            && self.outputs.iter().filter(|o| o.connected).all(|o| {
                let wanted = plan.crtcs.iter().find(|c| c.outputs.contains(&o.id));
                let actual = self.crtcs.iter().find(|c| c.id == o.crtc && c.mode != 0);
                match (wanted, actual) {
                    (Some(w), Some(a)) => {
                        w.mode == a.mode
                            && w.x == a.x
                            && w.y == a.y
                            && w.rotation == a.rotation
                            && a.transform_identity
                            && !a.panning
                    }
                    (None, None) => true,
                    _ => false,
                }
            })
    }

    pub fn value(&self) -> Value {
        json!({"fingerprint":self.fingerprint(),"width":self.width,"height":self.height,"primary":self.primary,"outputs":self.outputs.iter().map(|o|json!({"id":o.id,"name":o.name,"connected":o.connected,"mode":self.crtcs.iter().find(|c|c.id==o.crtc).map(|c|c.mode),"modes":o.modes})).collect::<Vec<_>>()})
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Choice {
    pub output: u32,
    pub mode: Option<u32>,
    pub x: i32,
    pub y: i32,
    pub rotation: u16,
    pub primary: bool,
}

impl Choice {
    pub fn value(&self) -> Value {
        json!({"output":self.output,"mode":self.mode,"x":self.x,"y":self.y,"rotation":self.rotation,"primary":self.primary})
    }

    pub fn parse(v: &Value) -> io::Result<Self> {
        if v.as_object().is_none_or(|o| o.len() != 6) {
            return Err(invalid("display choice fields"));
        }
        let number = |k: &str| {
            v[k].as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| invalid("display choice number"))
        };
        Ok(Self {
            output: number("output")?,
            mode: if v["mode"].is_null() {
                None
            } else {
                Some(number("mode")?)
            },
            x: v["x"]
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .ok_or_else(|| invalid("display X coordinate"))?,
            y: v["y"]
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .ok_or_else(|| invalid("display Y coordinate"))?,
            rotation: u16::try_from(number("rotation")?)
                .map_err(|_| invalid("display rotation"))?,
            primary: v["primary"]
                .as_bool()
                .ok_or_else(|| invalid("display primary flag"))?,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CrtcPlan {
    pub crtc: u32,
    pub x: i16,
    pub y: i16,
    pub mode: u32,
    pub rotation: u16,
    pub outputs: Vec<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Plan {
    pub width: u16,
    pub height: u16,
    pub primary: u32,
    pub crtcs: Vec<CrtcPlan>,
    pub offset: [i32; 2],
}

#[derive(Clone)]
struct Group {
    choice: Choice,
    outputs: Vec<u32>,
    candidates: Vec<u32>,
}

pub(crate) fn valid_rotation(rotation: u16) -> bool {
    [ROTATE_NORMAL, ROTATE_LEFT, ROTATE_INVERTED, ROTATE_RIGHT]
        .contains(&(rotation & ROTATION_MASK))
        && rotation & !TRANSFORM_MASK == 0
}

pub fn plan(snapshot: &Snapshot, choices: &[Choice]) -> io::Result<Plan> {
    if choices.len() > MAX_OUTPUTS {
        return Err(invalid("display output capacity"));
    }
    let connected = snapshot
        .outputs
        .iter()
        .filter(|o| o.connected)
        .map(|o| o.id)
        .collect::<BTreeSet<_>>();
    if choices.iter().map(|c| c.output).collect::<BTreeSet<_>>() != connected
        || choices.len() != connected.len()
    {
        return Err(invalid("Output set changed; refresh before applying"));
    }
    if choices.iter().all(|c| c.mode.is_none()) {
        return Err(invalid("At least one connected output must remain enabled"));
    }
    let primaries = choices.iter().filter(|c| c.primary).collect::<Vec<_>>();
    if primaries.len() > 1 || primaries.iter().any(|c| c.mode.is_none()) {
        return Err(invalid("Primary output must be uniquely enabled"));
    }
    let minx = choices
        .iter()
        .filter(|c| c.mode.is_some())
        .map(|c| c.x)
        .min()
        .unwrap_or(0)
        .min(0);
    let miny = choices
        .iter()
        .filter(|c| c.mode.is_some())
        .map(|c| c.y)
        .min()
        .unwrap_or(0)
        .min(0);
    let mut width = i64::from(snapshot.minimum[0]);
    let mut height = i64::from(snapshot.minimum[1]);
    let mut groups: Vec<Group> = Vec::new();
    for choice in choices.iter().filter(|c| c.mode.is_some()) {
        let output = snapshot
            .outputs
            .iter()
            .find(|o| o.id == choice.output)
            .unwrap();
        let mode = choice.mode.unwrap();
        if !output.modes.contains(&mode) {
            return Err(invalid("Mode is not supported by this output"));
        }
        let info = snapshot
            .modes
            .get(&mode)
            .ok_or_else(|| invalid("Mode disappeared"))?;
        let angle = choice.rotation & ROTATION_MASK;
        if !valid_rotation(choice.rotation) {
            return Err(invalid("Invalid rotation/reflection"));
        }
        let mut choice = choice.clone();
        choice.x = choice
            .x
            .checked_sub(minx)
            .ok_or_else(|| invalid("Display coordinate overflow"))?;
        choice.y = choice
            .y
            .checked_sub(miny)
            .ok_or_else(|| invalid("Display coordinate overflow"))?;
        let (w, h) = if angle == ROTATE_LEFT || angle == ROTATE_RIGHT {
            (info.height, info.width)
        } else {
            (info.width, info.height)
        };
        width = width.max(i64::from(choice.x) + i64::from(w));
        height = height.max(i64::from(choice.y) + i64::from(h));
        let mut candidates = output
            .crtcs
            .iter()
            .copied()
            .filter(|id| {
                snapshot.crtcs.iter().any(|c| {
                    c.id == *id
                        && c.rotations & choice.rotation == choice.rotation
                        && c.transform_identity
                        && !c.panning
                })
            })
            .collect::<Vec<_>>();
        candidates.sort_by_key(|id| (*id != output.crtc, *id));
        if candidates.is_empty() {
            return Err(invalid(
                "No compatible CRTC (rotation, transform or panning is unsupported)",
            ));
        }
        if let Some(group) = groups.iter_mut().find(|g| {
            g.choice.mode == choice.mode
                && g.choice.x == choice.x
                && g.choice.y == choice.y
                && g.choice.rotation == choice.rotation
                && g.outputs.iter().all(|id| {
                    output.clones.contains(id)
                        && snapshot
                            .outputs
                            .iter()
                            .find(|o| o.id == *id)
                            .is_some_and(|o| o.clones.contains(&output.id))
                })
                && g.candidates.iter().any(|c| candidates.contains(c))
        }) {
            group.outputs.push(output.id);
            group.candidates.retain(|c| candidates.contains(c));
        } else {
            groups.push(Group {
                choice,
                outputs: vec![output.id],
                candidates,
            });
        }
    }
    if width > i64::from(snapshot.maximum[0])
        || height > i64::from(snapshot.maximum[1])
        || width > i64::from(i16::MAX)
        || height > i64::from(i16::MAX)
    {
        return Err(invalid("Desktop exceeds server or RandR coordinate limits"));
    }

    fn assign(
        index: usize,
        groups: &[Group],
        owners: &mut BTreeMap<u32, usize>,
        seen: &mut BTreeSet<u32>,
    ) -> bool {
        for crtc in &groups[index].candidates {
            if !seen.insert(*crtc) {
                continue;
            }
            if owners
                .get(crtc)
                .copied()
                .is_none_or(|old| assign(old, groups, owners, seen))
            {
                owners.insert(*crtc, index);
                return true;
            }
        }
        false
    }
    let mut owners = BTreeMap::new();
    for i in 0..groups.len() {
        if !assign(i, &groups, &mut owners, &mut BTreeSet::new()) {
            return Err(invalid("Insufficient compatible CRTCs for this layout"));
        }
    }
    let mut crtcs = Vec::new();
    for (crtc, index) in owners {
        let g = &groups[index];
        crtcs.push(CrtcPlan {
            crtc,
            x: i16::try_from(g.choice.x).map_err(|_| invalid("Display X coordinate"))?,
            y: i16::try_from(g.choice.y).map_err(|_| invalid("Display Y coordinate"))?,
            mode: g.choice.mode.unwrap(),
            rotation: g.choice.rotation,
            outputs: g.outputs.clone(),
        });
    }
    let primary = primaries
        .first()
        .map(|c| c.output)
        .unwrap_or_else(|| choices.iter().find(|c| c.mode.is_some()).unwrap().output);
    Ok(Plan {
        width: width as u16,
        height: height as u16,
        primary,
        crtcs,
        offset: [
            minx.checked_neg()
                .ok_or_else(|| invalid("Display X offset overflow"))?,
            miny.checked_neg()
                .ok_or_else(|| invalid("Display Y offset overflow"))?,
        ],
    })
}

pub fn recovery_choices(before: &[Choice], current: &Snapshot) -> Vec<Choice> {
    let mut choices = current.choices();
    for c in &mut choices {
        if let Some(old) = before.iter().find(|o| o.output == c.output) {
            let output = current.outputs.iter().find(|o| o.id == c.output).unwrap();
            *c = old.clone();
            if c.mode.is_some_and(|m| !output.modes.contains(&m)) {
                c.mode = output.modes.first().copied();
                c.rotation = ROTATE_NORMAL;
            }
        } else {
            c.mode = None;
            c.primary = false;
        }
    }
    if choices.iter().all(|c| c.mode.is_none()) {
        if let Some(c) = choices.iter_mut().find(|c| {
            current
                .outputs
                .iter()
                .any(|o| o.id == c.output && !o.modes.is_empty())
        }) {
            c.mode = current
                .outputs
                .iter()
                .find(|o| o.id == c.output)
                .unwrap()
                .modes
                .first()
                .copied();
            c.x = 0;
            c.y = 0;
            c.rotation = ROTATE_NORMAL;
            c.primary = true;
        }
    }
    let mut primary = false;
    for c in &mut choices {
        c.primary = c.primary && c.mode.is_some() && !primary;
        primary |= c.primary;
    }
    choices
}

pub(crate) fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
