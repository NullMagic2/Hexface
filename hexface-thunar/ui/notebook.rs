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
    },
}
impl View {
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
                let over = self.controls.iter().find_map(|c| {
                    let [a, b, w, h] = c.bounds.map(f64::from);
                    if x < a || y < b || x >= a + w || y >= b + h {
                        return None;
                    }
                    if let Cmd::Notebook(s, i, _) = c.cmd {
                        Some((s, i))
                    } else {
                        None
                    }
                });
                let action = match over {
                    Some((s, i)) if s == side => TabAction::Move(i),
                    Some(_) => TabAction::Other,
                    None if x < 0.
                        || y < 0.
                        || x >= f64::from(self.size[0])
                        || y >= f64::from(self.size[1])
                        || (y - start[1]).abs() > 40. =>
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
