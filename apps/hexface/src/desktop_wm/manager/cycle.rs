//! Module: hexface.desktop_wm.cycle
//! Purpose: Own the native window switcher, previews and cancellable grab lifetime.
//! Created: 2026-12-08
//! Architecture: Snapshot policy uses shared eligibility/MRU groups. Focus, minimized state and
//! desktops change only on commit; cancel restores surviving stack order. SDK leases own input.
use super::*;
use crate::window_cycle::{CycleEntry, candidates, next_index};
use crate::wm_actions::{CycleMode, WmAction};
pub(super) const SWITCHER_PROPERTY: &[u8] = b"_HEXFACE_WM_SWITCHER";
const VERSION: u32 = 1;
const WIDTH: i64 = 600;
const HEIGHT: i64 = 320;
const ROW: i64 = 32;
const HEADER: i64 = 28;
const FOOTER: i64 = 24;
const MAX_PREVIEW_PIXELS: u64 = 4 * 1024 * 1024;
const TAB: u32 = 0xff09;
const HOME: u32 = 0xff50;
const END: u32 = 0xff57;
const SHIFT: u16 = 1;

pub(super) struct WindowCycle {
    pub(super) window: X11Window,
    gc: X11GraphicsContext,
    lease: X11DragGrabLease,
    ids: Vec<u32>,
    selected: usize,
    first: usize,
    hold: u16,
    check_initial_hold: bool,
    original_order: Vec<u32>,
    bounds: PixelRect,
    scale: ScaleFactor,
    row: u32,
    header: u32,
    footer: u32,
    preview: Option<preview::SnapPreview>,
    thumbnail: Option<CpuSurface>,
}

impl WindowCycle {
    fn list_width(&self) -> u32 {
        if self.thumbnail.is_some() {
            self.bounds.width() / 2
        } else {
            self.bounds.width()
        }
    }
}

impl DesktopWindowManager {
    fn cycle_application(&mut self, id: u32) -> DesktopWmResult<String> {
        let mut root = id;
        let mut seen = BTreeSet::new();
        while seen.insert(root) {
            let c = &self.clients[&root];
            if let Some(group) = c.relationship.group {
                return Ok(format!("leader:{group}"));
            }
            match self.groups.parents(root).first() {
                Some(parent) => root = *parent,
                None => break,
            }
        }
        let window = self.clients[&root].window;
        let property = self.atom(b"WM_CLASS")?;
        let kind = self.atom(b"STRING")?;
        let reply = self
            .connection
            .get_property(window, property, Some(kind), 0, 1024, false)?;
        if let Some(data) = reply
            .data
            .filter(|d| d.format() == 8 && reply.bytes_after == 0)
        {
            let fields = data.encoded().split(|c| *c == 0).collect::<Vec<_>>();
            if fields.len() >= 2 {
                if let Ok(class) = std::str::from_utf8(fields[1]) {
                    if !class.is_empty() {
                        return Ok(format!("class:{class}"));
                    }
                }
            }
        }
        Ok(format!("window:{root}"))
    }

    fn cycle_inventory(&mut self) -> DesktopWmResult<Vec<CycleEntry>> {
        let ids = self.mapping_order.clone();
        let mut seen = BTreeSet::new();
        let mut result = Vec::new();
        let skip_task = self.atom(b"_NET_WM_STATE_SKIP_TASKBAR")?.id();
        let skip_pager = self.atom(b"_NET_WM_STATE_SKIP_PAGER")?.id();
        for source in ids {
            let id = self.modal_target(source)?;
            if !seen.insert(id) {
                continue;
            }
            let application = self.cycle_application(id)?;
            let c = &self.clients[&id];
            result.push(CycleEntry {
                id,
                application,
                workspace: c.workspace,
                hidden: self.client_hidden(c),
                skip: c.states.contains(&skip_task) || c.states.contains(&skip_pager),
                modal: c.relationship.modal,
                focusable: c.accepts_focus,
                regular: !c.dock && !c.desktop,
                transient: !self.groups.parents(id).is_empty(),
                recent: self.focus_history.iter().position(|n| *n == id).unwrap_or(
                    MAX_CLIENTS
                        + self
                            .mapping_order
                            .iter()
                            .position(|n| *n == id)
                            .unwrap_or(0),
                ),
                stacking: self
                    .published
                    .get(b"_NET_CLIENT_LIST_STACKING".as_slice())
                    .and_then(|order| order.iter().rev().position(|n| *n == id))
                    .unwrap_or(MAX_CLIENTS),
                creation: self
                    .mapping_order
                    .iter()
                    .position(|n| *n == id)
                    .unwrap_or(MAX_CLIENTS),
            });
        }
        Ok(result)
    }

    pub(super) fn begin_cycle(
        &mut self,
        mode: CycleMode,
        backward: bool,
        hold: u16,
    ) -> DesktopWmResult<()> {
        if self.cycle.is_some() {
            return self.step_cycle(backward);
        }
        if self.drag.is_some() {
            return Ok(());
        }
        let entries = self.cycle_inventory()?;
        let ids = candidates(
            &entries,
            self.workspace,
            self.active,
            mode,
            &self.cycle_preferences,
        )?;
        if ids.is_empty() {
            return Ok(());
        }
        let selected = if self.active.is_some_and(|id| ids.first() == Some(&id)) {
            next_index(0, ids.len(), backward).unwrap_or(0)
        } else {
            0
        };
        // A quick tap can end the passive Tab grab before we dispatch it.
        // Avoid opening a chooser when there is no modifier left to hold it.
        if hold == 0 || self.connection.query_window_pointer(self.root)?.modifiers & hold == 0 {
            return self.activate(ids[selected], 0);
        }
        self.close_window_menu()?;
        self.close_layout_picker()?;
        self.pending_focus = None;
        self.pending_raise = None;
        let output = self
            .active
            .and_then(|id| self.clients.get(&id))
            .map(|c| self.output_for(c.bounds))
            .unwrap_or_else(|| self.output_for(self.clients[&ids[selected]].bounds));
        let area = self.area_for(&output);
        let width = u32::try_from(output.scale.snap_edge(WIDTH)?.max(1))?.min(area.width());
        let rows = i64::try_from(ids.len())?.min(HEIGHT / ROW);
        let desired = (HEADER + rows * ROW + FOOTER).min(HEIGHT);
        let height = u32::try_from(output.scale.snap_edge(desired)?.max(1))?.min(area.height());
        let bounds = rect(
            area.x() + (i64::from(area.width()) - i64::from(width)) / 2,
            area.y() + (i64::from(area.height()) - i64::from(height)) / 2,
            width,
            height,
        );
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
            &X11WindowTitle::new("Switch windows — Hexface".into())?,
        )?;
        let thumbnail = self.cycle_thumbnail(ids[selected], None);
        let request = self.connection.map_window(window)?;
        preview::complete_request(&mut self.connection, request)?;
        let report = self
            .connection
            .acquire_drag_grab(window, self.root, Vec::new(), None);
        let lease = match report {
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
        self.cycle = Some(WindowCycle {
            window,
            gc,
            lease,
            ids,
            selected,
            first: 0,
            hold,
            check_initial_hold: true,
            original_order: self.order.clone(),
            bounds,
            scale: output.scale,
            row: u32::try_from(output.scale.snap_edge(ROW)?.max(1))?,
            header: u32::try_from(output.scale.snap_edge(HEADER)?.max(1))?,
            footer: u32::try_from(output.scale.snap_edge(FOOTER)?.max(1))?,
            preview: None,
            thumbnail,
        });
        let result = self
            .update_cycle_preview()
            .and_then(|()| self.paint_cycle());
        if result.is_err() {
            let _ = self.end_cycle(false);
        }
        result
    }

    pub(super) fn cycle_thumbnail(
        &mut self,
        id: u32,
        overlay: Option<PixelRect>,
    ) -> Option<CpuSurface> {
        if !self.cycle_preferences.preview {
            return None;
        }
        let c = self.clients.get(&id)?;
        if !c.mapped
            || self.client_hidden(c)
            || overlay.is_some_and(|r| r.intersection(c.bounds).is_some())
            || u64::from(c.bounds.width()) * u64::from(c.bounds.height()) > MAX_PREVIEW_PIXELS
        {
            return None;
        }
        let stack = self
            .published
            .get(b"_NET_CLIENT_LIST_STACKING".as_slice())?;
        let index = stack.iter().position(|n| *n == id)?;
        if stack[index + 1..]
            .iter()
            .filter_map(|n| self.clients.get(n))
            .any(|other| {
                other.mapped
                    && other
                        .extents
                        .outer(other.bounds)
                        .intersection(c.bounds)
                        .is_some()
            })
        {
            return None;
        }
        self.connection
            .read_image(
                c.window,
                X11WindowGeometry {
                    x: 0,
                    y: 0,
                    width: u16::try_from(c.bounds.width()).ok()?,
                    height: u16::try_from(c.bounds.height()).ok()?,
                },
            )
            .ok()
    }

    fn update_cycle_preview(&mut self) -> DesktopWmResult<()> {
        let Some(mut cycle) = self.cycle.take() else {
            return Ok(());
        };
        if let Some(preview) = cycle.preview.take() {
            preview.destroy(&mut self.connection)?;
        }
        let id = cycle.ids[cycle.selected];
        if self.cycle_preferences.raise {
            self.raise_client(id);
            self.restack()?;
        }
        if self.cycle_preferences.draw_frame {
            if let Some(c) = self.clients.get(&id) {
                if let Some(frame) = c
                    .extents
                    .outer(c.bounds)
                    .intersection(self.output_for(c.bounds).bounds)
                {
                    cycle.preview = Some(preview::SnapPreview::create(
                        &mut self.connection,
                        self.root,
                        id,
                        DesktopSnapPreviewGeometry {
                            frame,
                            scale: c.scale,
                        },
                    )?);
                }
            }
        }
        self.connection
            .stack_window(cycle.window, None, X11StackMode::Above)?;
        self.cycle = Some(cycle);
        Ok(())
    }

    fn paint_cycle(&mut self) -> DesktopWmResult<()> {
        let Some(mut cycle) = self.cycle.take() else {
            return Ok(());
        };
        let result = (|| -> DesktopWmResult<()> {
            let visible = (cycle
                .bounds
                .height()
                .saturating_sub(cycle.header + cycle.footer)
                / cycle.row)
                .max(1) as usize;
            if cycle.selected < cycle.first {
                cycle.first = cycle.selected;
            }
            if cycle.selected >= cycle.first + visible {
                cycle.first = cycle.selected + 1 - visible;
            }
            let mut surface = CpuSurface::new(
                PixelDimensions::new(cycle.bounds.width(), cycle.bounds.height())?,
                RgbaPixel::new(27, 33, 43, 255),
            )?;
            let margin = cycle.scale.snap_edge(8)?.max(1) as u32;
            // HexTk takes a line origin, not a baseline. Render each line
            // within its own bounds so long titles cannot cross into previews.
            let font_size = self.title_font().1;
            let line_height = cycle
                .scale
                .snap_edge((font_size * 1.25).ceil() as i64)?
                .max(1) as u32;
            let caption = |wm: &mut Self,
                           surface: &mut CpuSurface,
                           label: &str,
                           area: PixelRect,
                           color|
             -> DesktopWmResult<()> {
                let mut tile = CpuSurface::new(
                    PixelDimensions::new(area.width(), area.height())?,
                    RgbaPixel::TRANSPARENT,
                )?;
                wm.popup_text_pixels(
                    &mut tile,
                    label,
                    cycle.scale,
                    i64::from(margin),
                    i64::from(area.height().saturating_sub(line_height) / 2),
                    color,
                )?;
                surface.blit(&tile, tile.dimensions().bounds(), area.x(), area.y())?;
                Ok(())
            };
            let width = cycle.bounds.width();
            let list_width = cycle.list_width();
            caption(
                self,
                &mut surface,
                &format!(
                    "Switch windows    {} of {}",
                    cycle.selected + 1,
                    cycle.ids.len()
                ),
                rect(0, 0, width, cycle.header),
                RgbaPixel::WHITE,
            )?;
            for (offset, id) in cycle.ids.iter().skip(cycle.first).take(visible).enumerate() {
                let y = cycle.header + offset as u32 * cycle.row;
                if cycle.first + offset == cycle.selected {
                    surface.fill_rect(
                        rect(0, i64::from(y), list_width, cycle.row),
                        RgbaPixel::new(45, 76, 115, 255),
                    );
                }
                if let Some(c) = self.clients.get(id) {
                    let label = format!(
                        "{}{}",
                        if self.client_hidden(c) {
                            "[Minimized] "
                        } else {
                            ""
                        },
                        c.title.chars().take(96).collect::<String>()
                    );
                    caption(
                        self,
                        &mut surface,
                        &label,
                        rect(0, i64::from(y), list_width, cycle.row),
                        RgbaPixel::WHITE,
                    )?;
                }
            }
            let x = list_width.saturating_add(margin);
            let y = cycle.header.saturating_add(margin);
            let width = cycle.bounds.width().saturating_sub(x + margin);
            let height = cycle
                .bounds
                .height()
                .saturating_sub(y + cycle.footer + margin);
            if width > 0 && height > 0 {
                surface.fill_rect(
                    rect(i64::from(x), i64::from(y), width, height),
                    RgbaPixel::new(38, 45, 57, 255),
                );
                if let Some(image) = &cycle.thumbnail {
                    let dw = image.dimensions().width();
                    let dh = image.dimensions().height();
                    let ratio =
                        (f64::from(width) / f64::from(dw)).min(f64::from(height) / f64::from(dh));
                    let tw = (f64::from(dw) * ratio).max(1.0) as u32;
                    let th = (f64::from(dh) * ratio).max(1.0) as u32;
                    for py in 0..th {
                        for px in 0..tw {
                            if let Some(pixel) = image.pixel(
                                (u64::from(px) * u64::from(dw) / u64::from(tw)) as u32,
                                (u64::from(py) * u64::from(dh) / u64::from(th)) as u32,
                            ) {
                                surface.set_pixel(x + px, y + py, pixel)?;
                            }
                        }
                    }
                }
            }
            caption(
                self,
                &mut surface,
                "Release to switch    ·    Shift reverses    ·    Esc cancels",
                rect(
                    0,
                    i64::from(cycle.bounds.height().saturating_sub(cycle.footer)),
                    cycle.bounds.width(),
                    cycle.footer,
                ),
                RgbaPixel::new(177, 188, 205, 255),
            )?;
            self.connection.upload_surface(
                cycle.window,
                cycle.gc,
                &surface,
                X11ImagePosition { x: 0, y: 0 },
            )?;
            let mut words = vec![
                VERSION,
                cycle.window.id(),
                cycle.ids[cycle.selected],
                cycle.ids.len() as u32,
                cycle.first as u32,
                cycle.row,
                cycle.header,
            ];
            words.extend(&cycle.ids);
            self.root_words(SWITCHER_PROPERTY, b"CARDINAL", words)
        })();
        self.cycle = Some(cycle);
        result
    }

    pub(super) fn raise_cycle(&mut self) -> DesktopWmResult<()> {
        if let Some(cycle) = &self.cycle {
            if let Some(preview) = &cycle.preview {
                preview.raise(&mut self.connection)?;
            }
            self.connection
                .stack_window(cycle.window, None, X11StackMode::Above)?;
        }
        Ok(())
    }

    pub(super) fn end_cycle(&mut self, commit: bool) -> DesktopWmResult<()> {
        let Some(mut cycle) = self.cycle.take() else {
            return Ok(());
        };
        let target = cycle.ids.get(cycle.selected).copied();
        let retired = self.connection.retire_drag_grab(cycle.lease);
        if let Some(preview) = cycle.preview.take() {
            let _ = preview.destroy(&mut self.connection);
        }
        let _ = self.connection.free_graphics_context(cycle.gc);
        let _ = self.connection.destroy_window(cycle.window);
        self.delete_root_property(SWITCHER_PROPERTY)?;
        let mut restored = cycle
            .original_order
            .into_iter()
            .filter(|id| self.clients.contains_key(id))
            .collect::<Vec<_>>();
        restored.extend(
            self.order
                .iter()
                .filter(|id| !restored.contains(id))
                .copied()
                .collect::<Vec<_>>(),
        );
        self.order = restored;
        self.published
            .remove(b"_NET_CLIENT_LIST_STACKING".as_slice());
        self.restack()?;
        retired?;
        if commit {
            if let Some(id) = target.filter(|id| self.clients.contains_key(id)) {
                self.activate(id, 0)?;
            }
        }
        Ok(())
    }

    fn select_cycle(&mut self, index: usize) -> DesktopWmResult<()> {
        let Some(cycle) = self.cycle.as_mut() else {
            return Ok(());
        };
        if index >= cycle.ids.len() {
            return Ok(());
        }
        cycle.selected = index;
        let id = cycle.ids[index];
        let bounds = cycle.bounds;
        let thumbnail = self.cycle_thumbnail(id, Some(bounds));
        self.cycle.as_mut().unwrap().thumbnail = thumbnail;
        self.update_cycle_preview()?;
        self.paint_cycle()
    }

    fn step_cycle(&mut self, backward: bool) -> DesktopWmResult<()> {
        let Some(cycle) = &self.cycle else {
            return Ok(());
        };
        let index = next_index(cycle.selected, cycle.ids.len(), backward).unwrap_or(0);
        self.select_cycle(index)
    }

    pub(super) fn poll_cycle(&mut self) -> DesktopWmResult<()> {
        let Some(cycle) = &self.cycle else {
            return Ok(());
        };
        let selected = cycle.ids.get(cycle.selected).copied();
        let mut ids = Vec::new();
        let skip_task = self
            .atoms
            .get(b"_NET_WM_STATE_SKIP_TASKBAR".as_slice())
            .map(|a| a.id());
        let skip_pager = self
            .atoms
            .get(b"_NET_WM_STATE_SKIP_PAGER".as_slice())
            .map(|a| a.id());
        for id in cycle.ids.clone() {
            if let Some(c) = self.clients.get(&id) {
                if c.accepts_focus
                    && !c.dock
                    && !c.desktop
                    && (self.cycle_preferences.hidden || !self.client_hidden(c))
                    && (self.cycle_preferences.all_workspaces
                        || c.workspace == ALL_WORKSPACES
                        || c.workspace == self.workspace)
                    && (!self.cycle_preferences.minimum
                        || c.relationship.modal
                        || !c
                            .states
                            .iter()
                            .any(|a| Some(*a) == skip_task || Some(*a) == skip_pager))
                    && self.modal_target(id)? == id
                {
                    ids.push(id);
                }
            }
        }
        if ids.is_empty() {
            return self.end_cycle(false);
        }
        if self.cycle.as_ref().is_some_and(|c| c.ids != ids) {
            let cycle = self.cycle.as_mut().unwrap();
            cycle.ids = ids;
            cycle.selected = selected
                .and_then(|id| cycle.ids.iter().position(|n| *n == id))
                .unwrap_or(cycle.selected.min(cycle.ids.len() - 1));
            cycle.thumbnail = None;
            self.update_cycle_preview()?;
            self.paint_cycle()?;
        }
        // Tab may have been released while preparing the preview, before the
        // active grab could receive Alt-up. Reconcile after queued input (Esc,
        // further Tab presses and window removals) has had a chance to run.
        if let Some(cycle) = &mut self.cycle {
            if std::mem::take(&mut cycle.check_initial_hold)
                && self.connection.query_window_pointer(self.root)?.modifiers & cycle.hold == 0
            {
                self.end_cycle(true)?;
            }
        }
        Ok(())
    }

    pub(super) fn cycle_expose(&mut self, window: u32) -> DesktopWmResult<bool> {
        if self.cycle.as_ref().is_some_and(|c| c.window.id() == window) {
            self.paint_cycle()?;
            return Ok(true);
        }
        if let Some(cycle) = &self.cycle {
            if let Some(preview) = &cycle.preview {
                if preview.contains(window) {
                    preview.repaint(&mut self.connection, window)?;
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub(super) fn cycle_input(&mut self, input: X11InputEvent) -> DesktopWmResult<bool> {
        let Some(cycle) = &self.cycle else {
            return Ok(false);
        };
        if input.kind == X11InputKind::KeyRelease {
            use crate::x11_keyboard::X11CoreModifierSlot as Slot;
            let modifiers = self.connection.modifier_mapping()?;
            let released_modifier = [
                Slot::Shift,
                Slot::Lock,
                Slot::Control,
                Slot::Mod1,
                Slot::Mod2,
                Slot::Mod3,
                Slot::Mod4,
                Slot::Mod5,
            ]
            .into_iter()
            .any(|slot| {
                slot.mask() & cycle.hold != 0 && modifiers.slot(slot).contains(&input.detail)
            });
            if released_modifier
                && self.connection.query_window_pointer(self.root)?.modifiers & cycle.hold == 0
            {
                self.end_cycle(true)?;
            }
            return Ok(true);
        }
        if input.kind == X11InputKind::KeyPress {
            let symbols = self
                .connection
                .keyboard_mapping()?
                .row(input.detail)?
                .to_vec();
            let hold = cycle.hold;
            if symbols.contains(&KEYSYM_ESCAPE)
                || self.control_matches(input, WmAction::Cancel, hold)
            {
                self.end_cycle(false)?;
            } else if symbols.contains(&KEYSYM_RETURN) || symbols.contains(&KEYSYM_SPACE) {
                self.end_cycle(true)?;
            } else if symbols.contains(&TAB) {
                self.step_cycle(input.state & SHIFT != 0)?;
            } else if symbols.contains(&HOME) || symbols.contains(&END) {
                let index = if symbols.contains(&HOME) {
                    0
                } else {
                    self.cycle.as_ref().unwrap().ids.len() - 1
                };
                self.select_cycle(index)?;
            } else {
                let reverse = self.keyboard_cycle_direction(input);
                if let Some(reverse) = reverse {
                    self.step_cycle(reverse)?;
                } else {
                    use crate::workspaces::WorkspaceDirection as D;
                    if symbols.contains(&KEYSYM_LEFT)
                        || symbols.contains(&KEYSYM_UP)
                        || self.control_matches(input, WmAction::Navigate(D::Left), hold)
                        || self.control_matches(input, WmAction::Navigate(D::Up), hold)
                    {
                        self.step_cycle(true)?;
                    } else if symbols.contains(&KEYSYM_RIGHT)
                        || symbols.contains(&KEYSYM_DOWN)
                        || self.control_matches(input, WmAction::Navigate(D::Right), hold)
                        || self.control_matches(input, WmAction::Navigate(D::Down), hold)
                    {
                        self.step_cycle(false)?;
                    }
                }
            }
            return Ok(true);
        }
        if matches!(input.kind, X11InputKind::ButtonPress | X11InputKind::Motion) {
            let inside = i64::from(input.root_x) >= cycle.bounds.x()
                && i64::from(input.root_x) < cycle.bounds.right()
                && i64::from(input.root_y) >= cycle.bounds.y()
                && i64::from(input.root_y) < cycle.bounds.bottom();
            let index = (i64::from(input.root_y) - cycle.bounds.y() - i64::from(cycle.header))
                / i64::from(cycle.row);
            let target = cycle.first.saturating_add(index.max(0) as usize);
            let visible = (cycle
                .bounds
                .height()
                .saturating_sub(cycle.header + cycle.footer)
                / cycle.row)
                .max(1) as usize;
            let in_list = inside
                && i64::from(input.root_x) < cycle.bounds.x() + i64::from(cycle.list_width())
                && i64::from(input.root_y) >= cycle.bounds.y() + i64::from(cycle.header)
                && index >= 0
                && (index as usize) < visible;
            if input.kind == X11InputKind::ButtonPress && [4, 5].contains(&input.detail) {
                self.step_cycle(input.detail == 4)?;
            } else if input.kind == X11InputKind::ButtonPress && !inside {
                self.end_cycle(false)?;
            } else if in_list && target < cycle.ids.len() {
                if cycle.selected != target {
                    self.select_cycle(target)?;
                }
                if input.kind == X11InputKind::ButtonPress && input.detail == PRIMARY_BUTTON {
                    self.end_cycle(true)?;
                }
            }
            return Ok(true);
        }
        Ok(true)
    }
}
