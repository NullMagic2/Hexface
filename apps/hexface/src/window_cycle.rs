//! Module: hexface.window_cycle
//! Purpose: Resolve bounded switcher eligibility, application groups and deterministic order.
//! Created: 2026-12-08
//! Architecture: The WM supplies validated current clients and MRU/stack/creation ranks.
//! The policy snapshots candidates and the groups of the switcher card; native UI owns preview,
//! grabs and cancellation.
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

/// The windows of a switcher by application, and the selected one. Applications and their
/// windows both keep the order in which they were given.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Groups<T> {
    groups: Vec<Vec<T>>,
    group: usize,
    window: usize,
}

impl<T: Copy + Eq> Groups<T> {
    /// Groups windows by the name of their application. None without the selected window.
    pub fn new(windows: &[(T, String)], selected: T) -> Option<Self> {
        let mut names: Vec<&str> = Vec::new();
        let mut groups: Vec<Vec<T>> = Vec::new();
        for (window, name) in windows {
            match names.iter().position(|known| known == name) {
                Some(index) => groups[index].push(*window),
                None => {
                    names.push(name);
                    groups.push(vec![*window]);
                }
            }
        }
        let mut found = Self {
            groups,
            group: 0,
            window: 0,
        };
        found.find(selected).then_some(found)
    }

    pub fn groups(&self) -> &[Vec<T>] {
        &self.groups
    }

    /// The selected application and its selected window.
    pub fn place(&self) -> [usize; 2] {
        [self.group, self.window]
    }

    pub fn selected(&self) -> T {
        self.groups[self.group][self.window]
    }

    pub fn windows(&self) -> impl Iterator<Item = T> + '_ {
        self.groups.iter().flatten().copied()
    }

    fn find(&mut self, window: T) -> bool {
        let place = self.groups.iter().enumerate().find_map(|(group, windows)| {
            Some([group, windows.iter().position(|known| *known == window)?])
        });
        place.is_some_and(|[group, window]| self.select(group, window))
    }

    pub fn select(&mut self, group: usize, window: usize) -> bool {
        let known = self.groups.get(group).is_some_and(|g| window < g.len());
        if known {
            [self.group, self.window] = [group, window];
        }
        known
    }

    /// The shortcut again: the next application, or the next window of the only one.
    pub fn step(&mut self, backward: bool) {
        if self.groups.len() == 1 {
            self.step_window(backward);
        } else {
            self.step_application(backward);
        }
    }

    pub fn step_application(&mut self, backward: bool) {
        self.group = next_index(self.group, self.groups.len(), backward).unwrap_or(0);
        self.window = 0;
    }

    /// The next window, which after the last one of an application belongs to the next.
    pub fn step_window(&mut self, backward: bool) {
        let last = if backward {
            0
        } else {
            self.groups[self.group].len() - 1
        };
        if self.window != last {
            self.window = if backward {
                self.window - 1
            } else {
                self.window + 1
            };
            return;
        }
        self.step_application(backward);
        if backward {
            self.window = self.groups[self.group].len() - 1;
        }
    }

    pub fn select_end(&mut self, last: bool) {
        self.group = if last { self.groups.len() - 1 } else { 0 };
        self.window = 0;
    }

    /// Forgets windows that are gone. False when none is left.
    pub fn retain(&mut self, keep: impl Fn(T) -> bool) -> bool {
        let selected = self.selected();
        for windows in &mut self.groups {
            windows.retain(|window| keep(*window));
        }
        self.groups.retain(|windows| !windows.is_empty());
        if self.groups.is_empty() {
            return false;
        }
        if !self.find(selected) {
            self.group = self.group.min(self.groups.len() - 1);
            self.window = self.window.min(self.groups[self.group].len() - 1);
        }
        true
    }
}

#[cfg(test)]
#[test]
fn groups_reach_every_window_and_survive_a_closed_one() {
    let windows = [(1, "editor"), (2, "browser"), (3, "browser"), (4, "files")]
        .map(|(window, name)| (window, name.to_owned()));
    assert_eq!(Groups::new(&windows, 9), None);
    let mut groups = Groups::new(&windows, 3).unwrap();
    assert_eq!(groups.groups(), [vec![1], vec![2, 3], vec![4]]);
    assert_eq!((groups.place(), groups.selected()), ([1, 1], 3));
    let mut walk = |step: fn(&mut Groups<i32>, bool), backward| {
        (0..4)
            .map(|_| {
                step(&mut groups, backward);
                groups.selected()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(walk(Groups::step, false), [4, 1, 2, 4]);
    assert_eq!(walk(Groups::step, true), [2, 1, 4, 2]);
    assert_eq!(walk(Groups::step_window, false), [3, 4, 1, 2]);
    assert_eq!(walk(Groups::step_window, true), [1, 4, 3, 2]);
    assert!(groups.retain(|window| window != 2));
    assert_eq!(groups.selected(), 3);
    assert!(groups.retain(|window| window == 1));
    assert_eq!(groups.selected(), 1);
    assert!(!groups.retain(|_| false));

    let mut only = Groups::new(&windows[1..3], 2).unwrap();
    only.step(false);
    assert_eq!(only.selected(), 3);
    only.step(false);
    assert_eq!(only.selected(), 2);
}
