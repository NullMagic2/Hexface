//! Module: hexface.display_profiles
//! Purpose: Persist monitor identities and portable mode/layout intent independently of XIDs.
//! Created: 2026-12-07
//! Architecture: Strict private JSON records resolve current RandR capabilities; the existing
//! display guardian applies every selected profile. File locks serialize catalog edits.

use crate::display_modes::{Choice, MAX_OUTPUTS, Snapshot, plan, valid_rotation};
use crate::display_scaling::{PolicyFileLock, replace_private_file};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
const VERSION: u64 = 1;
const MAX_PROFILES: usize = 32;
const MAX_FILE: usize = 512 * 1024;
const MAX_NAME: usize = 128;
const EDID_BLOCK: usize = 128;
const EDID_HEADER: [u8; 8] = [0, 255, 255, 255, 255, 255, 255, 0];
const EDID_MAX: usize = 1024;
const EDID_EXTENSIONS: usize = 126;
const REFRESH_TOLERANCE: u32 = 100;

fn invalid(s: &str) -> io::Error {
    io::Error::other(s)
}

pub fn validated_edid(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < EDID_BLOCK
        || data.len() > EDID_MAX
        || data.len() % EDID_BLOCK != 0
        || data[..EDID_HEADER.len()] != EDID_HEADER
        || (usize::from(data[EDID_EXTENSIONS]) + 1) * EDID_BLOCK != data.len()
        || data
            .chunks_exact(EDID_BLOCK)
            .any(|block| block.iter().fold(0u8, |a, b| a.wrapping_add(*b)) != 0)
    {
        return None;
    }
    Some(data.to_vec())
}

fn edid_key(data: Option<&[u8]>) -> Option<String> {
    validated_edid(data?).map(|bytes| bytes.iter().map(|b| format!("{b:02x}")).collect())
}

// Mode intent is [physical pixel width, physical pixel height, refresh in millihertz].
// The optional EDID contains full validated bytes encoded as lowercase hex, never a guessed ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedOutput {
    pub connector: String,
    pub edid: Option<String>,
    pub mode: Option<[u32; 3]>,
    pub x: i32,
    pub y: i32,
    pub rotation: u16,
    pub primary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayProfile {
    pub name: String,
    pub outputs: Vec<SavedOutput>,
}

impl DisplayProfile {
    pub fn capture(name: &str, snapshot: &Snapshot) -> io::Result<Self> {
        valid_name(name)?;
        if !snapshot.usable() {
            return Err(invalid("Cannot save an unusable layout"));
        }
        let choices = snapshot.choices();
        plan(snapshot, &choices)?;
        let outputs = choices
            .iter()
            .map(|c| {
                let o = snapshot.outputs.iter().find(|o| o.id == c.output).unwrap();
                SavedOutput {
                    connector: o.name.clone(),
                    edid: edid_key(o.edid.as_deref()),
                    mode: c
                        .mode
                        .and_then(|id| snapshot.modes.get(&id))
                        .map(|m| [u32::from(m.width), u32::from(m.height), m.refresh_millihz]),
                    x: c.x,
                    y: c.y,
                    rotation: c.rotation,
                    primary: c.primary,
                }
            })
            .collect();
        Ok(Self {
            name: name.into(),
            outputs,
        })
    }

    /// Unique valid EDIDs survive connector renames. Missing or duplicate EDIDs require an
    /// exact connector, and present differing EDIDs never match merely by connector name.
    pub fn resolve(&self, snapshot: &Snapshot) -> io::Result<Vec<Choice>> {
        let live = snapshot
            .outputs
            .iter()
            .filter(|o| o.connected)
            .collect::<Vec<_>>();
        if live.len() != self.outputs.len() {
            return Err(invalid("Profile monitor set differs"));
        }
        let mut used = BTreeSet::new();
        let mut result = Vec::new();
        for saved in &self.outputs {
            let same_saved = self.outputs.iter().filter(|s| s.edid == saved.edid).count();
            let by_edid = live
                .iter()
                .filter(|o| edid_key(o.edid.as_deref()) == saved.edid && saved.edid.is_some())
                .collect::<Vec<_>>();
            let output = if saved.edid.is_some() && same_saved == 1 && by_edid.len() == 1 {
                *by_edid[0]
            } else {
                *live
                    .iter()
                    .find(|o| {
                        o.name == saved.connector && edid_key(o.edid.as_deref()) == saved.edid
                    })
                    .ok_or_else(|| invalid("Profile output identity is missing or ambiguous"))?
            };
            if !used.insert(output.id) {
                return Err(invalid("Ambiguous duplicate profile identity"));
            }
            let mode = saved
                .mode
                .map(|spec| {
                    output
                        .modes
                        .iter()
                        .filter_map(|id| snapshot.modes.get(id))
                        .filter(|m| {
                            u32::from(m.width) == spec[0]
                                && u32::from(m.height) == spec[1]
                                && m.refresh_millihz.abs_diff(spec[2]) <= REFRESH_TOLERANCE
                        })
                        .min_by_key(|m| (m.refresh_millihz.abs_diff(spec[2]), m.id))
                        .map(|m| m.id)
                        .ok_or_else(|| invalid("Saved display mode is unavailable"))
                })
                .transpose()?;
            result.push(Choice {
                output: output.id,
                mode,
                x: saved.x,
                y: saved.y,
                rotation: saved.rotation,
                primary: saved.primary,
            });
        }
        plan(snapshot, &result)?;
        Ok(result)
    }

    fn value(&self) -> Value {
        json!({"name":self.name,"outputs":self.outputs.iter().map(|o|json!({"connector":o.connector,"edid":o.edid,"mode":o.mode,"x":o.x,"y":o.y,"rotation":o.rotation,"primary":o.primary})).collect::<Vec<_>>()})
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewDisplay {
    Preserve,
    Extend,
    Mirror,
}

impl NewDisplay {
    pub fn name(self) -> &'static str {
        match self {
            Self::Preserve => "preserve",
            Self::Extend => "extend",
            Self::Mirror => "mirror",
        }
    }

    pub fn parse(s: &str) -> io::Result<Self> {
        match s {
            "preserve" => Ok(Self::Preserve),
            "extend" => Ok(Self::Extend),
            "mirror" => Ok(Self::Mirror),
            _ => Err(invalid("Unknown new-display policy")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayProfiles {
    pub profiles: Vec<DisplayProfile>,
    pub automatic: bool,
    pub new_display: NewDisplay,
    pub lid: bool,
}

impl Default for DisplayProfiles {
    fn default() -> Self {
        Self {
            profiles: vec![],
            automatic: false,
            new_display: NewDisplay::Preserve,
            lid: true,
        }
    }
}

impl DisplayProfiles {
    pub fn path(config: &Path) -> PathBuf {
        config.with_extension("displays.json")
    }

    pub fn load(config: &Path) -> io::Result<Self> {
        let f = match std::fs::File::open(Self::path(config)) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let mut bytes = Vec::new();
        f.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_FILE {
            return Err(invalid("Display profile file capacity"));
        }
        Self::parse(&serde_json::from_slice(&bytes)?)
    }

    pub fn parse(v: &Value) -> io::Result<Self> {
        fields(
            v,
            &["version", "automatic", "new_display", "lid", "profiles"],
        )?;
        if v["version"] != VERSION {
            return Err(invalid("Unknown display profile version"));
        }
        let profiles = v["profiles"]
            .as_array()
            .filter(|a| a.len() <= MAX_PROFILES)
            .ok_or_else(|| invalid("Display profile capacity"))?;
        let mut result = Self {
            profiles: vec![],
            automatic: boolean(v, "automatic")?,
            new_display: NewDisplay::parse(v["new_display"].as_str().unwrap_or(""))?,
            lid: boolean(v, "lid")?,
        };
        let mut names = BTreeSet::new();
        for p in profiles {
            fields(p, &["name", "outputs"])?;
            let name = p["name"].as_str().ok_or_else(|| invalid("Profile name"))?;
            valid_name(name)?;
            if !names.insert(name) {
                return Err(invalid("Duplicate profile name"));
            }
            let rows = p["outputs"]
                .as_array()
                .filter(|a| !a.is_empty() && a.len() <= MAX_OUTPUTS)
                .ok_or_else(|| invalid("Profile output capacity"))?;
            let mut outputs = Vec::new();
            let mut connectors = BTreeSet::new();
            for o in rows {
                fields(
                    o,
                    &["connector", "edid", "mode", "x", "y", "rotation", "primary"],
                )?;
                let connector = o["connector"]
                    .as_str()
                    .ok_or_else(|| invalid("Profile connector"))?;
                valid_name(connector)?;
                if !connectors.insert(connector) {
                    return Err(invalid("Duplicate connector"));
                }
                let edid = if o["edid"].is_null() {
                    None
                } else {
                    let s = o["edid"]
                        .as_str()
                        .filter(|s| {
                            s.len() <= EDID_MAX * 2
                                && s.len() % 2 == 0
                                && s.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                        .ok_or_else(|| invalid("EDID encoding"))?;
                    let bytes = (0..s.len())
                        .step_by(2)
                        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                        .collect::<Vec<_>>();
                    Some(edid_key(Some(&bytes)).ok_or_else(|| invalid("Invalid saved EDID"))?)
                };
                let mode = if o["mode"].is_null() {
                    None
                } else {
                    let a = o["mode"]
                        .as_array()
                        .filter(|a| a.len() == 3)
                        .ok_or_else(|| invalid("Saved mode"))?;
                    let mut m = [0; 3];
                    for (i, n) in a.iter().enumerate() {
                        m[i] = n
                            .as_u64()
                            .and_then(|n| u32::try_from(n).ok())
                            .filter(|n| *n > 0)
                            .ok_or_else(|| invalid("Saved mode range"))?;
                    }
                    Some(m)
                };
                let integer = |key: &str| {
                    o[key]
                        .as_i64()
                        .and_then(|n| i32::try_from(n).ok())
                        .ok_or_else(|| invalid("Profile coordinate"))
                };
                let rotation = o["rotation"]
                    .as_u64()
                    .and_then(|n| u16::try_from(n).ok())
                    .filter(|n| valid_rotation(*n))
                    .ok_or_else(|| invalid("Saved rotation"))?;
                outputs.push(SavedOutput {
                    connector: connector.into(),
                    edid,
                    mode,
                    x: integer("x")?,
                    y: integer("y")?,
                    rotation,
                    primary: boolean(o, "primary")?,
                });
            }
            if outputs.iter().all(|o| o.mode.is_none())
                || outputs.iter().filter(|o| o.primary).count() > 1
                || outputs.iter().any(|o| o.primary && o.mode.is_none())
            {
                return Err(invalid("Unusable saved profile"));
            }
            result.profiles.push(DisplayProfile {
                name: name.into(),
                outputs,
            });
        }
        Ok(result)
    }

    pub fn matching(&self, snapshot: &Snapshot) -> io::Result<Option<&DisplayProfile>> {
        let matches = self
            .profiles
            .iter()
            .filter(|p| p.resolve(snapshot).is_ok())
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [] => Ok(None),
            [profile] => Ok(Some(profile)),
            _ => Err(invalid(
                "Multiple matching display profiles; select one explicitly",
            )),
        }
    }

    /// Each edit rereads under a shared file lease; unknown schemas are never overwritten.
    pub fn edit(config: &Path, edit: impl FnOnce(&mut Self) -> io::Result<()>) -> io::Result<()> {
        let path = Self::path(config);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let _lease = PolicyFileLock::acquire(&path.with_extension("lock"))?;
        let mut current = Self::load(config)?;
        edit(&mut current)?;
        let value = json!({"version":VERSION,"automatic":current.automatic,"new_display":current.new_display.name(),"lid":current.lid,"profiles":current.profiles.iter().map(DisplayProfile::value).collect::<Vec<_>>()});
        Self::parse(&value)?;
        replace_private_file(&path, &serde_json::to_vec_pretty(&value)?).map_err(io::Error::other)
    }
}

fn valid_name(name: &str) -> io::Result<()> {
    if name.trim().is_empty() || name.len() > MAX_NAME || name.chars().any(char::is_control) {
        Err(invalid("Invalid display profile name"))
    } else {
        Ok(())
    }
}

fn fields(v: &Value, names: &[&str]) -> io::Result<()> {
    if v.as_object()
        .is_none_or(|o| o.len() != names.len() || names.iter().any(|n| !o.contains_key(*n)))
    {
        Err(invalid("Display profile fields"))
    } else {
        Ok(())
    }
}

fn boolean(v: &Value, key: &str) -> io::Result<bool> {
    v[key]
        .as_bool()
        .ok_or_else(|| invalid("Display profile boolean"))
}
