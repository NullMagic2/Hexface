//! Shared places, volume and tree controls for native windows.
use super::*;
use files::storage::Action as Drive;
use hexface_thunar::volumes::Volume;
use scene::{button, row};
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Command {
    Show(u8),
    Section(&'static str),
    Visibility(String),
    Device(Box<Volume>, Drive),
    Tree(PathBuf),
    Connect,
    Reconnect(String),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Popup {
    Section(&'static str),
    Device(Box<Volume>),
    Place(PathBuf, Option<usize>, String),
    Address(String),
    Trash,
}
pub(super) struct Sidebar {
    previous: u8,
    pub recent: bool,
    history: Option<Task<bool>>,
    prefs: SidebarPrefs,
    pub cursor: Option<PathBuf>,
    pub bounds: [u32; 4],
}
impl Sidebar {
    pub fn saved_width(&self) -> Option<u32> {
        self.prefs.width
    }
    pub fn poll_history(&mut self) -> bool {
        if let Some(result) = self.history.as_ref().and_then(|t| t.rx.try_recv().ok()) {
            self.history = None;
            self.recent = result.unwrap_or(false);
            return self.recent;
        }
        false
    }
    pub fn new(dir: &Path) -> Self {
        Self {
            previous: 1,
            recent: false,
            history: Task::once(|_| Ok(hexface_thunar::remote::recent_enabled())).ok(),
            prefs: SidebarPrefs::load(dir),
            cursor: None,
            bounds: [0; 4],
        }
    }
}
struct Line {
    key: String,
    main: Control,
    buttons: Vec<Control>,
}
fn place_id(r: &PlaceRow) -> String {
    format!(
        "{}:{}",
        if r.bookmark.is_some() {
            "mark"
        } else {
            "place"
        },
        uri(&r.path).unwrap_or_default()
    )
}
fn section(r: &PlaceRow) -> &'static str {
    match r.kind {
        PlaceKind::Network => "network",
        PlaceKind::FileSystem | PlaceKind::Device => "devices",
        _ => "places",
    }
}
fn device(v: &Volume, a: Drive) -> Cmd {
    Cmd::Sidebar(Command::Device(Box::new(v.clone()), a))
}
impl View {
    fn section_rows(&self, group: &str) -> Vec<Line> {
        let p = self.work.pane();
        let local = p.remote().is_none() && p.trash().is_none();
        let mut lines = vec![];
        let tr = |label: &str| self.settings.sidebar_label(label);
        let virtual_row = |id: &str, address: &str, label: &str, icon: &'static str| {
            let mut main = button(
                &format!("place-{id}"),
                &tr(label),
                Cmd::Network(address.into(), false),
                p.remote().is_some_and(|r| r.address == address),
            );
            main.inline_icon = Some(icon);
            main.tip = Some(main.label.clone());
            Line {
                key: id.into(),
                main,
                buttons: vec![],
            }
        };
        if group == "places" && hexface_thunar::remote::provider("computer") {
            lines.push(virtual_row(
                "computer",
                "computer:///",
                "Computer",
                "computer",
            ));
        }
        if group == "network" && hexface_thunar::remote::provider("network") {
            lines.push(virtual_row(
                "network",
                "network:///",
                "Browse Network",
                "network-workgroup",
            ));
        }
        let mut first_bookmark = None;
        for (i, r) in self
            .places
            .iter()
            .enumerate()
            .filter(|(_, r)| section(r) == group)
        {
            if !matches!(r.kind, PlaceKind::Home | PlaceKind::User("Desktop")) {
                first_bookmark.get_or_insert(lines.len());
            }
            let name = if r.kind == PlaceKind::Home {
                tr("Home")
            } else if r.bookmark.is_none()
                && matches!(r.kind, PlaceKind::FileSystem | PlaceKind::User(_))
            {
                tr(&r.label)
            } else if r.online {
                r.label.clone()
            } else {
                format!("Offline · {}", r.label)
            };
            let mut main = button(
                &format!("place-{i}"),
                &name,
                Cmd::Open(r.path.clone()),
                local
                    && (r.path == p.path
                        || matches!(r.kind, PlaceKind::Network | PlaceKind::Device)
                            && p.path.starts_with(&r.path)),
            );
            main.inline_icon = Some(match r.kind {
                PlaceKind::Home => "user-home",
                PlaceKind::FileSystem => "drive-harddisk",
                PlaceKind::User("Desktop") => "user-desktop",
                PlaceKind::User("Documents") => "folder-documents",
                PlaceKind::User("Music") => "folder-music",
                PlaceKind::User("Videos") => "folder-videos",
                PlaceKind::User("Downloads") => "folder-download",
                PlaceKind::User("Pictures") => "folder-pictures",
                PlaceKind::Device => "drive-harddisk",
                PlaceKind::Network => "folder-remote",
                _ => "folder",
            });
            main.tip = Some(format!("{name}\n{}", display(r.path.as_os_str())));
            let buttons = r
                .bookmark
                .map(|m| {
                    button(
                        &format!("extra-{i}"),
                        "…",
                        Cmd::Manage(m),
                        self.managed == Some(m),
                    )
                })
                .into_iter()
                .collect();
            lines.push(Line {
                key: place_id(r),
                main,
                buttons,
            })
        }
        if group == "places" {
            let mut extra = lines.split_off(first_bookmark.unwrap_or(lines.len()));
            if self.sidebar.recent {
                lines.push(virtual_row(
                    "recent",
                    "recent:///",
                    "Recent",
                    "document-open-recent",
                ));
            }
            let mut main = button(
                "place-trash",
                &tr("Trash"),
                Cmd::File(Op::Bin),
                p.in_trash(),
            );
            main.inline_icon = Some("user-trash");
            lines.push(Line {
                key: "trash".into(),
                main,
                buttons: vec![],
            });
            lines.append(&mut extra);
        } else if group == "devices" {
            let mut seen = std::collections::BTreeSet::new();
            for (index, v) in self
                .files
                .storage
                .volumes
                .iter()
                .enumerate()
                .filter(|(_, v)| v.filesystem || v.eject)
            {
                if v.roots.iter().any(|r| r == Path::new("/")) || !seen.insert((&v.owner, &v.id)) {
                    continue;
                }
                let label = if v.label.trim().is_empty() {
                    caption(&v.node)
                } else {
                    v.label.clone()
                };
                let label = if self
                    .files
                    .storage
                    .volumes
                    .iter()
                    .any(|other| !other.same(v) && other.label == v.label)
                {
                    format!("{} ({})", label, caption(&v.node))
                } else {
                    label
                };
                let mut main = button(
                    &format!("volume-{index}"),
                    &label,
                    device(
                        v,
                        if v.filesystem {
                            Drive::Open(index)
                        } else {
                            Drive::Menu(index)
                        },
                    ),
                    local && v.roots.iter().any(|r| p.path.starts_with(r)),
                );
                main.inline_icon = Some(if v.removable {
                    "drive-removable-media"
                } else {
                    "drive-harddisk"
                });
                main.tip = Some(format!(
                    "{label}\n{}",
                    display(v.roots.first().unwrap_or(&v.node).as_os_str())
                ));
                let mut buttons = vec![button(
                    &format!("device-{index}"),
                    "…",
                    device(v, Drive::Menu(index)),
                    false,
                )];
                if v.eject || v.removable && v.stop || !v.roots.is_empty() {
                    let mut eject = button(
                        &format!("eject-{index}"),
                        "⏏",
                        device(v, Drive::Eject(index)),
                        false,
                    );
                    eject.tip = Some(
                        if v.eject {
                            "Eject"
                        } else if v.removable && v.stop {
                            "Safely remove"
                        } else {
                            "Unmount"
                        }
                        .into(),
                    );
                    buttons.push(eject);
                }
                lines.push(Line {
                    key: format!("volume:{}:{}", v.profile(), v.id),
                    main,
                    buttons,
                })
            }
        } else {
            let mut main = button(
                "place-connect",
                &tr("Connect to server…"),
                Cmd::Sidebar(Command::Connect),
                false,
            );
            main.inline_icon = Some("network-workgroup");
            lines.push(Line {
                key: "connect".into(),
                main,
                buttons: vec![],
            });
            if let Some(address) = p
                .remote()
                .map(|f| f.address.as_str())
                .filter(|s| !hexface_thunar::remote::is_virtual(s))
                .or_else(|| self.files.storage.last_server())
            {
                let mut main = button(
                    "place-server",
                    address
                        .split_once("://")
                        .map_or(address, |(_, rest)| rest.trim_end_matches('/')),
                    Cmd::Sidebar(Command::Reconnect(address.into())),
                    p.remote().is_some_and(|f| f.address == address),
                );
                main.inline_icon = Some("folder-remote");
                main.tip = Some(address.into());
                lines.push(Line {
                    key: "server".into(),
                    main,
                    buttons: vec![],
                });
            }
        }
        lines
    }
    pub(super) fn sidebar_layout(&mut self, out: &mut Vec<Control>, bounds: [u32; 4]) {
        let [_, top, w, h] = bounds;
        self.sidebar.bounds = bounds;
        if self.settings.rtl {
            self.sidebar.bounds[0] = self.size[0].saturating_sub(w)
        }
        if w == 0 {
            return;
        }
        let mut lines = vec![];
        let tree = self.side == 2;
        let entries = if tree { self.tree.rows() } else { vec![] };
        if !tree {
            for (id, label) in [
                ("places", "Places"),
                ("devices", "Devices"),
                ("network", "Network"),
            ] {
                let label = self.settings.sidebar_label(label);
                let closed = self.sidebar.prefs.collapsed.contains(id);
                let mut main = button(
                    &format!("section-{id}"),
                    &format!("{}  {label}", if closed { "▸" } else { "▾" }),
                    Cmd::Sidebar(Command::Section(id)),
                    false,
                );
                main.toolbar = true;
                main.tip = Some(format!(
                    "{label} · Collapse or expand. Right-click to choose visible items."
                ));
                lines.push(Line {
                    key: String::new(),
                    main,
                    buttons: vec![],
                });
                if !closed {
                    lines.extend(
                        self.section_rows(id)
                            .into_iter()
                            .filter(|line| !self.sidebar.prefs.hidden.contains(&line.key)),
                    )
                }
            }
        }
        let len = if tree { entries.len() } else { lines.len() };
        let row_height = if tree { 32 } else { 27 };
        let fits = (h / row_height) as usize;
        let cap = if len > fits {
            fits.saturating_sub(1)
        } else {
            fits
        };
        self.side_len = cap;
        if tree && self.tree_focus {
            let cursor = self
                .sidebar
                .cursor
                .as_ref()
                .unwrap_or(&self.work.pane().path);
            if let Some(i) = entries.iter().position(|r| r.0 == *cursor) {
                if i < self.side_top || i >= self.side_top + cap {
                    self.side_top = i.saturating_sub(cap / 2)
                }
                self.tree_focus = false;
            }
        }
        self.side_top = self.side_top.min(len.saturating_sub(cap));
        for i in self.side_top..(self.side_top + cap).min(len) {
            let y = top + (i - self.side_top) as u32 * row_height;
            let (main, buttons) = if tree {
                let (path, d) = &entries[i];
                let open = self.tree.expanded.contains(path);
                let selected = self.sidebar.cursor.as_ref().map_or_else(
                    || self.work.pane().trash().is_none() && self.work.pane().path == *path,
                    |p| p == path,
                );
                let mut main = button(
                    &format!("place-{i}"),
                    &format!("{}{}", "  ".repeat((*d).min(5)), caption(path)),
                    Cmd::Sidebar(Command::Tree(path.clone())),
                    selected,
                );
                main.inline_icon = Some(if open { "folder-open" } else { "folder" });
                main.tip = Some(display(path.as_os_str()));
                (
                    main,
                    vec![button(
                        &format!("extra-{i}"),
                        if open { "−" } else { "+" },
                        Cmd::Branch(path.clone()),
                        false,
                    )],
                )
            } else {
                (lines[i].main.clone(), std::mem::take(&mut lines[i].buttons))
            };
            let width = (buttons.len() as u32 * 29).min(w / 2);
            let mut main = main;
            main.kind = if main.name.starts_with("section-") {
                native::Kind::Heading
            } else {
                native::Kind::Places
            };
            row(out, [0, y, w - width, row_height], vec![main]);
            if width > 0 {
                row(out, [w - width, y, width, row_height], buttons)
            }
        }
        if len > cap && fits > 0 {
            row(
                out,
                [0, top + cap as u32 * row_height, w, row_height],
                vec![
                    button("side-prev", "↑", Cmd::SidePage(false), false),
                    button("side-next", "↓", Cmd::SidePage(true), false),
                ],
            )
        }
    }
    pub(super) fn side_context(&self, c: &Control) -> Option<Cmd> {
        Some(match &c.cmd {
            Cmd::Sidebar(Command::Section(id)) => Cmd::Menu(Menu::Sidebar(Popup::Section(id))),
            Cmd::Sidebar(Command::Tree(p)) => Cmd::Menu(Menu::Crumb(p.clone())),
            Cmd::Sidebar(Command::Device(v, _)) => {
                Cmd::Menu(Menu::Sidebar(Popup::Device(v.clone())))
            }
            Cmd::Open(p) if c.name.starts_with("place-") => {
                let i: usize = c.name.strip_prefix("place-")?.parse().ok()?;
                let r = self.places.get(i)?;
                Cmd::Menu(Menu::Sidebar(Popup::Place(
                    p.clone(),
                    r.bookmark,
                    place_id(r),
                )))
            }
            Cmd::File(Op::Bin) if c.name == "place-trash" && self.work.pane().trash().is_some() => {
                Cmd::Menu(Menu::Trash(self.focus_side, None))
            }
            Cmd::File(Op::Bin) if c.name == "place-trash" => {
                Cmd::Menu(Menu::Sidebar(Popup::Trash))
            }
            Cmd::Network(address, _) if c.name.starts_with("place-") => {
                Cmd::Menu(Menu::Sidebar(Popup::Address(address.clone())))
            }
            Cmd::Sidebar(Command::Reconnect(address)) => {
                Cmd::Menu(Menu::Sidebar(Popup::Address(address.clone())))
            }
            _ => return None,
        })
    }
    pub(super) fn sidebar_menu(&self, popup: &Popup) -> Vec<Control> {
        match popup {
            Popup::Device(v) => {
                let Some(i) = self.files.storage.volumes.iter().position(|n| n == &**v) else {
                    return vec![];
                };
                let mut items = vec![];
                if v.filesystem {
                    items.push(button(
                        "device-open",
                        if v.roots.is_empty() {
                            "Mount and open"
                        } else {
                            "Open folder"
                        },
                        device(v, Drive::Open(i)),
                        false,
                    ));
                }
                if v.eject || (v.removable && v.stop) || !v.roots.is_empty() {
                    items.push(button(
                        "device-remove",
                        if v.eject {
                            "Eject"
                        } else if v.removable && v.stop {
                            "Power off"
                        } else {
                            "Unmount"
                        },
                        device(v, Drive::Eject(i)),
                        false,
                    ));
                }
                items.push(button(
                    "device-options",
                    "Device actions…",
                    device(v, Drive::Menu(i)),
                    false,
                ));
                items
            }
            Popup::Section(id) => self
                .section_rows(id)
                .into_iter()
                .map(|line| {
                    let visible = !self.sidebar.prefs.hidden.contains(&line.key);
                    let mut row = button(
                        &format!("visibility-{}", line.main.name),
                        &line.main.label,
                        Cmd::Sidebar(Command::Visibility(line.key)),
                        false,
                    );
                    row.checked = Some(visible);
                    row
                })
                .collect(),
            Popup::Address(address) => vec![button(
                "place-open",
                "Open",
                Cmd::Network(address.clone(), false),
                false,
            )],
            Popup::Trash => vec![
                button("place-open", "Open", Cmd::File(Op::Bin), false),
                button("empty-trash", "Empty Trash…", Cmd::File(Op::EmptyTrash), false),
            ],
            Popup::Place(path, mark, key) => {
                let mut list = vec![
                    button("place-open", "Open", Cmd::Open(path.clone()), false),
                    button(
                        "place-tab",
                        "Open in new tab",
                        Cmd::OpenTab(path.clone(), false),
                        false,
                    ),
                    button(
                        "place-window",
                        "Open in new window",
                        Cmd::OpenTab(path.clone(), true),
                        false,
                    ),
                ];
                if let Some(i) =
                    mark.filter(|i| self.marks.get(*i).is_some_and(|m| m.path == *path))
                {
                    list.push(button(
                        "place-rename",
                        "Rename bookmark…",
                        Cmd::Start(Edit::Rename(i)),
                        false,
                    ));
                    list.push(button(
                        "place-remove",
                        "Remove bookmark",
                        Cmd::Remove(i),
                        false,
                    ));
                }
                list.push(button(
                    "place-hide",
                    "Hide shortcut",
                    Cmd::Sidebar(Command::Visibility(key.clone())),
                    false,
                ));
                list.push(button(
                    "place-info",
                    "Properties",
                    Cmd::Inspect(path.clone()),
                    false,
                ));
                list
            }
        }
    }
    pub(super) fn sidebar_action(&mut self, c: Command) -> io::Result<()> {
        match c {
            Command::Show(mode) => {
                let mode = if mode == 0 && self.side == 0 {
                    self.sidebar.previous
                } else if mode == self.side {
                    0
                } else {
                    mode
                };
                if self.side > 0 {
                    self.sidebar.previous = self.side
                }
                self.side = mode;
                self.follow = None;
                self.managed = None;
                self.side_top = 0;
                self.sidebar.cursor = (mode == 2).then(|| self.work.pane().path.clone());
                self.tree_focus = mode == 2;
            }
            Command::Section(id) => {
                self.sidebar.prefs = SidebarPrefs::toggle(&self.prefs, true, id)?
            }
            Command::Visibility(id) => {
                self.sidebar.prefs = SidebarPrefs::toggle(&self.prefs, false, &id)?
            }
            Command::Tree(p) => self.work.pane_mut().route(Route::Open(p))?,
            Command::Device(v, a) => {
                let i = match a {
                    Drive::Open(i) | Drive::Menu(i) | Drive::Eject(i) => i,
                    _ => return Ok(()),
                };
                if self.files.storage.volumes.get(i) != Some(&*v) {
                    return Err(io::Error::other("Device changed"));
                }
                self.storage_action(a)?
            }
            Command::Connect => {
                self.dispatch(Cmd::Start(Edit::Location), 0)?;
                if let Some(ed) = self.editor.as_mut() {
                    ed.change("")
                }
            }
            Command::Reconnect(s) => self.network(s, false)?,
        }
        Ok(())
    }
    pub(super) fn sidebar_key(&mut self, key: &str) -> bool {
        if self.side != 2 {
            return false;
        }
        if matches!(key, "Tab" | "F6" | "Escape") {
            self.sidebar.cursor = None;
            return false;
        }
        let focus =
            self.sidebar
                .cursor
                .clone()
                .or_else(|| match &self.controls.get(self.keyboard?)?.cmd {
                    Cmd::Sidebar(Command::Tree(path)) | Cmd::Branch(path) => Some(path.clone()),
                    _ => None,
                });
        let Some(current) = focus else { return false };
        let entries = self.tree.rows();
        let Some(i) = entries.iter().position(|r| r.0 == current) else {
            return false;
        };
        let n = entries.len() - 1;
        let mut next = current.clone();
        match key {
            "Up" => next = entries[i.saturating_sub(1)].0.clone(),
            "Down" => next = entries[(i + 1).min(n)].0.clone(),
            "Page_Up" => next = entries[i.saturating_sub(self.side_len)].0.clone(),
            "Page_Down" => next = entries[(i + self.side_len).min(n)].0.clone(),
            "Home" => next = entries[0].0.clone(),
            "End" => next = entries[n].0.clone(),
            "Right" if !self.tree.expanded.contains(&current) => {
                if let Err(e) = self.tree.expand(current) {
                    self.work.pane_mut().message = e.to_string()
                }
            }
            "Right" => {
                if i < n && entries[i + 1].1 > entries[i].1 {
                    next = entries[i + 1].0.clone()
                }
            }
            "Left" if self.tree.expanded.contains(&current) => self.tree.collapse(&current),
            "Left" => {
                next.pop();
            }
            "Return" | "KP_Enter" | "space" => {
                self.handle(Cmd::Open(current), 0);
                return true;
            }
            "Menu" | "F10" => {
                let row = self.controls.iter().position(
                    |c| matches!(&c.cmd, Cmd::Sidebar(Command::Tree(p)) if *p == current),
                );
                match row {
                    Some(row) => self.context_at(row),
                    None => self.handle(Cmd::Menu(Menu::Crumb(current)), 0),
                }
                return true;
            }
            _ => return false,
        }
        self.keyboard = None;
        self.sidebar.cursor = Some(next);
        self.tree_focus = true;
        self.dirty = true;
        true
    }
    pub(super) fn scroll(&mut self, point: [f64; 2], down: bool, horizontal: bool) {
        let [x, y, w, h] = self.sidebar.bounds.map(f64::from);
        if self.files.showing() || self.editor.is_some() {
            return;
        }
        if point[0] >= x && point[0] < x + w && point[1] >= y && point[1] < y + h {
            self.handle(Cmd::SidePage(down), 0)
        } else {
            let side = self.side_at(point).unwrap_or(self.focus_side);
            if self.book(side).is_some_and(|b| b.pane().in_trash()) {
                self.handle(Cmd::Page(down), 0)
            } else {
                self.scroll_by(side, horizontal, if down { 1 } else { -1 }, false);
            }
        }
    }
}
