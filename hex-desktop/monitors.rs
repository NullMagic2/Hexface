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

/// Native and preferences hosts share selected-screen/all-off/RandR admission. None means
/// an unstable observation must be retried without retiring the last admitted topology.
pub fn observe(
    runtime: &crate::application::ApplicationRuntime,
    display: &crate::gdk_desktop::GdkNativeDisplay,
    wire: &mut crate::x11::X11Connection,
) -> Result<Option<Vec<Monitor>>> {
    const OUTPUT_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
    // The SDK deliberately provides a whole-root fallback even when all RandR outputs
    // are off. A desktop must distinguish that case from a server without RandR.
    let observed = match wire.discover_outputs(&Default::default()) {
        Ok(snapshot) if !snapshot.stable_topology => return Ok(None),
        Ok(snapshot) => Some(
            snapshot
                .outputs
                .into_iter()
                .map(|o| o.id.native_id())
                .collect::<Vec<_>>(),
        ),
        Err(crate::x11::X11Error::Invalid("RandR screen size records")) => {
            // An all-off RandR server legitimately reports zero legacy screen sizes.
            // The installed SDK rejects that record, so independently qualify the
            // zero-output case through the existing Rust RandR resource observer.
            let mut probe = crate::display_modes::Randr::connect(&display.get_name())?;
            let snapshot = probe.snapshot()?;
            if snapshot
                .crtcs
                .iter()
                .any(|c| c.mode != 0 && !c.outputs.is_empty())
            {
                return Err("Invalid RandR screen information while outputs are active".into());
            }
            Some(vec![])
        }
        Err(crate::x11::X11Error::Unsupported(_)) => None,
        Err(error) => return Err(error.into()),
    };
    if !observed.as_ref().is_some_and(Vec::is_empty) {
        match runtime
            .context()
            .wait_future(display.refresh_outputs(Default::default()), OUTPUT_WAIT)?
        {
            Ok(()) => (),
            Err(crate::gdk_desktop::GdkNativeDesktopError::Stale) => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }
    let screen = display.get_default_screen().get_number();
    let monitors = (0..display.get_n_monitors())
        .filter_map(|index| {
            let monitor = display.get_monitor(index)?;
            let native = monitor.native_output().native_id();
            let admitted = match &observed {
                Some(outputs) => outputs.contains(&native),
                None => index == screen as usize,
            };
            if !admitted || !monitor.is_valid() {
                return None;
            }
            let snapshot = monitor.snapshot();
            Some(Monitor {
                key: format!("{screen}:{native}:{}", snapshot.plug_name),
                native,
                index,
                snapshot,
            })
        })
        .collect::<Vec<_>>();
    Ok(Some(monitors))
}
