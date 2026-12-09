//! Module: hexface.desktop_wm.window_menu
//! Purpose: Own state-aware native WM menus and exact popup grab lifetime.
//! Created: 2026-12-07
//! Architecture: Current shared action checks drive painting, enabled keyboard navigation and
//! pointer dispatch. Bounded viewport scrolling keeps all desktop actions reachable at high DPI.
use super::*;
use crate::wm_actions::WmAction as A;
const ROW_LOGICAL: i64 = 26;
const MENU_WIDTH: i64 = 240;
pub(super) const WINDOW_MENU_PROPERTY: &[u8] = b"_HEXFACE_WM_MENU";
const VERSION: u32 = 1;
const BACKGROUND: RgbaPixel = RgbaPixel::new(38, 42, 49, 255);
const DISABLED: RgbaPixel = RgbaPixel::new(120, 126, 136, 255);
const HIGHLIGHT: RgbaPixel = RgbaPixel::new(45, 76, 115, 255);

#[derive(Clone, Debug, Eq, PartialEq)]
struct MenuEntry {
    caption: String,
    action: A,
    enabled: bool,
    checked: bool,
}

pub(super) struct WindowMenu {
    pub(super) client: u32,
    pub(super) window: X11Window,
    gc: X11GraphicsContext,
    lease: X11DragGrabLease,
    scale: ScaleFactor,
    selected: usize,
    first: usize,
    bounds: PixelRect,
    row: u32,
    max_height: u32,
    pub(super) hold: u16,
    entries: Vec<MenuEntry>,
}

impl DesktopWindowManager {
    fn window_menu_entries(&self, id: u32) -> Vec<MenuEntry> {
        let Some(c) = self.clients.get(&id) else {
            return Vec::new();
        };
        let state = |name: &[u8]| {
            self.atoms
                .get(name)
                .is_some_and(|a| c.states.contains(&a.id()))
        };
        let maximized = c.horizontal && c.vertical;
        let shaded = state(b"_NET_WM_STATE_SHADED");
        let sticky = c.workspace == ALL_WORKSPACES;
        let mut entries = vec![
            (
                if maximized { "Restore" } else { "Maximize" }.into(),
                A::Title(TitleAction::Maximize),
                maximized,
            ),
            ("Move".into(), A::Title(TitleAction::Move), false),
            ("Resize".into(), A::Title(TitleAction::Resize), false),
            ("Minimize".into(), A::Title(TitleAction::Minimize), false),
            (
                if shaded { "Unshade" } else { "Shade" }.into(),
                A::Title(TitleAction::Shade),
                shaded,
            ),
            (
                if sticky {
                    "Only this workspace"
                } else {
                    "Always on visible workspace"
                }
                .into(),
                A::Title(TitleAction::Stick),
                sticky,
            ),
            ("Lower".into(), A::Title(TitleAction::Lower), false),
            ("Close".into(), A::Title(TitleAction::Close), false),
            (
                "Always above".into(),
                A::Above,
                state(b"_NET_WM_STATE_ABOVE"),
            ),
            (
                "Always below".into(),
                A::Below,
                state(b"_NET_WM_STATE_BELOW"),
            ),
            ("Fullscreen".into(), A::Fullscreen, c.fullscreen),
            ("Raise".into(), A::Raise, false),
            (
                "Previous workspace".into(),
                A::Workspace(crate::workspaces::WorkspaceDirection::Previous, true),
                false,
            ),
            (
                "Next workspace".into(),
                A::Workspace(crate::workspaces::WorkspaceDirection::Next, true),
                false,
            ),
        ];
        for workspace in 0..self.workspace_count {
            entries.push((
                format!("Move to workspace {}", workspace + 1),
                A::Desktop(workspace, true),
                c.workspace == workspace,
            ));
        }
        entries
            .into_iter()
            .map(|(caption, action, checked)| MenuEntry {
                caption,
                action,
                checked,
                enabled: self.action_allowed(id, action)
                    && !matches!(action,A::Desktop(target,true) if c.workspace==target),
            })
            .collect()
    }

    pub(super) fn close_window_menu(&mut self) -> DesktopWmResult<()> {
        if let Some(menu) = self.window_menu.take() {
            let retired = self.connection.retire_drag_grab(menu.lease);
            let _ = self.connection.free_graphics_context(menu.gc);
            let _ = self.connection.destroy_window(menu.window);
            self.delete_root_property(WINDOW_MENU_PROPERTY)?;
            retired?;
        }
        Ok(())
    }

    pub(super) fn dismiss_window_menu(&mut self) -> DesktopWmResult<()> {
        let owner = self.window_menu.as_ref().map(|menu| menu.client);
        self.close_window_menu()?;
        if let Some(id) = owner.filter(|id| self.clients.get(id).is_some_and(|c| c.mapped)) {
            self.activate_with_raise(id, 0, false)?;
        }
        Ok(())
    }

    pub(super) fn open_window_menu(&mut self, id: u32) -> DesktopWmResult<()> {
        if !self.action_allowed(id, A::Title(TitleAction::Menu)) {
            return Ok(());
        }
        self.end_cycle(false)?;
        self.close_window_menu()?;
        self.close_layout_picker()?;
        let entries = self.window_menu_entries(id);
        let c = &self.clients[&id];
        let scale = c.scale;
        let area = self.area_for(&self.output_for(c.bounds));
        let frame = c.extents.outer(c.bounds);
        let width = (scale.snap_edge(MENU_WIDTH)?.max(1) as u32).min(area.width());
        let row = scale.snap_edge(ROW_LOGICAL)?.max(1) as u32;
        let height = (row * entries.len() as u32).min(area.height());
        let x = frame.x().clamp(area.x(), area.right() - i64::from(width));
        let y = (frame.y() + i64::from(c.extents.top))
            .clamp(area.y(), area.bottom() - i64::from(height));
        let bounds = rect(x, y, width, height);
        let (window, _, _) = self.connection.create_output_window(
            self.root,
            geometry(bounds),
            X11EventMask::DEFAULT,
            true,
        )?;
        let (gc, _) = match self.connection.create_graphics_context(window) {
            Ok(value) => value,
            Err(e) => {
                let _ = self.connection.destroy_window(window);
                return Err(e.into());
            }
        };
        self.connection.set_title(
            window,
            &X11WindowTitle::new("Window menu — Hexface".into())?,
        )?;
        let request = self.connection.map_window(window)?;
        preview::complete_request(&mut self.connection, request)?;
        let result = self
            .connection
            .acquire_drag_grab(window, self.root, Vec::new(), None);
        let lease = match result {
            Ok(report) => match report.lease {
                Some(lease) => lease,
                None => {
                    self.connection.free_graphics_context(gc)?;
                    self.connection.destroy_window(window)?;
                    return Ok(());
                }
            },
            Err(e) => {
                let _ = self.connection.free_graphics_context(gc);
                let _ = self.connection.destroy_window(window);
                return Err(e.into());
            }
        };
        let selected = entries.iter().position(|e| e.enabled).unwrap_or(0);
        self.window_menu = Some(WindowMenu {
            client: id,
            window,
            gc,
            lease,
            scale,
            selected,
            first: 0,
            bounds,
            row,
            max_height: area.height(),
            hold: 0,
            entries,
        });
        let peer = self.connection.peer_window(window.id())?;
        self.connection.set_input_focus(
            X11FocusDestination::Peer(peer),
            X11FocusRevert::PointerRoot,
            X11FocusTime::current_time(),
        )?;
        self.paint_window_menu()
    }

    fn paint_window_menu(&mut self) -> DesktopWmResult<()> {
        let Some(mut menu) = self.window_menu.take() else {
            return Ok(());
        };
        let result = (|| -> DesktopWmResult<()> {
            let visible = (menu.bounds.height() / menu.row).max(1) as usize;
            if menu.selected < menu.first {
                menu.first = menu.selected;
            }
            if menu.selected >= menu.first + visible {
                menu.first = menu.selected + 1 - visible;
            }
            let mut surface = CpuSurface::new(
                PixelDimensions::new(menu.bounds.width(), menu.bounds.height())?,
                BACKGROUND,
            )?;
            for (offset, entry) in menu
                .entries
                .iter()
                .skip(menu.first)
                .take(visible)
                .enumerate()
            {
                let y = offset as u32 * menu.row;
                if menu.first + offset == menu.selected && entry.enabled {
                    surface.fill_rect(
                        rect(0, i64::from(y), menu.bounds.width(), menu.row),
                        HIGHLIGHT,
                    );
                }
                let caption = format!("{}{}", if entry.checked { "✓ " } else { "" }, entry.caption);
                self.popup_text_pixels(
                    &mut surface,
                    &caption,
                    menu.scale,
                    menu.scale.snap_edge(8)?,
                    i64::from(y) + menu.scale.snap_edge(19)?,
                    if entry.enabled {
                        RgbaPixel::WHITE
                    } else {
                        DISABLED
                    },
                )?;
            }
            self.connection.upload_surface(
                menu.window,
                menu.gc,
                &surface,
                X11ImagePosition { x: 0, y: 0 },
            )?;
            let mut words = vec![
                VERSION,
                menu.window.id(),
                menu.client,
                menu.entries.len() as u32,
                menu.selected as u32,
                menu.first as u32,
                menu.row,
                menu.bounds.width(),
            ];
            words.extend(
                menu.entries
                    .iter()
                    .map(|e| u32::from(e.enabled) | (u32::from(e.checked) << 1)),
            );
            self.root_words(WINDOW_MENU_PROPERTY, b"CARDINAL", words)
        })();
        self.window_menu = Some(menu);
        result
    }

    pub(super) fn poll_window_menu(&mut self) -> DesktopWmResult<()> {
        let Some(menu) = &self.window_menu else {
            return Ok(());
        };
        let id = menu.client;
        if !self.clients.get(&id).is_some_and(|c| c.mapped) {
            return self.close_window_menu();
        }
        let entries = self.window_menu_entries(id);
        if entries != menu.entries {
            let menu = self.window_menu.as_mut().unwrap();
            menu.entries = entries;
            menu.selected = menu.selected.min(menu.entries.len().saturating_sub(1));
            if !menu.entries[menu.selected].enabled {
                menu.selected = menu.entries.iter().position(|e| e.enabled).unwrap_or(0);
            }
            let height = (menu.row * menu.entries.len() as u32).min(menu.max_height);
            menu.bounds = rect(
                menu.bounds.x(),
                menu.bounds.y(),
                menu.bounds.width(),
                height,
            );
            self.connection
                .configure_window(menu.window, geometry(menu.bounds))?;
            self.paint_window_menu()?;
        }
        Ok(())
    }

    pub(super) fn window_menu_expose(&mut self, window: u32) -> DesktopWmResult<bool> {
        if self
            .window_menu
            .as_ref()
            .is_some_and(|m| m.window.id() == window)
        {
            self.paint_window_menu()?;
            return Ok(true);
        }
        Ok(false)
    }

    fn step_window_menu(&mut self, backward: bool) -> DesktopWmResult<()> {
        if let Some(menu) = self.window_menu.as_mut() {
            for _ in 0..menu.entries.len() {
                menu.selected =
                    crate::window_cycle::next_index(menu.selected, menu.entries.len(), backward)
                        .unwrap_or(0);
                if menu.entries[menu.selected].enabled {
                    break;
                }
            }
        }
        self.paint_window_menu()
    }

    pub(super) fn window_menu_input(&mut self, input: X11InputEvent) -> DesktopWmResult<bool> {
        let Some(menu) = &self.window_menu else {
            return Ok(false);
        };
        if input.kind == X11InputKind::KeyPress {
            let symbols = self
                .connection
                .keyboard_mapping()?
                .row(input.detail)?
                .to_vec();
            if symbols.contains(&KEYSYM_ESCAPE) || self.control_matches(input, A::Cancel, menu.hold)
            {
                self.dismiss_window_menu()?;
            } else if symbols.contains(&KEYSYM_RETURN) || symbols.contains(&KEYSYM_SPACE) {
                let id = menu.client;
                let hold = menu.hold;
                let entry = menu.entries[menu.selected].clone();
                if entry.enabled {
                    self.dismiss_window_menu()?;
                    self.dispatch_wm_action(Some(id), entry.action, input.time_ms)?;
                    self.interactive_hold(hold);
                }
            } else if symbols.contains(&KEYSYM_UP)
                || self.control_matches(
                    input,
                    A::Navigate(crate::workspaces::WorkspaceDirection::Up),
                    menu.hold,
                )
            {
                self.step_window_menu(true)?;
            } else if symbols.contains(&KEYSYM_DOWN)
                || self.control_matches(
                    input,
                    A::Navigate(crate::workspaces::WorkspaceDirection::Down),
                    menu.hold,
                )
            {
                self.step_window_menu(false)?;
            } else if symbols.contains(&0xff50) || symbols.contains(&0xff57) {
                let menu = self.window_menu.as_mut().unwrap();
                menu.selected = if symbols.contains(&0xff50) {
                    menu.entries.iter().position(|e| e.enabled)
                } else {
                    menu.entries.iter().rposition(|e| e.enabled)
                }
                .unwrap_or(0);
                self.paint_window_menu()?;
            }
            return Ok(true);
        }
        if matches!(input.kind, X11InputKind::ButtonPress | X11InputKind::Motion) {
            let inside = i64::from(input.root_x) >= menu.bounds.x()
                && i64::from(input.root_x) < menu.bounds.right()
                && i64::from(input.root_y) >= menu.bounds.y()
                && i64::from(input.root_y) < menu.bounds.bottom();
            if input.kind == X11InputKind::ButtonPress && [4, 5].contains(&input.detail) {
                self.step_window_menu(input.detail == 4)?;
                return Ok(true);
            }
            if !inside {
                if input.kind == X11InputKind::ButtonPress {
                    self.dismiss_window_menu()?;
                }
                return Ok(true);
            }
            let index = menu.first
                + ((i64::from(input.root_y) - menu.bounds.y()) / i64::from(menu.row)) as usize;
            if index - menu.first >= (menu.bounds.height() / menu.row).max(1) as usize {
                return Ok(true);
            }
            if let Some(entry) = menu.entries.get(index).filter(|e| e.enabled).cloned() {
                let id = menu.client;
                self.window_menu.as_mut().unwrap().selected = index;
                self.paint_window_menu()?;
                if input.kind == X11InputKind::ButtonPress && input.detail == PRIMARY_BUTTON {
                    self.dismiss_window_menu()?;
                    self.dispatch_wm_action(Some(id), entry.action, input.time_ms)?;
                }
            }
            return Ok(true);
        }
        Ok(true)
    }
}
