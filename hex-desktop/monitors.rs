//! Module: hexface.hex_desktop.monitors
//! Purpose: Admit stable desktop identities and reproduce xfdesktop's monitor mirror sets.
//! Created: 2026-12-09
//! Architecture: Native observations supply identities, never array positions. Same logical
//! origin means a mirror; primary then largest logical area chooses the visible member.
use super::Result;
use crate::gdk_desktop::GdkMonitorSnapshot;
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub key: String,
    pub native: u32,
    pub index: usize,
    pub snapshot: GdkMonitorSnapshot,
}

pub fn representatives(monitors: &[Monitor]) -> Result<Vec<Monitor>> {
    if monitors.len() > 64 {
        return Err("Desktop output count exceeds supported surface budget".into());
    }
    let mut keys = BTreeSet::new();
    let mut groups: Vec<Vec<&Monitor>> = vec![];
    for monitor in monitors {
        let g = monitor.snapshot.geometry;
        if !keys.insert(&monitor.key)
            || monitor.key.len() > 1024
            || ![g.x, g.y, g.width, g.height].iter().all(|v| v.is_finite())
            || g.width <= 0.0
            || g.height <= 0.0
        {
            return Err("Invalid or ambiguous desktop output observation".into());
        }
        if let Some(group) = groups.iter_mut().find(|group| {
            let origin = group[0].snapshot.geometry;
            origin.x == g.x && origin.y == g.y
        }) {
            group.push(monitor);
        } else {
            groups.push(vec![monitor]);
        }
    }
    let mut chosen = vec![];
    for mut group in groups {
        group.sort_by(|a, b| {
            b.snapshot
                .primary
                .cmp(&a.snapshot.primary)
                .then_with(|| {
                    let area = |m: &Monitor| m.snapshot.geometry.width * m.snapshot.geometry.height;
                    area(b).total_cmp(&area(a))
                })
                .then_with(|| a.key.cmp(&b.key))
        });
        chosen.push(group[0].clone());
    }
    chosen.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(chosen)
}
