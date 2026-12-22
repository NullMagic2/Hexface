//! One internal drag session per window. Never infer a drop from selection alone.
use super::*;
use hexface_thunar::{
    exchange::{Destination, Hover, negotiate},
    jobs::Target,
};
pub(super) struct Drag {
    start: [f64; 2],
    items: Vec<Target>,
    over: Option<(usize, Destination)>,
    tree: bool,
    timer: Hover,
    moved: bool,
}
impl View {
    fn entry(&self, side: usize, i: usize) -> Option<(&Pane, &hexface_thunar::Entry)> {
        let p = self.book(side)?.pane();
        Some((p, p.rows().get(*p.order.get(i)?)?))
    }
    pub(super) fn bookmark_path(&self, c: &Control) -> Option<PathBuf> {
        let i: usize = c.name.strip_prefix("place-")?.parse().ok()?;
        if self.side != 1 || !matches!(c.cmd, Cmd::Open(_)) {
            return None;
        }
        Some(self.marks.get(self.places.get(i)?.bookmark?)?.path.clone())
    }
    pub(super) fn begin_drag(&mut self, i: usize, point: [f64; 2], mods: u32) {
        self.drag = None;
        self.gesture = None;
        self.drag_point = point;
        if self.begin_pointer(i, point, mods) {
            return;
        }
        if let Some(c) = self.controls.get(i) {
            if let Some(path) = self.bookmark_path(c) {
                self.gesture = Some(Gesture::Mark {
                    start: point,
                    path,
                    marks: self.marks.clone(),
                });
                return;
            }
            match &c.cmd {
                Cmd::File(source @ (Op::Row(_) | Op::Candidate(_))) => {
                    self.gesture = Some(Gesture::Rename {
                        source: *source,
                        start: point,
                    })
                }
                Cmd::Divider => self.gesture = Some(Gesture::Divider),
                Cmd::Notebook(side, index, TabAction::Select) => {
                    self.gesture = Some(Gesture::Tab {
                        start: point,
                        side: *side,
                        index: *index,
                    })
                }
                Cmd::EditPoint | Cmd::Start(Edit::Location | Edit::Search)
                    if c.kind == native::Kind::Editor =>
                {
                    // Start on press so a first drag works before the editor is repainted.
                    let bounds = c.bounds;
                    let activate = matches!(c.cmd, Cmd::Start(_));
                    if activate {
                        self.handle(c.cmd.clone(), mods);
                    }
                    if let Some(ed) = &mut self.editor {
                        let pos = ed.offset(point[0], bounds, &self.field);
                        let shift = mods & 1 != 0;
                        let start = if shift {
                            ed.anchor.unwrap_or(ed.caret)
                        } else {
                            pos
                        };
                        // Preserve select-all on the first plain click.
                        if !activate || shift {
                            ed.caret = pos;
                            ed.anchor = shift.then_some(start);
                        }
                        self.gesture = Some(Gesture::Text {
                            start,
                            origin: point[0],
                            bounds,
                            moved: false,
                        });
                        self.dirty = true;
                    }
                    return;
                }
                Cmd::Open(path) if c.name.starts_with("crumb-") => {
                    if let Ok(target) = Target::new(path) {
                        self.drag = Some(Drag {
                            start: point,
                            items: vec![target],
                            over: None,
                            tree: false,
                            timer: Hover::default(),
                            moved: false,
                        });
                    }
                }
                _ => (),
            }
        }
        let Some(Cmd::Pick(side, n)) = self.controls.get(i).map(|c| &c.cmd) else {
            return;
        };
        let Some((pane, e)) = self.entry(*side, *n) else {
            return;
        };
        if pane.remote().is_some() {
            return;
        }
        let items = if pane.selection.names.contains(&e.name) {
            let Ok((ts, _)) = Self::capture_pane(pane, false) else {
                return;
            };
            ts
        } else {
            let Ok(t) = Target::new(&pane.path.join(&e.name)) else {
                return;
            };
            if e.identity != Some((t.stamp.dev, t.stamp.ino)) {
                return;
            }
            vec![t]
        };
        self.drag = Some(Drag {
            start: point,
            items,
            over: None,
            tree: false,
            timer: Hover::default(),
            moved: false,
        });
    }
    fn hit(&self, point: [f64; 2]) -> Option<(usize, PathBuf, bool, bool)> {
        let [px, py] = point;
        for c in &self.controls {
            let [x, y, w, h] = c.bounds.map(f64::from);
            if px < x || py < y || px >= x + w || py >= y + h {
                continue;
            }
            return match &c.cmd {
                Cmd::Pick(side, n) => {
                    let (pane, e) = self.entry(*side, *n)?;
                    if pane.remote().is_some() {
                        return None;
                    }
                    Some((
                        *side,
                        if e.directory {
                            pane.path.join(&e.name)
                        } else {
                            pane.path.clone()
                        },
                        e.directory,
                        false,
                    ))
                }
                Cmd::Sidebar(sidebar::Command::Device(v, files::storage::Action::Open(_)))
                    if !v.readonly && v.matches(&self.files.storage.volumes) =>
                {
                    Some((self.focus_side, v.mounted().ok()?.to_owned(), false, false))
                }
                Cmd::Sidebar(sidebar::Command::Tree(p)) | Cmd::Branch(p) => {
                    Some((self.focus_side, p.clone(), true, true))
                }
                Cmd::Open(p) => Some((self.focus_side, p.clone(), true, false)),
                Cmd::Blank(side) | Cmd::Focus(side)
                    if self.book(*side)?.pane().trash().is_none()
                        && self.book(*side)?.pane().remote().is_none() =>
                {
                    Some((*side, self.book(*side)?.pane().path.clone(), false, false))
                }
                _ => None,
            };
        }
        // Empty space below the last visible row is part of its pane.
        for c in &self.controls {
            if let Cmd::Focus(side) = c.cmd
                && self.book(side)?.pane().trash().is_none()
                && self.book(side)?.pane().remote().is_none()
            {
                let [x, y, w, _] = c.bounds.map(f64::from);
                if px >= x
                    && px < x + w
                    && py > y
                    && py < f64::from(self.size[1].saturating_sub(32))
                {
                    return Some((side, self.book(side)?.pane().path.clone(), false, false));
                }
            }
        }
        None
    }
    pub(super) fn motion(&mut self, point: [f64; 2]) {
        self.drag_point = point;
        if self.pointer_motion(point) {
            return;
        }
        match self.gesture {
            Some(Gesture::Tab { .. }) => {
                self.dirty = true;
                return;
            }
            Some(Gesture::Divider) => {
                self.resize_split(point[0]);
                return;
            }
            Some(Gesture::Text {
                start,
                origin,
                bounds,
                ref mut moved,
            }) => {
                if let Some(ed) = &mut self.editor
                    && (*moved || (point[0] - origin).abs() >= 2.0)
                {
                    *moved = true;
                    ed.anchor = Some(start);
                    ed.caret = ed.offset(point[0], bounds, &self.field);
                    self.dirty = true;
                }
                return;
            }
            _ => (),
        }
        let Some(d) = self.drag.as_ref() else { return };
        if !d.moved && (d.start[0] - point[0]).hypot(d.start[1] - point[1]) < 6. {
            return;
        }
        self.input.last = None;
        let hit = self.hit(point);
        let Some(d) = self.drag.as_mut() else { return };
        d.tree = hit.as_ref().is_some_and(|row| row.3);
        let next = hit.and_then(|(side, path, spring, _)| {
            let dest = Destination::new(&path).ok()?;
            dest.check(&d.items).ok()?;
            Some((side, dest, spring))
        });
        d.moved = true;
        d.timer.enter(
            next.as_ref().filter(|v| v.2).map(|v| v.1.path.as_path()),
            Instant::now(),
        );
        d.over = next.map(|(s, t, _)| (s, t));
        self.dirty = true;
    }
    pub(super) fn spring(&mut self) {
        let Some(d) = &mut self.drag else { return };
        if let Some(path) = d.timer.ready(Instant::now()) {
            if d.tree {
                if self.side == 2
                    && self.tree.rows().iter().any(|r| r.0 == path)
                    && d.over
                        .as_ref()
                        .is_some_and(|(_, dest)| dest.check(&d.items).is_ok())
                {
                    if let Err(e) = self.tree.expand(path) {
                        self.work.pane_mut().message = e.to_string();
                    }
                    self.dirty = true;
                }
                return;
            }
            if let Some((side, dest)) = &d.over {
                let book = if *side == self.focus_side {
                    Some(&mut self.work)
                } else {
                    self.other.as_mut()
                };
                if let Some(p) = book.map(Workspace::pane_mut) {
                    if path != p.path && dest.check(&d.items).is_ok() {
                        if let Err(e) = p.route(Route::Open(path)) {
                            p.message = e.to_string()
                        }
                        self.dirty = true
                    }
                }
            }
        }
    }
    pub(super) fn is_dragging(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.moved)
    }
    pub(super) fn release_drag(&mut self, mods: u32) -> bool {
        if self.end_pointer() {
            return true;
        }
        if let Some(g) = self.gesture.take() {
            return self.release_gesture(g);
        }
        let Some(d) = self.drag.take().filter(|d| d.moved) else {
            return false;
        };
        self.dirty = true;
        if let Some((_, dest)) = d.over {
            if let Err(e) = self.files.drop_files(d.items, dest, negotiate(mods)) {
                self.work.pane_mut().message = e.to_string()
            }
        }
        true
    }
    pub(super) fn decorate_files(&self, out: &mut Vec<Control>) {
        let over = self.drag.as_ref().and_then(|d| d.over.as_ref());
        let cut = self.files.owned.as_ref().filter(|v| v.0.cut);
        if cut.is_none() && !self.is_dragging() {
            return;
        }
        if let Some(d) = self.drag.as_ref().filter(|d| d.moved) {
            let action = if over.is_none() {
                "Cannot drop"
            } else {
                use hexface_thunar::exchange::DropAction::*;
                match negotiate(self.input.mods) {
                    Move => "Move",
                    Copy => "Copy",
                    Link => "Link",
                    Ask => "Copy / Move / Link",
                }
            };
            let mut badge = scene::button(
                "drag-badge",
                &format!("{} · {action}", d.items.len()),
                Cmd::None,
                true,
            );
            let [w, h] = self.size;
            let (width, height) = (w.min(230), h.min(32));
            let [px, py] = self.drag_point.map(|v| v.max(0.) as u32);
            let x = px.saturating_add(16).min(w - width);
            let y = if py + height + 18 < h {
                py + 18
            } else {
                py.saturating_sub(height + 8).min(h - height)
            };
            badge.bounds = [
                if self.settings.rtl { w - width - x } else { x },
                y,
                width,
                height,
            ];
            badge.inline_icon = Some(if d.items.first().is_some_and(|t| t.path.is_dir()) {
                "folder"
            } else {
                "text-x-generic"
            });
            badge.kind = native::Kind::Places;
            badge.popup = true;
            out.push(badge);
        }
        for c in out {
            match &c.cmd {
                Cmd::Pick(s, n) => {
                    if let Some((p, e)) = self.entry(*s, *n) {
                        let path = p.path.join(&e.name);
                        if cut.is_some_and(|(_, items)| {
                            items.iter().any(|i| {
                                i.path == path && Some((i.stamp.dev, i.stamp.ino)) == e.identity
                            })
                        }) && c.name.matches('-').count() == 1
                        {
                            c.label.insert_str(0, "Cut · ")
                        }
                        if over.is_some_and(|(side, d)| s == side && d.path == path) {
                            c.active = true;
                            c.cursor = true;
                        }
                    }
                }
                Cmd::Sidebar(sidebar::Command::Device(v, _))
                    if over.is_some_and(|(_, d)| v.roots.contains(&d.path)) =>
                {
                    c.active = true
                }
                Cmd::Open(p) | Cmd::Sidebar(sidebar::Command::Tree(p))
                    if over.is_some_and(|(_, d)| d.path == *p) =>
                {
                    c.active = true
                }
                Cmd::Focus(s)
                    if over.is_some_and(|(side, d)| {
                        s == side && self.book(*s).is_some_and(|w| d.path == w.pane().path)
                    }) =>
                {
                    c.active = true
                }
                _ if c.name == "status" && self.is_dragging() => {
                    if let Some(d) = &self.drag {
                        let name = d
                            .items
                            .first()
                            .and_then(|t| t.path.file_name())
                            .map(display)
                            .unwrap_or_default();
                        let count = d.items.len();
                        c.inline_icon = Some(if d.items.first().is_some_and(|t| t.path.is_dir()) {
                            "folder"
                        } else {
                            "text-x-generic"
                        });
                        c.label = if let Some((_, dest)) = over {
                            format!(
                                "{} ({count})  →  {}    ·    {:?}    ·    Esc cancels",
                                name,
                                display(dest.path.as_os_str()),
                                negotiate(self.input.mods)
                            )
                        } else {
                            format!("{name} ({count})   ·   Cannot drop here    ·    Esc cancels")
                        };
                    }
                }
                _ => (),
            }
        }
    }
}
