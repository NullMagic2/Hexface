//! Module: hexface.hex_desktop.devices
//! Purpose: Discover stable media identities and qualify mount/open/unmount/eject requests.
//! Created: 2026-12-10
//! Architecture: Bounded typed UDisks2 ObjectManager snapshots and the kernel mount table
//! supply inventory. A joined worker delegates authorization/I/O to unique system owners.
use super::{
    file_actions::{self, Target},
    icon_metadata::{self},
};
use crate::desktop_bus::{BusMessageKind as K, BusValue as B, DesktopBusConnection};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};
pub const SERVICE: &str = "org.freedesktop.UDisks2";
pub const ROOT: &str = "/org/freedesktop/UDisks2";
pub const BLOCK: &str = "org.freedesktop.UDisks2.Block";
pub const FS: &str = "org.freedesktop.UDisks2.Filesystem";
pub const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const OBJECTS: &str = "org.freedesktop.DBus.ObjectManager";
const DISCOVERY_TIMEOUT: Duration = Duration::from_millis(750);
const OPERATION_TIMEOUT: Duration = Duration::from_secs(15);
pub const MAX_DEVICES: usize = 128;
const MAX_OBJECTS: usize = 2048;
const MAX_PROPERTIES: usize = 256;
const MAX_TEXT: usize = 4096;
const MAX_MOUNTINFO: usize = 1024 * 1024;
const HELPER_POLL: Duration = Duration::from_millis(50);
fn bad(s: impl ToString) -> io::Error {
    io::Error::other(s.to_string())
}
type Props = BTreeMap<String, B>;
type Objects = BTreeMap<String, BTreeMap<String, Props>>;
fn array<'a>(v: &'a B, sig: &str, limit: usize) -> io::Result<&'a [B]> {
    match v {
        B::Array {
            element_signature,
            values,
        } if element_signature == sig && values.len() <= limit => Ok(values),
        _ => Err(bad("Media dictionary signature/bound")),
    }
}
fn text(v: &B) -> io::Result<String> {
    match v {
        B::String(s) | B::ObjectPath(s)
            if s.len() <= MAX_TEXT && !s.chars().any(char::is_control) =>
        {
            Ok(s.clone())
        }
        _ => Err(bad("Media string type/bound")),
    }
}
fn string(p: &Props, key: &str) -> io::Result<String> {
    p.get(key)
        .map(text)
        .transpose()
        .map(|v| v.unwrap_or_default())
}
fn boolean(p: &Props, key: &str) -> io::Result<Option<bool>> {
    match p.get(key) {
        None => Ok(None),
        Some(B::Bool(b)) => Ok(Some(*b)),
        _ => Err(bad(format!("Media boolean {key}"))),
    }
}
fn number(p: &Props, key: &str) -> io::Result<u64> {
    match p.get(key) {
        None => Ok(0),
        Some(B::U64(v)) => Ok(*v),
        _ => Err(bad(format!("Media integer {key}"))),
    }
}
fn objects(body: &[B]) -> io::Result<Objects> {
    let [value] = body else {
        return Err(bad("Media ObjectManager reply arity"));
    };
    let mut out = BTreeMap::new();
    for entry in array(value, "{oa{sa{sv}}}", MAX_OBJECTS)? {
        let B::DictEntry(path, interfaces) = entry else {
            return Err(bad("Media object entry"));
        };
        let B::ObjectPath(path) = path.as_ref() else {
            return Err(bad("Media object path type"));
        };
        if !path.starts_with(&format!("{ROOT}/")) || path.len() > MAX_TEXT {
            return Err(bad("Media object namespace"));
        }
        let mut names = BTreeMap::new();
        for entry in array(interfaces, "{sa{sv}}", MAX_PROPERTIES)? {
            let B::DictEntry(name, properties) = entry else {
                return Err(bad("Media interface entry"));
            };
            let name = text(name)?;
            let mut props = BTreeMap::new();
            for entry in array(properties, "{sv}", MAX_PROPERTIES)? {
                let B::DictEntry(key, value) = entry else {
                    return Err(bad("Media property entry"));
                };
                let B::Variant(value) = value.as_ref() else {
                    return Err(bad("Media variant"));
                };
                if props.insert(text(key)?, value.as_ref().clone()).is_some() {
                    return Err(bad("Duplicate media property"));
                }
            }
            if names.insert(name, props).is_some() {
                return Err(bad("Duplicate media interface"));
            }
        }
        if out.insert(path.clone(), names).is_some() {
            return Err(bad("Duplicate media object"));
        }
    }
    Ok(out)
}
fn bytes_path(v: &B) -> io::Result<PathBuf> {
    let B::ByteArray(bytes) = v else {
        return Err(bad("Media path byte-array type"));
    };
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    if bytes.is_empty() || bytes.len() > MAX_TEXT || bytes.contains(&0) {
        return Err(bad("Media path byte bound"));
    }
    let s = std::str::from_utf8(bytes).map_err(bad)?;
    let p = PathBuf::from(s);
    if !p.is_absolute()
        || s.chars().any(char::is_control)
        || p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(bad("Media path is not literal/absolute"));
    }
    Ok(p)
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub fstab: Option<String>,
    pub root_identity: Option<(u64, u64, u32)>,
    pub id: String,
    pub owner: String,
    pub object: String,
    pub drive: Option<String>,
    pub fingerprint: String,
    pub label: String,
    pub icon: String,
    pub class: Option<String>,
    pub removable: bool,
    pub mounts: Vec<PathBuf>,
    pub can_mount: bool,
    pub can_unmount: bool,
    pub can_eject: bool,
    pub readonly: bool,
}
fn root_identity(path: &Path) -> Option<(u64, u64, u32)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path)
        .ok()
        .filter(|m| m.is_dir())
        .map(|m| (m.dev(), m.ino(), m.mode()))
}
impl Device {
    pub fn mounted(&self) -> Option<&Path> {
        self.mounts.first().map(PathBuf::as_path)
    }
    pub fn authority_eq(&self, b: &Self) -> bool {
        self.root_identity == b.root_identity
            && self.fstab == b.fstab
            && self.id == b.id
            && self.owner == b.owner
            && self.object == b.object
            && self.drive == b.drive
            && self.fingerprint == b.fingerprint
            && self.mounts == b.mounts
            && self.can_mount == b.can_mount
            && self.can_unmount == b.can_unmount
            && self.can_eject == b.can_eject
            && self.readonly == b.readonly
    }
    pub fn item(&self) -> icon_metadata::Item {
        let mut item = icon_metadata::special(
            self.mounted()
                .and_then(|p| super::policy::file_uri(p).ok())
                .unwrap_or_else(|| self.id.clone()),
            &self.label,
            super::icon_policy::Kind::Volume {
                class: self.class.clone(),
                removable: self.removable,
            },
            &self.icon,
            self.mounted().map(Path::to_path_buf),
        );
        item.identity = Some(self.id.clone());
        item.device = Some(self.clone());
        item.tooltip = format!(
            "{}\n{}{}",
            self.label,
            self.mounted()
                .map(|p| format!("Mounted at {}", p.display()))
                .unwrap_or_else(|| "Not mounted".into()),
            if self.readonly { "\nRead-only" } else { "" }
        );
        if self.owner.is_empty() && !self.can_mount && !self.can_unmount {
            item.tooltip
                .push_str("\nMount operations unavailable for this provider");
        }
        item
    }
}
#[derive(Clone, Debug, Default)]
pub struct Inventory {
    pub devices: Vec<Device>,
    pub error: Option<String>,
}
/// Mount points where users keep their own files, as in gvfs.
fn user_visible(path: &Path) -> bool {
    path.starts_with("/media")
        || path.starts_with("/run/media")
        || std::env::var_os("HOME").is_some_and(|home| path.starts_with(home))
}

pub fn decode(owner: &str, body: &[B]) -> io::Result<Vec<Device>> {
    use std::os::unix::fs::MetadataExt;
    let uid = std::fs::metadata("/proc/self").map(|m| u64::from(m.uid()))?;
    let objects = objects(body)?;
    let mut out = vec![];
    let mut uuids = BTreeMap::<String, usize>::new();
    for interfaces in objects.values() {
        if let Some(b) = interfaces.get(BLOCK) {
            let uuid = string(b, "IdUUID")?;
            if !uuid.is_empty() {
                *uuids.entry(uuid).or_default() += 1;
            }
        }
    }
    for (object, interfaces) in &objects {
        let (Some(block), Some(fs)) = (interfaces.get(BLOCK), interfaces.get(FS)) else {
            continue;
        };
        if boolean(block, "HintIgnore")? == Some(true) || string(block, "IdUsage")? != "filesystem"
        {
            continue;
        }
        let mounts = match fs.get("MountPoints") {
            Some(v) => array(v, "ay", MAX_DEVICES)?
                .iter()
                .map(bytes_path)
                .collect::<io::Result<Vec<_>>>()?,
            None => return Err(bad("Missing MountPoints")),
        };
        // Like GNOME and Xfce: skip loop devices other users set up (snap images)
        // and system partitions that are not mounted where users keep files.
        if interfaces
            .get("org.freedesktop.UDisks2.Loop")
            .is_some_and(|l| number(l, "SetupByUID").ok() != Some(uid))
            || (boolean(block, "HintSystem")? == Some(true)
                && !mounts.iter().any(|m| user_visible(m)))
        {
            continue;
        }
        let drive_path = string(block, "Drive")?;
        let drive = objects.get(&drive_path).and_then(|i| i.get(DRIVE));
        let uuid = string(block, "IdUUID")?;
        let device = block
            .get("Device")
            .map(bytes_path)
            .transpose()?
            .ok_or_else(|| bad("Missing media device identity"))?;
        let id = if !uuid.is_empty() && uuids.get(&uuid) == Some(&1) {
            format!("volume:uuid:{uuid}")
        } else {
            format!("volume:udisks:{object}")
        };
        if drive
            .map(|d| boolean(d, "MediaAvailable"))
            .transpose()?
            .flatten()
            == Some(false)
        {
            continue;
        }
        let removable = drive
            .map(|d| -> io::Result<bool> {
                Ok(boolean(d, "Removable")? == Some(true)
                    || boolean(d, "MediaRemovable")? == Some(true))
            })
            .transpose()?
            .unwrap_or(false);
        let hint = string(block, "HintName")?;
        let label = string(block, "IdLabel")?;
        let label = if !hint.is_empty() {
            hint
        } else if !label.is_empty() {
            label
        } else {
            device
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("Volume")
                .into()
        };
        let icon = string(block, "HintIconName")?;
        let icon = if icon_metadata::valid_icon(&icon) {
            icon
        } else if removable {
            "drive-removable-media".into()
        } else {
            "drive-harddisk".into()
        };
        let media_epoch = drive
            .map(|d| number(d, "TimeMediaDetected"))
            .transpose()?
            .unwrap_or(0);
        let device_number = number(block, "DeviceNumber")?;
        let serial = drive
            .map(|d| string(d, "Serial"))
            .transpose()?
            .unwrap_or_default();
        let class = drive.map(|_| "device".into()).or_else(|| {
            interfaces
                .contains_key("org.freedesktop.UDisks2.Loop")
                .then(|| "loop".into())
        });
        let ejectable = drive
            .map(|d| boolean(d, "Ejectable"))
            .transpose()?
            .flatten()
            == Some(true);
        let identity = mounts.first().and_then(|p| root_identity(p));
        out.push(Device {
            fstab: None,
            root_identity: identity,
            id,
            owner: owner.into(),
            object: object.clone(),
            drive: drive.map(|_| drive_path.clone()),
            fingerprint: format!(
                "{}|{}|{}|{}|{}|{}",
                object,
                device.display(),
                uuid,
                serial,
                device_number,
                media_epoch
            ),
            label: icon_metadata::text(&label),
            icon,
            class,
            removable,
            can_mount: mounts.is_empty(),
            can_unmount: !mounts.is_empty(),
            can_eject: ejectable,
            readonly: boolean(block, "ReadOnly")?.unwrap_or(false),
            mounts,
        });
        if out.len() > MAX_DEVICES {
            return Err(bad("Complete media inventory exceeds bound"));
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}
pub fn query(bus: &mut DesktopBusConnection) -> io::Result<Vec<Device>> {
    let Some(owner) = super::file_actions::acquire(bus, SERVICE)? else {
        return Ok(vec![]);
    };
    let m = bus
        .call_timeout(
            &owner,
            ROOT,
            OBJECTS,
            "GetManagedObjects",
            vec![],
            DISCOVERY_TIMEOUT,
        )
        .map_err(bad)?;
    if m.kind != K::MethodReturn {
        return Err(bad(format!("Media discovery denied: {:?}", m.error_name)));
    }
    let devices = decode(&owner, &m.body)?;
    if super::file_actions::owner_for(bus, SERVICE)?.as_deref() != Some(&owner) {
        return Err(bad("Media discovery owner replaced"));
    }
    Ok(devices)
}
fn unescape(s: &str) -> io::Result<String> {
    let mut bytes = vec![];
    let raw = s.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'\\' {
            if i + 3 >= raw.len() {
                return Err(bad("Mount escape"));
            }
            let n = u8::from_str_radix(std::str::from_utf8(&raw[i + 1..i + 4]).map_err(bad)?, 8)
                .map_err(bad)?;
            bytes.push(n);
            i += 4;
        } else {
            bytes.push(raw[i]);
            i += 1;
        }
    }
    String::from_utf8(bytes).map_err(bad)
}
/// Kernel mounts without a UDisks authority are observable/openable, never guessed actionable.
pub fn mount_table(text: &str, home: &Path) -> io::Result<Vec<Device>> {
    if text.len() > MAX_MOUNTINFO {
        return Err(bad("Mount table byte bound"));
    }
    let mut out = vec![];
    let mut seen = BTreeSet::new();
    for line in text.lines() {
        let Some((a, b)) = line.split_once(" - ") else {
            return Err(bad("Mount table separator"));
        };
        let a = a.split_whitespace().collect::<Vec<_>>();
        let b = b.split_whitespace().collect::<Vec<_>>();
        if a.len() < 6 || b.len() < 3 {
            return Err(bad("Mount table fields"));
        }
        let path = PathBuf::from(unescape(a[4])?);
        if !path.is_absolute()
            || path == Path::new("/")
            || (!path.starts_with(home)
                && !path.starts_with("/media")
                && !path.starts_with("/run/media"))
            || path
                .components()
                .any(|c| c.as_os_str().to_str().is_some_and(|s| s.starts_with('.')))
        {
            continue;
        }
        if !path.is_dir() || !seen.insert(path.clone()) {
            continue;
        }
        let network = b[0].starts_with("nfs")
            || ["cifs", "smb3", "fuse.sshfs", "davfs", "fuse.davfs"].contains(&b[0]);
        let local = b[1].starts_with("/dev/");
        let class = if network {
            Some("network".into())
        } else if local {
            Some("device".into())
        } else {
            None
        };
        let identity = root_identity(&path);
        out.push(Device {
            fstab: None,
            root_identity: identity,
            id: format!("mount:{}:{}:{}", a[2], a[3], path.display()),
            owner: String::new(),
            object: String::new(),
            drive: None,
            fingerprint: format!("{}|{}|{}", a[0], a[2], path.display()),
            label: path
                .file_name()
                .and_then(|s| s.to_str())
                .map(icon_metadata::text)
                .unwrap_or_else(|| "Filesystem".into()),
            icon: if network {
                "folder-remote".into()
            } else {
                "drive-harddisk".into()
            },
            class,
            removable: false,
            mounts: vec![path],
            can_mount: false,
            can_unmount: false,
            can_eject: false,
            readonly: a[5].split(',').any(|s| s == "ro"),
        });
        if out.len() > MAX_DEVICES {
            return Err(bad("Mount inventory bound"));
        }
    }
    Ok(out)
}
pub fn merge(mut devices: Vec<Device>, mounts: Vec<Device>) -> io::Result<Vec<Device>> {
    let covered = devices
        .iter()
        .flat_map(|d| d.mounts.iter().cloned())
        .collect::<BTreeSet<_>>();
    devices.extend(
        mounts
            .into_iter()
            .filter(|d| !d.mounts.iter().any(|p| covered.contains(p))),
    );
    if devices.len() > MAX_DEVICES {
        return Err(bad("Media inventory bound"));
    }
    Ok(devices)
}
pub fn read_mount_table() -> io::Result<String> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open("/proc/self/mountinfo")?
        .take(MAX_MOUNTINFO as u64 + 1)
        .read_to_string(&mut text)?;
    if text.len() > MAX_MOUNTINFO {
        return Err(bad("Mount table byte bound"));
    }
    Ok(text)
}
/// Keep user-mountable fstab places visible even when no operation adapter is available.
pub fn fstab(text: &str, observed: &[Device]) -> io::Result<Vec<Device>> {
    if text.len() > MAX_MOUNTINFO {
        return Err(bad("Fstab byte bound"));
    }
    let mut out = vec![];
    let mut seen = BTreeSet::new();
    for line in text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        if fields.len() < 4 {
            return Err(bad("Fstab fields"));
        }
        let options = fields[3].split(',').collect::<Vec<_>>();
        if !options
            .iter()
            .any(|o| ["user", "users", "owner", "x-gvfs-show"].contains(o))
            || options
                .iter()
                .any(|o| ["x-gvfs-hide", "bind", "rbind"].contains(o))
        {
            continue;
        }
        let path = PathBuf::from(unescape(fields[1])?);
        if !path.is_absolute() || path == Path::new("/") || !seen.insert(path.clone()) {
            continue;
        }
        if observed.iter().any(|d| {
            !d.owner.is_empty()
                && (d.mounts.contains(&path)
                    || fields[0]
                        .strip_prefix("UUID=")
                        .is_some_and(|u| d.id == format!("volume:uuid:{u}")))
        }) {
            continue;
        }
        let mount = observed.iter().find(|d| d.mounts.contains(&path));
        let mut d = if let Some(d) = mount {
            d.clone()
        } else {
            Device {
                fstab: None,
                root_identity: None,
                id: String::new(),
                owner: String::new(),
                object: String::new(),
                drive: None,
                fingerprint: String::new(),
                label: path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(icon_metadata::text)
                    .unwrap_or_else(|| "Volume".into()),
                icon: "drive-harddisk".into(),
                class: if fields[0].starts_with("/dev/") {
                    Some("device".into())
                } else if fields[0].contains(':') || ["cifs", "smb3"].contains(&fields[2]) {
                    Some("network".into())
                } else {
                    None
                },
                removable: false,
                mounts: vec![],
                can_mount: false,
                can_unmount: false,
                can_eject: false,
                readonly: options.contains(&"ro"),
            }
        };
        d.fstab = Some(line.into());
        d.can_mount = d.mounts.is_empty() && helper_program(Operation::Mount).is_ok();
        d.can_unmount = !d.mounts.is_empty() && helper_program(Operation::Unmount).is_ok();
        d.id = format!("volume:fstab:{}", path.display());
        d.fingerprint = format!(
            "fstab:{line}|{}",
            mount.map(|d| d.fingerprint.as_str()).unwrap_or("unmounted")
        );
        d.object = path.to_string_lossy().into();
        out.push(d);
        if out.len() > MAX_DEVICES {
            return Err(bad("Fstab inventory bound"));
        }
    }
    Ok(out)
}
fn read_fstab() -> io::Result<String> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open("/etc/fstab")?
        .take(MAX_MOUNTINFO as u64 + 1)
        .read_to_string(&mut text)?;
    if text.len() > MAX_MOUNTINFO {
        return Err(bad("Fstab byte bound"));
    }
    Ok(text)
}
pub fn discover(home: &Path) -> Inventory {
    let mut errors = vec![];
    let devices = match DesktopBusConnection::connect_system()
        .map_err(bad)
        .and_then(|mut b| query(&mut b))
    {
        Ok(v) => v,
        Err(e) => {
            errors.push(e.to_string());
            vec![]
        }
    };
    let mounts = match read_mount_table()
        .map_err(bad)
        .and_then(|s| mount_table(&s, home))
    {
        Ok(v) => v,
        Err(e) => {
            errors.push(e.to_string());
            vec![]
        }
    };
    let devices = devices
        .into_iter()
        .filter(|d| !d.mounts.iter().any(|p| p == Path::new("/")))
        .collect();
    let mut devices = merge(devices, mounts).unwrap_or_else(|e| {
        errors.push(e.to_string());
        vec![]
    });
    match read_fstab().and_then(|s| fstab(&s, &devices)) {
        Ok(fstab) => {
            let covered = fstab
                .iter()
                .flat_map(|d| d.mounts.iter().cloned())
                .collect::<BTreeSet<_>>();
            devices
                .retain(|d| !d.owner.is_empty() || !d.mounts.iter().any(|p| covered.contains(p)));
            devices.extend(fstab);
        }
        Err(e) => errors.push(e.to_string()),
    }
    if devices.len() > MAX_DEVICES {
        devices.clear();
        errors.push("Complete media inventory exceeds bound".into());
    }
    Inventory {
        devices,
        error: (!errors.is_empty()).then(|| errors.join("; ")),
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Open,
    Mount,
    Unmount,
    Eject,
}
impl Operation {
    pub fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Mount => "mount",
            Self::Unmount => "unmount",
            Self::Eject => "eject",
        }
    }
}
#[derive(Clone, Debug)]
pub struct Outcome {
    pub id: String,
    pub operation: Operation,
    pub state: &'static str,
    pub error: Option<String>,
    pub open_attempted: bool,
    pub retired: bool,
}
/// Fixed OS mount tools implement the same user-fstab boundary as the source Unix monitor.
pub fn helper_program(operation: Operation) -> io::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let path = PathBuf::from(match operation {
        Operation::Mount | Operation::Open => "/usr/bin/mount",
        Operation::Unmount => "/usr/bin/umount",
        Operation::Eject => return Err(bad("Fstab has no eject authority")),
    });
    let m = std::fs::metadata(&path)?;
    if !m.is_file() || m.uid() != 0 || m.mode() & 0o111 == 0 {
        return Err(bad("OS mount helper unavailable/unqualified"));
    }
    Ok(path)
}
pub fn run_helper(operation: Operation, path: &Path, current: &dyn Fn() -> bool) -> io::Result<()> {
    let program = helper_program(operation)?;
    let receipt =
        super::icon_metadata::Stamp::at(&program).ok_or_else(|| bad("Mount helper disappeared"))?;
    if !path.is_absolute()
        || !current()
        || super::icon_metadata::Stamp::at(&program) != Some(receipt)
    {
        return Err(bad("Mount helper receipt retired"));
    }
    let mut child = std::process::Command::new(program)
        .arg("--")
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let deadline = std::time::Instant::now() + OPERATION_TIMEOUT;
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(bad(format!("OS mount helper refused operation: {status}")))
            };
        }
        if !current() || std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(bad(
                "OS mount operation retired/timed out; outcome uncertain, no retry",
            ));
        }
        std::thread::sleep(HELPER_POLL);
    }
}
pub fn execute_fstab(
    expected: &Device,
    operation: Operation,
    current: &dyn Fn() -> bool,
    run: impl FnMut(Operation, &Path, &dyn Fn() -> bool) -> io::Result<()>,
    open: impl FnMut(Target) -> io::Result<()>,
) -> Outcome {
    fstab_operation(
        expected,
        operation,
        current,
        || {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .ok_or_else(|| bad("Mount observer HOME unavailable"))?;
            fstab(&read_fstab()?, &mount_table(&read_mount_table()?, &home)?)
        },
        run,
        open,
    )
}
pub fn fstab_operation(
    expected: &Device,
    operation: Operation,
    current: &dyn Fn() -> bool,
    mut observe: impl FnMut() -> io::Result<Vec<Device>>,
    mut run: impl FnMut(Operation, &Path, &dyn Fn() -> bool) -> io::Result<()>,
    mut open: impl FnMut(Target) -> io::Result<()>,
) -> Outcome {
    let mut issued = false;
    let mut attempted = false;
    let result = (|| -> io::Result<()> {
        if !current() {
            return Err(bad("Fstab request retired"));
        }
        let before = observe()?;
        let d = before
            .iter()
            .find(|d| d.id == expected.id)
            .ok_or_else(|| bad("Fstab place disappeared"))?;
        if !d.authority_eq(expected) {
            return Err(bad("Fstab place identity/state changed"));
        }
        if operation == Operation::Open && d.mounted().is_some() {
            if !current() {
                return Err(bad("Fstab open retired"));
            }
            attempted = true;
            return open(Target::directory(d.mounted().unwrap().into())?);
        }
        let actual = match operation {
            Operation::Open | Operation::Mount if d.can_mount => Operation::Mount,
            Operation::Unmount if d.can_unmount => Operation::Unmount,
            _ => return Err(bad("Fstab operation capability unavailable")),
        };
        let path = PathBuf::from(&d.object);
        if !current() {
            return Err(bad("Fstab operation retired before helper dispatch"));
        }
        issued = true;
        run(actual, &path, current)?;
        if !current() {
            return Err(bad("Fstab operation retired after issuance"));
        }
        let after = observe()?;
        let post = after
            .iter()
            .find(|p| p.id == d.id)
            .ok_or_else(|| bad("Fstab entry disappeared after operation"))?;
        if post.fstab != d.fstab || ((actual == Operation::Mount) != post.mounted().is_some()) {
            return Err(bad(
                "OS helper reply does not match the current fstab/mount state",
            ));
        }
        if operation == Operation::Open {
            if !current() {
                return Err(bad("Fstab open-after-mount retired"));
            }
            attempted = true;
            open(Target::directory(path)?)?;
        }
        Ok(())
    })();
    Outcome {
        id: expected.id.clone(),
        operation,
        state: if result.is_ok() {
            "completed"
        } else if !current() {
            "cancelled"
        } else if issued {
            "uncertain"
        } else {
            "rejected"
        },
        error: result.err().map(|e| e.to_string()),
        open_attempted: attempted,
        retired: !current(),
    }
}
pub fn open_mount(
    expected: &Device,
    operation: Operation,
    current: &dyn Fn() -> bool,
    mut open: impl FnMut(Target) -> io::Result<()>,
) -> Outcome {
    let mut attempted = false;
    let result = (|| -> io::Result<()> {
        if operation != Operation::Open || !current() {
            return Err(bad("This mount provider has no operation authority"));
        }
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| bad("Mount observer HOME unavailable"))?;
        let text = read_mount_table()?;
        let mut mounts = mount_table(&text, &home)?;
        if expected.id.starts_with("volume:fstab:") {
            mounts = fstab(&read_fstab()?, &mounts)?;
        }
        if !mounts.iter().any(|m| m.authority_eq(expected)) {
            return Err(bad("Observed mount disappeared or changed"));
        }
        let target = Target::directory(
            expected
                .mounted()
                .ok_or_else(|| bad("Mount root missing"))?
                .into(),
        )?;
        if !current() {
            return Err(bad("Mount request retired"));
        }
        attempted = true;
        open(target)
    })();
    Outcome {
        id: expected.id.clone(),
        operation,
        state: if result.is_ok() {
            "completed"
        } else {
            "rejected"
        },
        error: result.err().map(|e| e.to_string()),
        open_attempted: attempted,
        retired: !current(),
    }
}
fn options() -> B {
    B::Array {
        element_signature: "{sv}".into(),
        values: vec![],
    }
}
pub fn execute(
    bus: &mut DesktopBusConnection,
    expected: &Device,
    operation: Operation,
    current: &dyn Fn() -> bool,
    mut open: impl FnMut(Target) -> io::Result<()>,
) -> Outcome {
    let mut issued = false;
    let mut opened = false;
    let mut partial = false;
    let result = (|| -> io::Result<()> {
        if !current() {
            return Err(bad("Media request cancelled before dispatch"));
        }
        let before = query(bus)?;
        let d = before
            .iter()
            .find(|d| d.id == expected.id)
            .ok_or_else(|| bad("Selected media disappeared"))?;
        if !d.authority_eq(expected) {
            return Err(bad("Media identity/state/owner changed"));
        }
        if operation == Operation::Open && d.mounted().is_some() {
            let target = Target::directory(d.mounted().unwrap().into())?;
            if !current() {
                return Err(bad("Media request retired"));
            }
            opened = true;
            return open(target);
        }
        let do_call = |bus: &mut DesktopBusConnection,
                       path: &str,
                       interface: &str,
                       member: &str|
         -> io::Result<Vec<B>> {
            if !current()
                || super::file_actions::owner_for(bus, SERVICE)?.as_deref() != Some(&d.owner)
            {
                return Err(bad("Media operation receipt retired"));
            }
            let m = bus
                .call_timeout(
                    &d.owner,
                    path,
                    interface,
                    member,
                    vec![options()],
                    OPERATION_TIMEOUT,
                )
                .map_err(|e| bad(format!("Media outcome uncertain; no retry: {e}")))?;
            if m.kind != K::MethodReturn {
                return Err(bad(format!("{member} rejected: {:?}", m.error_name)));
            }
            Ok(m.body)
        };
        if operation == Operation::Eject {
            if !d.can_eject {
                return Err(bad("Eject capability unavailable"));
            }
            if before
                .iter()
                .any(|s| s.id != d.id && s.drive == d.drive && !s.mounts.is_empty())
            {
                return Err(bad(
                    "Other mounted volumes share this drive; unmount them before ejecting",
                ));
            }
        }
        let mut mounted_path = None;
        match operation {
            Operation::Mount | Operation::Open => {
                if !d.can_mount {
                    return Err(bad("Mount capability unavailable"));
                }
                issued = true;
                let body = do_call(bus, &d.object, FS, "Mount")?;
                let [B::String(path)] = body.as_slice() else {
                    return Err(bad("Malformed Mount reply"));
                };
                mounted_path = Some(bytes_path(&B::ByteArray(path.as_bytes().to_vec()))?);
            }
            Operation::Unmount => {
                if !d.can_unmount {
                    return Err(bad("Unmount capability unavailable"));
                }
                issued = true;
                if !do_call(bus, &d.object, FS, "Unmount")?.is_empty() {
                    return Err(bad("Malformed Unmount reply"));
                }
            }
            Operation::Eject => {
                if d.can_unmount {
                    issued = true;
                    if !do_call(bus, &d.object, FS, "Unmount")?.is_empty() {
                        return Err(bad("Malformed pre-eject Unmount reply"));
                    }
                    partial = true;
                    let latest = query(bus)?;
                    if !latest.iter().any(|p| {
                        p.id == d.id && p.fingerprint == d.fingerprint && p.mounts.is_empty()
                    }) {
                        return Err(bad("Media changed after pre-eject unmount"));
                    }
                }
                issued = true;
                let drive = d
                    .drive
                    .as_deref()
                    .ok_or_else(|| bad("Eject drive missing"))?;
                if !do_call(bus, drive, DRIVE, "Eject")?.is_empty() {
                    return Err(bad("Malformed Eject reply"));
                }
            }
        }
        if !current() {
            return Err(bad(
                "Media request retired after issuance; backend may have completed",
            ));
        }
        if super::file_actions::owner_for(bus, SERVICE)?.as_deref() != Some(&d.owner) {
            return Err(bad("Media owner retired after issuance"));
        }
        let after = query(bus)?;
        let post = after.iter().find(|v| v.id == d.id);
        if post.is_some_and(|p| p.fingerprint != d.fingerprint || p.object != d.object) {
            return Err(bad("Media replaced during operation"));
        }
        match operation {
            Operation::Mount | Operation::Open => {
                let p = post.ok_or_else(|| bad("Mounted device disappeared"))?;
                let path = mounted_path.unwrap();
                if !p.mounts.contains(&path) {
                    return Err(bad("Mount reply is not the current device root"));
                }
                let target = Target::directory(path)?;
                if operation == Operation::Open {
                    if !current() {
                        return Err(bad("Open-after-mount retired"));
                    }
                    opened = true;
                    open(target)?;
                }
            }
            Operation::Unmount | Operation::Eject => {
                if post.is_some_and(|p| !p.mounts.is_empty()) {
                    return Err(bad("Backend reply did not remove the selected mount"));
                }
            }
        }
        Ok(())
    })();
    Outcome {
        id: expected.id.clone(),
        operation,
        state: if result.is_ok() {
            "completed"
        } else if !current() {
            "cancelled"
        } else if issued {
            "uncertain"
        } else {
            "rejected"
        },
        error: result.err().map(|e| {
            format!(
                "{}{}",
                if partial {
                    "Selected mount was unmounted before the later failure: "
                } else {
                    ""
                },
                e
            )
        }),
        open_attempted: opened,
        retired: !current(),
    }
}
/// Asks the owner of the device, then opens it with the file manager when requested.
pub fn request(
    device: Device,
    operation: Operation,
    manager: Option<String>,
    display: String,
    time: u32,
    current: &dyn Fn() -> bool,
) -> Outcome {
    let open = |target| -> io::Result<()> {
        if !current() {
            return Err(bad("Open-after-mount retired"));
        }
        let mut bus = DesktopBusConnection::connect_session().map_err(bad)?;
        let request = file_actions::Request {
            serial: 0,
            epoch: 0,
            expected_owner: manager.clone(),
            targets: vec![target],
            display: display.clone(),
            time,
        };
        let opening = file_actions::Operation::Open;
        file_actions::execute_operation(&mut bus, &request, &opening, None, current)
            .error
            .map_or(Ok(()), |e| Err(bad(e)))
    };
    if device.fstab.is_some() {
        return execute_fstab(&device, operation, current, run_helper, open);
    }
    if device.owner.is_empty() {
        return open_mount(&device, operation, current, open);
    }
    match DesktopBusConnection::connect_system() {
        Ok(mut bus) => execute(&mut bus, &device, operation, current, open),
        Err(e) => Outcome {
            id: device.id,
            operation,
            state: "rejected",
            error: Some(e.to_string()),
            open_attempted: false,
            retired: !current(),
        },
    }
}

#[derive(Default)]
pub struct Worker {
    thread: Option<JoinHandle<Outcome>>,
    cancel: Arc<AtomicBool>,
}
impl Worker {
    pub fn submit(
        &mut self,
        job: impl FnOnce(&dyn Fn() -> bool) -> Outcome + Send + 'static,
    ) -> io::Result<()> {
        if self.thread.is_some() {
            return Err(bad("Media operation already pending"));
        }
        self.cancel = Default::default();
        let c = self.cancel.clone();
        self.thread = Some(
            std::thread::Builder::new()
                .name("hex-desktop-media".into())
                .spawn(move || job(&|| !c.load(Ordering::SeqCst)))?,
        );
        Ok(())
    }
    pub fn busy(&self) -> bool {
        self.thread.is_some()
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
    pub fn poll(&mut self) -> Option<Outcome> {
        if self.thread.as_ref().is_some_and(|t| t.is_finished()) {
            Some(
                self.thread
                    .take()
                    .unwrap()
                    .join()
                    .unwrap_or_else(|_| Outcome {
                        id: "unknown".into(),
                        operation: Operation::Open,
                        state: "uncertain",
                        error: Some("Media worker failed; no retry".into()),
                        open_attempted: false,
                        retired: self.cancel.load(Ordering::SeqCst),
                    }),
            )
        } else {
            None
        }
    }
    pub fn shutdown(&mut self) {
        self.cancel();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}
