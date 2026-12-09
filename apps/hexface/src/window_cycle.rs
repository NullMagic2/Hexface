//! Module: hexface.window_cycle
//! Purpose: Resolve bounded switcher eligibility, application groups and deterministic order.
//! Created: 2026-12-08
//! Architecture: The WM supplies validated current clients and MRU/stack/creation ranks.
//! The policy snapshots candidates; native UI owns selection, preview, grabs and cancellation.
use crate::wm_actions::CycleMode;
use crate::xfconf::XfconfValue as V;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
const MAX_CLIENTS: usize = 1024;
const ALL_WORKSPACES: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CycleOrder {
    Recent,
    Stacking,
    Creation,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CyclePreferences {
    pub hidden: bool,
    pub all_workspaces: bool,
    pub minimum: bool,
    pub applications: bool,
    pub minimized_in_order: bool,
    pub raise: bool,
    pub draw_frame: bool,
    pub preview: bool,
    pub order: CycleOrder,
}

impl Default for CyclePreferences {
    fn default() -> Self {
        Self::from_values(&BTreeMap::new()).expect("Native cycle policy")
    }
}

impl CyclePreferences {
    pub fn from_values(values: &BTreeMap<String, V>) -> io::Result<Self> {
        let flag = |name: &str, default| match values.get(&format!("/general/{name}")) {
            None => Ok(default),
            Some(V::Bool(v)) => Ok(*v),
            _ => Err(io::Error::other("Cycle preference requires bool")),
        };
        let order = match values.get("/general/cycle_order") {
            None => CycleOrder::Recent,
            Some(V::String(s)) => match s.as_str() {
                "mru" => CycleOrder::Recent,
                "stacking" => CycleOrder::Stacking,
                "creation" => CycleOrder::Creation,
                _ => return Err(io::Error::other("Invalid cycle order")),
            },
            _ => return Err(io::Error::other("Invalid cycle order type")),
        };
        Ok(Self {
            hidden: flag("cycle_hidden", true)?,
            all_workspaces: flag("cycle_workspaces", false)?,
            minimum: flag("cycle_minimum", true)?,
            applications: flag("cycle_apps_only", false)?,
            minimized_in_order: flag("cycle_minimized", false)?,
            raise: flag("cycle_raise", false)?,
            draw_frame: flag("cycle_draw_frame", true)?,
            preview: flag("cycle_preview", true)?,
            order,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CycleEntry {
    pub id: u32,
    pub application: String,
    pub workspace: u32,
    pub hidden: bool,
    pub skip: bool,
    pub modal: bool,
    pub focusable: bool,
    pub regular: bool,
    pub transient: bool,
    pub recent: usize,
    pub stacking: usize,
    pub creation: usize,
}

pub fn candidates(
    entries: &[CycleEntry],
    current: u32,
    active: Option<u32>,
    mode: CycleMode,
    prefs: &CyclePreferences,
) -> io::Result<Vec<u32>> {
    if entries.len() > MAX_CLIENTS
        || entries.iter().any(|e| e.id == 0)
        || entries.iter().map(|e| e.id).collect::<BTreeSet<_>>().len() != entries.len()
    {
        return Err(io::Error::other("Invalid cycle inventory"));
    }
    let application = active
        .and_then(|id| entries.iter().find(|e| e.id == id))
        .map(|e| e.application.as_str());
    let mut eligible = entries
        .iter()
        .filter(|e| {
            e.regular
                && e.focusable
                && (prefs.hidden || !e.hidden)
                && (prefs.all_workspaces || e.workspace == current || e.workspace == ALL_WORKSPACES)
                && (!prefs.minimum || !e.skip || e.modal)
                && (mode != CycleMode::WithinApplication
                    || application == Some(e.application.as_str()))
        })
        .collect::<Vec<_>>();
    eligible.sort_by_key(|e| {
        (
            !prefs.minimized_in_order && e.hidden,
            match prefs.order {
                CycleOrder::Recent => e.recent,
                CycleOrder::Stacking => e.stacking,
                CycleOrder::Creation => e.creation,
            },
            e.id,
        )
    });
    if mode == CycleMode::Applications || prefs.applications {
        let modal_apps = eligible
            .iter()
            .filter(|e| e.modal)
            .map(|e| e.application.as_str())
            .collect::<BTreeSet<_>>();
        let mut seen = BTreeSet::new();
        eligible.retain(|e| {
            (!e.transient || e.modal)
                && (!modal_apps.contains(e.application.as_str()) || e.modal)
                && seen.insert(e.application.as_str())
        });
    }
    let mut result = eligible.into_iter().map(|e| e.id).collect::<Vec<_>>();
    if let Some(index) = active.and_then(|id| result.iter().position(|e| *e == id)) {
        result.rotate_left(index);
    }
    Ok(result)
}

pub fn next_index(current: usize, length: usize, backward: bool) -> Option<usize> {
    if length == 0 {
        None
    } else if backward {
        Some((current % length + length - 1) % length)
    } else {
        Some((current % length + 1) % length)
    }
}
