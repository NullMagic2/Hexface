//! System provider. Only unique UDisks owners receive operations. Never force removal.
use super::*;
use hextk::desktop_bus::{
    BusMessage, BusMessageKind as K, BusValue as B, DesktopBusConnection as Bus,
};
use std::{
    os::unix::ffi::OsStrExt,
    time::{Duration, Instant},
};
const SERVICE: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const FS: &str = "org.freedesktop.UDisks2.Filesystem";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
fn dict(v: &B) -> io::Result<BTreeMap<&str, &B>> {
    let B::Array { values, .. } = v else {
        return Err(bad("Invalid device properties"));
    };
    if values.len() > 4096 {
        return Err(bad("Device snapshot too large"));
    }
    let mut d = BTreeMap::new();
    for pair in values {
        let B::DictEntry(k, v) = pair else {
            return Err(bad("Invalid device entry"));
        };
        let (B::String(k) | B::ObjectPath(k)) = k.as_ref() else {
            return Err(bad("Invalid device key"));
        };
        let val = match v.as_ref() {
            B::Variant(inner) => inner.as_ref(),
            v => v,
        };
        if d.insert(k.as_str(), val).is_some() {
            return Err(bad("Duplicate device property"));
        }
    }
    Ok(d)
}
fn path(v: &B) -> io::Result<PathBuf> {
    let B::ByteArray(bytes) = v else {
        return Err(bad("Invalid device path"));
    };
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    let p = PathBuf::from(OsStr::from_bytes(bytes));
    if !p.is_absolute()
        || bytes.contains(&0)
        || p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(bad("Invalid device location"));
    }
    Ok(p)
}
pub fn decode(owner: &str, body: &[B]) -> io::Result<Vec<Volume>> {
    let [objects] = body else {
        return Err(bad("Invalid device snapshot"));
    };
    let objects = dict(objects)?
        .into_iter()
        .map(|(id, v)| Ok((id, dict(v)?)))
        .collect::<io::Result<BTreeMap<_, _>>>()?;
    let mut result = vec![];
    let mut protected = BTreeSet::new();
    for (&id, ifs) in &objects {
        let Some(block) = ifs.get(BLOCK) else {
            continue;
        };
        let b = dict(block)?;
        if matches!(b.get("HintIgnore"), Some(B::Bool(true))) {
            continue;
        }
        let Some(B::ObjectPath(drive)) = b.get("Drive") else {
            continue;
        };
        let Some(d) = objects.get(drive.as_str()).and_then(|i| i.get(DRIVE)) else {
            continue;
        };
        let d = dict(d)?;
        let text = |v: Option<&&B>| match v {
            Some(B::String(s)) => s.clone(),
            _ => String::new(),
        };
        let flag = |k: &str| matches!(d.get(k), Some(B::Bool(true)));
        let number = |k: &str| match d.get(k) {
            Some(B::U64(n)) => *n,
            Some(B::U32(n)) => u64::from(*n),
            _ => 0,
        };
        if matches!(d.get("MediaAvailable"), Some(B::Bool(false))) {
            continue;
        }
        let mut roots = vec![];
        let filesystem = ifs.contains_key(FS) && text(b.get("IdUsage")) == "filesystem";
        if filesystem {
            let props = dict(ifs[FS])?;
            let Some(B::Array { values, .. }) = props.get("MountPoints") else {
                return Err(bad("Mount list unavailable"));
            };
            roots = values.iter().map(path).collect::<io::Result<_>>()?;
            roots.sort();
            if roots.iter().any(|p| {
                p == Path::new("/")
                    || p.starts_with("/boot")
                    || p == Path::new("/home")
                    || p.starts_with("/usr")
                    || p.starts_with("/var")
            }) {
                protected.insert(drive.clone());
                continue;
            }
        } else if !flag("Optical") {
            continue;
        }
        let Some(node) = b.get("Device") else {
            continue;
        };
        let node = path(node)?;
        if !node.starts_with("/dev") {
            continue;
        }
        let mut kinds = vec![];
        if flag("OpticalBlank") {
            kinds.push(Kind::Blank)
        }
        if number("OpticalNumAudioTracks") > 0 {
            kinds.push(Kind::Audio)
        }
        let removable = flag("Removable")
            || flag("MediaRemovable")
            || flag("Optical")
            || text(d.get("ConnectionBus")) == "usb";
        let name = text(b.get("IdLabel"));
        let label = if name.is_empty() {
            display(node.file_name().unwrap_or_default())
        } else {
            display(name.as_ref())
        };
        let serial = text(d.get("Serial"));
        let uuid = text(b.get("IdUUID"));
        let insertion = format!(
            "{}:{}:{uuid}:{:?}",
            number("TimeDetected"),
            number("TimeMediaDetected"),
            b.get("DeviceNumber")
        );
        result.push(Volume {
            id: id.into(),
            drive: drive.clone(),
            owner: owner.into(),
            node,
            serial,
            insertion,
            label,
            roots,
            kinds,
            filesystem,
            removable,
            manual_mount_only: matches!(b.get("HintSystem"), Some(B::Bool(true)))
                || matches!(b.get("HintAuto"), Some(B::Bool(false))),
            readonly: matches!(b.get("ReadOnly"), Some(B::Bool(true))),
            eject: flag("Ejectable"),
            stop: flag("CanPowerOff") && removable,
        });
    }
    for v in &mut result {
        if protected.contains(&v.drive) {
            v.stop = false;
            v.eject = false;
            v.removable = false
        }
    }
    Ok(result)
}
fn udev(path: &Path) -> String {
    let Ok(dev) = fs::read_to_string(path.join("dev")) else {
        return String::new();
    };
    let prefix = if path.join("partition").exists() || path.join("removable").exists() {
        "b"
    } else {
        "c"
    };
    fs::read_to_string(format!("/run/udev/data/{prefix}{}", dev.trim())).unwrap_or_default()
}
fn usb_parent(p: &Path) -> Option<&Path> {
    p.ancestors()
        .find(|a| a.join("idVendor").exists() && a.join("idProduct").exists())
}
fn peripherals(volumes: &mut Vec<Volume>) {
    let mut usb = BTreeMap::<PathBuf, Volume>::new();
    for (base, dev, prefix) in [
        ("/sys/bus/usb/devices", "/dev/bus/usb", ""),
        ("/sys/class/input", "/dev/input", "event"),
    ] {
        let Ok(entries) = fs::read_dir(base) else {
            continue;
        };
        for entry in entries.flatten().take(512) {
            if !entry.file_name().as_bytes().starts_with(prefix.as_bytes()) {
                continue;
            }
            let Ok(path) = entry.path().canonicalize() else {
                continue;
            };
            let Some(parent) = usb_parent(&path) else {
                continue;
            };
            let fields = udev(&path);
            let kinds = crate::media::classify(&fields);
            if kinds.is_empty() {
                continue;
            }
            let read = |k: &str| {
                fs::read_to_string(parent.join(k))
                    .unwrap_or_default()
                    .trim()
                    .to_owned()
            };
            let physical = parent.to_string_lossy().into_owned();
            let node = if prefix.is_empty() {
                let (Ok(bus), Ok(num)) =
                    (read("busnum").parse::<u32>(), read("devnum").parse::<u32>())
                else {
                    continue;
                };
                PathBuf::from(format!("{dev}/{bus:03}/{num:03}"))
            } else {
                Path::new(dev).join(entry.file_name())
            };
            let item = usb.entry(parent.to_owned()).or_insert_with(|| Volume {
                id: physical.clone(),
                drive: physical,
                owner: "udev".into(),
                insertion: read("devnum"),
                serial: read("serial"),
                node,
                label: display(read("product").as_ref()),
                removable: true,
                ..Default::default()
            });
            item.kinds.extend(kinds);
            item.kinds.sort();
            item.kinds.dedup();
        }
    }
    for v in volumes.iter_mut() {
        let Some(name) = v.node.file_name() else {
            continue;
        };
        let Ok(path) = Path::new("/sys/class/block").join(name).canonicalize() else {
            continue;
        };
        v.kinds.extend(crate::media::classify(&udev(&path)));
        if let Some(device) = usb_parent(&path).and_then(|key| usb.remove(key)) {
            v.kinds.extend(device.kinds)
        }
    }
    volumes.extend(usb.into_values());
}
#[derive(Default)]
pub struct System {
    bus: Option<Bus>,
    background: bool,
}
impl System {
    pub fn automatic() -> Self {
        Self {
            background: true,
            ..Self::default()
        }
    }
    fn bus(&mut self) -> io::Result<&mut Bus> {
        if self.bus.is_none() {
            self.bus = Some(Bus::connect_system().map_err(bad)?)
        }
        self.bus
            .as_mut()
            .ok_or_else(|| bad("System bus unavailable"))
    }
    fn disks(&mut self) -> io::Result<Vec<Volume>> {
        let bus = self.bus()?;
        let owner = bus.get_name_owner(SERVICE).map_err(bad)?;
        let reply = bus
            .call_timeout(
                &owner,
                ROOT,
                "org.freedesktop.DBus.ObjectManager",
                "GetManagedObjects",
                vec![],
                Duration::from_secs(3),
            )
            .map_err(bad)?;
        if reply.kind != K::MethodReturn || bus.get_name_owner(SERVICE).map_err(bad)? != owner {
            return Err(bad("Volume service changed or refused discovery"));
        }
        decode(&owner, &reply.body)
    }
}
impl Provider for System {
    fn list(&mut self) -> io::Result<Vec<Volume>> {
        let mut rows = self.disks();
        let mut devices = rows.as_mut().map(std::mem::take).unwrap_or_default();
        peripherals(&mut devices);
        if devices.is_empty() {
            rows?;
        }
        Ok(devices)
    }
    fn call(&mut self, v: &Volume, op: Operation, cancel: &AtomicBool) -> io::Result<()> {
        let background = self.background;
        check_running(cancel)?;
        let bus = self.bus()?;
        if bus.get_name_owner(SERVICE).map_err(bad)? != v.owner {
            return Err(bad("Volume provider replaced"));
        }
        let (object, interface, method) = match op {
            Operation::Mount => (&v.id, FS, "Mount"),
            Operation::Unmount => (&v.id, FS, "Unmount"),
            Operation::Eject => (&v.drive, DRIVE, "Eject"),
            Operation::Stop => (&v.drive, DRIVE, "PowerOff"),
        };
        let mut options = vec![];
        if background {
            if op != Operation::Mount || !v.removable || v.manual_mount_only {
                return Err(bad("Device requires a manual operation"));
            }
            options.push(B::DictEntry(
                Box::new(B::String("auth.no_user_interaction".into())),
                Box::new(B::Variant(Box::new(B::Bool(true)))),
            ));
        }
        let mut msg = BusMessage::new(
            K::MethodCall,
            vec![B::Array {
                element_signature: "{sv}".into(),
                values: options,
            }],
        );
        msg.destination = Some(v.owner.clone());
        msg.path = Some(object.clone());
        msg.interface = Some(interface.into());
        msg.member = Some(method.into());
        if !background {
            msg.flags = 4; // ALLOW_INTERACTIVE_AUTHORIZATION via the desktop agent.
        }
        let serial = bus.send(msg).map_err(bad)?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            check_running(cancel)?;
            let Some(reply) = bus.receive(Duration::from_millis(100)).map_err(bad)? else {
                continue;
            };
            if reply.reply_serial != Some(serial)
                || reply.sender.as_deref() != Some(v.owner.as_str())
            {
                continue;
            }
            if reply.kind == K::Error {
                let reason = reply.error_name.unwrap_or_default();
                return Err(bad(if reason.ends_with(".NotAuthorizedDismissed") {
                    format!("{method} cancelled during authorization.")
                } else if reason.ends_with(".NotAuthorizedCanObtain")
                    || (background && reason.ends_with(".NotAuthorized"))
                {
                    format!(
                        "{method} needs authorization. Select the drive in Places to try again."
                    )
                } else if reason.ends_with(".NotAuthorized") {
                    format!("{method} denied by the system authorization policy.")
                } else if reason.contains("Busy") {
                    format!("{method} failed. Device busy. Close files and retry.")
                } else {
                    format!("{method} failed · {reason}")
                }));
            }
            if reply.kind != K::MethodReturn
                || (op == Operation::Mount && !matches!(reply.body.as_slice(), [B::String(_)]))
                || (op != Operation::Mount && !reply.body.is_empty())
            {
                return Err(bad("Invalid volume operation response"));
            }
            return Ok(());
        }
        Err(bad(
            "No completion reply. Check device state before retrying.",
        ))
    }
}
pub fn monitor() -> io::Result<crate::navigation::Task<(u64, Vec<Volume>, Option<String>)>> {
    crate::navigation::Task::start(|tx, stop| {
        let mut seq = 0;
        let mut watcher = None;
        let mut provider = System::default();
        while !stop.load(Ordering::Acquire) {
            if watcher.is_none() && let Ok(mut bus)=Bus::connect_system()
            && bus.add_match("type='signal',sender='org.freedesktop.UDisks2',path_namespace='/org/freedesktop/UDisks2'").is_ok(){watcher=Some(bus)}
            let (mut rows, error) = match provider.disks() {
                Ok(v) => (v, None),
                Err(e) => {
                    provider.bus = None;
                    (vec![], Some(e.to_string()))
                }
            };
            peripherals(&mut rows);
            seq += 1;
            if tx.send(Ok((seq, rows, error))).is_err() {
                break;
            }
            let start = Instant::now();
            while !stop.load(Ordering::Acquire) && start.elapsed() < Duration::from_secs(2) {
                if let Some(bus) = &mut watcher {
                    match bus.receive(Duration::from_millis(200)) {
                        Ok(Some(_)) => {
                            std::thread::sleep(Duration::from_millis(80));
                            while let Ok(Some(_)) = bus.receive(Duration::ZERO) {}
                            break;
                        }
                        Err(_) => {
                            watcher = None;
                            break;
                        }
                        _ => (),
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(200))
                }
            }
        }
        Ok(())
    })
}
