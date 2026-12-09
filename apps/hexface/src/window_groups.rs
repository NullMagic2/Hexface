//! Module: hexface.window_groups
//! Purpose: Resolve bounded transient/group relationships and deterministic layered stacks.
//! Created: 2026-12-07
//! Architecture: Native WM snapshots supply managed IDs and typed hints. Missing targets never
//! create clients; direct cycles are detached, group dialogs constrain group roots, and stable
//! topological ordering preserves peer order while keeping descendants above valid ancestors.
use std::collections::{BTreeMap, BTreeSet};
use std::io;
const MAX_CLIENTS: usize = 1024;
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WindowRelationship {
    pub transient_for: Option<u32>,
    pub group: Option<u32>,
    pub modal: bool,
}
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WindowGroups {
    relations: BTreeMap<u32, WindowRelationship>,
    parents: BTreeMap<u32, Vec<u32>>,
    ancestry: BTreeMap<u32, BTreeSet<u32>>,
}
impl WindowGroups {
    pub fn resolve(root: u32, relations: BTreeMap<u32, WindowRelationship>) -> io::Result<Self> {
        if relations.len() > MAX_CLIENTS
            || relations.contains_key(&0)
            || relations.contains_key(&root)
        {
            return Err(io::Error::other("Invalid managed relationship inventory"));
        }
        let mut parents = BTreeMap::new();
        for (&id, r) in &relations {
            let direct = r
                .transient_for
                .filter(|p| *p != root && *p != id && relations.contains_key(p));
            parents.insert(id, direct.into_iter().collect::<Vec<_>>());
        }
        let mut cyclic = BTreeSet::new();
        for &id in relations.keys() {
            let mut path = Vec::new();
            let mut current = id;
            while let Some(&parent) = parents.get(&current).and_then(|p| p.first()) {
                path.push(current);
                if let Some(start) = path.iter().position(|n| *n == parent) {
                    cyclic.extend(path[start..].iter().copied());
                    break;
                }
                current = parent;
            }
        }
        for id in cyclic {
            parents.insert(id, Vec::new());
        }
        for (&id, r) in &relations {
            let group_dialog =
                r.transient_for == Some(root) || r.modal && r.transient_for.is_none();
            if !group_dialog {
                continue;
            }
            let Some(group) = r.group else {
                continue;
            };
            let roots = relations
                .iter()
                .filter(|(other, p)| {
                    **other != id
                        && !p.modal
                        && p.transient_for.is_none()
                        && (p.group == Some(group) || **other == group || p.group == Some(id))
                })
                .map(|(id, _)| *id)
                .collect();
            parents.insert(id, roots);
        }
        let mut this = Self {
            relations,
            parents,
            ancestry: BTreeMap::new(),
        };
        for id in this.stack(&[], &BTreeMap::new()) {
            let mut ancestors = BTreeSet::new();
            for parent in this.parents(id) {
                ancestors.insert(*parent);
                if let Some(above) = this.ancestry.get(parent) {
                    ancestors.extend(above);
                }
            }
            this.ancestry.insert(id, ancestors);
        }
        Ok(this)
    }

    pub fn parents(&self, id: u32) -> &[u32] {
        self.parents.get(&id).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn ancestors(&self, id: u32) -> BTreeSet<u32> {
        self.ancestry.get(&id).cloned().unwrap_or_default()
    }

    pub fn descendants(&self, id: u32) -> BTreeSet<u32> {
        self.parents
            .keys()
            .filter(|other| self.ancestors(**other).contains(&id))
            .copied()
            .collect()
    }

    pub fn modal_for(&self, dialog: u32, target: u32) -> bool {
        self.relations.get(&dialog).is_some_and(|r| r.modal)
            && self.ancestors(dialog).contains(&target)
    }

    pub fn family(&self, id: u32) -> BTreeSet<u32> {
        let mut family = self.ancestors(id);
        family.insert(id);
        let roots = family.clone();
        for root in roots {
            family.extend(self.descendants(root));
        }
        family
    }

    pub fn stack(&self, order: &[u32], layers: &BTreeMap<u32, u8>) -> Vec<u32> {
        let mut pending = BTreeMap::new();
        let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let ranks: BTreeMap<_, _> = order
            .iter()
            .enumerate()
            .map(|(index, id)| (*id, index))
            .collect();
        let mut ready = BTreeSet::new();
        let mut effective = layers.clone();
        let mut output = Vec::new();
        for &id in self.relations.keys() {
            let parents = self.parents(id);
            pending.insert(id, parents.len());
            for parent in parents {
                children.entry(*parent).or_default().push(id);
            }
            if parents.is_empty() {
                ready.insert((
                    layers.get(&id).copied().unwrap_or(0),
                    ranks.get(&id).copied().unwrap_or(usize::MAX),
                    id,
                ));
            }
        }
        while let Some((layer, _, id)) = ready.pop_first() {
            output.push(id);
            for &child in children.get(&id).into_iter().flatten() {
                let current = effective.entry(child).or_default();
                *current = (*current).max(layer);
                let count = pending.get_mut(&child).expect("managed child");
                *count -= 1;
                if *count == 0 {
                    ready.insert((
                        *current,
                        ranks.get(&child).copied().unwrap_or(usize::MAX),
                        child,
                    ));
                }
            }
        }
        if output.len() != self.relations.len() {
            output.extend(
                self.relations
                    .keys()
                    .filter(|id| !output.contains(id))
                    .copied()
                    .collect::<Vec<_>>(),
            );
        }
        output
    }
}
