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
        let mut tabs = vec![
            button(
                "file",
                self.files.title(),
                Cmd::File(Op::Menu),
                self.files.busy(),
            ),
            button("tab-new", "+ Tab", Cmd::New, false),
            button("tab-close", "Close", Cmd::Close, false),
            button("window", "Window", Cmd::Window, false),
        ];
        if self.settings.compact {
            tabs.retain(|c| c.name != "window")
        } else if !small {
            tabs.push(button(
                "trash-indicator",
                if self.files.indicator() {
                    "Trash ●"
                } else {
                    "Trash"
                },
                Cmd::File(Op::Bin),
                false,
            ));
        }
        if self.work.tabs.len() > 1 {
            tabs.extend([
                button("detach", "Detach", Cmd::Detach, false),
                button("tab-left", "←", Cmd::ShiftTab(false), false),
                button("tab-right", "→", Cmd::ShiftTab(true), false),
            ]);
        }
        let n = self.work.tabs.len();
        let count = if small { 2 } else { 5 };
        let start = (self.work.active + 1).saturating_sub(count);
        if start > 0 {
            tabs.push(button("tabs-back", "‹", Cmd::Tab(start - 1), false))
        }
        for (i, t) in self.work.tabs.iter().enumerate().skip(start).take(count) {
            tabs.push(button(
                &format!("tab-{i}"),
                &caption(&t.pane().path),
                Cmd::Tab(i),
                self.work.active == i,
            ))
        }
        if n > start + count {
            tabs.push(button("tabs-next", "›", Cmd::Tab(start + count), false))
        }
        let header = 38;
        let mut nav = vec![];
        for (i, (label, cmd)) in [
            ("Back", Cmd::Nav(Action::Back)),
            ("Forward", Cmd::Nav(Action::Forward)),
            ("Up", Cmd::Nav(Action::Up)),
            ("Reload", Cmd::Nav(Action::Refresh)),
            ("Hidden", Cmd::Nav(Action::Hidden)),
            ("Prev", Cmd::Page(false)),
            ("Next", Cmd::Page(true)),
        ]
        .into_iter()
        .enumerate()
        {
            nav.push(button(
                &format!("thunar-{i}"),
                if small {
                    ["←", "→", "Up", "↻", "Dot", "Prev", "Next"][i]
                } else {
                    label
                },
                cmd,
                i == 4 && p.hidden,
            ))
        }
        let mut paging = nav.split_off(4);
        tabs.extend([
            button(
                "split",
                "Split",
                Cmd::Split,
                self.work.tab().panes.len() > 1,
            ),
            button(
                "sidebar",
                ["Places", "Tree", "Hide"][self.side as usize],
                Cmd::Side,
                false,
            ),
            button(
                "bookmark",
                if small { "+ ★" } else { "+ Fav" },
                Cmd::Bookmark,
                false,
            ),
            button(
                "search",
                if p.query.is_some() { "Stop" } else { "Find" },
                if p.query.is_some() {
                    Cmd::Stop
                } else {
                    Cmd::Start(Edit::Search)
                },
                p.query.is_some(),
            ),
        ]);
        strip(&mut out, [0, 0, w, header], tabs);
        if let Some(ed) = &self.editor {
            let label = match ed.kind {
                Edit::File(form) => form.label(),
                Edit::Location => "Path",
                Edit::Search => "Search",
                Edit::Pattern => "Pattern",
                Edit::Rename(_) => "Rename",
            };
            let space = w.saturating_sub(220);
            let room = (space / 9).saturating_sub(8) as usize;
            let before = ed.text[..ed.caret]
                .chars()
                .rev()
                .take(room)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<String>();
            let after = ed.text[ed.caret..]
                .chars()
                .take(room.saturating_sub(before.chars().count()))
                .collect::<String>();
            let text = format!("{before}│{after}");
            row(
                &mut out,
                [0, header, space, header],
                vec![button(
                    "editor",
                    &format!("{label}   {text}"),
                    Cmd::None,
                    ed.replace,
                )],
            );
            let mut actions = vec![];
            if ed.kind == Edit::Location {
                actions.push(button("complete", "Tab", Cmd::Complete, false))
            }
            actions.extend([
                button("go", "OK", Cmd::Accept, false),
                button("cancel", "Cancel", Cmd::Cancel, false),
            ]);
            row(&mut out, [space, header, 220.min(w), header], actions);
        } else {
            let paths = crumbs(&p.path);
            let mut bar = nav;
            bar.push(button(
                "location",
                "Edit path",
                Cmd::Start(Edit::Location),
                false,
            ));
            let end = paths.len().saturating_sub(self.crumb_offset).max(1);
            let first = end
                .saturating_sub((w.saturating_sub(400) / 128).max(1) as usize)
                .max(1);
            bar.push(button("root", "/", Cmd::Open("/".into()), false));
            if first > 1 || self.crumb_offset > 0 {
                bar.push(button("overflow", "…", Cmd::Crumbs, false))
            }
            for (i, path) in paths.iter().enumerate().take(end).skip(first) {
                bar.push(button(
                    &format!("crumb-{i}"),
                    &caption(path),
                    Cmd::Open(path.clone()),
                    path == &p.path,
                ))
            }
            strip(&mut out, [0, header, w, header], bar);
        }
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
        let top = header * 2;
        let footer = 34;
        let height = h.saturating_sub(top + footer + 32);
        tools.append(&mut paging);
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
        let tab = self.work.tab_mut();
        let split = tab.panes.len() == 2;
        let width = w.saturating_sub(sidebar) / tab.panes.len() as u32;
        for (i, pane) in tab.panes.iter_mut().enumerate() {
            let active = tab.active == i;
            let x = sidebar + width * i as u32;
            let extra = if split { 30 } else { 0 };
            if split {
                row(
                    &mut out,
                    [x, top, width, 30],
                    vec![button(
                        &format!("pane-{i}"),
                        &display(pane.path.as_os_str()),
                        Cmd::Focus(i),
                        active,
                    )],
                )
            }
            self.capacity[i] = grid(
                &mut out,
                pane,
                i,
                active,
                [x, top + extra, width, height.saturating_sub(extra)],
            );
        }
        let p = self.work.pane();
        row(
            &mut out,
            [0, h.saturating_sub(32), w, 32],
            vec![button(
                "status",
                &format!(
                    "{}   ·   {}%   ·   {}",
                    self.files.status() + &p.status(),
                    p.layout.zoom,
                    display(p.path.as_os_str())
                ),
                Cmd::None,
                false,
            )],
        );
        out.retain(|c| c.bounds[0] < w && c.bounds[1] < h && c.bounds[2] > 0 && c.bounds[3] > 0);
        self.decorate_files(&mut out);
        if self.settings.previews {
            self.previews.attach(&mut out, self.work.tab(), self.scale);
        }
        self.finish_layout(out, w);
    }
}
