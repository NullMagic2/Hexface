//! Qualified single/bulk rename admission and stable-inode position reconciliation.
//! Backend dialogs own names, collisions and actual rename; admission is not completion.
use super::{
    file_actions::{Operation, Target},
    icon_metadata::{Item, Stamp},
    icon_policy::Kind,
    icon_positions::Document,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};
fn bad(s: impl ToString) -> io::Error {
    io::Error::other(s.to_string())
}
pub fn eligible(item: &Item) -> bool {
    matches!(item.kind, Kind::File { .. })
        && item.available
        && item
            .path
            .as_ref()
            .is_some_and(|p| p.is_absolute() && p.parent().is_some_and(super::dnd::writable))
        && item.stamp.is_some()
}
/// A rename acts on the directory entry itself; a broken/retargeted symlink is not followed.
pub fn current(target: &Target) -> io::Result<()> {
    let path = target
        .path
        .as_deref()
        .ok_or_else(|| bad("Rename needs a local directory entry"))?;
    if super::policy::file_uri(path).map_err(bad)? != target.uri {
        return Err(bad("Rename URI/path mismatch"));
    }
    let expected = target
        .stamp
        .as_ref()
        .ok_or_else(|| bad("Rename identity missing"))?;
    let now = Stamp::at(path).ok_or_else(|| bad("Rename entry disappeared"))?;
    let directory = expected.3 & 0o170000 == 0o040000;
    if if directory {
        (expected.0, expected.1, expected.3) != (now.0, now.1, now.3)
    } else {
        expected != &now
    } {
        return Err(bad("Rename entry changed before dispatch"));
    }
    if !path.parent().is_some_and(super::dnd::writable) {
        return Err(bad("Rename parent is not writable"));
    }
    Ok(())
}
#[derive(Clone, Debug)]
pub struct Plan {
    pub targets: Vec<Target>,
    pub operation: Operation,
}
pub fn plan(items: &[Item]) -> io::Result<Plan> {
    if items.len() > 512 {
        return Err(bad("Rename selection bound"));
    }
    let mut targets = vec![];
    for item in items.iter().filter(|i| eligible(i)) {
        let t = Target::capture(item)?;
        current(&t)?;
        targets.push(t);
    }
    if targets.is_empty() {
        return Err(bad("None of the selected icons support rename"));
    }
    let operation = if targets.len() == 1 {
        Operation::Rename
    } else {
        let first = targets[0].path.as_deref().and_then(Path::parent);
        if targets
            .iter()
            .any(|t| t.path.as_deref().and_then(Path::parent) != first)
        {
            return Err(bad("Bulk rename requires one current desktop directory"));
        }
        Operation::BulkRename
    };
    Ok(Plan { targets, operation })
}
/// Move only unambiguous stable-id/inode records. Existing unrelated destination keys reject
/// the whole update, and a batch uses a preimage so swaps cannot overwrite another source.
pub fn carry_positions(document: &mut Document, old: &[Item], new: &[Item]) -> io::Result<bool> {
    let mut changes = vec![];
    let mut destinations = BTreeSet::new();
    for before in old {
        let Some(after) = new
            .iter()
            .find(|i| i.id == before.id && i.uri != before.uri)
        else {
            continue;
        };
        let (Some(a), Some(b)) = (&before.stamp, &after.stamp) else {
            continue;
        };
        if (a.0, a.1) != (b.0, b.1)
            || !matches!(before.kind, Kind::File { .. })
            || !matches!(after.kind, Kind::File { .. })
        {
            continue;
        }
        let from = before.position_key().to_string();
        let to = after.position_key().to_string();
        if from == to {
            continue;
        }
        if !destinations.insert(to.clone()) {
            return Err(bad("Ambiguous rename destination position"));
        }
        changes.push((from, before.uri.clone(), to, after.uri.clone()));
    }
    if changes.is_empty() {
        return Ok(false);
    }
    let mut next = document.clone();
    let mut changed = false;
    for (config, original) in next.configs.iter_mut().zip(&document.configs) {
        let sources = changes
            .iter()
            .flat_map(|(a, u, _, _)| [a.clone(), u.clone()])
            .collect::<BTreeSet<_>>();
        let mut moves = BTreeMap::new();
        for (from, uri, to, new_uri) in &changes {
            let Some(position) = original
                .icons
                .get(from)
                .or_else(|| original.icons.get(uri))
                .copied()
            else {
                continue;
            };
            for key in [to, new_uri] {
                if original.icons.contains_key(key) && !sources.contains(key) {
                    return Err(bad("Rename would overwrite an unrelated saved position"));
                }
            }
            moves.insert(to.clone(), position);
        }
        if moves.is_empty() {
            continue;
        }
        for key in &sources {
            config.icons.remove(key);
        }
        for (key, position) in moves {
            config.icons.insert(key, position);
        }
        changed = true;
    }
    if changed {
        *document = next;
    }
    Ok(changed)
}
