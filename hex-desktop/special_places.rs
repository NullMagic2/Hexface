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
            count: Some(count),
            full: Some(count > 0),
            owner: None,
            error: None,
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
            "org.xfce.Trash",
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
pub fn items(home: &Path, state: Trash) -> Vec<Item> {
    let mut out = vec![];
    for (path, name, kind, icon, key) in [
        (home, "Home", Kind::Home, "user-home", "home"),
        (
            Path::new("/"),
            "File System",
            Kind::Filesystem,
            "drive-harddisk",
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
    // No service is a supported local-count-only observation. A present-but-denied service
    // is unknown rather than a falsely empty remote/GVfs aggregate.
    let remote = DesktopBusConnection::connect_session()
        .map_err(bad)
        .and_then(|mut b| query(&mut b));
    items(home, qualify(count, remote))
}
