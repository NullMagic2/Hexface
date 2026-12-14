//! Keep only visible requests. Late results from an old viewport are dropped with its receiver.
use super::*;
use crate::image::ImagePixels;
use hexface_thunar::preview::Key;
use std::{
    collections::BTreeSet,
    sync::{Arc, atomic::Ordering},
};

#[derive(Default)]
pub(super) struct Previews {
    visible: BTreeSet<Key>,
    cache: BTreeMap<Key, Option<Arc<ImagePixels>>>,
    worker: Option<Task<(Key, Option<Arc<ImagePixels>>)>>,
}
impl Previews {
    pub fn busy(&self) -> bool {
        !self.visible.is_empty()
    }
    pub fn poll(&mut self) -> bool {
        let Some(worker) = &self.worker else {
            return false;
        };
        let mut dirty = false;
        while let Ok(Ok((key, pixels))) = worker.rx.try_recv() {
            if self.visible.contains(&key) {
                dirty = true;
                let pixels = pixels.filter(|_| key.current());
                self.cache.insert(key, pixels);
            }
        }
        dirty
    }
    pub fn attach(&mut self, controls: &mut [Control], view: &View, scale: u32) {
        let mut keys = BTreeSet::new();
        for control in controls {
            if let Some(item) = view.files.picture(&control.name) {
                if let Some(key) = Key::for_target(item, (26 * scale + 60) / 120) {
                    if let Some(Some(image)) = self.cache.get(&key)
                        && key.current()
                    {
                        control.preview = Some((26, image.clone()));
                    }
                    keys.insert(key);
                }
                continue;
            }
            if control.name == "preview-pane" {
                let p = view.work.pane();
                if p.remote().is_some() || p.selection.names.len() != 1 || p.pending() {
                    continue;
                }
                let Some(entry) = p
                    .rows()
                    .iter()
                    .find(|e| p.selection.names.contains(&e.name))
                else {
                    continue;
                };
                let edge = control.bounds[2]
                    .saturating_sub(20)
                    .min(control.bounds[3].saturating_sub(50))
                    .max(1);
                let Some(key) = Key::for_row(&p.path, entry, (edge * scale + 60) / 120) else {
                    control.label = "No image preview".into();
                    continue;
                };
                match self.cache.get(&key) {
                    Some(Some(image)) if key.current() => {
                        control.preview = Some((edge, image.clone()));
                        control.label = display(&entry.name);
                    }
                    Some(_) => control.label = "Preview unavailable".into(),
                    None => control.label = "Loading preview…".into(),
                }
                keys.insert(key);
                continue;
            }
            if !view.settings.previews {
                continue;
            }
            let Cmd::Pick(side, index) = control.cmd else {
                continue;
            };
            if control.icon != Some(false) {
                continue;
            }
            let Some(pane) = view.book(side).map(Workspace::pane) else {
                continue;
            };
            if pane.remote().is_some() {
                continue;
            }
            let item = &pane.rows()[pane.order[index]];
            let edge = (control.bounds[3].saturating_sub(44))
                .clamp(18, 84)
                .min(control.bounds[2].saturating_sub(4));
            let Some(key) = Key::for_row(&pane.path, item, (edge * scale + 60) / 120) else {
                continue;
            };
            if let Some(Some(pixels)) = self.cache.get(&key) {
                if key.current() {
                    control.preview = Some((edge, pixels.clone()));
                }
            }
            keys.insert(key);
        }
        if keys == self.visible {
            return;
        }
        self.worker = None;
        self.visible = keys;
        self.cache.retain(|k, _| self.visible.contains(k));
        let missing: Vec<_> = self
            .visible
            .iter()
            .filter(|k| !self.cache.contains_key(k))
            .cloned()
            .collect();
        if !missing.is_empty() {
            self.worker = Task::start(move |tx, stop| {
                for key in missing {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let image = key.decode();
                    if tx.send(Ok((key, image))).is_err() {
                        break;
                    }
                }
                Ok(())
            })
            .ok()
        }
    }
}
