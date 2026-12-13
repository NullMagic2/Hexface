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
    pub fn poll(&mut self) -> bool {
        let Some(worker) = &self.worker else {
            return false;
        };
        let mut dirty = false;
        while let Ok(Ok((key, pixels))) = worker.rx.try_recv() {
            if self.visible.contains(&key) {
                dirty |= pixels.is_some();
                self.cache.insert(key, pixels);
            }
        }
        dirty
    }
    pub fn attach(&mut self, controls: &mut [Control], view: &View, scale: u32) {
        let mut keys = BTreeSet::new();
        for control in controls {
            let Cmd::Pick(side, index) = control.cmd else {
                continue;
            };
            if control.icon != Some(false) {
                continue;
            }
            let Some(pane) = view.book(side).map(Workspace::pane) else {
                continue;
            };
            let item = &pane.rows()[pane.order[index]];
            let edge = (control.bounds[3].saturating_sub(32))
                .clamp(22, 64)
                .min(control.bounds[2].saturating_sub(4));
            let Some(key) = Key::for_row(&pane.path, item, (edge * scale + 60) / 120) else {
                continue;
            };
            if let Some(Some(pixels)) = self.cache.get(&key) {
                control.preview = Some((edge, pixels.clone()));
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
