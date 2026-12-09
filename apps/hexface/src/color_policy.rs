//! Module: hexface.color_policy
//! Purpose: Validate display ICC assets and persist stable device/profile assignment intent.
//! Created: 2026-12-08
//! Architecture: Installed SDK matrix/TRC parsing owns transforms. Private bounded assets and
//! strict JSON own assignment intent; native publication is one immutable revision per screen.
mod calibration;
mod cli;
mod editor;
mod external;
pub use editor::{ColorEdit, ColorEditor, ColorObservation};
pub use external::working_srgb_icc;
mod native;
mod render;
use crate::display_profiles::validated_edid;
use crate::display_scaling::{PolicyFileLock, replace_private_file};
use crate::icc::{IccError, IccProfile, MAX_ICC_PROFILE_BYTES};
use crate::{PixelRect, ScaleFactor};
pub use calibration::{CalibrationCurve, CalibrationMode};
pub use cli::command;
pub(crate) use native::discover as observe_outputs;
pub use native::{
    ColorClient, ColorFeed, ColorPublisher, ColorService, ColorSnapshot, FeedState, PolicyToken,
    run,
};
pub use render::{
    COLOR_CAPTURE_STAGE, COLOR_SAMPLE_TOLERANCE_RGB8, EncodedFrame, FinalBackend, FinalCacheState,
    FinalPass, OutputBinding, WorkingFrame,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
pub const VERSION: u32 = 3;
const PREVIOUS_VERSION: u32 = 2;
const LEGACY_VERSION: u32 = 1;
pub const MAX_PROFILES: usize = 128;
pub const MAX_DEVICES: usize = 64;
pub const MAX_ACTIVE_OUTPUTS: usize = 32;
pub const MAX_POLICY_BYTES: usize = 32 * 1024 * 1024;
const MAX_STORE_BYTES: usize = 64 * 1024 * 1024;
const MAX_CATALOG_BYTES: usize = 64 * 1024;
const MAX_NAME: usize = 128;
const MAX_EDID_HEX: usize = 2048;
const PROFILE_HEADER: usize = 128;
const TAG_COUNT_BYTES: usize = 4;
const TAG_RECORD_BYTES: usize = 12;
const PREFERRED_INTENT_OFFSET: usize = 64;
const RELATIVE_INTENT: u32 = 1;
const MAX_HEADER_INTENT: u32 = 3;
const PRIVATE_FILE: u32 = 0o600;
const NO_FOLLOW: i32 = 0x20000;
const NONBLOCKING: i32 = 0x800;
const PRIVATE_DIRECTORY: u32 = 0o700;
const MAX_ASSET_ID: u32 = i32::MAX as u32;
fn invalid(s: impl Into<String>) -> io::Error {
    io::Error::other(s.into())
}
fn name(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_NAME && !s.chars().any(char::is_control)
}
fn keys(v: &Value, names: &[&str]) -> io::Result<()> {
    if !v
        .as_object()
        .is_some_and(|o| o.len() == names.len() && names.iter().all(|k| o.contains_key(*k)))
    {
        return Err(invalid("Unknown or missing color-policy field"));
    }
    Ok(())
}
fn uint(v: &Value) -> io::Result<u32> {
    v.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| invalid("Invalid color-policy integer"))
}
fn text(v: &Value) -> io::Result<String> {
    v.as_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid("Invalid color-policy text"))
}
fn boolean(v: &Value) -> io::Result<bool> {
    v.as_bool()
        .ok_or_else(|| invalid("Invalid color-policy boolean"))
}
fn word(bytes: &[u8], at: usize) -> io::Result<u32> {
    Ok(u32::from_be_bytes(
        bytes
            .get(at..at + TAG_COUNT_BYTES)
            .ok_or_else(|| invalid("Truncated ICC header"))?
            .try_into()
            .unwrap(),
    ))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenderingIntent {
    RelativeColorimetric,
    Perceptual,
    Saturation,
    AbsoluteColorimetric,
}

#[derive(Clone, Debug)]
pub struct ValidatedProfile {
    bytes: Arc<[u8]>,
    profile: Arc<IccProfile>,
    calibration_present: bool,
    calibration: Option<CalibrationCurve>,
}
impl ValidatedProfile {
    /// Preferred header intent is metadata; callers explicitly select media-relative colorimetry.
    /// LUT/HDR transforms and other requested intents are rejected before an asset is activated.
    pub fn parse(bytes: Vec<u8>, intent: RenderingIntent) -> io::Result<Self> {
        if intent != RenderingIntent::RelativeColorimetric {
            return Err(invalid(
                "Unsupported rendering intent; only relative colorimetry is available",
            ));
        }
        let profile = IccProfile::parse(&bytes).map_err(io::Error::other)?;
        if word(&bytes, PREFERRED_INTENT_OFFSET)? > MAX_HEADER_INTENT {
            return Err(invalid("Invalid ICC preferred intent"));
        }
        let mut calibration_present = false;
        for index in 0..word(&bytes, PROFILE_HEADER)? as usize {
            let at = PROFILE_HEADER + TAG_COUNT_BYTES + index * TAG_RECORD_BYTES;
            let tag = &bytes[at..at + TAG_COUNT_BYTES];
            if [b"cicp".as_slice(), b"MHC2".as_slice()].contains(&tag) {
                return Err(invalid("Unsupported HDR/color-pipeline profile tag"));
            }
            calibration_present |= tag == b"vcgt";
        }
        let calibration = CalibrationCurve::from_icc(&bytes)?;
        Ok(Self {
            bytes: bytes.into(),
            profile: Arc::new(profile),
            calibration_present,
            calibration,
        })
    }
    pub fn bytes(&self) -> &Arc<[u8]> {
        &self.bytes
    }
    pub fn calibration(&self) -> Option<&CalibrationCurve> {
        self.calibration.as_ref()
    }
    pub fn profile(&self) -> &Arc<IccProfile> {
        &self.profile
    }
    pub fn load(path: &Path) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err(invalid("ICC input must be a regular nonsymlink file"));
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(NO_FOLLOW | NONBLOCKING)
            .open(path)?;
        if !file.metadata()?.is_file() || file.metadata()?.len() > MAX_ICC_PROFILE_BYTES as u64 {
            return Err(invalid("ICC input is not a bounded regular file"));
        }
        let mut bytes = Vec::new();
        file.take((MAX_ICC_PROFILE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        Self::parse(bytes, RenderingIntent::RelativeColorimetric)
    }
    pub fn capabilities(&self) -> Value {
        json!({"version":VERSION,"icc_major":self.profile.version_major(),"class":"RGB display matrix/TRC, D50 XYZ PCS","intent":RELATIVE_INTENT,"intent_name":"relative-colorimetric","cpu_inverse_work_per_pixel":self.profile.inverse_work().per_pixel,"lut":false,"hdr":false,"calibration_present":self.calibration_present,"calibration_applied":false,"bytes":self.bytes.len()})
    }
    pub fn admit_pixels(&self, pixels: u64) -> Result<(), IccError> {
        self.profile.admit_inverse_work(pixels).map(|_| ())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceIdentity {
    pub connector: String,
    pub edid: Option<String>,
}
impl DeviceIdentity {
    pub fn capture(connector: &str, edid: Option<&[u8]>) -> io::Result<Self> {
        if !name(connector) {
            return Err(invalid("Invalid output connector"));
        }
        Ok(Self {
            connector: connector.into(),
            edid: edid
                .and_then(validated_edid)
                .map(|b| b.iter().map(|n| format!("{n:02x}")).collect()),
        })
    }
    fn valid(&self) -> bool {
        if !name(&self.connector) {
            return false;
        }
        self.edid.as_ref().is_none_or(|s| {
            if s.len() > MAX_EDID_HEX
                || s.len() % 2 != 0
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return false;
            }
            let bytes = (0..s.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                .collect::<Vec<_>>();
            validated_edid(&bytes).is_some()
        })
    }
    fn value(&self) -> Value {
        json!({"connector":self.connector,"edid":self.edid})
    }
    fn parse(v: &Value) -> io::Result<Self> {
        keys(v, &["connector", "edid"])?;
        let id = Self {
            connector: text(&v["connector"])?,
            edid: if v["edid"].is_null() {
                None
            } else {
                Some(text(&v["edid"])?)
            },
        };
        if !id.valid() {
            return Err(invalid("Invalid saved device identity"));
        }
        Ok(id)
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileRecord {
    pub id: u32,
    pub label: String,
    pub bytes: usize,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceRecord {
    pub id: u32,
    pub identity: DeviceIdentity,
    pub enabled: bool,
    pub profiles: Vec<u32>,
    pub default: Option<u32>,
    pub calibration: CalibrationMode,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Catalog {
    pub revision: u64,
    pub next_profile: u32,
    pub next_device: u32,
    pub profiles: Vec<ProfileRecord>,
    pub devices: Vec<DeviceRecord>,
    pub renderer: FinalBackend,
    pub external_metadata: bool,
}
impl Default for Catalog {
    fn default() -> Self {
        Self {
            revision: 0,
            next_profile: 1,
            next_device: 1,
            profiles: vec![],
            devices: vec![],
            renderer: FinalBackend::default(),
            external_metadata: false,
        }
    }
}
impl Catalog {
    pub fn validate(&self) -> io::Result<()> {
        if self.profiles.len() > MAX_PROFILES
            || self.devices.len() > MAX_DEVICES
            || self.next_profile == 0
            || self.next_device == 0
            || self.next_profile > MAX_ASSET_ID
            || self.next_device > MAX_ASSET_ID
        {
            return Err(invalid("Color catalog capacity"));
        }
        let mut ids = BTreeSet::new();
        let mut total = 0_usize;
        for p in &self.profiles {
            total = total
                .checked_add(p.bytes)
                .ok_or_else(|| invalid("Color asset size overflow"))?;
            if p.id == 0
                || p.id >= self.next_profile
                || !ids.insert(p.id)
                || !name(&p.label)
                || p.bytes < PROFILE_HEADER
                || p.bytes > MAX_ICC_PROFILE_BYTES
            {
                return Err(invalid("Invalid color profile record"));
            }
        }
        if total > MAX_STORE_BYTES {
            return Err(invalid("Color asset store capacity"));
        }
        let mut devices = BTreeSet::new();
        let mut identities = BTreeSet::new();
        for device in &self.devices {
            if device.id == 0
                || device.id >= self.next_device
                || !devices.insert(device.id)
                || !device.identity.valid()
                || !identities.insert((
                    device.identity.connector.clone(),
                    device.identity.edid.clone(),
                ))
            {
                return Err(invalid("Invalid or duplicate color device"));
            }
            let assigned = device.profiles.iter().copied().collect::<BTreeSet<_>>();
            if assigned.len() != device.profiles.len()
                || assigned.iter().any(|id| !ids.contains(id))
                || device.default.is_some_and(|id| !assigned.contains(&id))
                || (device.profiles.is_empty() != device.default.is_none())
            {
                return Err(invalid("Invalid assigned/default color profile"));
            }
        }
        Ok(())
    }
    pub fn value(&self) -> Value {
        json!({"version":VERSION,"revision":self.revision,"next_profile":self.next_profile,"next_device":self.next_device,"profiles":self.profiles.iter().map(|p|json!({"id":p.id,"label":p.label,"bytes":p.bytes})).collect::<Vec<_>>(),"renderer":self.renderer.name(),"external_metadata":self.external_metadata,"devices":self.devices.iter().map(|d|json!({"id":d.id,"identity":d.identity.value(),"enabled":d.enabled,"profiles":d.profiles,"default":d.default,"calibration":d.calibration.name()})).collect::<Vec<_>>()})
    }
    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_CATALOG_BYTES {
            return Err(invalid("Color catalog byte limit"));
        }
        let v: Value = serde_json::from_slice(bytes).map_err(io::Error::other)?;
        let version = uint(&v["version"])?;
        let legacy = version == LEGACY_VERSION;
        let previous = version == PREVIOUS_VERSION;
        let mut fields = vec![
            "version",
            "revision",
            "next_profile",
            "next_device",
            "profiles",
            "devices",
        ];
        if !legacy {
            fields.push("renderer");
        }
        if !legacy && !previous {
            fields.push("external_metadata");
        }
        keys(&v, &fields)?;
        if !legacy && !previous && version != VERSION {
            return Err(invalid("Unsupported color catalog version"));
        }
        let list = |name: &str, limit| {
            v[name]
                .as_array()
                .filter(|a| a.len() <= limit)
                .ok_or_else(|| invalid("Color catalog record limit"))
        };
        let mut profiles = Vec::new();
        for p in list("profiles", MAX_PROFILES)? {
            keys(p, &["id", "label", "bytes"])?;
            profiles.push(ProfileRecord {
                id: uint(&p["id"])?,
                label: text(&p["label"])?,
                bytes: uint(&p["bytes"])? as usize,
            });
        }
        let mut devices = Vec::new();
        for d in list("devices", MAX_DEVICES)? {
            let mut fields = vec!["id", "identity", "enabled", "profiles", "default"];
            if !legacy {
                fields.push("calibration");
            }
            keys(d, &fields)?;
            let profiles = d["profiles"]
                .as_array()
                .filter(|a| a.len() <= MAX_PROFILES)
                .ok_or_else(|| invalid("Assigned profile limit"))?
                .iter()
                .map(uint)
                .collect::<io::Result<Vec<_>>>()?;
            devices.push(DeviceRecord {
                id: uint(&d["id"])?,
                identity: DeviceIdentity::parse(&d["identity"])?,
                enabled: boolean(&d["enabled"])?,
                calibration: if legacy {
                    CalibrationMode::External
                } else {
                    CalibrationMode::parse(&text(&d["calibration"])?)?
                },
                profiles,
                default: if d["default"].is_null() {
                    None
                } else {
                    Some(uint(&d["default"])?)
                },
            });
        }
        let catalog = Self {
            revision: v["revision"]
                .as_u64()
                .ok_or_else(|| invalid("Invalid catalog revision"))?,
            next_profile: uint(&v["next_profile"])?,
            next_device: uint(&v["next_device"])?,
            profiles,
            devices,
            external_metadata: if legacy || previous {
                false
            } else {
                boolean(&v["external_metadata"])?
            },
            renderer: if legacy {
                FinalBackend::Cpu
            } else {
                FinalBackend::parse(&text(&v["renderer"])?)?
            },
        };
        catalog.validate()?;
        Ok(catalog)
    }
    /// Unique full EDIDs survive renames. Duplicate/missing EDIDs require the exact connector;
    /// a differing present EDID never inherits a previous monitor's connector assignment.
    pub fn resolve_device(
        &self,
        live: &[LiveOutput],
        output: &LiveOutput,
    ) -> io::Result<Option<u32>> {
        let identity = &output.identity;
        let by_edid = self
            .devices
            .iter()
            .filter(|d| identity.edid.is_some() && d.identity.edid == identity.edid)
            .collect::<Vec<_>>();
        if by_edid.len() == 1
            && live
                .iter()
                .filter(|o| o.identity.edid == identity.edid)
                .count()
                == 1
        {
            return Ok(Some(by_edid[0].id));
        }
        let exact = self
            .devices
            .iter()
            .filter(|d| d.identity == *identity)
            .collect::<Vec<_>>();
        if exact.len() == 1 {
            return Ok(Some(exact[0].id));
        }
        if !by_edid.is_empty() {
            return Err(invalid(
                "Ambiguous monitor EDID; explicit connector identity is required",
            ));
        }
        Ok(None)
    }
    pub fn device_for_edit(&mut self, live: &[LiveOutput], connector: &str) -> io::Result<u32> {
        let output = live
            .iter()
            .find(|o| o.name == connector)
            .ok_or_else(|| invalid("Output is not currently active"))?;
        let id = match self.resolve_device(live, output) {
            Ok(Some(id)) => id,
            Ok(None) | Err(_) => {
                if let Some(d) = self.devices.iter().find(|d| d.identity == output.identity) {
                    d.id
                } else {
                    let id = self.next_device;
                    self.next_device = self
                        .next_device
                        .checked_add(1)
                        .ok_or_else(|| invalid("Device IDs exhausted"))?;
                    self.devices.push(DeviceRecord {
                        id,
                        identity: output.identity.clone(),
                        enabled: true,
                        calibration: CalibrationMode::External,
                        profiles: vec![],
                        default: None,
                    });
                    id
                }
            }
        };
        // An explicit edit acknowledges the currently selected connector after a unique rename.
        self.devices
            .iter_mut()
            .find(|d| d.id == id)
            .unwrap()
            .identity = output.identity.clone();
        Ok(id)
    }
    pub fn assign(&mut self, device: u32, profile: u32, make_default: bool) -> io::Result<()> {
        if !self.profiles.iter().any(|p| p.id == profile) {
            return Err(invalid("Unknown imported profile"));
        }
        let d = self
            .devices
            .iter_mut()
            .find(|d| d.id == device)
            .ok_or_else(|| invalid("Unknown color device"))?;
        if !d.profiles.contains(&profile) {
            d.profiles.push(profile);
        }
        if make_default || d.default.is_none() {
            d.default = Some(profile);
        }
        Ok(())
    }
    pub fn remove_assignment(&mut self, device: u32, profile: u32) -> io::Result<()> {
        let d = self
            .devices
            .iter_mut()
            .find(|d| d.id == device)
            .ok_or_else(|| invalid("Unknown color device"))?;
        d.profiles.retain(|id| *id != profile);
        if d.default == Some(profile) {
            d.default = d.profiles.first().copied();
        }
        Ok(())
    }
    pub fn reset(&mut self, device: u32) -> io::Result<()> {
        let d = self
            .devices
            .iter_mut()
            .find(|d| d.id == device)
            .ok_or_else(|| invalid("Unknown color device"))?;
        d.profiles.clear();
        d.default = None;
        d.enabled = true;
        d.calibration = CalibrationMode::External;
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct ColorStore {
    pub catalog: PathBuf,
    pub assets: PathBuf,
}
impl ColorStore {
    pub fn for_config(config: &Path) -> Self {
        Self {
            catalog: config.with_extension("color.json"),
            assets: config.with_extension("color-profiles"),
        }
    }
    pub fn profile_path(&self, id: u32) -> PathBuf {
        self.assets.join(format!("profile-{id}.icc"))
    }
    pub fn load(&self) -> io::Result<Catalog> {
        if fs::symlink_metadata(&self.catalog)
            .is_ok_and(|m| !m.is_file() || m.file_type().is_symlink())
        {
            return Err(invalid("Color catalog must be a regular nonsymlink file"));
        }
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(NO_FOLLOW | NONBLOCKING)
            .open(&self.catalog)
        {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Catalog::default()),
            Err(e) => return Err(e),
        };
        if !file.metadata()?.is_file() {
            return Err(invalid("Color catalog is not a regular file"));
        }
        let mut bytes = Vec::new();
        file.take((MAX_CATALOG_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        Catalog::parse(&bytes)
    }
    pub fn edit<T>(&self, change: impl FnOnce(&mut Catalog) -> io::Result<T>) -> io::Result<T> {
        let _lock = PolicyFileLock::acquire(&self.catalog.with_extension("color.lock"))?;
        let mut current = self.load()?;
        let before = current.clone();
        if fs::symlink_metadata(&self.catalog)
            .is_ok_and(|m| !m.is_file() || m.file_type().is_symlink())
        {
            return Err(invalid("Color catalog destination is not a regular file"));
        }
        let result = change(&mut current)?;
        if current != before {
            current.revision = before
                .revision
                .checked_add(1)
                .ok_or_else(|| invalid("Color catalog revision exhausted"))?;
            current.validate()?;
            if fs::symlink_metadata(&self.catalog)
                .is_ok_and(|m| !m.is_file() || m.file_type().is_symlink())
            {
                return Err(invalid("Color catalog destination is not a regular file"));
            }
            let bytes = serde_json::to_vec_pretty(&current.value()).map_err(io::Error::other)?;
            replace_private_file(&self.catalog, &bytes).map_err(io::Error::other)?;
        }
        Ok(result)
    }
    pub fn import(&self, source: &Path, label: &str) -> io::Result<u32> {
        self.import_checked(source, label, None)
    }
    pub fn import_checked(
        &self,
        source: &Path,
        label: &str,
        before: Option<&Catalog>,
    ) -> io::Result<u32> {
        if !name(label) {
            return Err(invalid("Invalid profile label"));
        }
        let asset = ValidatedProfile::load(source)?;
        let mut created = None;
        let result = self.edit(|catalog| {
            if before.is_some_and(|before| before != catalog) {
                return Err(invalid("Color settings changed; Reload before retrying"));
            }
            for record in &catalog.profiles {
                if let Ok(existing) = self.load_profile(record) {
                    if existing.bytes == asset.bytes {
                        return Ok(record.id);
                    }
                }
            }
            if fs::symlink_metadata(&self.assets)
                .is_ok_and(|m| !m.is_dir() || m.file_type().is_symlink())
            {
                return Err(invalid("Profile store is not a real directory"));
            }
            fs::DirBuilder::new()
                .recursive(true)
                .mode(PRIVATE_DIRECTORY)
                .create(&self.assets)?;
            let mut id = catalog.next_profile;
            while self.profile_path(id).exists() {
                id = id
                    .checked_add(1)
                    .ok_or_else(|| invalid("Profile IDs exhausted"))?;
                if id >= MAX_ASSET_ID {
                    return Err(invalid("Profile IDs exhausted"));
                }
            }
            let record = ProfileRecord {
                id,
                label: label.into(),
                bytes: asset.bytes.len(),
            };
            catalog.next_profile = id
                .checked_add(1)
                .ok_or_else(|| invalid("Profile IDs exhausted"))?;
            catalog.profiles.push(record);
            catalog.validate()?;
            if serde_json::to_vec_pretty(&catalog.value())
                .map_err(io::Error::other)?
                .len()
                > MAX_CATALOG_BYTES
            {
                return Err(invalid("Color catalog byte limit"));
            }
            let destination = self.profile_path(id);
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(PRIVATE_FILE)
                .open(&destination)?;
            let result = (|| {
                file.write_all(&asset.bytes)?;
                file.sync_all()?;
                fs::File::open(&self.assets)?.sync_all()
            })();
            if result.is_err() {
                let _ = fs::remove_file(destination);
            }
            result?;
            created = Some(id);
            Ok(id)
        });
        if result.is_err() {
            if let Some(id) = created {
                // A directory sync can fail after a committed catalog rename.
                // Remove only an asset proven to be unreferenced by the saved catalog.
                if self
                    .load()
                    .is_ok_and(|c| !c.profiles.iter().any(|p| p.id == id))
                {
                    let _ = fs::remove_file(self.profile_path(id));
                }
            }
        }
        result
    }
    pub fn load_profile(&self, record: &ProfileRecord) -> io::Result<ValidatedProfile> {
        let directory = fs::symlink_metadata(&self.assets)?;
        if !directory.is_dir() || directory.file_type().is_symlink() {
            return Err(invalid("Profile store is not a real directory"));
        }
        let path = self.profile_path(record.id);
        let metadata = fs::symlink_metadata(&path)?;
        if !metadata.is_file()
            || metadata.file_type().is_symlink()
            || metadata.len() != record.bytes as u64
        {
            return Err(invalid("Imported profile is missing or its size changed"));
        }
        ValidatedProfile::load(&path)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiveOutput {
    pub id: u32,
    pub name: String,
    pub identity: DeviceIdentity,
    pub bounds: PixelRect,
    pub scale: ScaleFactor,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutputPolicy {
    pub output: LiveOutput,
    pub device: Option<u32>,
    pub state: String,
    pub profile: Option<u32>,
    pub calibration: CalibrationMode,
}
#[derive(Clone, Debug)]
pub struct ColorPlan {
    pub catalog_revision: u64,
    pub outputs: Vec<OutputPolicy>,
    pub profiles: BTreeMap<u32, ValidatedProfile>,
    pub diagnostic: Option<String>,
    pub renderer: FinalBackend,
    pub calibration_status: Value,
    pub external_metadata: bool,
    pub external_status: Value,
}
impl ColorPlan {
    pub fn resolve(
        catalog: &Catalog,
        store: &ColorStore,
        outputs: Vec<LiveOutput>,
    ) -> io::Result<Self> {
        catalog.validate()?;
        if outputs.len() > MAX_ACTIVE_OUTPUTS {
            return Err(invalid("Too many active color outputs"));
        }
        let mut result = Self {
            catalog_revision: catalog.revision,
            outputs: vec![],
            profiles: BTreeMap::new(),
            diagnostic: None,
            renderer: catalog.renderer,
            calibration_status: json!({}),
            external_metadata: catalog.external_metadata,
            external_status: json!({}),
        };
        let mut total = 0;
        for output in &outputs {
            let (device, state, profile) = match catalog.resolve_device(&outputs, output) {
                Err(e) => (None, format!("ambiguous: {e}"), None),
                Ok(None) => (None, "unassigned".into(), None),
                Ok(Some(id)) => {
                    let record = catalog.devices.iter().find(|d| d.id == id).unwrap();
                    if !record.enabled {
                        (Some(id), "disabled".into(), None)
                    } else if let Some(profile) = record.default {
                        let record = catalog.profiles.iter().find(|p| p.id == profile).unwrap();
                        let loaded = if let Some(asset) = result.profiles.get(&profile) {
                            Ok(asset.clone())
                        } else {
                            store.load_profile(record)
                        };
                        match loaded {
                            Ok(asset) => {
                                let extra = if result.profiles.contains_key(&profile) {
                                    0
                                } else {
                                    asset.bytes.len()
                                };
                                if total + extra > MAX_POLICY_BYTES {
                                    (
                                        Some(id),
                                        "unavailable: active ICC profile resource budget exceeded"
                                            .into(),
                                        None,
                                    )
                                } else {
                                    total += extra;
                                    result.profiles.insert(profile, asset);
                                    (Some(id), "active".into(), Some(profile))
                                }
                            }
                            Err(e) => (Some(id), format!("unavailable: {e}"), None),
                        }
                    } else {
                        (Some(id), "unassigned".into(), None)
                    }
                }
            };
            result.outputs.push(OutputPolicy {
                output: output.clone(),
                device,
                state,
                profile,
                calibration: device
                    .and_then(|id| catalog.devices.iter().find(|d| d.id == id))
                    .map_or(CalibrationMode::External, |d| d.calibration),
            });
        }
        Ok(result)
    }
    pub fn validate(&self) -> io::Result<()> {
        if self.outputs.len() > MAX_ACTIVE_OUTPUTS
            || self.profiles.len() > MAX_ACTIVE_OUTPUTS
            || self.profiles.values().map(|p| p.bytes.len()).sum::<usize>() > MAX_POLICY_BYTES
            || self
                .profiles
                .keys()
                .any(|id| *id == 0 || *id >= MAX_ASSET_ID)
            || self.diagnostic.as_ref().is_some_and(|s| s.len() > 4096)
        {
            return Err(invalid("Invalid color snapshot resources"));
        }
        let mut ids = BTreeSet::new();
        for p in &self.outputs {
            let known = matches!(p.state.as_str(), "active" | "disabled" | "unassigned")
                || p.state.starts_with("unavailable: ")
                || p.state.starts_with("ambiguous: ");
            if p.output.id == 0
                || !ids.insert(p.output.id)
                || !name(&p.output.name)
                || !p.output.identity.valid()
                || p.output.identity.connector != p.output.name
                || p.output.bounds.is_empty()
                || !known
                || p.state.len() > 1024
                || p.device.is_some_and(|id| id == 0 || id >= MAX_ASSET_ID)
                || ((p.state == "active" || p.state == "disabled") && p.device.is_none())
                || (p.state == "active") != p.profile.is_some()
                || p.profile.is_some_and(|id| !self.profiles.contains_key(&id))
            {
                return Err(invalid("Invalid color snapshot output"));
            }
        }
        Ok(())
    }
    pub fn metadata(&self) -> Value {
        json!({"version":VERSION,"catalog_revision":self.catalog_revision,"intent":"relative-colorimetric","diagnostic":self.diagnostic,"transform_stage":"one compositor final ICC encoding of sRGB working composition before presentation; no window-side ICC encoding","renderer":self.renderer.name(),"calibration":self.calibration_status,"external_metadata":self.external_metadata,"external_publication":self.external_status,"profiles":self.profiles.iter().map(|(id,p)|json!({"id":id,"bytes":p.bytes.len(),"capabilities":p.capabilities()})).collect::<Vec<_>>(),"outputs":self.outputs.iter().map(|p|json!({"id":p.output.id,"name":p.output.name,"identity":p.output.identity.value(),"device":p.device,"bounds":[p.output.bounds.x(),p.output.bounds.y(),i64::from(p.output.bounds.width()),i64::from(p.output.bounds.height())],"scale":[p.output.scale.numerator(),p.output.scale.denominator()],"state":p.state,"profile":p.profile,"calibration":p.calibration.name()})).collect::<Vec<_>>()})
    }
    pub fn same(&self, other: &Self) -> bool {
        self.metadata() == other.metadata()
            && self.profiles.iter().all(|(id, p)| {
                other
                    .profiles
                    .get(id)
                    .is_some_and(|other| p.bytes == other.bytes)
            })
    }
}
