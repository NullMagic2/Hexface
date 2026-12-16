//! The focused notebook owns the command target. Switching panes swaps
//! workspaces intact, including their readers, history, selections and tabs.
use super::*;
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TabAction {
    Select,
    Close,
    Duplicate,
    Detach,
    Move(usize),
    Other,
}
#[derive(Clone)]
pub(super) enum Gesture {
    Rename {
        source: Op,
        start: [f64; 2],
    },
    Divider,
    Mark {
        start: [f64; 2],
        path: PathBuf,
        marks: Vec<Bookmark>,
    },
    Tab {
        start: [f64; 2],
        side: usize,
        index: usize,
    },
    Text {
        start: usize,
        origin: f64,
        bounds: [u32; 4],
        moved: bool,
    },
}
fn tab_label(pane: &Pane) -> String {
    if let Some(f) = pane.remote() {
        if let Some(name) = hexface_thunar::remote::virtual_label(&f.address) {
            return name.into();
        }
        f.address
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .into()
    } else if pane.in_trash() {
        "Trash".into()
    } else {
        caption(&pane.path)
    }
}
impl View {
    /// Thunar decides independently for the left and right notebooks.
    /// The focus rail remains a drop target even with one hidden tab.
    pub(super) fn notebook_header(
        &self,
        out: &mut Vec<Control>,
        side: usize,
        [x, y, w, h]: [u32; 4],
    ) -> u32 {
        use scene::{button, row};
        let Some(book) = self.book(side) else {
            return 0;
        };
        let n = book.tabs.len();
        let show = n > 1 || self.chrome.config.always_show_tabs;
        let split = self.other.is_some();
        let active = side == self.focus_side;
        if n == 0 || w < 48 || h < 36 || !(show || split) {
            return 0;
        }
        let prefix = if active { "tab" } else { "inactive-tab" };
        let thickness = if show { 32 } else { 0 };
        let drag = self.tab_target();
        let mut accent = (x, w);
        let mut target = None;
        if show {
            let plus = 24.min(w / 4);
            let total = w - plus;
            // Cap unusually long labels, retain the full location in the tooltip.
            let mut desired = 76;
            for t in &book.tabs {
                let caption = tab_label(t.pane());
                desired = desired.max(48 + caption.chars().take(20).count() as u32 * 8);
            }
            let overflow = n > 1 && total / (n as u32) < desired;
            let step = if overflow { 22.min(total / 6) } else { 0 };
            let space = total - 2 * step;
            let count = if overflow {
                (space / desired).max(1) as usize
            } else {
                n
            };
            let first = book.active.saturating_sub(count / 2).min(n - count);
            if overflow {
                for (id, offset, dest, arrow) in [
                    ("back", 0, first.checked_sub(1), "‹"),
                    (
                        "next",
                        total - step,
                        (first + count < n).then_some(first + count),
                        "›",
                    ),
                ] {
                    let mut b = button(
                        &format!("{prefix}s-{id}"),
                        arrow,
                        dest.map_or(Cmd::None, |j| Cmd::Notebook(side, j, TabAction::Select)),
                        false,
                    );
                    b.toolbar = true;
                    row(out, [x + offset, y, step, thickness], vec![b]);
                }
            }
            let mut tx = x + step;
            let mut left = space;
            for (j, t) in book.tabs.iter().enumerate().skip(first).take(count) {
                // Divide spare pixels from the final tab backwards like HexTk.
                let width = left / ((first + count - j) as u32);
                let close = width.min(26).min(width / 2);
                let selected = j == book.active;
                let name = tab_label(t.pane());
                let mut b = button(
                    &format!("{prefix}-{j}"),
                    &name,
                    Cmd::Notebook(side, j, TabAction::Select),
                    active && selected,
                );
                b.tip = Some(if let Some(f) = t.pane().remote() {
                    f.address.clone()
                } else if t.pane().in_trash() {
                    "trash:///".into()
                } else {
                    display(t.pane().path.as_os_str())
                });
                b.toolbar = !selected;
                let mut exit = button(
                    &format!("{prefix}-close-{j}"),
                    "×",
                    Cmd::Notebook(side, j, TabAction::Close),
                    active && selected,
                );
                exit.tip = Some(format!("Close tab · {name}"));
                row(out, [tx, y, width - close, thickness], vec![b]);
                row(out, [tx + width - close, y, close, thickness], vec![exit]);
                if selected {
                    accent = (tx, width);
                }
                if drag == Some((side, Some(j))) {
                    target = Some((tx, width));
                }
                tx += width;
                left -= width;
            }
            let mut add = button(&format!("{prefix}-new"), "+", Cmd::NewAt(side), false);
            add.tip = Some("New tab    Ctrl+T".into());
            add.toolbar = true;
            row(out, [x + total, y, plus, thickness], vec![add]);
        }
        let dropping = drag.is_some_and(|(s, _)| s == side);
        if dropping {
            accent = target.unwrap_or((x, w));
        }
        let mut rail = button(&format!("pane-{side}"), "", Cmd::Focus(side), active);
        rail.tip = Some(format!("Pane {}", side + 1));
        rail.kind = native::Kind::Blank;
        rail.cursor = dropping;
        rail.bounds = [accent.0, y + thickness, accent.1, 3];
        out.push(rail);
        thickness + 3
    }

    fn tab_target(&self) -> Option<(usize, Option<usize>)> {
        let Gesture::Tab { start, .. } = self.gesture.as_ref()? else {
            return None;
        };
        self.tab_drop(*start)
    }
    fn tab_drop(&self, start: [f64; 2]) -> Option<(usize, Option<usize>)> {
        let [x, y] = self.drag_point;
        if (x - start[0]).hypot(y - start[1]) < 6. {
            return None;
        }
        self.controls.iter().find_map(|c| {
            let [a, b, w, h] = c.bounds.map(f64::from);
            if x < a || y < b || x >= a + w || y >= b + h {
                return None;
            }
            match c.cmd {
                Cmd::Notebook(s, i, _) => Some((s, Some(i))),
                Cmd::NewAt(s)
                | Cmd::Focus(s)
                | Cmd::Blank(s)
                | Cmd::Pick(s, _)
                | Cmd::Scroll(s, ..)
                | Cmd::Resize(s, _) => Some((s, None)),
                _ => None,
            }
        })
    }

    pub(super) fn book(&self, side: usize) -> Option<&Workspace> {
        if side == self.focus_side {
            Some(&self.work)
        } else {
            self.other.as_ref().filter(|_| side < 2)
        }
    }
    pub(super) fn book_mut(&mut self, side: usize) -> Option<&mut Workspace> {
        if side == self.focus_side {
            Some(&mut self.work)
        } else {
            self.other.as_mut().filter(|_| side < 2)
        }
    }
    pub(super) fn focus_book(&mut self, side: usize) {
        if self.focus_side != side && side < 2 {
            if let Some(book) = &mut self.other {
                std::mem::swap(book, &mut self.work);
                self.focus_side = side;
                self.follow = None;
                self.keyboard = None;
                self.dirty = true;
            }
        }
    }
    pub(super) fn split(&mut self) -> io::Result<()> {
        if let Some(book) = self.other.take() {
            self.work = book;
            self.focus_side = 0;
            self.follow = None;
        } else {
            self.other = Some(Workspace::new(Tab::single(self.work.pane().duplicate()?)));
            self.focus_book(1);
        }
        Ok(())
    }
    pub(super) fn tab_action(
        &mut self,
        side: usize,
        index: usize,
        action: TabAction,
    ) -> io::Result<()> {
        if !self.book(side).is_some_and(|b| index < b.tabs.len()) {
            return Ok(());
        }
        let previous = self.focus_side;
        self.focus_book(side);
        match action {
            TabAction::Select => self.work.active = index,
            TabAction::Duplicate => {
                let pane = self.work.tabs[index].pane().duplicate()?;
                self.work.tabs.insert(index + 1, Tab::single(pane));
                self.work.active = index + 1
            }
            TabAction::Move(to) => {
                let tab = self.work.tabs.remove(index);
                let to = to.min(self.work.tabs.len());
                self.work.tabs.insert(to, tab);
                self.work.active = to;
            }
            TabAction::Close | TabAction::Detach | TabAction::Other => {
                if action == TabAction::Detach && self.work.tabs.len() == 1 && self.other.is_none()
                {
                    return Ok(());
                }
                if action == TabAction::Other && self.other.is_none() {
                    return Ok(());
                }
                let tab = self.work.tabs.remove(index);
                if self.work.active > index || self.work.active >= self.work.tabs.len() {
                    self.work.active = self.work.active.saturating_sub(1)
                }
                if action == TabAction::Detach {
                    self.spawn = Some(tab)
                } else if action == TabAction::Other {
                    if let Some(target) = &mut self.other {
                        target.active = target.tabs.len();
                        target.tabs.push(tab);
                    }
                }
                if self.work.tabs.is_empty() {
                    if let Some(book) = self.other.take() {
                        self.work = book;
                        self.focus_side = 0;
                    }
                } else if action == TabAction::Other {
                    self.focus_book(1 - side)
                } else if previous != side {
                    self.focus_book(previous)
                }
            }
        }
        self.follow = None;
        self.dirty = true;
        Ok(())
    }
    pub(super) fn resize_split(&mut self, x: f64) {
        let [left, width] = self.split_bounds;
        let x = if self.settings.rtl {
            f64::from(self.size[0]) - x
        } else {
            x
        };
        if width > 0 {
            self.split_ratio = (((x - f64::from(left)) * 1000.0 / f64::from(width)).round() as u32)
                .clamp(150, 850);
            self.dirty = true;
        }
    }
    pub(super) fn release_gesture(&mut self, g: Gesture) -> bool {
        match g {
            Gesture::Rename { source, start } => {
                let [x, y] = self.drag_point;
                if (x - start[0]).hypot(y - start[1]) < 5. {
                    return false;
                }
                let target = self.controls.iter().find_map(|c| {
                    let [a, b, w, h] = c.bounds.map(f64::from);
                    if x < a || x >= a + w || y < b || y >= b + h {
                        return None;
                    }
                    match c.cmd {
                        Cmd::File(Op::Row(i) | Op::Edit(Form::Name(i)) | Op::Order(i, _)) => {
                            Some(i)
                        }
                        _ => c.name.strip_prefix("rename-status-")?.parse().ok(),
                    }
                });
                if let Some(index) = target {
                    self.drop_rename(source, index);
                }
                true
            }
            Gesture::Mark { start, path, marks } => {
                let [x, y] = self.drag_point;
                if (x - start[0]).hypot(y - start[1]) < 6.0 {
                    return false;
                }
                if let Some(to) = self.controls.iter().find_map(|c| {
                    let [a, b, w, h] = c.bounds.map(f64::from);
                    if x < a || y < b || x >= a + w || y >= b + h {
                        return None;
                    }
                    self.bookmark_path(c)
                }) {
                    if let Err(e) = move_bookmark(&self.prefs, &marks, &path, &to) {
                        self.work.pane_mut().message = e.to_string()
                    }
                    self.refresh_places();
                }
                self.dirty = true;
                true
            }
            Gesture::Divider => true,
            Gesture::Text { .. } => true,
            Gesture::Tab { start, side, index } => {
                let [x, y] = self.drag_point;
                if (x - start[0]).hypot(y - start[1]) < 6.0 {
                    return false;
                }
                self.dirty = true;
                let action = match self.tab_drop(start) {
                    Some((s, Some(i))) if s == side => TabAction::Move(i),
                    Some((s, _)) if s != side => TabAction::Other,
                    None if x < 0.
                        || y < 0.
                        || x >= f64::from(self.size[0])
                        || y >= f64::from(self.size[1]) =>
                    {
                        TabAction::Detach
                    }
                    _ => return true,
                };
                self.handle(Cmd::Notebook(side, index, action), 0);
                true
            }
        }
    }
}
