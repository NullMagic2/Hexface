//! A snapshot is authoritative. Signals only request another snapshot.
//! A device path identifies a slot, while its owner and insertion identify the medium.
use super::*;
use crate::{exchange::Destination, jobs::Target, media::Kind};
use std::collections::{BTreeMap, BTreeSet};
#[path = "udisks.rs"]
pub mod system;
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    pub id: String,
    pub drive: String,
    pub owner: String,
    pub insertion: String,
    pub serial: String,
    pub label: String,
    pub node: PathBuf,
    pub roots: Vec<PathBuf>,
    pub kinds: Vec<Kind>,
    pub filesystem: bool,
    pub removable: bool,
    /// UDisks marks system volumes and some removable media as manual only.
    pub manual_mount_only: bool,
    pub readonly: bool,
    pub eject: bool,
    pub stop: bool,
}
impl Volume {
    pub fn same(&self, other: &Self) -> bool {
        self.id == other.id
            && self.drive == other.drive
            && self.owner == other.owner
            && self.insertion == other.insertion
            && self.node == other.node
            && self.serial == other.serial
    }
    pub fn mounted(&self) -> io::Result<&Path> {
        self.roots
            .first()
            .map(PathBuf::as_path)
            .ok_or_else(|| bad("Volume is not mounted"))
    }
    pub fn matches(&self, all: &[Self]) -> bool {
        all.iter().any(|v| self.same(v) && self.roots == v.roots)
    }
    pub fn profile(&self) -> String {
        let key = if self.serial.is_empty() {
            &self.drive
        } else {
            &self.serial
        };
        // Stable across restarts without putting arbitrary hardware text in property paths.
        let hash = key.as_bytes().iter().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        });
        format!("/media/devices/{hash:016x}")
    }
}
pub fn bad(msg: impl ToString) -> io::Error {
    io::Error::other(msg.to_string())
}
#[derive(Default)]
pub struct Inventory {
    sequence: u64,
    pub rows: Vec<Volume>,
    pub added: VecDeque<Volume>,
}
impl Inventory {
    pub fn reconcile(&mut self, sequence: u64, rows: Vec<Volume>) -> bool {
        if sequence <= self.sequence {
            return false;
        }
        let next: Vec<_> = rows
            .into_iter()
            .map(|v| (v.id.clone(), v))
            .collect::<BTreeMap<_, _>>()
            .into_values()
            .collect();
        // A partition may vanish while another on the same physical drive
        // survives. Move an undispatched insertion to the surviving partition.
        self.added.retain_mut(|v| {
            if next.iter().any(|n| v.same(n)) {
                return true;
            }
            if let Some(other) = next
                .iter()
                .find(|n| n.removable && n.drive == v.drive && self.rows.iter().any(|o| o.same(n)))
            {
                *v = other.clone();
                return true;
            }
            false
        });
        // A new UDisks owner may publish its snapshot before the monitor
        // sees an outage. Its existing disks are not fresh insertions.
        let owner = |items: &[Volume]| {
            items
                .iter()
                .find(|v| v.owner != "udev")
                .map(|v| v.owner.clone())
        };
        let restarted =
            matches!((owner(&self.rows), owner(&next)), (Some(old), Some(new)) if old != new);
        if self.sequence != 0 {
            let mut dispatched = BTreeSet::new();
            // Prefer an eligible partition when a drive also has manual-only volumes.
            for n in next
                .iter()
                .filter(|v| !v.manual_mount_only)
                .chain(next.iter().filter(|v| v.manual_mount_only))
            {
                if n.removable
                    && (!restarted || n.owner == "udev")
                    && !self
                        .rows
                        .iter()
                        .any(|o| o.drive == n.drive && next.iter().any(|m| o.same(m)))
                    && dispatched.insert(&n.drive)
                    && !self.added.iter().any(|v| v.drive == n.drive)
                {
                    self.added.push_back(n.clone())
                }
            }
        }
        self.sequence = sequence;
        if self.rows == next {
            return false;
        }
        self.rows = next;
        true
    }
    pub fn next_event(&mut self) -> Option<Volume> {
        while let Some(v) = self.added.pop_front() {
            if let Some(n) = self.rows.iter().find(|n| v.same(n)) {
                return Some(n.clone());
            }
        }
        None
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Mount,
    Unmount,
    Eject,
    Stop,
}
pub trait Provider {
    fn list(&mut self) -> io::Result<Vec<Volume>>;
    fn call(
        &mut self,
        volume: &Volume,
        operation: Operation,
        cancel: &AtomicBool,
    ) -> io::Result<()>;
}
pub fn current<P: Provider>(p: &mut P, v: &Volume) -> io::Result<Volume> {
    p.list()?
        .into_iter()
        .find(|n| v.same(n))
        .ok_or_else(|| bad("Device removed or replaced"))
}
pub fn mount<P: Provider>(p: &mut P, v: &Volume, cancel: &AtomicBool) -> io::Result<Volume> {
    check_running(cancel)?;
    let mut new = current(p, v)?;
    if !new.filesystem {
        return Err(bad("No mountable filesystem"));
    }
    if new.roots.is_empty() {
        if !v.roots.is_empty() {
            return Err(bad("The volume was unmounted"));
        }
        p.call(&new, Operation::Mount, cancel)?;
        check_running(cancel)?;
        new = current(p, v)?;
    } else if !v.roots.is_empty() && v.roots != new.roots {
        return Err(bad("Mount changed"));
    }
    new.mounted()?;
    Ok(new)
}
pub fn send_to<P: Provider>(
    p: &mut P,
    v: &Volume,
    items: &[Target],
    cancel: &AtomicBool,
) -> io::Result<(Volume, Destination)> {
    if items.is_empty() || !v.removable || v.readonly {
        return Err(bad("Select files and a writable removable device"));
    }
    let mounted = mount(p, v, cancel)?;
    let dest = Destination::new(mounted.mounted()?)?;
    for item in items {
        item.check()?
    }
    let latest = current(p, &mounted)?;
    if latest.readonly || !latest.removable || latest.roots != mounted.roots {
        return Err(bad("Destination changed or is read-only"));
    }
    check_running(cancel)?;
    dest.check(items)?;
    Ok((latest, dest))
}
pub fn remove<P: Provider>(
    p: &mut P,
    v: &Volume,
    op: Operation,
    busy: bool,
    cancel: &AtomicBool,
) -> io::Result<()> {
    if busy {
        return Err(bad(
            "File operations are active. Finish or cancel them before removing media.",
        ));
    }
    check_running(cancel)?;
    let all = p.list()?;
    if !v.matches(&all) {
        return Err(bad("Device or mount changed"));
    }
    let target = all
        .iter()
        .find(|n| v.same(n))
        .ok_or_else(|| bad("Device removed"))?;
    match op {
        Operation::Unmount if !target.roots.is_empty() => (),
        Operation::Eject if target.eject => (),
        Operation::Stop if target.stop => (),
        _ => return Err(bad("Unsupported device operation")),
    }
    let siblings: Vec<_> = all
        .iter()
        .filter(|n| {
            if op == Operation::Unmount {
                v.same(n)
            } else {
                n.drive == v.drive
            }
        })
        .collect();
    for sibling in siblings.iter().filter(|s| !s.roots.is_empty()) {
        check_running(cancel)?;
        let latest = current(p, sibling)?;
        if latest.roots != sibling.roots {
            return Err(bad("Mount changed during removal"));
        }
        p.call(&latest, Operation::Unmount, cancel)?;
        check_running(cancel)?;
        if !current(p, sibling)?.roots.is_empty() {
            return Err(bad("Device is still busy"));
        }
    }
    if op != Operation::Unmount {
        let latest = p.list()?;
        let drive = latest
            .iter()
            .find(|n| v.same(n))
            .ok_or_else(|| bad("Drive disappeared"))?;
        if latest
            .iter()
            .filter(|n| n.drive == v.drive)
            .any(|n| !n.roots.is_empty() || !siblings.iter().any(|s| s.same(n)))
        {
            return Err(bad("Drive changed or still has mounted volumes"));
        }
        check_running(cancel)?;
        p.call(drive, op, cancel)?;
    }
    Ok(())
}
