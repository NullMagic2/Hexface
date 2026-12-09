//! Source layout matching with exclusive live assignments and cancellable chooser receipts.
use super::icon_positions::{Document, Monitor};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Match {
    Assigned(usize),
    Choose(Vec<usize>),
    Missing,
    Deferred,
}
#[derive(Default)]
pub struct Assignments {
    pub live: BTreeMap<String, usize>,
    pub deferred: BTreeSet<String>,
    reserved: BTreeMap<usize, BTreeSet<String>>,
}
impl Assignments {
    pub fn retain(&mut self, outputs: &BTreeSet<String>, doc: &Document) {
        self.reserved = doc
            .configs
            .iter()
            .enumerate()
            .map(|(i, c)| {
                (
                    i,
                    c.monitors
                        .keys()
                        .filter(|id| outputs.contains(*id))
                        .cloned()
                        .collect(),
                )
            })
            .collect();
        self.live.retain(|id, index| {
            outputs.contains(id)
                && doc
                    .configs
                    .get(*index)
                    .is_some_and(|c| c.monitors.contains_key(id))
        });
        self.deferred.retain(|id| outputs.contains(id));
    }
    pub fn find(&self, doc: &Document, monitor: &Monitor, level: u8) -> Match {
        if let Some(i) = self.live.get(&monitor.id) {
            return Match::Assigned(*i);
        }
        if self.deferred.contains(&monitor.id) {
            return Match::Deferred;
        }
        let available = doc
            .configs
            .iter()
            .enumerate()
            .filter(|(i, _)| {
                !self.live.values().any(|assigned| assigned == i)
                    && self
                        .reserved
                        .get(i)
                        .is_none_or(|ids| ids.is_empty() || ids.contains(&monitor.id))
            })
            .collect::<Vec<_>>();
        let exact = available
            .iter()
            .filter(|(_, c)| c.monitors.contains_key(&monitor.id))
            .map(|(i, _)| *i)
            .collect::<Vec<_>>();
        if exact.len() == 1 {
            return Match::Assigned(exact[0]);
        }
        let mut candidates = if !exact.is_empty() {
            exact
        } else {
            available
                .iter()
                .filter(|(_, c)| {
                    c.monitors
                        .values()
                        .any(|m| m.geometry[2..] == monitor.geometry[2..])
                })
                .map(|(i, _)| *i)
                .collect()
        };
        if candidates.len() == 1 {
            return Match::Assigned(candidates[0]);
        }
        let geometry = candidates
            .iter()
            .filter(|i| {
                doc.configs[**i]
                    .monitors
                    .values()
                    .any(|m| m.geometry == monitor.geometry)
            })
            .copied()
            .collect::<Vec<_>>();
        if geometry.len() == 1 {
            return Match::Assigned(geometry[0]);
        }
        candidates.sort_by_key(|i| (doc.configs[*i].level.abs_diff(level), *i));
        if candidates.is_empty() {
            Match::Missing
        } else {
            Match::Choose(candidates)
        }
    }
    pub fn assign(
        &mut self,
        doc: &mut Document,
        monitor: Monitor,
        index: usize,
    ) -> Result<(), String> {
        if index >= doc.configs.len()
            || self
                .live
                .iter()
                .any(|(id, i)| *i == index && id != &monitor.id)
        {
            return Err("Layout is already assigned or retired".into());
        }
        for (i, c) in doc.configs.iter_mut().enumerate() {
            if i != index {
                c.monitors.remove(&monitor.id);
            }
        }
        doc.configs[index]
            .monitors
            .insert(monitor.id.clone(), monitor.clone());
        for (i, ids) in &mut self.reserved {
            if *i != index {
                ids.remove(&monitor.id);
            }
        }
        self.live.insert(monitor.id.clone(), index);
        self.deferred.remove(&monitor.id);
        Ok(())
    }
    pub fn owner<'a>(&'a self, doc: &Document, id: &str) -> Option<&'a str> {
        let mut candidates = self
            .live
            .iter()
            .filter(|(_, i)| {
                doc.configs
                    .get(**i)
                    .is_some_and(|c| c.icons.contains_key(id))
            })
            .collect::<Vec<_>>();
        candidates.sort_by_key(|(output, i)| (std::cmp::Reverse(doc.configs[**i].level), *output));
        candidates.first().map(|(output, _)| output.as_str())
    }
}
