//! Task View belongs to the WM. Input, workspace changes and previews all
//! refer to the same live client set. Closing drops the grab and all images.
use super::*;
use crate::panel_navigation::{
    artwork::{self, SLATE, card},
    verano,
};
use crate::wm_actions::WmAction;
const LIGHT: RgbaPixel = RgbaPixel::new(241, 248, 255, 255);
const BLUE: RgbaPixel = RgbaPixel::new(35, 62, 90, 255);
const MAX_PIXELS: u64 = 16_777_216;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Task(u32),
    Desktop(u32),
    Add,
    Remove(u32),
}
struct Hit {
    area: PixelRect,
    target: Target,
}
fn hit(hits: &[Hit], x: i64, y: i64) -> Option<Target> {
    hits.iter()
        .rev()
        .find(|h| x >= h.area.x() && x < h.area.right() && y >= h.area.y() && y < h.area.bottom())
        .map(|h| h.target)
}

pub(super) struct Overview {
    pub(super) window: X11Window,
    gc: X11GraphicsContext,

    bounds: PixelRect,
    scale: ScaleFactor,
    images: BTreeMap<u32, CpuSurface>,
    hits: Vec<Hit>,
    pressed: Option<(Target, i64, i64)>,
    dragging: bool,
    hover: Option<Target>,
    first_task: usize,
    count: u32,
    current: u32,
    ids: Vec<(u32, u32)>,
    background: CpuSurface,
    frame: CpuSurface,
    color: String,
    dirty: bool,
}

impl Overview {
    fn upload(&self, conn: &mut X11Connection) -> DesktopWmResult<()> {
        conn.upload_surface(
            self.window,
            self.gc,
            &self.frame,
            X11ImagePosition { x: 0, y: 0 },
        )?;
        Ok(())
    }
    fn point(&self, input: X11InputEvent) -> (i64, i64) {
        (
            i64::from(input.root_x) - self.bounds.x(),
            i64::from(input.root_y) - self.bounds.y(),
        )
    }
}

impl DesktopWindowManager {
    pub fn set_overview_preferences(&mut self, path: std::path::PathBuf) {
        self.overview_preferences = Some(path);
    }
    fn view_clients(&self) -> Vec<(u32, u32)> {
        let skip = self
            .atoms
            .get(b"_NET_WM_STATE_SKIP_TASKBAR".as_slice())
            .map(|a| a.id());
        self.mapping_order
            .iter()
            .filter_map(|id| {
                let c = self.clients.get(id)?;
                (!c.desktop && !c.dock && !c.states.iter().any(|a| Some(*a) == skip))
                    .then_some((*id, c.workspace))
            })
            .collect()
    }
    pub(super) fn toggle_overview(&mut self) -> DesktopWmResult<()> {
        if self.overview.is_some() {
            self.dismiss_overview();
            return Ok(());
        }
        if self.drag.is_some() || self.cycle.is_some() || self.outputs.is_empty() {
            return Ok(());
        }
        self.close_layout_picker()?;
        self.close_window_menu()?;
        self.pending_focus = None;
        self.pending_raise = None;
        let pointer = self.connection.query_window_pointer(self.root)?;
        let output = self.output_for(rect(pointer.root_x.into(), pointer.root_y.into(), 1, 1));
        let bounds = self.area_for(&output);
        if bounds.width() < 220
            || bounds.height() < 180
            || u64::from(bounds.width()) * u64::from(bounds.height()) > MAX_PIXELS
        {
            return Ok(());
        }
        self.atom(b"_NET_WM_STATE_SKIP_TASKBAR")?;
        let ids = self.view_clients();
        let mut images = BTreeMap::new();
        let workspace = self.workspace;
        let mut budget = 8_388_608_u64;
        for &(id, _) in ids
            .iter()
            .rev()
            .filter(|(_, n)| *n == workspace || *n == ALL_WORKSPACES)
            .take(12)
        {
            let size = self.clients[&id].bounds;
            let pixels = u64::from(size.width()) * u64::from(size.height());
            if pixels <= budget {
                if let Some(image) = self.cycle_thumbnail(id, None) {
                    budget -= pixels;
                    images.insert(id, image);
                }
            }
        }
        let frame =
            artwork::landscape(PixelDimensions::new(bounds.width(), bounds.height())?, true)?;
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
        // The drag helper selects only release and motion. An overview also
        // needs the initial press. Both grabs expire when this window is destroyed.
        let start = (|| -> DesktopWmResult<()> {
            self.connection
                .set_title(window, &X11WindowTitle::new("Task View — Hexface".into())?)?;
            let request = self.connection.map_window(window)?;
            preview::complete_request(&mut self.connection, request)?;
            let time = X11FocusTime::current_time();
            for op in [
                X11NativeDesktopOperation::PointerGrab {
                    window,
                    owner_events: false,
                    events: (1 << 2) | (1 << 3) | (1 << 6),
                    confine_to: None,
                    time,
                },
                X11NativeDesktopOperation::KeyboardGrab {
                    window,
                    owner_events: false,
                    time,
                },
            ] {
                let result = self
                    .connection
                    .desktop_operation(X11DesktopOperation::Native(op))?;
                if !matches!(result,X11DesktopResult::Native(X11NativeDesktopResult::Grab(g)) if g.status==X11CoreGrabStatus::Success)
                {
                    return Err("Task View input is busy".into());
                }
            }
            Ok(())
        })();
        if let Err(e) = start {
            let _ = self.connection.free_graphics_context(gc);
            let _ = self.connection.destroy_window(window);
            return Err(e);
        }
        self.overview = Some(Overview {
            window,
            gc,

            bounds,
            scale: output.scale,
            images,
            hits: Vec::new(),
            pressed: None,
            dragging: false,
            hover: None,
            first_task: 0,
            count: self.workspace_count,
            current: self.workspace,
            ids,
            background: frame.clone(),
            frame,
            color: self
                .overview_preferences
                .as_ref()
                .and_then(|p| crate::desktop_shell::DesktopComponentPreferences::load(p).ok())
                .unwrap_or_default()
                .desktop_color,
            dirty: true,
        });
        Ok(())
    }
    pub(super) fn dismiss_overview(&mut self) {
        if let Some(v) = self.overview.take() {
            let _ = self.connection.free_graphics_context(v.gc);
            let _ = self.connection.destroy_window(v.window);
        }
    }
    pub(super) fn overview_expose(&mut self, window: u32) -> DesktopWmResult<bool> {
        if let Some(v) = &self.overview {
            if v.window.id() == window {
                if !v.dirty {
                    v.upload(&mut self.connection)?;
                }
                return Ok(true);
            }
        }
        Ok(false)
    }
    pub(super) fn refresh_overview(&mut self) -> DesktopWmResult<()> {
        let Some(mut v) = self.overview.take() else {
            return Ok(());
        };
        let result = (|| -> DesktopWmResult<bool> {
            let output = self.output_for(v.bounds);
            if v.bounds != self.area_for(&output) || v.scale != output.scale {
                return Ok(false);
            }
            let ids = self.view_clients();
            if v.count != self.workspace_count || v.current != self.workspace || v.ids != ids {
                v.images.retain(|id, _| self.clients.contains_key(id));
                v.first_task = 0;
                v.count = self.workspace_count;
                v.current = self.workspace;
                v.ids = ids;
                v.pressed = None;
                v.dragging = false;
                v.hover = None;
                v.dirty = true;
            }
            if v.dirty {
                self.paint_overview(&mut v)?;
                v.upload(&mut self.connection)?;
                v.dirty = false;
            }
            Ok(true)
        })();
        self.overview = Some(v);
        if !result? {
            self.dismiss_overview();
        }
        Ok(())
    }
    fn view_label(
        &mut self,
        v: &mut Overview,
        label: &str,
        area: PixelRect,
        size: u32,
        center: bool,
    ) -> DesktopWmResult<()> {
        let h = area.height();
        let w = area.width();
        let mut tile = CpuSurface::new(PixelDimensions::new(w, h)?, RgbaPixel::TRANSPARENT)?;
        let ratio = ScaleFactor::new(size.max(1), 13)?;
        let text: String = label
            .chars()
            .filter(|c| !c.is_control())
            .take((w * 15 / (size * 10).max(1)).max(1) as usize)
            .collect();
        if text.is_empty() {
            return Ok(());
        }
        self.popup_text_pixels(
            &mut tile,
            &text,
            ratio,
            1,
            i64::from(h.saturating_sub(size * 5 / 4) / 2),
            LIGHT,
        )?;
        let used = tile
            .pixels()
            .iter()
            .enumerate()
            .filter(|(_, p)| p.alpha != 0)
            .map(|(i, _)| i % w as usize)
            .max()
            .unwrap_or(0) as i64;
        let offset = if center { (i64::from(w) - used) / 2 } else { 0 };
        v.frame.blit(
            &tile,
            tile.dimensions().bounds(),
            area.x() + offset,
            area.y(),
        )?;
        Ok(())
    }
    fn view_names(&mut self) -> Vec<String> {
        let names = (|| -> DesktopWmResult<Vec<String>> {
            let prop = self.atom(b"_NET_DESKTOP_NAMES")?;
            let utf = self.atom(b"UTF8_STRING")?;
            let reply = self
                .connection
                .get_property(self.root, prop, Some(utf), 0, 4096, false)?;
            let Some(data) = reply.data else {
                return Ok(Vec::new());
            };
            Ok(data
                .encoded()
                .split(|c| *c == 0)
                .take(self.workspace_count as usize)
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect())
        })();
        names.unwrap_or_default()
    }
    fn paint_overview(&mut self, v: &mut Overview) -> DesktopWmResult<()> {
        let w = v.bounds.width();
        let h = v.bounds.height();
        if !v.hits.is_empty() {
            v.frame.clone_from(&v.background);
        }
        v.hits.clear();
        let font = (v.scale.snap_edge(18)? as u32)
            .min(w / 34)
            .min(h / 17)
            .max(8);
        // Size thumbnails in logical units, then cap the whole row to the
        // actual workarea. The same rectangles drive painting and hit tests.
        let gap = (v.scale.snap_edge(18)? as u32)
            .min(w / 24)
            .min(h / 18)
            .max(4);
        let total = v.count + u32::from(v.count < ACTIVE_WORKSPACE_LIMIT);
        let available = (w * 85 / 100).saturating_sub(gap * total.saturating_sub(1));
        let cw = (v.scale.snap_edge(220)? as u32)
            .min(available / total.max(1))
            .min(h / 2)
            .max(16);
        let ch = cw * 9 / 16;
        let sy = h - ch - font * 3;
        let r = (cw / 18).max(3) as f32;
        let names = self.view_names();
        let origin = (w - (cw + gap) * total + gap) / 2;
        for n in 0..total {
            let x = origin + (cw + gap) * n;
            let tile = rect(x.into(), sy.into(), cw, ch);
            let add = n == v.count;
            let target = if add { Target::Add } else { Target::Desktop(n) };
            let active = !add && (v.hover == Some(target) || n == v.current);
            v.hits.push(Hit { area: tile, target });
            let mut label = format!("Desktop {}", n + 1);
            if add {
                label = "New desktop".into();
                card(&mut v.frame, tile, None, BLUE, SLATE, 1.5, r)?;
                let d = ch / 7;
                let cx = x + cw / 2;
                let cy = sy + ch / 2;
                let t = (d / 5).max(2);
                for (a, b) in [(2 * d, t), (t, 2 * d)] {
                    v.frame
                        .fill_rect(rect((cx - a / 2).into(), (cy - b / 2).into(), a, b), LIGHT);
                }
            } else {
                if let Some(name) = names
                    .get(n as usize)
                    .filter(|s| !s.is_empty() && **s != format!("Workspace {}", n + 1))
                {
                    label = name.clone();
                }
                let image = artwork::wallpaper(PixelDimensions::new(cw, ch)?, &v.color)?;
                card(
                    &mut v.frame,
                    tile,
                    Some(&image),
                    BLUE,
                    if active {
                        verano::current().highlight()
                    } else {
                        SLATE
                    },
                    if active {
                        (cw as f32 / 60.).max(2.)
                    } else {
                        1.5
                    },
                    r,
                )?;
                if v.count > 1 {
                    let size = (font * 3 / 2).min(ch / 2);
                    let inset = (font / 6).max(1);
                    let close = rect(
                        (x + cw - size - inset).into(),
                        (sy + inset).into(),
                        size,
                        size,
                    );
                    let del = Target::Remove(n);
                    v.hits.push(Hit {
                        area: close,
                        target: del,
                    });
                    self.view_label(v, "×", close, font, true)?;
                }
            }
            self.view_label(
                v,
                &label,
                rect(x.into(), (sy + ch + 2).into(), cw, font * 2),
                font,
                true,
            )?;
        }
        let tasks: Vec<_> = v
            .ids
            .iter()
            .filter(|(_, ws)| *ws == v.current || *ws == ALL_WORKSPACES)
            .map(|(id, _)| *id)
            .collect();
        if tasks.is_empty() {
            self.view_label(
                v,
                "No open windows",
                rect(0, (sy / 2 - font).into(), w, font * 2),
                font,
                true,
            )?;
            return Ok(());
        }
        let cols = if tasks.len() <= 2 { tasks.len() } else { 3 } as u32;
        let rows = (tasks.len() as u32).div_ceil(cols).min(2);
        let slots = cols * rows;
        if v.first_task >= tasks.len() {
            v.first_task = 0;
        }
        let title = font * 2;
        let width = (w * 82 / 100 - (cols - 1) * gap) / cols;
        let height = ((sy - gap * 2) / rows).saturating_sub(title + gap).max(1);
        for (index, &id) in tasks
            .iter()
            .skip(v.first_task)
            .take(slots as usize)
            .enumerate()
        {
            let c = &self.clients[&id];
            let label = c.title.clone();
            let aspect = c.bounds.width() as f64 / c.bounds.height().max(1) as f64;
            let tw = width.min((height as f64 * aspect) as u32).max(1);
            let th = height.min((tw as f64 / aspect) as u32).max(1);
            let x = w * 9 / 100 + (index as u32 % cols) * (width + gap) + (width - tw) / 2;
            let y =
                gap + title + (index as u32 / cols) * (height + gap + title) + (height - th) / 2;
            let area = rect(x.into(), y.into(), tw, th);
            v.hits.push(Hit {
                area,
                target: Target::Task(id),
            });
            let mark = if v.pressed.is_some_and(|(t, _, _)| t == Target::Task(id)) {
                verano::current().highlight()
            } else {
                SLATE
            };
            card(&mut v.frame, area, v.images.get(&id), BLUE, mark, 1.5, r)?;
            self.view_label(
                v,
                &label,
                rect(x.into(), (y - title).into(), tw, title),
                font + 2,
                false,
            )?;
            if !v.images.contains_key(&id) {
                self.view_label(v, &label, area, font, true)?;
            }
        }
        Ok(())
    }
    fn edit_overview(&mut self, remove: Option<u32>) {
        if self
            .keyboard
            .workspace_job
            .as_ref()
            .is_some_and(|job| !job.is_finished())
        {
            return;
        }
        let Some(display) = self.display_name.clone() else {
            return;
        };
        let count = self.workspace_count;
        if remove.is_some_and(|n| n >= count || count < 2)
            || remove.is_none() && count >= ACTIVE_WORKSPACE_LIMIT
        {
            return;
        }
        self.keyboard.workspace_job = Some(std::thread::spawn(move || {
            let request = (|| -> crate::workspaces::WorkspaceResult<()> {
                let mut client = crate::workspaces::WorkspaceClient::connect_session(&display)?;
                let s = client.get()?;
                if s.settings.count != count {
                    return Err("Workspace list changed".into());
                }
                if let Some(n) = remove {
                    client.delete(s.revision, n)?;
                } else {
                    client.insert(s.revision, count, &format!("Desktop {}", count + 1))?;
                }
                Ok(())
            })();
            request.map_err(|e| e.to_string())
        }));
    }
    pub(super) fn overview_input(&mut self, input: X11InputEvent) -> DesktopWmResult<()> {
        let Some(v) = &mut self.overview else {
            return Ok(());
        };
        let (x, y) = v.point(input);
        let target = hit(&v.hits, x, y);
        if input.kind == X11InputKind::KeyPress {
            let mapping = self.connection.keyboard_mapping()?;
            let keys = mapping.row(input.detail)?;
            if keys.contains(&KEYSYM_ESCAPE) || keys.contains(&0xff09) {
                self.dismiss_overview();
            } else if keys.contains(&KEYSYM_LEFT) || keys.contains(&KEYSYM_RIGHT) {
                let n = if keys.contains(&KEYSYM_LEFT) {
                    v.current.saturating_sub(1)
                } else {
                    (v.current + 1).min(v.count - 1)
                };
                self.select_desktop(n)?;
            } else if keys.contains(&KEYSYM_RETURN) {
                self.dismiss_overview();
            }
            return Ok(());
        }
        if input.kind == X11InputKind::ButtonPress {
            match input.detail {
                PRIMARY_BUTTON => {
                    if let Some(t) = target {
                        v.pressed = Some((t, x, y));
                    } else {
                        self.dismiss_overview();
                    }
                }
                4 | 5 => {
                    let back = input.detail == 4;
                    if matches!(target, Some(Target::Task(_))) {
                        let count = v
                            .ids
                            .iter()
                            .filter(|(_, ws)| *ws == v.current || *ws == ALL_WORKSPACES)
                            .count();
                        if count > 6 {
                            v.first_task = if back {
                                v.first_task.saturating_sub(6)
                            } else {
                                (v.first_task + 6).min((count - 1) / 6 * 6)
                            };
                            v.dirty = true;
                        }
                    }
                }
                _ => self.dismiss_overview(),
            }
            return Ok(());
        }
        let Some((start, sx, sy)) = v.pressed else {
            return Ok(());
        };
        if input.kind == X11InputKind::Motion {
            if matches!(start, Target::Task(_)) && (x - sx).abs() + (y - sy).abs() > 5 {
                if !v.dragging || v.hover != target {
                    v.dirty = true
                }
                v.dragging = true;
                v.hover = target;
            }
            return Ok(());
        }
        if input.kind != X11InputKind::ButtonRelease || input.detail != PRIMARY_BUTTON {
            return Ok(());
        }
        v.pressed = None;
        v.hover = None;
        v.dirty = true;
        let dragged = std::mem::take(&mut v.dragging);
        if let (Target::Task(id), Some(Target::Desktop(n))) = (start, target) {
            if n != self.workspace && self.action_allowed(id, WmAction::Desktop(n, true)) {
                self.move_desktop(id, n)?;
            }
            return Ok(());
        }
        if dragged || target != Some(start) {
            return Ok(());
        }
        match start {
            Target::Task(id) => {
                self.dismiss_overview();
                if self.clients.contains_key(&id) {
                    self.activate(id, input.time_ms)?;
                }
            }
            Target::Desktop(n) => {
                self.dismiss_overview();
                self.select_desktop(n)?;
            }
            Target::Add => self.edit_overview(None),
            Target::Remove(n) => self.edit_overview(Some(n)),
        }
        Ok(())
    }
}
