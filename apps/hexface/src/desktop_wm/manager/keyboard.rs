//! Module: hexface.desktop_wm.manager.keyboard
//! Purpose: Own native WM policy with general panel reservations over installed SDK primitives.
//! Created: 2026-12-06
//! Architecture: Adapted from the installed HexTk 0.5.0-1 Rust WM, LGPL-2.0-or-later.
//! Hexface owns policy; X11, snapping, rendering and text use the installed SDK's public APIs.
//! reports/hexface-wm-policy-baseline.json pins the original sources and application boundary.

use super::*;
use crate::x11::drag_grab::X11DragKey;
use crate::x11_keyboard::X11CoreModifierSlot;

pub(super) const KEYBOARD_PROPERTY: &[u8] = b"_HEXTK_WM_SNAP_KEYS";
const KEYBOARD_VERSION: u32 = 1;
const SHIFT: u16 = 1;
const CORE_MODIFIERS: u16 = u8::MAX as u16;
const MAX_BINDINGS: usize = 4096;
const SUPER_LEFT: u32 = 0xffeb;
const SUPER_RIGHT: u32 = 0xffec;
const CAPS_LOCK: u32 = 0xffe5;
const SHIFT_LOCK: u32 = 0xffe6;
const NUM_LOCK: u32 = 0xff7f;
const SCROLL_LOCK: u32 = 0xff14;
const CONTROL_LEFT: u32 = 0xffe3;
const CONTROL_RIGHT: u32 = 0xffe4;
const ALT_LEFT: u32 = 0xffe9;
const ALT_RIGHT: u32 = 0xffea;
const MODE_SWITCH: u32 = 0xff7e;
const LEVEL3_SHIFT: u32 = 0xfe03;

use crate::wm_actions::{WmAction, WmShortcut};
pub(super) const SHORTCUT_PROPERTY: &[u8] = b"_HEXFACE_WM_SHORTCUTS";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Direction {
    Left,
    Up,
    Right,
    Down,
}

impl Direction {
    fn from_workspace(d: crate::workspaces::WorkspaceDirection) -> Option<Self> {
        use crate::workspaces::WorkspaceDirection as W;
        Some(match d {
            W::Left => Self::Left,
            W::Right => Self::Right,
            W::Up => Self::Up,
            W::Down => Self::Down,
            _ => return None,
        })
    }

    fn layout(self, previous: Option<DesktopSnapLayout>) -> DesktopSnapLayout {
        use DesktopSnapLayout::*;
        match (self, previous) {
            (Self::Left, Some(TopHalf | TopLeft | TopRight)) => TopLeft,
            (Self::Left, Some(BottomHalf | BottomLeft | BottomRight)) => BottomLeft,
            (Self::Right, Some(TopHalf | TopLeft | TopRight)) => TopRight,
            (Self::Right, Some(BottomHalf | BottomLeft | BottomRight)) => BottomRight,
            (Self::Up, Some(LeftHalf | BottomLeft)) => TopLeft,
            (Self::Up, Some(RightHalf | BottomRight)) => TopRight,
            (Self::Up, Some(BottomHalf)) => TopHalf,
            (Self::Down, Some(LeftHalf | TopLeft)) => BottomLeft,
            (Self::Down, Some(RightHalf | TopRight)) => BottomRight,
            (Self::Left, _) => LeftHalf,
            (Self::Right, _) => RightHalf,
            (Self::Up, _) => Maximize,
            (Self::Down, _) => BottomHalf,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Binding {
    key: X11DragKey,
    action: WmAction,
    hold: u16,
}

pub(super) struct SnapKeyboard {
    bindings: Vec<Binding>,
    controls: Vec<Binding>,
    configured: Vec<WmShortcut>,
    channel: Option<XfconfChannel>,
    retry: Instant,
    diagnostic: String,
    epoch: u32,
    pub(super) workspace_job: Option<std::thread::JoinHandle<Result<(), String>>>,
}

impl Default for SnapKeyboard {
    fn default() -> Self {
        Self {
            bindings: Vec::new(),
            controls: Vec::new(),
            configured: crate::wm_actions::shortcuts(&BTreeMap::new()).expect("Native shortcuts"),
            channel: None,
            retry: Instant::now() - THEME_REFRESH,
            diagnostic: String::new(),
            epoch: 0,
            workspace_job: None,
        }
    }
}

impl DesktopWindowManager {
    pub(super) fn install_snap_keyboard(&mut self) -> DesktopWmResult<()> {
        if self.keyboard.channel.is_none()
            && self.keyboard.retry.elapsed() >= THEME_REFRESH
            && std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
        {
            self.keyboard.retry = Instant::now();
            match XfconfChannel::connect_session(hexface_core::shortcuts::CHANNEL) {
                Ok(channel) => self.keyboard.channel = Some(channel),
                Err(e) => eprintln!("Hexface WM shortcuts unavailable: {e}"),
            }
        }
        let mut update = None;
        let mut diagnostics = Vec::new();
        if let Some(channel) = &mut self.keyboard.channel {
            match channel.refresh() {
                Ok(()) => match crate::wm_actions::shortcuts(channel.cached_properties()) {
                    Ok(configured) => update = Some(configured),
                    Err(e) => diagnostics.push(format!("Retained WM shortcuts: {e}")),
                },
                Err(e) => {
                    diagnostics.push(format!("WM shortcut reconnect: {e}"));
                    self.keyboard.channel = None;
                    self.keyboard.retry = Instant::now();
                }
            }
        }
        if let Some(configured) = update {
            if configured != self.keyboard.configured {
                self.end_cycle(false)?;
                self.keyboard.configured = configured;
            }
        }
        let keys = self.connection.keyboard_mapping()?;
        let modifiers = self.connection.modifier_mapping()?;
        let mut groups = Vec::new();
        let mut controls = Vec::new();
        let mut conflicts = 0;
        for configured in &self.keyboard.configured {
            match crate::shortcut_bindings::resolve(&configured.accelerator, &keys, &modifiers) {
                Ok(resolved) => {
                    let without_shift = resolved.modifiers & !SHIFT;
                    let hold = if without_shift != 0 {
                        without_shift
                    } else {
                        resolved.modifiers
                    };
                    let bindings = resolved
                        .keys
                        .into_iter()
                        .map(|key| Binding {
                            key,
                            action: configured.action,
                            hold,
                        })
                        .collect::<Vec<_>>();
                    if configured.action.interactive() {
                        controls.extend(bindings);
                    } else {
                        groups.push(bindings);
                    }
                }
                Err(e) => {
                    conflicts += 1;
                    diagnostics.push(format!("{}: {e}", configured.accelerator));
                }
            }
        }
        if groups.iter().map(Vec::len).sum::<usize>() > MAX_BINDINGS {
            return Err("WM shortcut native grant limit".into());
        }
        let duplicate = groups
            .iter()
            .enumerate()
            .map(|(i, group)| {
                groups.iter().enumerate().any(|(j, other)| {
                    i != j && group.iter().any(|a| other.iter().any(|b| a.key == b.key))
                })
            })
            .collect::<Vec<_>>();
        let mut accepted = Vec::new();
        for (index, group) in groups.into_iter().enumerate() {
            if duplicate[index] {
                conflicts += 1;
                continue;
            }
            let mut fresh = Vec::new();
            let mut complete = true;
            for binding in &group {
                if self.keyboard.bindings.iter().any(|b| b.key == binding.key) {
                    continue;
                }
                if self.connection.wm_grab_key(self.root, binding.key)? {
                    fresh.push(binding.key);
                } else {
                    complete = false;
                    conflicts += 1;
                    break;
                }
            }
            if complete {
                accepted.extend(group);
            } else {
                for key in fresh {
                    self.connection.wm_ungrab_key(self.root, key)?;
                }
            }
        }
        for binding in &self.keyboard.bindings {
            if !accepted.iter().any(|b| b.key == binding.key) {
                self.connection.wm_ungrab_key(self.root, binding.key)?;
            }
        }
        self.keyboard.bindings = accepted;
        self.keyboard.controls = controls;
        let diagnostic = diagnostics.join("; ");
        if diagnostic != self.keyboard.diagnostic {
            if !diagnostic.is_empty() {
                eprintln!("Hexface WM shortcuts: {diagnostic}");
            }
            self.keyboard.diagnostic = diagnostic;
        }
        if self
            .keyboard
            .workspace_job
            .as_ref()
            .is_some_and(|job| job.is_finished())
        {
            if let Some(job) = self.keyboard.workspace_job.take() {
                if let Ok(Err(e)) = job.join() {
                    eprintln!("Hexface workspace shortcut: {e}");
                }
            }
        }
        let words = vec![
            KEYBOARD_VERSION,
            self.keyboard.bindings.len() as u32,
            conflicts,
        ];
        self.root_words(KEYBOARD_PROPERTY, b"CARDINAL", words.clone())?;
        self.keyboard.epoch = self.keyboard.epoch.wrapping_add(1);
        let mut words = words;
        words.push(self.keyboard.epoch);
        self.root_words(SHORTCUT_PROPERTY, b"CARDINAL", words)
    }

    pub(super) fn release_snap_keyboard(&mut self) -> DesktopWmResult<()> {
        while let Some(binding) = self.keyboard.bindings.last().copied() {
            self.connection.wm_ungrab_key(self.root, binding.key)?;
            self.keyboard.bindings.pop();
        }
        for name in [KEYBOARD_PROPERTY, SHORTCUT_PROPERTY] {
            let atom = self.atom(name)?;
            self.connection.delete_property(self.root, atom)?;
            self.published.remove(name);
        }
        Ok(())
    }

    pub(super) fn keyboard_snap(&mut self, input: X11InputEvent) -> DesktopWmResult<bool> {
        if input.kind != X11InputKind::KeyPress
            || !input.same_screen
            || input.root != self.root.id()
        {
            return Ok(false);
        }
        let Some(binding) = self
            .keyboard
            .bindings
            .iter()
            .find(|b| {
                b.key.keycode == input.detail && b.key.modifiers == input.state & CORE_MODIFIERS
            })
            .copied()
        else {
            return Ok(false);
        };
        if self.drag.is_some() {
            return Ok(true);
        }
        if let WmAction::Cycle(mode, reverse) = binding.action {
            self.begin_cycle(mode, reverse, binding.hold)?;
        } else {
            self.dispatch_wm_action(self.active, binding.action, input.time_ms)?;
            self.interactive_hold(binding.hold);
        }
        Ok(true)
    }

    pub(super) fn interactive_hold(&mut self, hold: u16) {
        if let Some(drag) = self.drag.as_mut().filter(|d| d.keyboard) {
            drag.key_hold = hold;
        }
        if let Some(menu) = self.window_menu.as_mut() {
            menu.hold = hold;
        }
    }

    pub(super) fn keyboard_cycle_direction(&self, input: X11InputEvent) -> Option<bool> {
        self.keyboard.bindings.iter().find_map(|b| {
            if b.key.keycode == input.detail && b.key.modifiers == input.state & CORE_MODIFIERS {
                if let WmAction::Cycle(_, reverse) = b.action {
                    Some(reverse)
                } else {
                    None
                }
            } else {
                None
            }
        })
    }

    pub(super) fn control_matches(
        &self,
        input: X11InputEvent,
        action: WmAction,
        held: u16,
    ) -> bool {
        self.keyboard.controls.iter().any(|b| {
            b.action == action
                && b.key.keycode == input.detail
                && b.key.modifiers & !held == input.state & CORE_MODIFIERS & !held
        })
    }

    pub(super) fn snap_direction(
        &mut self,
        id: u32,
        direction: crate::workspaces::WorkspaceDirection,
        next_output: bool,
    ) -> DesktopWmResult<()> {
        let Some(direction) = Direction::from_workspace(direction) else {
            return Ok(());
        };
        let previous = self.snapping.placement(id).and_then(|target| target.layout);
        if !next_output
            && direction == Direction::Down
            && previous == Some(DesktopSnapLayout::BottomHalf)
        {
            return self.request_snap(id, DesktopSnapRequest::Restore);
        }
        let client = &self.clients[&id];
        let current = self.output_for(client.bounds);
        let target = if next_output {
            match self.keyboard_neighbor(&current, direction) {
                Some(output) => output,
                None => return Ok(()),
            }
        } else {
            current
        };
        let layout = if next_output {
            previous.unwrap_or_else(|| direction.layout(None))
        } else {
            direction.layout(previous)
        };
        self.request_snap(
            id,
            DesktopSnapRequest::Layout {
                layout,
                root_x: i16::try_from(target.bounds.x())?,
                root_y: i16::try_from(target.bounds.y())?,
            },
        )
    }

    pub(super) fn neighbor_for_action(
        &self,
        current: &DesktopWmOutput,
        direction: crate::workspaces::WorkspaceDirection,
    ) -> Option<DesktopWmOutput> {
        self.keyboard_neighbor(current, Direction::from_workspace(direction)?)
    }
    pub(super) fn geometry_modifier(&mut self) -> DesktopWmResult<Option<(u16, u16)>> {
        if self.preferences.easy_click == "None" {
            return Ok(None);
        }
        let keys = self.connection.keyboard_mapping()?;
        let modifiers = self.connection.modifier_mapping()?;
        let mut selected = Vec::new();
        let mut locks = 0;
        let desired = match self.preferences.easy_click.as_str() {
            "Alt" => [ALT_LEFT, ALT_RIGHT],
            "Super" => [SUPER_LEFT, SUPER_RIGHT],
            "Control" => [CONTROL_LEFT, CONTROL_RIGHT],
            _ => return Ok(None),
        };
        for slot in [
            X11CoreModifierSlot::Shift,
            X11CoreModifierSlot::Lock,
            X11CoreModifierSlot::Control,
            X11CoreModifierSlot::Mod1,
            X11CoreModifierSlot::Mod2,
            X11CoreModifierSlot::Mod3,
            X11CoreModifierSlot::Mod4,
            X11CoreModifierSlot::Mod5,
        ] {
            let mut symbols = Vec::new();
            for code in modifiers.slot(slot).iter().filter(|code| **code != 0) {
                if let Ok(row) = keys.row(*code) {
                    symbols.extend(row);
                }
            }
            let role = symbols.iter().any(|s| desired.contains(s));
            let other = symbols.iter().any(|s| {
                [
                    ALT_LEFT,
                    ALT_RIGHT,
                    SUPER_LEFT,
                    SUPER_RIGHT,
                    CONTROL_LEFT,
                    CONTROL_RIGHT,
                    MODE_SWITCH,
                    LEVEL3_SHIFT,
                ]
                .contains(s)
                    && !desired.contains(s)
            });
            if role
                && !other
                && slot != X11CoreModifierSlot::Shift
                && slot != X11CoreModifierSlot::Lock
                && (desired[0] == CONTROL_LEFT || slot != X11CoreModifierSlot::Control)
            {
                selected.push(slot.mask());
            }
            if symbols
                .iter()
                .any(|s| [CAPS_LOCK, SHIFT_LOCK, NUM_LOCK, SCROLL_LOCK].contains(s))
                && !other
                && !role
            {
                locks |= slot.mask();
            }
        }
        Ok(if selected.len() == 1 {
            Some((selected[0], locks))
        } else {
            None
        })
    }

    fn keyboard_neighbor(
        &self,
        current: &DesktopWmOutput,
        direction: Direction,
    ) -> Option<DesktopWmOutput> {
        let center_x = current.bounds.x() + i64::from(current.bounds.width()) / 2;
        let center_y = current.bounds.y() + i64::from(current.bounds.height()) / 2;
        self.outputs
            .iter()
            .filter_map(|output| {
                let x = output.bounds.x() + i64::from(output.bounds.width()) / 2;
                let y = output.bounds.y() + i64::from(output.bounds.height()) / 2;
                let (along, across, gap) = match direction {
                    Direction::Left => (
                        center_x - x,
                        (center_y - y).unsigned_abs(),
                        (output.bounds.y() - current.bounds.bottom())
                            .max(current.bounds.y() - output.bounds.bottom())
                            .max(0),
                    ),
                    Direction::Right => (
                        x - center_x,
                        (center_y - y).unsigned_abs(),
                        (output.bounds.y() - current.bounds.bottom())
                            .max(current.bounds.y() - output.bounds.bottom())
                            .max(0),
                    ),
                    Direction::Up => (
                        center_y - y,
                        (center_x - x).unsigned_abs(),
                        (output.bounds.x() - current.bounds.right())
                            .max(current.bounds.x() - output.bounds.right())
                            .max(0),
                    ),
                    Direction::Down => (
                        y - center_y,
                        (center_x - x).unsigned_abs(),
                        (output.bounds.x() - current.bounds.right())
                            .max(current.bounds.x() - output.bounds.right())
                            .max(0),
                    ),
                };
                (along > 0).then_some(((gap, along, across, &output.name), output))
            })
            .min_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(_, output)| output.clone())
    }
}
