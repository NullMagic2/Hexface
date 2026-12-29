//! Module: hexface.panel_tasks
//! Purpose: Resolve current task actions, grouping/filter/sort policy and bounded interactions.
//! Created: 2026-12-06
//! Architecture: Installed SDK snapshots own client filtering and transport. Pure panel policy
//! selects eligible groups, stable order, logical overflow, wheel targets and fenced drag dwell.

use crate::desktop_shell::{DesktopSnapshot, DesktopTask, DesktopTaskAction};
use crate::geometry::PixelRect;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub enum TaskIntent {
    Primary,
    Explicit(DesktopTaskAction),
}

pub fn visible(task: &DesktopTask, workspace: u32) -> bool {
    task.workspace.is_none_or(|value| value == workspace)
}

/// Resolve immediately before sending, rather than retaining active/minimized state in a
/// widget closure. Vanished or newly excluded/off-workspace targets have no action.
pub fn resolve(
    snapshot: &DesktopSnapshot,
    window: u32,
    intent: TaskIntent,
) -> Option<DesktopTaskAction> {
    let task = snapshot
        .tasks
        .iter()
        .find(|task| task.window == window && visible(task, snapshot.workspace))?;
    Some(match intent {
        TaskIntent::Explicit(action) => action,
        TaskIntent::Primary
            if snapshot.active == Some(window) && !task.minimized && !snapshot.showing_desktop =>
        {
            DesktopTaskAction::Minimize
        }
        TaskIntent::Primary => DesktopTaskAction::Activate,
    })
}

pub const MAX_DWELL_MS: u32 = 10_000;
pub const MAX_TASK_BUTTON_LENGTH: u32 = 512;
const DEFAULT_DWELL_MS: u32 = 500;
const DEFAULT_BUTTON_LENGTH: u32 = 120;
const MAX_MANUAL_IDS: usize = 1024;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TaskSort {
    #[default]
    Creation,
    ApplicationCreation,
    Title,
    ApplicationTitle,
    Manual,
}

impl TaskSort {
    pub const ALL: [Self; 5] = [
        Self::Creation,
        Self::ApplicationCreation,
        Self::Title,
        Self::ApplicationTitle,
        Self::Manual,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Creation => "creation",
            Self::ApplicationCreation => "application-creation",
            Self::Title => "title",
            Self::ApplicationTitle => "application-title",
            Self::Manual => "manual",
        }
    }

    fn parse(key: &str) -> io::Result<Self> {
        Self::ALL
            .into_iter()
            .find(|s| s.key() == key)
            .ok_or_else(|| invalid("task sort order"))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaskSettings {
    /// Whether windows of one application share a button.
    pub grouping: bool,
    /// Whether the list of such a button shows pictures of the windows.
    pub thumbnails: bool,
    pub all_workspaces: bool,
    pub all_monitors: bool,
    pub include_urgent: bool,
    pub only_minimized: bool,
    pub sort: TaskSort,
    pub wheel_cycle: bool,
    pub wrap_cycle: bool,
    pub drag_activate: bool,
    pub dwell_ms: u32,
    pub button_length: u32,
    pub manual_order: Vec<u32>,
}

impl Default for TaskSettings {
    fn default() -> Self {
        Self {
            grouping: true,
            thumbnails: true,
            all_workspaces: false,
            all_monitors: true,
            include_urgent: false,
            only_minimized: false,
            sort: TaskSort::Creation,
            wheel_cycle: true,
            wrap_cycle: false,
            drag_activate: true,
            dwell_ms: DEFAULT_DWELL_MS,
            button_length: DEFAULT_BUTTON_LENGTH,
            manual_order: Vec::new(),
        }
    }
}

impl TaskSettings {
    pub fn validate(&self) -> io::Result<()> {
        if self.dwell_ms > MAX_DWELL_MS
            || !(1..=MAX_TASK_BUTTON_LENGTH).contains(&self.button_length)
            || self.manual_order.len() > MAX_MANUAL_IDS
            || self.manual_order.iter().any(|id| *id == 0)
            || self.manual_order.iter().collect::<BTreeSet<_>>().len() != self.manual_order.len()
        {
            return Err(invalid("task interaction bounds"));
        }
        Ok(())
    }

    pub fn value(&self) -> Value {
        json!({"grouping":self.grouping,"thumbnails":self.thumbnails,"all_workspaces":self.all_workspaces,"all_monitors":self.all_monitors,"include_urgent":self.include_urgent,"only_minimized":self.only_minimized,"sort":self.sort.key(),"wheel_cycle":self.wheel_cycle,"wrap_cycle":self.wrap_cycle,"drag_activate":self.drag_activate,"dwell_ms":self.dwell_ms,"button_length":self.button_length,"manual_order":self.manual_order})
    }

    pub fn parse(v: &Value) -> io::Result<Self> {
        const FIELDS: &[&str] = &[
            "grouping",
            "thumbnails",
            "all_workspaces",
            "all_monitors",
            "include_urgent",
            "only_minimized",
            "sort",
            "wheel_cycle",
            "wrap_cycle",
            "drag_activate",
            "dwell_ms",
            "button_length",
            "manual_order",
        ];
        let mut v = v.clone();
        let object = v
            .as_object_mut()
            .ok_or_else(|| invalid("task settings object"))?;
        // Settings from before the stacks have the old default, and get the new one.
        if !object.contains_key("thumbnails") {
            object.insert("thumbnails".into(), true.into());
            object.insert("grouping".into(), true.into());
        }
        if object.len() != FIELDS.len() || object.keys().any(|k| !FIELDS.contains(&k.as_str())) {
            return Err(invalid("task settings fields"));
        }
        let flag = |key: &str| v[key].as_bool().ok_or_else(|| invalid("task boolean"));
        let number = |key: &str| {
            v[key]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| invalid("task number"))
        };
        let settings = Self {
            grouping: flag("grouping")?,
            thumbnails: flag("thumbnails")?,
            all_workspaces: flag("all_workspaces")?,
            all_monitors: flag("all_monitors")?,
            include_urgent: flag("include_urgent")?,
            only_minimized: flag("only_minimized")?,
            sort: TaskSort::parse(
                v["sort"]
                    .as_str()
                    .ok_or_else(|| invalid("task sort string"))?,
            )?,
            wheel_cycle: flag("wheel_cycle")?,
            wrap_cycle: flag("wrap_cycle")?,
            drag_activate: flag("drag_activate")?,
            dwell_ms: number("dwell_ms")?,
            button_length: number("button_length")?,
            manual_order: v["manual_order"]
                .as_array()
                .filter(|a| a.len() <= MAX_MANUAL_IDS)
                .ok_or_else(|| invalid("task manual order"))?
                .iter()
                .map(|v| {
                    v.as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or_else(|| invalid("manual task ID"))
                })
                .collect::<io::Result<Vec<_>>>()?,
        };
        settings.validate()?;
        Ok(settings)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TaskMetadata {
    pub application: Option<String>,
    /// The name of its icon. Applications with the same one belong together.
    pub icon: Option<String>,
    pub output: Option<String>,
    pub urgent: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaskGroup {
    pub key: String,
    pub application: Option<String>,
    pub windows: Vec<u32>,
    pub urgent: bool,
}

pub fn eligible(
    task: &DesktopTask,
    meta: &TaskMetadata,
    settings: &TaskSettings,
    workspace: u32,
    output: &str,
) -> bool {
    (settings.all_workspaces || visible(task, workspace) || settings.include_urgent && meta.urgent)
        && (settings.all_monitors || meta.output.as_ref().is_none_or(|name| name == output))
        && (!settings.only_minimized || task.minimized)
}

/// Observation order remains stable across EWMH stacking-list changes. Only observed removals
/// retire ranks; unknown application identities never merge unrelated windows into a group.
#[derive(Clone, Debug, Default)]
pub struct TaskModel {
    ranks: BTreeMap<u32, u64>,
    next_rank: u64,
    manual: Vec<u32>,
}

impl TaskModel {
    pub fn build(
        &mut self,
        snapshot: &DesktopSnapshot,
        metadata: &BTreeMap<u32, TaskMetadata>,
        settings: &TaskSettings,
        output: &str,
    ) -> Vec<TaskGroup> {
        let live: BTreeSet<_> = snapshot.tasks.iter().map(|t| t.window).collect();
        self.ranks.retain(|id, _| live.contains(id));
        self.manual.retain(|id| live.contains(id));
        for task in &snapshot.tasks {
            if !self.ranks.contains_key(&task.window) {
                self.next_rank = self.next_rank.saturating_add(1);
                self.ranks.insert(task.window, self.next_rank);
                self.manual.push(task.window);
            }
        }
        if !settings.manual_order.is_empty() {
            let old = self.manual.clone();
            self.manual = settings
                .manual_order
                .iter()
                .filter(|id| live.contains(id))
                .copied()
                .collect();
            for id in old {
                if !self.manual.contains(&id) {
                    self.manual.push(id);
                }
            }
        }
        let unknown = TaskMetadata::default();
        let app_key = |id: u32| {
            metadata
                .get(&id)
                .and_then(|m| m.icon.as_ref().or(m.application.as_ref()))
                .map(|s| s.to_lowercase())
                .unwrap_or_else(|| format!("window:{id}"))
        };
        let mut application_ranks = BTreeMap::<String, u64>::new();
        for task in &snapshot.tasks {
            let rank = self.ranks[&task.window];
            application_ranks
                .entry(app_key(task.window))
                .and_modify(|r| *r = (*r).min(rank))
                .or_insert(rank);
        }
        let mut tasks: Vec<_> = snapshot
            .tasks
            .iter()
            .filter(|t| {
                eligible(
                    t,
                    metadata.get(&t.window).unwrap_or(&unknown),
                    settings,
                    snapshot.workspace,
                    output,
                )
            })
            .collect();
        tasks.sort_by(|a, b| {
            let rank = |id| self.ranks[&id];
            let compare = match settings.sort {
                TaskSort::Creation => rank(a.window).cmp(&rank(b.window)),
                TaskSort::ApplicationCreation => application_ranks[&app_key(a.window)]
                    .cmp(&application_ranks[&app_key(b.window)])
                    .then_with(|| rank(a.window).cmp(&rank(b.window))),
                TaskSort::Title => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
                TaskSort::ApplicationTitle => app_key(a.window)
                    .cmp(&app_key(b.window))
                    .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())),
                TaskSort::Manual => self
                    .manual
                    .iter()
                    .position(|id| *id == a.window)
                    .cmp(&self.manual.iter().position(|id| *id == b.window)),
            };
            compare.then_with(|| rank(a.window).cmp(&rank(b.window)))
        });
        let mut groups = Vec::<TaskGroup>::new();
        for task in tasks {
            let meta = metadata.get(&task.window).unwrap_or(&unknown);
            let key = if settings.grouping && meta.application.is_some() {
                format!("app:{}", app_key(task.window))
            } else {
                format!("window:{}", task.window)
            };
            if let Some(group) = groups.iter_mut().find(|g| g.key == key) {
                group.windows.push(task.window);
                group.urgent |= meta.urgent;
            } else {
                groups.push(TaskGroup {
                    key,
                    application: meta.application.clone(),
                    windows: vec![task.window],
                    urgent: meta.urgent,
                });
            }
        }
        groups
    }

    pub fn move_before(&mut self, id: u32, before: Option<u32>) -> bool {
        if self.manual.len() > MAX_MANUAL_IDS
            || !self.manual.contains(&id)
            || before == Some(id)
            || before.is_some_and(|b| !self.manual.contains(&b))
        {
            return false;
        }
        self.manual.retain(|item| *item != id);
        let index = before
            .and_then(|b| self.manual.iter().position(|item| *item == b))
            .unwrap_or(self.manual.len());
        self.manual.insert(index, id);
        true
    }
}

pub fn cycle_target(ids: &[u32], active: Option<u32>, forward: bool, wrap: bool) -> Option<u32> {
    let index = ids.iter().position(|id| Some(*id) == active)?;
    if ids.len() < 2 {
        return None;
    }
    if forward {
        ids.get(index + 1).copied().or_else(|| wrap.then(|| ids[0]))
    } else {
        index
            .checked_sub(1)
            .and_then(|i| ids.get(i).copied())
            .or_else(|| wrap.then(|| *ids.last().unwrap()))
    }
}

/// Reserve the overflow control before choosing the longest fitting prefix. All hidden entries
/// remain in the menu, including when no full button fits; inputs and output are logical units.
pub fn overflow_visible(lengths: &[u32], available: u32, control: u32, gap: u32) -> usize {
    let total = lengths.iter().fold(0u64, |sum, l| sum + u64::from(*l))
        + u64::from(gap) * lengths.len().saturating_sub(1) as u64;
    if total <= u64::from(available) {
        return lengths.len();
    }
    let mut used = u64::from(control);
    let mut count = 0;
    for length in lengths {
        let next = used + u64::from(gap) + u64::from(*length);
        if next > u64::from(available) {
            break;
        }
        used = next;
        count += 1;
    }
    count
}

#[derive(Clone, Debug, Default)]
pub struct DragDwell {
    pending: Option<(u32, u64, Duration)>,
    fired: Option<(u32, u64)>,
}

impl DragDwell {
    pub fn observe(
        &mut self,
        now: Duration,
        target: Option<u32>,
        generation: u64,
        delay: Duration,
        allowed: bool,
    ) -> Option<u32> {
        let Some(target) = target.filter(|_| allowed) else {
            self.pending = None;
            self.fired = None;
            return None;
        };
        if self.fired == Some((target, generation)) {
            return None;
        }
        if self
            .pending
            .as_ref()
            .is_none_or(|(id, g, _)| *id != target || *g != generation)
        {
            self.pending = Some((target, generation, now));
            self.fired = None;
        }
        if self
            .pending
            .is_some_and(|(_, _, start)| now.saturating_sub(start) >= delay)
        {
            self.pending = None;
            self.fired = Some((target, generation));
            return Some(target);
        }
        None
    }
}

pub fn output_for_bounds(bounds: PixelRect, outputs: &[(String, PixelRect)]) -> Option<String> {
    outputs
        .iter()
        .enumerate()
        .filter_map(|(index, (name, area))| {
            let width = bounds
                .right()
                .min(area.right())
                .saturating_sub(bounds.x().max(area.x()));
            let height = bounds
                .bottom()
                .min(area.bottom())
                .saturating_sub(bounds.y().max(area.y()));
            (width > 0 && height > 0)
                .then(|| (width as u64 * height as u64, std::cmp::Reverse(index), name))
        })
        .max_by_key(|(area, index, _)| (*area, *index))
        .map(|(_, _, name)| name.clone())
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
