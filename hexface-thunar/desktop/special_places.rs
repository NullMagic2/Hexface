//! Module: hexface.hex_desktop.special_places
//! Purpose: Preserve Home/filesystem identities and publish qualified live Trash metadata.
//! Created: 2026-12-10
//! Architecture: Bounded user-owned freedesktop trash enumeration and a pinned FileManager
//! query distinguish count/full/unknown. Backend EmptyTrash retains confirmation and I/O.
use super::{
    file_actions,
    icon_metadata::{self, Item, Stamp},
    icon_policy::Kind,
};
use crate::desktop_bus::{BusMessageKind as K, BusValue as B, DesktopBusConnection};
use std::{
    collections::BTreeSet,
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};
const MAX_TRASH_ENTRIES: usize = 8192;
const WAIT: Duration = Duration::from_millis(750);
const SIGNAL_BUDGET: usize = 64;
const TRASH_INTERFACE: &str = hexface_thunar::protocol::TRASH;
fn bad(s: impl ToString) -> io::Error {
    io::Error::other(s.to_string())
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trash {
    pub count: Option<u64>,
    pub full: Option<bool>,
    pub owner: Option<String>,
    pub error: Option<String>,
}
pub fn local_count(roots: &[PathBuf], uid: u32) -> io::Result<u64> {
    let mut count = 0;
    let mut seen = BTreeSet::new();
    for root in roots {
        if !seen.insert(root.clone()) {
            continue;
        }
        let m = match std::fs::symlink_metadata(root) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if !m.is_dir() || m.file_type().is_symlink() || m.uid() != uid {
            return Err(bad("Trash directory ownership/type unavailable"));
        }
        let before = Stamp::of(&m);
        for entry in std::fs::read_dir(root)? {
            entry?;
            count += 1;
            if count > MAX_TRASH_ENTRIES {
                return Err(bad("Trash count bound"));
            }
        }
        if Stamp::at(root) != Some(before) {
            return Err(bad("Trash changed during enumeration"));
        }
    }
    Ok(count as u64)
}
pub fn qualify(count: io::Result<u64>, remote: io::Result<Option<(String, bool)>>) -> Trash {
    match (count, remote) {
        (Ok(count), Ok(Some((owner, full)))) => Trash {
            count: ((count > 0) == full).then_some(count),
            full: Some(full),
            owner: Some(owner),
            error: None,
        },
        (Ok(count), Ok(None)) => Trash {
            // Local entries prove nonempty; an absent aggregate authority cannot prove empty.
            count: (count > 0).then_some(count),
            full: (count > 0).then_some(true),
            owner: None,
            error: Some("Trash service unavailable; aggregate empty state unknown".into()),
        },
        (Err(e), Ok(Some((owner, full)))) => Trash {
            count: None,
            full: Some(full),
            owner: Some(owner),
            error: Some(e.to_string()),
        },
        (count, remote) => Trash {
            count: None,
            full: None,
            owner: None,
            error: Some(
                count
                    .err()
                    .map(|e| e.to_string())
                    .or_else(|| remote.err().map(|e| e.to_string()))
                    .unwrap_or_else(|| "Trash state unavailable".into()),
            ),
        },
    }
}
pub fn query(bus: &mut DesktopBusConnection) -> io::Result<Option<(String, bool)>> {
    let Some(owner) = file_actions::owner(bus)? else {
        return Ok(None);
    };
    let m = bus
        .call_timeout(
            &owner,
            file_actions::PATH,
            hexface_thunar::protocol::TRASH,
            "QueryTrash",
            vec![],
            WAIT,
        )
        .map_err(bad)?;
    if m.kind != K::MethodReturn {
        return Err(bad(format!("Trash query denied: {:?}", m.error_name)));
    }
    let [B::Bool(full)] = m.body.as_slice() else {
        return Err(bad("Malformed Trash state"));
    };
    if file_actions::owner(bus)?.as_deref() != Some(&owner) {
        return Err(bad("Trash owner replaced"));
    }
    Ok(Some((owner, *full)))
}

/// The frozen XML declares TrashChanged with no arguments, despite its older bool comment.
/// Signals invalidate an observation; only a new pinned QueryTrash may establish fullness.
pub fn trash_signal(message: &crate::desktop_bus::BusMessage, owner: Option<&str>) -> bool {
    message.kind == K::Signal
        && message.sender.as_deref() == owner
        && owner.is_some()
        && message.path.as_deref() == Some(file_actions::PATH)
        && message.interface.as_deref() == Some(TRASH_INTERFACE)
        && message.member.as_deref() == Some("TrashChanged")
        && message.body.is_empty()
}
pub struct Watcher {
    bus: DesktopBusConnection,
    owner: Option<String>,
}
impl Watcher {
    pub fn connect(bus: DesktopBusConnection) -> io::Result<Self> {
        let mut watcher = Self { bus, owner: None };
        watcher.bus.add_match("type='signal',interface='org.xfce.Trash',path='/org/xfce/FileManager',member='TrashChanged'").map_err(bad)?;
        watcher.bus.add_match("type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.xfce.FileManager'").map_err(bad)?;
        watcher.owner = file_actions::owner(&mut watcher.bus)?;
        Ok(watcher)
    }
    pub fn session() -> io::Result<Self> {
        Self::connect(DesktopBusConnection::connect_session().map_err(bad)?)
    }
    pub fn poll(&mut self) -> io::Result<bool> {
        let mut dirty = false;
        for _ in 0..SIGNAL_BUDGET {
            let Some(m) = self.bus.receive(Duration::ZERO).map_err(bad)? else {
                break;
            };
            if m.kind == K::Signal
                && m.sender.as_deref() == Some("org.freedesktop.DBus")
                && m.path.as_deref() == Some("/org/freedesktop/DBus")
                && m.interface.as_deref() == Some("org.freedesktop.DBus")
                && m.member.as_deref() == Some("NameOwnerChanged")
            {
                if let [B::String(name), B::String(_), B::String(_)] = m.body.as_slice() {
                    if name == file_actions::SERVICE {
                        self.owner = file_actions::owner(&mut self.bus)?;
                        dirty = true;
                    }
                }
            } else if trash_signal(&m, self.owner.as_deref()) {
                // Reconcile the daemon's actual owner before accepting a queued old signal.
                let current = file_actions::owner(&mut self.bus)?;
                self.owner = current;
                dirty = true;
            }
        }
        Ok(dirty)
    }
}
pub fn items(home: &Path, state: Trash) -> Vec<Item> {
    let mut out = vec![];
    for (path, name, kind, icon, key) in [
        (home, "Home", Kind::Home, "user-home", "home"),
        (
            Path::new("/"),
            "Computer",
            Kind::Filesystem,
            "computer",
            "filesystem",
        ),
    ] {
        let uri = super::policy::file_uri(path).unwrap_or_else(|_| format!("invalid:{key}"));
        let mut item = icon_metadata::special(uri, name, kind, icon, Some(path.into()));
        item.identity = Some(key.into());
        item.available = path.is_dir();
        item.stamp = Stamp::at(path);
        item.target_stamp = std::fs::metadata(path).ok().map(|m| Stamp::of(&m));
        item.tooltip = if item.available {
            format!("{name}\n{}", path.display())
        } else {
            format!("{name}\nLocation unavailable")
        };
        if !item.available {
            item.error = Some("Special location unavailable".into());
        }
        out.push(item);
    }
    let mut item = icon_metadata::special(
        "trash:///".into(),
        "Trash",
        Kind::Trash,
        if state.full == Some(true) {
            "user-trash-full"
        } else {
            "user-trash"
        },
        None,
    );
    item.identity = Some("trash".into());
    item.tooltip = match (state.count, state.full) {
        (Some(0), Some(false)) => "Trash is empty".into(),
        (Some(1), _) => "Trash contains one item".into(),
        (Some(n), _) => format!("Trash contains {n} items"),
        (None, Some(true)) => "Trash contains items (count unavailable)".into(),
        _ => "Trash state unavailable".into(),
    };
    if state.full.is_none() {
        item.emblems.push("dialog-question".into());
    }
    item.error = state.error.clone();
    item.trash = Some(state);
    out.push(item);
    out
}

/// Retain the last known artwork on loss of authority, while the current count/full/owner
/// remain unknown. Presentation history never becomes an EmptyTrash authorization receipt.
pub fn retain_last_art(previous: &[Item], current: &mut [Item]) {
    for item in current
        .iter_mut()
        .filter(|i| i.trash.as_ref().is_some_and(|t| t.full.is_none()))
    {
        if let Some(old) = previous
            .iter()
            .find(|old| old.identity == item.identity && old.trash.is_some())
        {
            item.icons = old.icons.clone();
        }
    }
}
pub fn scan(home: &Path, data: &Path, devices: &[super::devices::Device]) -> Vec<Item> {
    let uid = std::fs::metadata("/proc/self")
        .map(|m| m.uid())
        .unwrap_or(u32::MAX);
    let mut roots = vec![data.join("Trash/files")];
    for d in devices {
        for mount in &d.mounts {
            for parent in [
                mount.join(format!(".Trash-{uid}")),
                mount.join(format!(".Trash/{uid}")),
            ] {
                if std::fs::symlink_metadata(&parent)
                    .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink() && m.uid() == uid)
                {
                    roots.push(parent.join("files"));
                }
            }
        }
    }
    let count = local_count(&roots, uid);
    // Local entries establish nonempty; missing/denied aggregate authorities never prove empty.
    let remote = DesktopBusConnection::connect_session()
        .map_err(bad)
        .and_then(|mut b| query(&mut b));
    let mut places = items(home, qualify(count, remote));
    use super::shortcuts::Shortcut;
    for shortcut in [Shortcut::Documents, Shortcut::Settings] {
        let (key, name, icon) = shortcut.info();
        let mut item = icon_metadata::special(
            format!("hexface-place:{key}"),
            name,
            Kind::Shortcut(shortcut),
            icon,
            None,
        );
        item.identity = Some(key.into());
        item.directory = false;
        places.push(item);
    }
    places
}
