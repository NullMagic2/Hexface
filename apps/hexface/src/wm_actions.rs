//! Module: hexface.wm_actions
//! Purpose: Validate WM shortcut actions and share native capability/menu policy.
//! Created: 2026-12-08
//! Architecture: Xfconf selects a bounded WM-only catalog, never commands. Native callers
//! intersect Motif functions with actual roles/geometry before requests, menus or keys dispatch.
use crate::accelerator::AcceleratorPolicy;
use crate::desktop_snap::DesktopSnapLayout;
use crate::wm_preferences::TitleAction;
use crate::workspaces::{MAX_WORKSPACES, WorkspaceDirection};
use crate::xfconf::XfconfValue as V;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
const CUSTOM: &str = "/xfwm4/custom/";
const DEFAULT: &str = "/xfwm4/default/";
const MAX_SHORTCUTS: usize = 256;
const MAX_ACCELERATOR_BYTES: usize = 256;
pub const URGENCY_HINT: u32 = 1 << 8;
const MOTIF_FUNCTIONS: u32 = 1;
const MOTIF_ALL: u32 = 1;
const MOTIF_RESIZE: u32 = 1 << 1;
const MOTIF_MOVE: u32 = 1 << 2;
const MOTIF_MINIMIZE: u32 = 1 << 3;
const MOTIF_MAXIMIZE: u32 = 1 << 4;
const MOTIF_CLOSE: u32 = 1 << 5;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CycleMode {
    Windows,
    Applications,
    WithinApplication,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WmAction {
    Title(TitleAction),
    Picker,
    Above,
    Below,
    Fullscreen,
    Raise,
    RaiseLower,
    ShowDesktop,
    Tile(DesktopSnapLayout),
    SnapDirection(WorkspaceDirection, bool),
    Workspace(WorkspaceDirection, bool),
    Desktop(u32, bool),
    Monitor(WorkspaceDirection),
    EditWorkspace { insert: bool, adjacent: bool },
    Fill { horizontal: bool, vertical: bool },
    Cycle(CycleMode, bool),
    Cancel,
    Navigate(WorkspaceDirection),
}

impl WmAction {
    pub fn parse(name: &str) -> io::Result<Self> {
        use DesktopSnapLayout as L;
        use TitleAction as T;
        use WorkspaceDirection as D;
        Ok(match name {
            "layout_picker_key" => Self::Picker,
            "close_window_key" => Self::Title(T::Close),
            "hide_window_key" => Self::Title(T::Minimize),
            "shade_window_key" => Self::Title(T::Shade),
            "stick_window_key" => Self::Title(T::Stick),
            "maximize_window_key" => Self::Title(T::Maximize),
            "maximize_horiz_key" => Self::Title(T::MaximizeHorizontal),
            "maximize_vert_key" => Self::Title(T::MaximizeVertical),
            "move_window_key" => Self::Title(T::Move),
            "resize_window_key" => Self::Title(T::Resize),
            "popup_menu_key" => Self::Title(T::Menu),
            "lower_window_key" => Self::Title(T::Lower),
            "raise_window_key" => Self::Raise,
            "raiselower_window_key" => Self::RaiseLower,
            "above_key" => Self::Above,
            "below_key" => Self::Below,
            "fullscreen_key" => Self::Fullscreen,
            "show_desktop_key" => Self::ShowDesktop,
            "cycle_windows_key" => Self::Cycle(CycleMode::Windows, false),
            "cycle_reverse_windows_key" => Self::Cycle(CycleMode::Windows, true),
            "switch_application_key" => Self::Cycle(CycleMode::Applications, false),
            "switch_window_key" => Self::Cycle(CycleMode::WithinApplication, false),
            "cycle_reverse_apps_key" => Self::Cycle(CycleMode::Applications, true),
            "cycle_reverse_app_windows_key" => Self::Cycle(CycleMode::WithinApplication, true),
            "tile_left_key" => Self::Tile(L::LeftHalf),
            "tile_right_key" => Self::Tile(L::RightHalf),
            "tile_up_key" => Self::Tile(L::TopHalf),
            "tile_down_key" => Self::Tile(L::BottomHalf),
            "tile_up_left_key" => Self::Tile(L::TopLeft),
            "tile_up_right_key" => Self::Tile(L::TopRight),
            "tile_down_left_key" => Self::Tile(L::BottomLeft),
            "tile_down_right_key" => Self::Tile(L::BottomRight),
            "tile_maximize_key" => Self::Tile(L::Maximize),
            "fill_window_key" => Self::Fill {
                horizontal: true,
                vertical: true,
            },
            "fill_horiz_key" => Self::Fill {
                horizontal: true,
                vertical: false,
            },
            "fill_vert_key" => Self::Fill {
                horizontal: false,
                vertical: true,
            },
            "add_workspace_key" => Self::EditWorkspace {
                insert: true,
                adjacent: false,
            },
            "add_adjacent_workspace_key" => Self::EditWorkspace {
                insert: true,
                adjacent: true,
            },
            "del_workspace_key" => Self::EditWorkspace {
                insert: false,
                adjacent: false,
            },
            "del_active_workspace_key" => Self::EditWorkspace {
                insert: false,
                adjacent: true,
            },
            "cancel_key" => Self::Cancel,
            "left_key" => Self::Navigate(D::Left),
            "right_key" => Self::Navigate(D::Right),
            "up_key" => Self::Navigate(D::Up),
            "down_key" => Self::Navigate(D::Down),
            "left_workspace_key" => Self::Workspace(D::Left, false),
            "right_workspace_key" => Self::Workspace(D::Right, false),
            "up_workspace_key" => Self::Workspace(D::Up, false),
            "down_workspace_key" => Self::Workspace(D::Down, false),
            "prev_workspace_key" => Self::Workspace(D::Previous, false),
            "next_workspace_key" => Self::Workspace(D::Next, false),
            "move_window_left_workspace_key" | "move_window_left_key" => {
                Self::Workspace(D::Left, true)
            }
            "move_window_right_workspace_key" | "move_window_right_key" => {
                Self::Workspace(D::Right, true)
            }
            "move_window_up_workspace_key" | "move_window_up_key" => Self::Workspace(D::Up, true),
            "move_window_down_workspace_key" | "move_window_down_key" => {
                Self::Workspace(D::Down, true)
            }
            "move_window_prev_workspace_key" => Self::Workspace(D::Previous, true),
            "move_window_next_workspace_key" => Self::Workspace(D::Next, true),
            "move_window_to_monitor_left_key" => Self::Monitor(D::Left),
            "move_window_to_monitor_right_key" => Self::Monitor(D::Right),
            "move_window_to_monitor_up_key" => Self::Monitor(D::Up),
            "move_window_to_monitor_down_key" => Self::Monitor(D::Down),
            _ => {
                let (number, moving) = if let Some(n) = name.strip_prefix("move_window_workspace_")
                {
                    (n, true)
                } else if let Some(n) = name.strip_prefix("workspace_") {
                    (n, false)
                } else {
                    return Err(io::Error::other("Unknown WM action"));
                };
                let n = number
                    .strip_suffix("_key")
                    .and_then(|n| n.parse::<u32>().ok())
                    .filter(|n| (1..=MAX_WORKSPACES).contains(n))
                    .ok_or_else(|| io::Error::other("Invalid workspace action"))?;
                Self::Desktop(n - 1, moving)
            }
        })
    }

    pub fn interactive(self) -> bool {
        matches!(self, Self::Cancel | Self::Navigate(_))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WmShortcut {
    pub accelerator: String,
    pub action: WmAction,
}

pub fn shortcuts(values: &BTreeMap<String, V>) -> io::Result<Vec<WmShortcut>> {
    let custom = match values.get("/xfwm4/custom/override") {
        Some(V::Bool(v)) => *v,
        None => values.keys().any(|k| k.starts_with(CUSTOM)),
        _ => return Err(io::Error::other("WM shortcut override requires bool")),
    };
    let prefix = if custom { CUSTOM } else { DEFAULT };
    let mut configured = Vec::new();
    let mut names = BTreeSet::new();
    for (path, value) in values {
        let Some(accelerator) = path.strip_prefix(prefix) else {
            continue;
        };
        if accelerator == "override" || accelerator.contains('/') {
            continue;
        }
        let V::String(name) = value else {
            return Err(io::Error::other("WM shortcut action requires string"));
        };
        if name.is_empty() {
            continue;
        }
        if accelerator.len() > MAX_ACCELERATOR_BYTES || accelerator.contains('\0') {
            return Err(io::Error::other("Invalid WM accelerator length"));
        }
        let policy = AcceleratorPolicy::default();
        let parsed = policy
            .parse(accelerator)
            .map_err(|_| io::Error::other("Invalid WM accelerator"))?;
        if parsed.modifiers & crate::accelerator::ACCEL_RELEASE != 0 {
            return Err(io::Error::other("WM release accelerators are unsupported"));
        }
        let canonical = policy.name(parsed);
        if !names.insert(canonical) {
            return Err(io::Error::other("Duplicate WM accelerator"));
        }
        configured.push(WmShortcut {
            accelerator: accelerator.into(),
            action: WmAction::parse(name)?,
        });
    }
    if configured.len() > MAX_SHORTCUTS {
        return Err(io::Error::other("Too many WM shortcuts"));
    }
    if !custom && !values.keys().any(|k| k.starts_with(DEFAULT)) {
        return Ok(native_defaults());
    }
    Ok(configured)
}

fn native_defaults() -> Vec<WmShortcut> {
    use WmAction as A;
    use WorkspaceDirection as D;
    let mut defaults = [
        ("<Alt>Tab", "cycle_windows_key"),
        ("<Alt><Shift>Tab", "cycle_reverse_windows_key"),
        ("<Alt>grave", "switch_window_key"),
        ("<Super>Tab", "switch_application_key"),
        ("<Alt>F4", "close_window_key"),
        ("<Alt>F7", "move_window_key"),
        ("<Alt>F8", "resize_window_key"),
        ("<Alt>F9", "hide_window_key"),
        ("<Alt>F10", "maximize_window_key"),
        ("<Alt>F11", "fullscreen_key"),
        ("<Alt>F12", "above_key"),
        ("<Alt>space", "popup_menu_key"),
        ("Escape", "cancel_key"),
        ("Left", "left_key"),
        ("Right", "right_key"),
        ("Up", "up_key"),
        ("Down", "down_key"),
    ]
    .into_iter()
    .map(|(a, n)| WmShortcut {
        accelerator: a.into(),
        action: A::parse(n).expect("Native action"),
    })
    .collect::<Vec<_>>();
    defaults.push(WmShortcut {
        accelerator: "<Super>z".into(),
        action: A::Picker,
    });
    for (key, direction) in [
        ("Left", D::Left),
        ("Right", D::Right),
        ("Up", D::Up),
        ("Down", D::Down),
    ] {
        defaults.push(WmShortcut {
            accelerator: format!("<Super>{key}"),
            action: A::SnapDirection(direction, false),
        });
        defaults.push(WmShortcut {
            accelerator: format!("<Super><Shift>{key}"),
            action: A::SnapDirection(direction, true),
        });
        defaults.push(WmShortcut {
            accelerator: format!("<Control><Alt>{key}"),
            action: A::Workspace(direction, false),
        });
    }
    defaults
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowCapabilities {
    pub move_window: bool,
    pub resize: bool,
    pub minimize: bool,
    pub maximize: bool,
    pub close: bool,
}

impl WindowCapabilities {
    pub fn from_motif(words: &[u32]) -> Self {
        let allowed = |bit| {
            words.len() < 3
                || words[0] & MOTIF_FUNCTIONS == 0
                || ((words[1] & bit != 0) != (words[1] & MOTIF_ALL != 0))
        };
        Self {
            move_window: allowed(MOTIF_MOVE),
            resize: allowed(MOTIF_RESIZE),
            minimize: allowed(MOTIF_MINIMIZE),
            maximize: allowed(MOTIF_MAXIMIZE),
            close: allowed(MOTIF_CLOSE),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowActionContext {
    pub regular: bool,
    pub decorated: bool,
    pub fullscreen: bool,
    pub fixed: bool,
    pub transient: bool,
    pub maximized: bool,
    pub horizontal: bool,
    pub vertical: bool,
    pub functions: WindowCapabilities,
}

impl WindowActionContext {
    pub fn allows(self, action: WmAction) -> bool {
        use TitleAction as T;
        use WmAction as A;
        if !self.regular {
            return false;
        }
        match action {
            A::Title(T::None) => false,
            A::Title(T::Move) | A::Monitor(_) => self.functions.move_window && !self.fullscreen,
            A::Title(T::Resize)
            | A::Tile(_)
            | A::SnapDirection(_, _)
            | A::Fill { .. }
            | A::Picker => self.functions.resize && !self.fixed && !self.fullscreen,
            A::Title(T::Maximize) => {
                !self.fullscreen && (self.maximized || self.functions.maximize && !self.fixed)
            }
            A::Title(T::MaximizeHorizontal) => {
                !self.fullscreen && (self.horizontal || self.functions.maximize && !self.fixed)
            }
            A::Title(T::MaximizeVertical) => {
                !self.fullscreen && (self.vertical || self.functions.maximize && !self.fixed)
            }
            A::Title(T::Minimize) => self.functions.minimize,
            A::Title(T::Close) => self.functions.close,
            A::Title(T::Shade) => self.decorated && !self.fullscreen,
            A::Fullscreen => self.fullscreen || self.functions.maximize,
            A::Above | A::Below => !self.fullscreen && !self.transient,
            A::Desktop(_, true) | A::Workspace(_, true) => self.functions.move_window,
            _ => true,
        }
    }
}
