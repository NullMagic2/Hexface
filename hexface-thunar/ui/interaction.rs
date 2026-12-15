//! Pointer state belongs to a window. A drag never doubles as a click.
use super::*;
use hexface_thunar::view::{Click, Options, Selection};
use scene::button;
use std::time::Duration;

type Point = [f64; 2];

#[derive(Clone, PartialEq)]
pub(super) struct Item {
    side: usize,
    path: PathBuf,
    identity: Option<(u64, u64)>,
}
struct Band {
    side: usize,
    origin: Point,
    column: usize,
    top: usize,
    prior: Selection,
    additive: bool,
    moved: bool,
}
enum Capture {
    Band(Band),
    Thumb(usize, bool, Rail, f64),
    Header(Field, Point),
    Width(Field, f64, u32, u32, bool),
    Preview(f64, u32),
    Side(f64, u32, Option<u32>),
}
pub(super) struct Input {
    pub options: Options,
    pub cancelled: bool,
    pub retarget: bool,
    pub mods: u32,
    pub(super) last: Option<(Item, Instant, Point)>,
    hover: Option<(Item, Instant)>,
    capture: Option<Capture>,
    tick: Instant,
}
impl Input {
    pub fn new(prefs: &Path) -> Self {
        Self {
            options: Options::load(prefs),
            cancelled: false,
            retarget: false,
            mods: 0,
            last: None,
            hover: None,
            capture: None,
            tick: Instant::now(),
        }
    }
}

fn inside([x, y, w, h]: [u32; 4], [a, b]: Point) -> bool {
    a >= x as f64 && a < (x + w) as f64 && b >= y as f64 && b < (y + h) as f64
}
impl View {
    pub(super) fn side_at(&self, point: Point) -> Option<usize> {
        let point = if self.settings.rtl {
            [self.size[0] as f64 - point[0], point[1]]
        } else {
            point
        };
        (0..=usize::from(self.other.is_some())).find(|&i| inside(self.ports[i].bounds, point))
    }
    pub(super) fn reload_options(&mut self) {
        if matches!(self.input.capture, Some(Capture::Preview(..))) {
            return;
        }
        let next = Options::load(&self.prefs);
        if next != self.input.options {
            self.input.options = next;
            self.input.last = None;
            self.input.hover = None;
            self.dirty = true;
        }
    }

    pub(super) fn insert_folder_tab(&mut self, tab: Tab) {
        let at = self.work.active + 1;
        self.work.tabs.insert(at, tab);
        if self.input.options.activate_tab {
            self.work.active = at;
        }
    }

    pub(super) fn middle_click(&mut self, index: usize, mods: u32) {
        self.input.last = None;
        self.input.hover = None;
        if self.menu.is_some() || self.files.showing() || self.drag.is_some() {
            return;
        }
        self.reload_options();
        let Some(c) = self.controls.get(index) else {
            return;
        };
        let window = self.input.options.middle_tab == (mods & 4 != 0);
        match c.cmd.clone() {
            Cmd::Notebook(s, i, _)
                if self.input.options.close_middle
                    && self.book(s).is_some_and(|b| b.tabs.len() > 1)
                    && !c.name.contains("tabs-") =>
            {
                self.handle(Cmd::Notebook(s, i, TabAction::Close), 0)
            }
            Cmd::NewAt(s) => self.handle(Cmd::NewAt(s), 0),
            Cmd::Open(path) => self.handle(Cmd::OpenTab(path, window), 0),
            Cmd::Pick(side, i) => {
                let Some(pane) = self.book(side).map(|b| b.pane()) else {
                    return;
                };
                let Some(&row) = pane.order.get(i) else {
                    return;
                };
                if !pane.rows()[row].directory {
                    return;
                }
                let Some(item) = self.item(side, i) else {
                    return;
                };
                let remote = pane.remote().is_some();
                let previous = self.focus_side;
                self.focus_book(side);
                if remote {
                    let created = Pane::new(
                        self.home.clone(),
                        self.work.pane().hidden,
                        self.prefs.clone(),
                    )
                    .and_then(|mut p| {
                        p.route(Route::Network(display(item.path.as_os_str()), false))?;
                        Ok(Tab::single(p))
                    });
                    match created {
                        Ok(tab) if window => self.spawn = Some(tab),
                        Ok(tab) => self.insert_folder_tab(tab),
                        Err(e) => self.work.pane_mut().message = e.to_string(),
                    }
                    self.dirty = true;
                } else {
                    self.handle(Cmd::OpenTab(item.path, window), 0);
                }
                if window || !self.input.options.activate_tab {
                    self.focus_book(previous)
                }
            }
            _ => (),
        }
    }
    pub(super) fn configure_view(&mut self, c: Cmd) -> io::Result<()> {
        let property = match c {
            Cmd::Preview => "/preview-pane",
            Cmd::Hover => "/hover-select",
            Cmd::MiddleTab => "/misc-middle-click-in-tab",
            Cmd::CloseMiddle => "/misc-tab-close-middle-click",
            Cmd::ActivateTab => "/misc-switch-to-new-tab",
            Cmd::Binary => "/misc-file-size-binary",
            _ => "/click-mode",
        };
        if self.settings.locked(property) {
            return Err(io::Error::other("Preference locked"));
        }
        let mut next = Options::load(&self.prefs);
        match c {
            Cmd::Preview => next.preview = !next.preview,
            Cmd::Hover => next.hover = !next.hover,
            Cmd::MiddleTab => next.middle_tab = !next.middle_tab,
            Cmd::CloseMiddle => next.close_middle = !next.close_middle,
            Cmd::ActivateTab => next.activate_tab = !next.activate_tab,
            Cmd::Binary => next.binary = !next.binary,
            Cmd::ClickMode => {
                next.click = match next.click {
                    Click::Single => Click::Double,
                    Click::Double => Click::Browse,
                    Click::Browse => Click::Single,
                }
            }
            _ => return Ok(()),
        }
        next.save(&self.prefs)?;
        self.input.options = next;
        self.input.last = None;
        self.input.hover = None;
        Ok(())
    }
    pub(super) fn scroll_by(&mut self, side: usize, horiz: bool, delta: isize, page: bool) {
        let v = self.ports[side];
        let Some(work) = self.book_mut(side) else {
            return;
        };
        let p = work.pane_mut();
        let old = (p.top, p.left);
        if horiz && !v.compact {
            let step = if page { v.bounds[2].max(1) } else { 48 };
            p.left = p
                .left
                .saturating_add_signed(step as i32 * delta as i32)
                .min(v.left_max)
        } else {
            p.top = v.step(p.top, delta * if page { v.page() as isize } else { 1 });
        }
        p.reveal_focus = false;
        if old != (p.top, p.left) {
            self.input.hover = None;
            self.dirty = true;
        }
    }
    pub(super) fn move_cursor(&mut self, key: &str, ctrl: bool, shift: bool) {
        let v = self.ports[self.focus_side];
        let p = self.work.pane_mut();
        if p.order.is_empty() {
            return;
        }
        let last = p.order.len() - 1;
        let i = match p.focus() {
            None if matches!(key, "Down" | "Up" | "Left" | "Right") => p.top.min(last),
            pos => v.movement(key, pos.unwrap_or(p.top), last),
        };
        if ctrl && !shift {
            p.selection.focus = Some(p.rows()[p.order[i]].name.clone())
        } else {
            p.pick(i, shift, ctrl)
        }
        p.reveal_focus = true;
        self.input.hover = None;
        self.dirty = true;
    }
    fn item(&self, side: usize, i: usize) -> Option<Item> {
        let p = self.book(side)?.pane();
        let e = p.rows().get(*p.order.get(i)?)?;
        Some(Item {
            side,
            path: p
                .remote()
                .and_then(|f| f.entries.get(p.order[i]))
                .map_or_else(|| p.path.join(&e.name), |entry| entry.uri.clone().into()),
            identity: e.identity,
        })
    }
    pub(super) fn click_file(&mut self, i: usize, mods: u32) -> io::Result<()> {
        let Some(item) = self.item(self.focus_side, i) else {
            return Ok(());
        };
        let last = self
            .input
            .last
            .take()
            .filter(|(_, t, _)| t.elapsed() < Duration::from_millis(450));
        let single = self.input.options.click == Click::Single;
        let p = self.work.pane_mut();
        if mods & 13 != 0 || self.multi {
            p.pick(i, mods & 1 != 0, mods & 4 != 0 || self.multi);
            return Ok(());
        }
        if p.pending() {
            return Ok(());
        }
        // A quick second release can land on a different file after navigation.
        // Ignore it only within the original double-click radius.
        if single
            && last.as_ref().is_some_and(|(_, _, [x, y])| {
                (self.drag_point[0] - x).hypot(self.drag_point[1] - y) < 6.
            })
        {
            return Ok(());
        }
        let double = last.is_some_and(|(old, _, _)| old == item);
        let dir = p.rows()[p.order[i]].directory;
        p.pick(i, false, false);
        if single {
            self.input.last = Some((item.clone(), Instant::now(), self.drag_point));
        }
        if !double && self.input.options.click == Click::Double {
            self.input.last = Some((item, Instant::now(), self.drag_point));
        } else if dir || p.query.is_some() {
            p.activate(i, false)?;
        } else if self.input.options.click == Click::Single || double {
            self.operation(Op::Open(false))?;
        } else {
            self.input.last = Some((item, Instant::now(), self.drag_point));
        }
        Ok(())
    }
    pub(super) fn begin_pointer(&mut self, i: usize, pt: Point, mods: u32) -> bool {
        self.input.cancelled = false;
        self.input.mods = mods;
        self.input.hover = None;
        let Some(c) = self.controls.get(i) else {
            return false;
        };
        let cmd = c.cmd.clone();
        if !matches!(cmd, Cmd::Pick(..)) {
            self.input.last = None;
        }
        let capture = match cmd {
            Cmd::Scroll(s, h, 0, r) => Capture::Thumb(s, h, r, pt[usize::from(!h)]),
            Cmd::Resize(s, f) => {
                self.focus_book(s);
                let Some((_, width)) = self
                    .work
                    .pane()
                    .layout
                    .columns
                    .iter()
                    .find(|(field, _)| *field == f)
                else {
                    return true;
                };
                let layout = &self.work.pane().layout;
                let rendered = if f == Field::Name && !layout.fixed_name {
                    let total = layout.columns.iter().map(|v| v.1).sum::<u32>()
                        + if self.work.pane().query.is_some() {
                            230
                        } else {
                            0
                        };
                    *width + self.ports[s].bounds[2].saturating_sub(total)
                } else {
                    *width
                };
                Capture::Width(f, pt[0], rendered, *width, layout.fixed_name)
            }
            Cmd::Sort(f) => Capture::Header(f, pt),
            Cmd::SideResize => Capture::Side(pt[0], self.split_bounds[0], self.sidebar_width),
            Cmd::PreviewResize if !self.enabled(&cmd) => return true,
            Cmd::PreviewResize => Capture::Preview(pt[0], self.input.options.width),
            Cmd::Blank(s) => {
                self.focus_book(s);
                let p = self.work.pane();
                Capture::Band(Band {
                    side: s,
                    origin: pt,
                    column: self.column_at(s, pt),
                    top: p.top,
                    prior: p.selection.clone(),
                    additive: mods & 5 != 0,
                    moved: false,
                })
            }
            _ => return false,
        };
        self.input.capture = Some(capture);
        true
    }
    pub(super) fn pointer_motion(&mut self, point: Point) -> bool {
        if let Some(state) = &mut self.menu {
            if let Some(index) = self
                .controls
                .iter()
                .rev()
                .find(|c| c.popup && inside(c.bounds, point))
                .and_then(|c| c.menu_index)
                && state.cursor != index
            {
                state.cursor = index;
                self.dirty = true;
            }
            return true;
        }
        if let Some(mut capture) = self.input.capture.take() {
            self.update_capture(&mut capture, point);
            self.input.capture = Some(capture);
            return true;
        }
        if self.input.options.hover
            && self.drag.is_none()
            && self.gesture.is_none()
            && self.menu.is_none()
            && self.editor.is_none()
        {
            let hit = self
                .point_item(point)
                .and_then(|(side, i)| self.item(side, i));
            if hit.as_ref() != self.input.hover.as_ref().map(|(it, _)| it) {
                self.input.hover = hit.map(|it| (it, Instant::now()))
            }
        }
        false
    }
    fn point_item(&self, pt: Point) -> Option<(usize, usize)> {
        self.controls.iter().rev().find_map(|c| match c.cmd {
            Cmd::Pick(s, i) if inside(c.bounds, pt) => Some((s, i)),
            _ => None,
        })
    }
    fn update_capture(&mut self, capture: &mut Capture, point: Point) {
        let dx = if self.settings.rtl { -1.0 } else { 1.0 };
        match capture {
            Capture::Thumb(s, h, r, start) => {
                let pos = r.drag((point[usize::from(!*h)] - *start) * if *h { dx } else { 1. });
                let v = self.ports[*s];
                if let Some(book) = self.book_mut(*s) {
                    let p = book.pane_mut();
                    if *h && !v.compact {
                        p.left = (pos as u32).min(v.left_max)
                    } else {
                        p.top = pos.min(v.max) * v.stride();
                    }
                    p.reveal_focus = false;
                }
            }
            Capture::Width(f, start, old, ..) => {
                if *f == Field::Name {
                    self.work.pane_mut().layout.fixed_name = true;
                }
                if let Some((_, w)) = self
                    .work
                    .pane_mut()
                    .layout
                    .columns
                    .iter_mut()
                    .find(|(g, _)| g == f)
                {
                    *w = (*old as f64 + (point[0] - *start) * dx).clamp(64., 4096.) as u32
                }
            }
            Capture::Side(start, width, _) => {
                self.sidebar_width =
                    Some((*width as f64 + (point[0] - *start) * dx).clamp(95., 640.) as u32)
            }
            Capture::Preview(start, old) => {
                self.input.options.width =
                    (*old as f64 + (*start - point[0]) * dx).clamp(110., 560.) as u32
            }
            Capture::Header(..) => {}
            Capture::Band(b) => {
                if !b.moved && (b.origin[0] - point[0]).hypot(b.origin[1] - point[1]) < 4. {
                    return;
                }
                b.moved = true;
                self.update_band(b, point)
            }
        }
        self.dirty = true;
    }
    // Compact columns have different widths. Remember the column under
    // the anchor at press time even when scrolling exposes a different set.
    fn column_at(&self, side: usize, pt: Point) -> usize {
        let v = self.ports[side];
        let [x, _, w, _] = v.bounds;
        let dx = if self.settings.rtl {
            self.size[0] as f64 - pt[0]
        } else {
            pt[0]
        };
        if v.compact {
            let top = self.book(side).map_or(0, |b| b.pane().top);
            for c in &self.controls {
                if let Cmd::Pick(s, i) = c.cmd
                    && s == side
                    && i >= top
                    && (i - top) % v.rows == 0
                {
                    let [left, _, width, _] = c.bounds;
                    if if self.settings.rtl {
                        pt[0] >= left as f64
                    } else {
                        pt[0] < (left + width) as f64
                    } {
                        return (i - top) / v.rows;
                    }
                }
            }
            return v.cols.saturating_sub(1);
        }
        (((dx - x as f64).max(0.) * v.cols as f64 / w.max(1) as f64) as usize)
            .min(v.cols.saturating_sub(1))
    }
    fn update_band(&mut self, b: &Band, point: Point) {
        let v = self.ports[b.side];
        if v.rows == 0 || v.cols == 0 {
            return;
        }
        let [_, y, _, h] = v.bounds.map(f64::from);
        let end = self.column_at(b.side, point);
        let p = self.work.pane_mut();
        let cell_h = f64::from(p.layout.cell_size().1).min(h).max(1.);
        let indices = |pt: Point, dx: usize, top: usize| {
            let dy = (((pt[1] - y).clamp(0., h - 0.01) / cell_h) as usize).min(v.rows - 1);
            if v.compact {
                (dy, dx + top / v.rows)
            } else {
                (dx, dy + top / v.cols)
            }
        };
        let (a, r) = indices(b.origin, b.column, b.top);
        let (z, t) = indices(point, end, p.top);
        let mut selection = if b.additive {
            b.prior.clone()
        } else {
            Selection::default()
        };
        for row in r.min(t)..=r.max(t) {
            for col in a.min(z)..=a.max(z) {
                let Some(&idx) = p.order.get(row * v.stride() + col) else {
                    continue;
                };
                let name = &p.rows()[idx].name;
                selection.names.insert(name.clone());
                selection.focus = Some(name.clone());
                if selection.anchor.is_none() {
                    selection.anchor = Some(name.clone())
                }
            }
        }
        p.selection = selection;
    }
    pub(super) fn end_pointer(&mut self) -> bool {
        self.input.hover = None;
        if std::mem::take(&mut self.input.cancelled) {
            return true;
        }
        let Some(capture) = self.input.capture.take() else {
            return false;
        };
        self.dirty = true;
        let res = match capture {
            Capture::Thumb(..) => return true,
            Capture::Side(..) => SidebarPrefs::resize(&self.prefs, self.sidebar_width),
            Capture::Band(b) => return b.moved,
            Capture::Preview(_, old) => {
                let mut current = Options::load(&self.prefs);
                current.width = self.input.options.width;
                let result = current.save(&self.prefs);
                if result.is_err() {
                    self.input.options.width = old
                }
                result
            }
            Capture::Width(..) => self.work.pane_mut().save_view(),
            Capture::Header(f, start) => {
                if (self.drag_point[0] - start[0]).abs() < 5. {
                    return false;
                }
                let Some(to) = self.controls.iter().find_map(|c| match c.cmd {
                    Cmd::Sort(to) if inside(c.bounds, self.drag_point) => Some(to),
                    _ => None,
                }) else {
                    return true;
                };
                let p = self.work.pane_mut();
                let cols = &mut p.layout.columns;
                if let (Some(i), Some(j)) = (
                    cols.iter().position(|a| a.0 == f),
                    cols.iter().position(|a| a.0 == to),
                ) {
                    let field = cols.remove(i);
                    cols.insert(j, field);
                }
                p.save_view()
            }
        };
        if let Err(e) = res {
            self.work.pane_mut().message = e.to_string()
        }
        true
    }
    pub(super) fn cancel_pointer(&mut self) -> bool {
        self.input.hover = None;
        let Some(capture) = self.input.capture.take() else {
            return false;
        };
        match capture {
            Capture::Band(b) => {
                let p = self.work.pane_mut();
                p.selection = b.prior;
                p.top = b.top;
            }
            Capture::Width(f, _, _, old, fixed) => {
                self.work.pane_mut().layout.fixed_name = fixed;
                if let Some((_, w)) = self
                    .work
                    .pane_mut()
                    .layout
                    .columns
                    .iter_mut()
                    .find(|(g, _)| *g == f)
                {
                    *w = old
                }
            }
            Capture::Side(_, _, old) => self.sidebar_width = old,
            Capture::Preview(_, old) => self.input.options.width = old,
            _ => (),
        }
        self.input.cancelled = true;
        self.dirty = true;
        true
    }
    pub(super) fn leave_item(&mut self) {
        self.input.hover = None;
    }
    pub(super) fn input_tick(&mut self) {
        if self
            .input
            .hover
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() >= Duration::from_millis(420))
        {
            if let Some((expected, _)) = self.input.hover.take()
                && let Some((s, i)) = self.point_item(self.drag_point)
                && self.item(s, i) == Some(expected)
                && self.menu.is_none()
                && self.editor.is_none()
                && !self.files.showing()
            {
                self.focus_book(s);
                self.work.pane_mut().pick(i, false, false);
                self.dirty = true;
            }
        }
        if self.input.tick.elapsed() < Duration::from_millis(90) {
            return;
        }
        self.input.tick = Instant::now();
        let band = matches!(&self.input.capture,Some(Capture::Band(b)) if b.moved);
        if !band && !self.is_dragging() {
            return;
        }
        let pt = self.drag_point;
        if let Some(side) = self.side_at(pt) {
            let v = self.ports[side];
            let axis = usize::from(!v.compact);
            let pos = if axis == 0 && self.settings.rtl {
                self.size[0] as f64 - pt[0]
            } else {
                pt[axis]
            } - v.bounds[axis] as f64;
            let len = v.bounds[axis + 2] as f64;
            let d = if pos < 20. {
                -1
            } else if pos > len - 20. {
                1
            } else {
                return;
            };
            self.scroll_by(side, false, d, false);
            if band {
                self.pointer_motion(pt);
            } else {
                // Re-evaluate after scrolling replaces the old hit targets.
                self.input.retarget = self.dirty;
            }
        }
    }
    pub(super) fn decorate_input(&self, out: &mut Vec<Control>) {
        if let Some(Capture::Band(b)) = &self.input.capture
            && b.moved
        {
            let v = self.ports[b.side];
            let [x, y, w, h] = v.bounds;
            let mut origin = b.origin;
            let mut target = self.drag_point;
            if self.settings.rtl {
                origin[0] = self.size[0] as f64 - origin[0];
                target[0] = self.size[0] as f64 - target[0];
            }
            let axis = usize::from(!v.compact);
            let delta = b.top as f64 - self.work.pane().top as f64;
            let stride = if v.compact {
                w as f64 / v.cols.max(1) as f64
            } else {
                f64::from(self.work.pane().layout.cell_size().1)
            };
            origin[axis] += delta * stride / v.stride() as f64;
            let [a, c] = origin.map(|x| x.max(0.) as u32);
            let [d, e] = target.map(|x| x.max(0.) as u32);
            let left = a.min(d).clamp(x, x + w);
            let top = c.min(e).clamp(y, y + h);
            let right = a.max(d).clamp(x, x + w);
            let bottom = c.max(e).clamp(y, y + h);
            for (n, bounds) in [
                [left, top, right - left, 1],
                [left, bottom, right - left, 1],
                [left, top, 1, bottom - top],
                [right, top, 1, bottom - top],
            ]
            .into_iter()
            .enumerate()
            {
                if bounds[2] == 0 || bounds[3] == 0 {
                    continue;
                }
                let mut line = button(&format!("rubber-{n}"), "", Cmd::None, false);
                line.bounds = bounds;
                out.push(line)
            }
        }
    }
}
