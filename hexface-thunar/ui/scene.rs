//! A single logical layout for native widgets and compositor input/painting.
use super::*;
#[derive(Clone)]
pub(super) struct Control {
    pub name: String,
    pub label: String,
    pub bounds: [u32; 4],
    pub cmd: Cmd,
    pub active: bool,
    pub icon: Option<bool>,
    pub inline_icon: Option<&'static str>,
    pub toolbar: bool,
    pub tip: Option<String>,
    pub popup: bool,
    pub tool: Option<(u32, std::sync::Arc<crate::image::ImagePixels>)>,
    pub preview: Option<(u32, std::sync::Arc<crate::image::ImagePixels>)>,
}
impl Control {
    pub(super) fn tinted(&self) -> bool {
        self.toolbar
            || self.name.starts_with("place-")
            || self.name.starts_with("sort-")
            || self.name == "status"
    }
}
pub(super) fn button(name: &str, label: &str, cmd: Cmd, active: bool) -> Control {
    Control {
        name: name.into(),
        label: label.into(),
        bounds: [0; 4],
        cmd,
        active,
        icon: None,
        inline_icon: None,
        toolbar: false,
        tip: None,
        popup: false,
        tool: None,
        preview: None,
    }
}
pub(super) fn row(out: &mut Vec<Control>, [x, y, w, h]: [u32; 4], items: Vec<Control>) {
    let count = items.len() as u32;
    for (i, mut item) in items.into_iter().enumerate() {
        let i = i as u32;
        item.bounds = [
            x + w * i / count,
            y,
            (w * (i + 1) / count - w * i / count).max(1),
            h,
        ];
        out.push(item)
    }
}
// Keep commands at their natural width on large screens. When space runs
// short, shrink each allocation proportionally, using shared pixel edges.
fn strip(out: &mut Vec<Control>, [x, y, w, h]: [u32; 4], items: Vec<Control>) {
    let width = |c: &Control| (c.label.chars().count().min(21) as u32 * 8 + 28).max(40);
    let total = items.iter().map(width).sum::<u32>().max(1);
    let used = w.min(total);
    let mut offset = 0;
    for mut item in items {
        let left = offset * used / total;
        offset += width(&item);
        item.bounds = [x + left, y, offset * used / total - left, h];
        item.toolbar = true;
        out.push(item);
    }
}

fn grid(
    out: &mut Vec<Control>,
    pane: &mut Pane,
    side: usize,
    active: bool,
    [x, y, w, h]: [u32; 4],
) -> usize {
    let l = &pane.layout;
    let mut y = y;
    let mut h = h;
    let mut columns = vec![];
    let details = l.mode == Mode::Details;
    if details {
        let sum = l.columns.iter().map(|c| c.1).sum::<u32>();
        let mut offset = 0;
        for &(f, width) in &l.columns {
            let left = x + w * offset / sum;
            offset += width;
            let width = (x + w * offset / sum - left).max(1);
            let suffix = if f != l.sort {
                ""
            } else if l.descending {
                " ↓"
            } else {
                " ↑"
            };
            columns.push((f, left, width));
            let cmd = if active {
                Cmd::Sort(f)
            } else {
                Cmd::Focus(side)
            };
            row(
                out,
                [left, y, width, 29],
                vec![button(
                    &format!("sort-{side}-{f:?}"),
                    &format!("{}{suffix}", f.label()),
                    cmd,
                    false,
                )],
            )
        }
        y += 29;
        h = h.saturating_sub(29)
    }
    let (cols, rows) = l.grid(w, h);
    let cap = cols * rows;
    if pane.reveal_focus {
        if let Some(focus) = pane.focus() {
            pane.top = focus / cap * cap
        }
        pane.reveal_focus = false;
    }
    pane.top = pane.top / cap * cap;
    let cell_h = (h / rows as u32).clamp(1, if l.mode == Mode::Icons { 150 } else { 60 });
    for (i, &entry) in pane.order.iter().skip(pane.top).take(cap).enumerate() {
        let e = &pane.rows()[entry];
        let selected = pane.selection.names.contains(&e.name);
        let name = if active {
            format!("thunar-{}", i + 7)
        } else {
            format!("other-{i}")
        };
        let cmd = Cmd::Pick(side, pane.top + i);
        let (c, r) = if l.mode == Mode::Compact {
            (i / rows, i % rows)
        } else {
            (i % cols, i / cols)
        };
        let top = y + cell_h * r as u32;
        if details {
            for &(f, left, width) in &columns {
                let id = if f == Field::Name {
                    name.clone()
                } else {
                    format!("{name}-{f:?}")
                };
                let mut cell = button(&id, &f.value(e), cmd.clone(), selected);
                if f == Field::Name && width >= 80 {
                    cell.inline_icon = Some(if e.directory {
                        "folder"
                    } else {
                        "text-x-generic"
                    });
                }
                row(out, [left, top, width, cell_h], vec![cell]);
            }
        } else {
            let label = if l.mode == Mode::Icons {
                display(&e.name)
            } else {
                format!(
                    "{}  {}",
                    if e.directory { "▸" } else { "·" },
                    display(&e.name)
                )
            };
            let mut b = button(&name, &label, cmd, selected);
            if l.mode == Mode::Icons && cell_h >= 58 {
                b.icon = Some(e.directory)
            }
            let width = (w / cols as u32).max(1);
            row(out, [x + c as u32 * width, top, width, cell_h], vec![b])
        }
    }
    cap
}
impl View {
    pub(super) fn layout(&mut self, w: u32, h: u32) {
        self.size = [w, h];
        if let Some(panel) = self.files.panel(w, h) {
            self.finish_layout(panel, w);
            return;
        }
        let mut out = Vec::new();
        let small = w < 800;
        let p = self.work.pane();
        let mut tabs = vec![];
        for (i, (id, title)) in chrome::MENUS.iter().enumerate() {
            tabs.push(button(
                id,
                if i == 0 { self.files.title() } else { title },
                Cmd::Menu(Menu::Main(i)),
                self.menu
                    .as_ref()
                    .is_some_and(|state| state.menu == Menu::Main(i)),
            ));
        }
        strip(&mut out, [0, 0, w, 30], tabs);
        let header = 38;
        let y = 30;
        if let Some(ed) = &self.editor {
            let label = match ed.kind {
                Edit::File(form) => form.label(),
                Edit::Location => "Path",
                Edit::Search => "Search",
                Edit::Pattern => "Pattern",
                Edit::Rename(_) => "Rename",
            };
            let start = if w >= 520 { 88 } else { 0 };
            let right = if w >= 520 { 176 } else { w / 3 };
            let space = w.saturating_sub(start + right);
            if start > 0 {
                row(
                    &mut out,
                    [0, y, start, header],
                    vec![button("editor-title", label, Cmd::None, false)],
                )
            }
            row(
                &mut out,
                [start, y, space, header],
                vec![button(
                    "editor",
                    &ed.display(space),
                    Cmd::EditPoint,
                    !ed.range().is_empty(),
                )],
            );
            let mut actions = vec![];
            if ed.kind == Edit::Location {
                actions.push(button("complete", "Tab", Cmd::Complete, false))
            }
            actions.extend([
                button("go", "Go", Cmd::Accept, false),
                button("cancel", "Cancel", Cmd::Cancel, false),
            ]);
            row(&mut out, [start + space, y, right, header], actions);
        } else {
            use hexface_thunar::chrome::TOOLS;
            let config = self.chrome.config.clone();
            let count = config
                .order
                .iter()
                .filter(|i| !config.hidden.contains(i))
                .count() as u32;
            let tool_width = (w.saturating_sub(128) / count.max(1)).min(if self.settings.compact {
                32
            } else {
                38
            });
            let mut x = 0;
            let mut path_space = None;
            for &id in &config.order {
                if config.hidden.contains(&id) {
                    continue;
                }
                let (name, tip, glyph) = TOOLS[id];
                let cmd = match id {
                    0 => Cmd::Nav(Action::Back),
                    1 => Cmd::Nav(Action::Forward),
                    2 => Cmd::Nav(Action::Up),
                    3 => Cmd::Open(self.home.clone()),
                    4 => Cmd::Nav(Action::Refresh),
                    5 => Cmd::Start(Edit::Location),
                    6 => {
                        if p.query.is_some() {
                            Cmd::Stop
                        } else {
                            Cmd::Start(Edit::Search)
                        }
                    }
                    7 => Cmd::Split,
                    8 => Cmd::Bookmark,
                    _ => Cmd::Side,
                };
                let mut b = button(
                    name,
                    if id == 6 && p.query.is_some() {
                        "×"
                    } else {
                        glyph
                    },
                    if self.enabled(&cmd) { cmd } else { Cmd::None },
                    id == 7 && self.other.is_some(),
                );
                b.toolbar = true;
                b.tip = Some(
                    if id == 6 && p.query.is_some() {
                        "Stop search"
                    } else {
                        tip
                    }
                    .to_owned(),
                );
                if b.cmd != Cmd::None && !(id == 6 && p.query.is_some()) {
                    b.tool = self
                        .chrome
                        .icon(id, tool_width.saturating_sub(8).min(22), self.scale);
                }
                b.bounds = [x, y, tool_width, header];
                out.push(b);
                x += tool_width;
                if id == 5 {
                    let width = w.saturating_sub(count * tool_width);
                    path_space = Some((x, width));
                    x += width;
                }
            }
            let (left, width) = path_space.unwrap_or((x, w.saturating_sub(x)));
            let paths = crumbs(&p.path);
            let slots = (width.saturating_sub(96) / 94).clamp(1, 12) as usize;
            let last = paths.len() - 1;
            let mut segments = vec![button("root", "/", Cmd::Open("/".into()), last == 0)];
            if last > slots {
                let end = last.saturating_sub(self.crumb_offset).max(1);
                let first = end.saturating_sub(slots.max(2) - 1).max(1);
                let mut choices = vec![button(
                    "overflow",
                    "‹",
                    if first > 1 { Cmd::CrumbBack } else { Cmd::None },
                    false,
                )];
                for i in first..end {
                    choices.push(button(
                        &format!("crumb-{i}"),
                        &caption(&paths[i]),
                        Cmd::Open(paths[i].clone()),
                        false,
                    ))
                }
                choices.push(button(
                    "crumb-next",
                    "›",
                    if end < last {
                        Cmd::CrumbNext
                    } else {
                        Cmd::None
                    },
                    false,
                ));
                segments.extend(choices);
                segments.push(button(
                    &format!("crumb-{last}"),
                    &caption(&paths[last]),
                    Cmd::Open(paths[last].clone()),
                    true,
                ));
            } else {
                for (i, path) in paths.iter().enumerate().skip(1) {
                    segments.push(button(
                        &format!("crumb-{i}"),
                        &caption(path),
                        Cmd::Open(path.clone()),
                        i == last,
                    ))
                }
            }
            let fixed = segments
                .iter()
                .filter(|b| matches!(b.name.as_str(), "root" | "overflow" | "crumb-next"))
                .count() as u32;
            let nav_w = width.min(156) / 5;
            let cell =
                (width.saturating_sub(fixed * nav_w)) / (segments.len() as u32 - fixed).max(1);
            let mut x = left;
            for mut segment in segments {
                let sw = if matches!(segment.name.as_str(), "root" | "overflow" | "crumb-next") {
                    nav_w
                } else {
                    cell
                };
                segment.bounds = [x, y, sw, header];
                segment.toolbar = true;
                x += sw;
                out.push(segment);
            }
        }
        let paging = vec![
            button("thunar-4", "Hidden", Cmd::Nav(Action::Hidden), p.hidden),
            button("thunar-5", "‹", Cmd::Page(false), false),
            button("thunar-6", "›", Cmd::Page(true), false),
        ];
        let l = &p.layout;
        let mut tools = vec![];
        if let Some(f) = self.column {
            for field in [Field::Name, Field::Size, Field::Kind, Field::Modified] {
                tools.push(button(
                    &format!("column-{field:?}"),
                    field.label(),
                    Cmd::Field(field),
                    field == f,
                ))
            }
            tools.extend([
                button(
                    "toggle",
                    "Visible",
                    Cmd::Toggle,
                    l.columns.iter().any(|c| c.0 == f),
                ),
                button("width-minus", "−", Cmd::Width(false), false),
                button("width-plus", "+", Cmd::Width(true), false),
                button("reorder", "Move →", Cmd::Reorder, false),
                button("done", "Done", Cmd::Columns, true),
            ]);
        } else if let Some(i) = self.managed {
            tools.extend([
                button("rename", "Rename", Cmd::Start(Edit::Rename(i)), false),
                button("mark-up", "Move up", Cmd::MoveMark(i, false), false),
                button("mark-down", "Move down", Cmd::MoveMark(i, true), false),
                button("remove", "Remove", Cmd::Remove(i), false),
                button("mark-done", "Done", Cmd::Manage(i), true),
            ]);
        } else {
            for mode in [Mode::Details, Mode::Icons, Mode::Compact] {
                let s = format!("{mode:?}");
                let short = match mode {
                    Mode::Icons => "Grid",
                    Mode::Compact => "Slim",
                    Mode::Details => "List",
                };
                tools.push(button(
                    &s,
                    if small { short } else { &s },
                    Cmd::View(mode),
                    mode == l.mode,
                ))
            }
            tools.extend([
                button("zoom-out", "−", Cmd::Zoom(false), false),
                button("zoom-in", "+", Cmd::Zoom(true), false),
                button(
                    "columns",
                    if small { "Cols" } else { "Columns" },
                    Cmd::Columns,
                    false,
                ),
                button(
                    "first",
                    if small { "Dirs" } else { "Dirs first" },
                    Cmd::First,
                    l.folders_first,
                ),
                button("multi", "Multi", Cmd::Multi, self.multi),
                button(
                    "pattern",
                    if small { "Glob" } else { "Pattern" },
                    Cmd::Start(Edit::Pattern),
                    false,
                ),
                button(
                    "invert",
                    if small { "Flip" } else { "Invert" },
                    Cmd::Invert,
                    false,
                ),
            ]);
        }
        let top = y + header;
        let footer = 34;
        let height = h.saturating_sub(top + footer + 32);
        if self.column.is_none() && self.managed.is_none() {
            tools.retain(|c| {
                matches!(
                    c.name.as_str(),
                    "Details" | "Icons" | "Compact" | "zoom-out" | "zoom-in" | "columns"
                )
            });
            tools.extend(paging);
        }
        strip(&mut out, [0, top + height, w, footer], tools);
        let sidebar = if self.side == 0 {
            0
        } else {
            (w / 5).clamp(95, 215).min(w / 3)
        };
        if sidebar > 0 {
            let tree = self.side == 2;
            let entries = if tree { self.tree.rows() } else { vec![] };
            let len = if tree {
                entries.len()
            } else {
                self.places.len()
                    + self
                        .files
                        .storage
                        .volumes
                        .iter()
                        .filter(|v| v.filesystem || v.eject)
                        .count()
            };
            let cap = (height.saturating_sub(32) / 32).clamp(1, 22) as usize;
            self.side_len = cap;
            if self.tree_focus && tree {
                if let Some(i) = entries.iter().position(|r| r.0 == p.path) {
                    self.side_top = i / cap * cap;
                }
                self.tree_focus = false;
            }
            if self.side_top >= len {
                self.side_top = len.saturating_sub(1) / cap * cap
            }
            for i in self.side_top..(self.side_top + cap).min(len) {
                if !tree && i >= self.places.len() {
                    use files::storage::Action as Drive;
                    if let Some((index, v)) = self
                        .files
                        .storage
                        .volumes
                        .iter()
                        .enumerate()
                        .filter(|(_, v)| v.filesystem || v.eject)
                        .nth(i - self.places.len())
                    {
                        let y = top + (i - self.side_top) as u32 * 32;
                        let width = sidebar.saturating_sub(35);
                        let label = if v.roots.is_empty() {
                            format!("+ {}", v.label)
                        } else {
                            v.label.clone()
                        };
                        let action = if v.filesystem {
                            Drive::Open(index)
                        } else {
                            Drive::Menu(index)
                        };
                        row(
                            &mut out,
                            [0, y, width, 32],
                            vec![button(
                                &format!("volume-{index}"),
                                &label,
                                Cmd::File(Op::Storage(action)),
                                v.roots.iter().any(|r| p.path.starts_with(r)),
                            )],
                        );
                        row(
                            &mut out,
                            [width, y, 35, 32],
                            vec![button(
                                &format!("device-{index}"),
                                "…",
                                Cmd::File(Op::Storage(Drive::Menu(index))),
                                false,
                            )],
                        )
                    }
                    continue;
                }
                let (path, label, extra) = if tree {
                    let (path, d) = &entries[i];
                    (
                        path,
                        format!("{}{}", "  ".repeat((*d).min(4)), caption(path)),
                        Some((
                            if self.tree.expanded.contains(path) {
                                "−"
                            } else {
                                "+"
                            },
                            Cmd::Branch(path.clone()),
                        )),
                    )
                } else {
                    let r = &self.places[i];
                    (
                        &r.path,
                        if r.online {
                            r.label.clone()
                        } else {
                            format!("Offline · {}", r.label)
                        },
                        r.bookmark.map(|m| ("…", Cmd::Manage(m))),
                    )
                };
                let y = top + (i - self.side_top) as u32 * 32;
                let mut width = sidebar;
                if let Some((label, c)) = extra {
                    width = width.saturating_sub(38);
                    row(
                        &mut out,
                        [width, y, 38, 32],
                        vec![button(&format!("extra-{i}"), label, c, false)],
                    )
                }
                let mut place = button(
                    &format!("place-{i}"),
                    &label,
                    Cmd::Open(path.clone()),
                    path == &p.path,
                );
                place.inline_icon = Some(match label.as_str() {
                    "Home" => "user-home",
                    "File system" => "computer",
                    "Desktop" => "user-desktop",
                    _ if label.starts_with("Drive") => "drive-harddisk",
                    _ => "folder",
                });
                row(&mut out, [0, y, width, 32], vec![place])
            }
            if len > cap {
                row(
                    &mut out,
                    [0, top + cap as u32 * 32, sidebar, 30],
                    vec![
                        button("side-prev", "↑", Cmd::SidePage(false), false),
                        button("side-next", "↓", Cmd::SidePage(true), false),
                    ],
                )
            }
        }
        let split = self.other.is_some();
        let usable = w.saturating_sub(sidebar);
        let divider = if split { usable.min(8) } else { 0 };
        let available = usable - divider;
        self.split_bounds = [sidebar, available];
        let min = 124.min(available / 2);
        let left = if split {
            ((available as u64 * self.split_ratio as u64 / 1000) as u32).clamp(min, available - min)
        } else {
            available
        };
        if split {
            let mut handle = button("divider", "⋮", Cmd::Divider, false);
            handle.bounds = [sidebar + left, top, divider, height];
            handle.toolbar = true;
            out.push(handle);
        }
        for i in 0..=usize::from(split) {
            let active = self.focus_side == i;
            let x = if i == 0 {
                sidebar
            } else {
                sidebar + left + divider
            };
            let width = if i == 0 { left } else { available - left };
            let Some(book) = self.book(i) else { continue };
            let n = book.tabs.len();
            let plus = 28.min(width / 3);
            let detach = if active && n > 1 && width > 250 {
                32
            } else {
                0
            };
            let pane = if split { 30.min(width / 4) } else { 0 };
            if pane > 0 {
                let mut b = button(
                    &format!("pane-{i}"),
                    if active { "●" } else { "○" },
                    Cmd::Focus(i),
                    active,
                );
                b.tip = Some(format!("Pane {}", i + 1));
                row(&mut out, [x, top, pane, 32], vec![b]);
            }
            let total = width.saturating_sub(plus + pane + detach);
            let overflow = (n as u32) * 100 > total && n > 1;
            let step = if overflow { 22.min(total / 6) } else { 0 };
            let space = total.saturating_sub(2 * step);
            let count = n.min((space / 105).max(1) as usize);
            let first = (book.active + 1).saturating_sub(count);
            let prefix = if active { "tab" } else { "inactive-tab" };
            let mut tx = x + pane;
            if overflow {
                for (id, offset, dest, arrow) in [
                    ("back", 0, first.saturating_sub(1), "‹"),
                    ("next", total - step, (first + count).min(n - 1), "›"),
                ] {
                    row(
                        &mut out,
                        [tx + offset, top, step, 32],
                        vec![button(
                            &format!("{prefix}s-{id}"),
                            arrow,
                            Cmd::Notebook(i, dest, TabAction::Select),
                            false,
                        )],
                    );
                }
                tx += step;
            }
            let tw = (space / count.max(1) as u32).min(210);
            let close = tw.min(24);
            for (j, t) in book.tabs.iter().enumerate().skip(first).take(count) {
                let selected = book.active == j;
                let mut b = button(
                    &format!("{prefix}-{j}"),
                    &caption(&t.pane().path),
                    Cmd::Notebook(i, j, TabAction::Select),
                    active && selected,
                );
                b.tip = Some(display(t.pane().path.as_os_str()));
                b.toolbar = !selected;
                row(&mut out, [tx, top, tw - close, 32], vec![b]);
                row(
                    &mut out,
                    [tx + tw - close, top, close, 32],
                    vec![button(
                        &format!("{prefix}-close-{j}"),
                        "×",
                        Cmd::Notebook(i, j, TabAction::Close),
                        active && selected,
                    )],
                );
                tx += tw;
            }
            row(
                &mut out,
                [tx, top, plus, 32],
                vec![button(&format!("{prefix}-new"), "+", Cmd::NewAt(i), false)],
            );
            if detach > 0 {
                row(
                    &mut out,
                    [tx + plus, top, detach, 32],
                    vec![button("detach", "↗", Cmd::Detach, false)],
                )
            }
            let capacity = grid(
                &mut out,
                self.book_mut(i).unwrap().pane_mut(),
                i,
                active,
                [x, top + 32, width, height.saturating_sub(32)],
            );
            self.capacity[i] = capacity;
        }
        row(
            &mut out,
            [0, h.saturating_sub(30), w, 30],
            vec![button(
                "status",
                &self.status_text(),
                Cmd::Menu(Menu::Fields),
                false,
            )],
        );
        if let Some(ed) = &self.editor {
            if !ed.choices.is_empty() {
                let count = (h.saturating_sub(top + 32) / 30).clamp(1, 5) as usize;
                let start = ed.cursor / count * count;
                out.retain(|b| b.bounds[1] < top || b.bounds[1] >= top + count as u32 * 30);
                for (i, s) in ed.choices.iter().enumerate().skip(start).take(count) {
                    row(
                        &mut out,
                        [0, top + (i - start) as u32 * 30, w, 30],
                        vec![button(
                            &format!("choice-{i}"),
                            s,
                            Cmd::Completion(i),
                            ed.cursor == i,
                        )],
                    )
                }
            }
        }

        out.retain(|c| c.bounds[0] < w && c.bounds[1] < h && c.bounds[2] > 0 && c.bounds[3] > 0);
        self.decorate_files(&mut out);
        if self.settings.previews {
            let mut previews = std::mem::take(&mut self.previews);
            previews.attach(&mut out, self, self.scale);
            self.previews = previews;
        }
        self.paint_menu(&mut out, w, h);
        self.finish_layout(out, w);
    }
}
