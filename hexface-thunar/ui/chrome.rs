//! The same menu commands, customization and status model serve both backends.
use super::*;
use files::storage::Action as Drive;
use hexface_thunar::chrome::{Chrome, FIELDS, TOOLS};
use scene::{button, row};
pub(super) const MENUS: [(&str, &str); 6] = [
    ("file", "File"),
    ("edit", "Edit"),
    ("view", "View"),
    ("go-menu", "Go"),
    ("bookmarks", "Bookmarks"),
    ("help", "Help"),
];
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Menu {
    Main(usize),
    Selection(bool),
    Background,
    Sidebar(sidebar::Popup),
    Trash(usize, Option<trash::Identity>),
    Tools,
    Fields,
    Tab(usize, usize),
    Crumb(PathBuf),
    About,
    Views,
}
pub(super) struct MenuState {
    pub menu: Menu,
    pub cursor: usize,
    pub parent: Option<usize>,
}
pub(super) struct ChromeState {
    pub theme: crate::icon_theme::IconTheme,
    icons: BTreeMap<(&'static str, u32), Option<std::sync::Arc<crate::image::ImagePixels>>>,
    pub config: Chrome,
    checked: Instant,
    path: PathBuf,
    space: Option<u64>,
    reader: Option<Task<u64>>,
    requested: Instant,
}
impl ChromeState {
    pub fn new(dir: &Path) -> Self {
        let theme = crate::icon_theme::IconTheme::new();
        // Minimal compositor sessions may provide only an application data root.
        let system = Path::new("/usr/share/icons");
        if !theme.get_search_path().iter().any(|p| p == system) {
            let _ = theme.append_search_path(system);
        }
        let _ = theme.set_custom_theme(Some("Adwaita"));
        Self {
            theme,
            icons: BTreeMap::new(),
            config: Chrome::load(dir),
            checked: Instant::now(),
            path: PathBuf::new(),
            space: None,
            reader: None,
            requested: Instant::now(),
        }
    }
}
impl ChromeState {
    pub fn icon(
        &mut self,
        id: usize,
        size: u32,
        scale: u32,
    ) -> Option<(u32, std::sync::Arc<crate::image::ImagePixels>)> {
        if size < 14 {
            return None;
        }
        let &name = [
            "go-previous",
            "go-next",
            "go-up",
            "user-home",
            "view-refresh",
            "document-edit",
            "edit-find",
            "view-dual",
            "bookmark-new",
            "sidebar-show",
        ]
        .get(id)?;
        self.raster(name, size, scale)
    }
    pub fn raster(
        &mut self,
        name: &'static str,
        size: u32,
        scale: u32,
    ) -> Option<(u32, std::sync::Arc<crate::image::ImagePixels>)> {
        if size < 8 {
            return None;
        }
        let edge = (size * scale + 60) / 120;
        if self.icons.len() > 80 {
            self.icons.clear()
        }
        let image = self.icons.entry((name, edge)).or_insert_with(|| {
            [name.to_string(), format!("{name}-symbolic")]
                .into_iter()
                .find_map(|n| {
                    self.theme
                        .load_icon(
                            &n,
                            edge,
                            crate::icon_theme::IconLookupFlags {
                                force_size: true,
                                ..Default::default()
                            },
                        )
                        .ok()
                })
        });
        image.as_ref().map(|p| (size, p.clone()))
    }
}
fn op(label: &str, op: Op) -> Control {
    button(&format!("file-{op:?}"), label, Cmd::File(op), false)
}
fn item(name: &str, label: &str, cmd: Cmd) -> Control {
    button(name, label, cmd, false)
}
impl View {
    pub(super) fn poll_chrome(&mut self) {
        let state = &mut self.chrome;
        if state.checked.elapsed() >= Duration::from_millis(300) {
            state.checked = Instant::now();
            let next = Chrome::load(&self.prefs);
            if state.config != next {
                state.config = next;
                self.dirty = true
            }
        }
        let p = &self.work.pane().path;
        if state.config.fields[1]
            && (&state.path != p
                || state.reader.is_none() && state.requested.elapsed() >= Duration::from_secs(15))
        {
            if &state.path != p {
                state.space = None
            }
            state.path = p.clone();
            let path = p.clone();
            state.reader = Task::once(move |_| hexface_thunar::chrome::free_space(&path)).ok();
            state.requested = Instant::now();
        }
        if let Some(answer) = state.reader.as_ref().and_then(|r| r.rx.try_recv().ok()) {
            state.reader = None;
            state.space = answer.ok();
            self.dirty = true;
        }
    }
    pub(super) fn status_text(&self) -> String {
        let p = self.work.pane();
        let fields = self.chrome.config.fields;
        let mut parts = vec![];
        if fields[0] || p.pending() || !p.message.is_empty() || p.query.is_some() {
            parts.push(p.status())
        }
        if fields[1] && p.remote().is_none() && self.chrome.path == p.path {
            if let Some(bytes) = self.chrome.space {
                parts.push(format!("{:.1} GiB free", bytes as f64 / 1073741824.0))
            }
        }
        if p.selection.names.len() == 1 {
            if let Some(entry) = p
                .rows()
                .iter()
                .find(|e| p.selection.names.contains(&e.name))
            {
                if fields[2] {
                    parts.push(Field::Kind.value(entry))
                }
                if fields[3] {
                    parts.push(Field::Modified.value(entry))
                }
            }
        }
        if fields[4] {
            parts.push(format!(
                "{} hidden shown",
                p.rows().iter().filter(|e| e.hidden).count()
            ))
        }
        if fields[5] {
            parts.push(format!("{}%", p.layout.zoom))
        }
        if parts.is_empty() {
            parts.push(
                p.remote()
                    .map_or_else(|| display(p.path.as_os_str()), |f| f.address.clone()),
            )
        }
        self.files.status() + &parts.join("   ·   ")
    }
    pub(super) fn edit_chrome(&mut self, cmd: Cmd) -> io::Result<()> {
        let mut next = Chrome::load(&self.prefs);
        match cmd {
            Cmd::Tool(id, delta) => {
                if let Some(i) = next.order.iter().position(|&v| v == id) {
                    if delta == 0 {
                        if next.hidden.contains(&id) {
                            next.hidden.retain(|&v| v != id)
                        } else {
                            next.hidden.push(id)
                        }
                    } else {
                        let target = i
                            .saturating_add_signed(delta as isize)
                            .min(next.order.len() - 1);
                        next.order.swap(i, target);
                        if let Some(state) = &mut self.menu {
                            state.cursor = target * 3 + if delta < 0 { 1 } else { 2 }
                        }
                    }
                }
            }
            Cmd::ResetTools => {
                next.order = Chrome::default().order;
                next.hidden.clear()
            }
            Cmd::FieldToggle(i) => {
                if let Some(b) = next.fields.get_mut(i) {
                    *b = !*b
                }
            }
            _ => return Ok(()),
        }
        next.save(&self.prefs)?;
        self.chrome.config = next;
        Ok(())
    }
    pub(super) fn chrome_context(&mut self, i: usize) -> bool {
        if self.menu.is_some() {
            self.handle(Cmd::DismissMenu, 0);
            return true;
        }
        let Some(c) = self.controls.get(i) else {
            return false;
        };
        if let Some(cmd) = self.side_context(c) {
            self.handle(cmd, 0);
            return true;
        }
        let m = match &c.cmd {
            Cmd::Trash(cmd) => Menu::Trash(cmd.side, cmd.item.clone()),
            Cmd::Notebook(side, id, _) => Menu::Tab(*side, *id),
            Cmd::Open(p) if c.name.starts_with("crumb-") || c.name == "root" => {
                Menu::Crumb(p.clone())
            }
            _ if c.name == "status" => Menu::Fields,
            _ if c.toolbar => Menu::Tools,
            _ => return false,
        };
        self.handle(Cmd::Menu(m), 0);
        true
    }
    pub(super) fn open_menu(&mut self, menu: Menu) {
        if matches!(menu, Menu::Main(_)) {
            self.context_anchor = None
        }
        let parent = match &self.menu {
            Some(MenuState {
                menu: Menu::Main(i),
                ..
            }) if !matches!(menu, Menu::Main(_)) => Some(*i),
            _ => None,
        };
        self.menu = Some(MenuState {
            menu,
            cursor: 0,
            parent,
        });
    }
    fn menu_items(&self, m: &Menu) -> Vec<Control> {
        let p = self.work.pane();
        let mut items = match m {
            Menu::Background => vec![
                op("New folder    Ctrl+Shift+N", Op::Edit(Form::Folder)),
                op("New file…", Op::Edit(Form::File)),
                op("Paste    Ctrl+V", Op::Paste(false)),
                item(
                    "background-reload",
                    "Reload    F5",
                    Cmd::Nav(Action::Refresh),
                ),
                item("background-view", "View   ›", Cmd::Menu(Menu::Views)),
                op("Preferences", Op::Preferences),
            ],
            Menu::Selection(more) => self.files.selection_menu(*more),
            Menu::Sidebar(popup) => self.sidebar_menu(popup),
            Menu::Trash(side, entry) => self.trash_menu(*side, entry),
            Menu::Main(0) => vec![
                item("new-window", "New window    Ctrl+N", Cmd::Window),
                item("new-tab", "New tab    Ctrl+T", Cmd::New),
                op("New folder…", Op::Edit(Form::Folder)),
                op("New file…", Op::Edit(Form::File)),
                op("Open", Op::Open(false)),
                op("Open with…", Op::Open(true)),
                op("Properties    Alt+Enter", Op::Info),
                op("Move to Trash", Op::Trash),
                op(
                    if self.files.indicator() {
                        "Browse Trash ●"
                    } else {
                        "Browse Trash"
                    },
                    Op::Bin,
                ),
                op("Copy", Op::Copy(false)),
                op("Paste", Op::Paste(false)),
                op("Undo", Op::Undo),
                op("Devices", Op::Storage(Drive::List)),
                op("Media settings", Op::Storage(Drive::Defaults)),
                op("Preferences", Op::Preferences),
                op("All file actions…", Op::Menu),
                item("close-tab", "Close tab    Ctrl+W", Cmd::Close),
            ],
            Menu::Main(1) => vec![
                op("Undo    Ctrl+Z", Op::Undo),
                op("Redo    Ctrl+Y", Op::Redo),
                op("Cut    Ctrl+X", Op::Copy(true)),
                op("Copy    Ctrl+C", Op::Copy(false)),
                op("Paste    Ctrl+V", Op::Paste(false)),
                op("Rename    F2", Op::Edit(Form::Rename)),
                op("Bulk rename…", Op::Bulk),
                item("select-all", "Select all    Ctrl+A", Cmd::All),
                item(
                    "select-pattern",
                    "Select by pattern…",
                    Cmd::Start(Edit::Pattern),
                ),
                item("invert", "Invert selection", Cmd::Invert),
                op("Preferences", Op::Preferences),
            ],
            Menu::Main(2) => vec![
                item("views", "File views    ›", Cmd::Menu(Menu::Views)),
                item("view-tools", "Edit toolbar…    ›", Cmd::Menu(Menu::Tools)),
                item("view-status", "Status bar    ›", Cmd::Menu(Menu::Fields)),
                item("view-split", "Split view    F3", Cmd::Split),
                item(
                    "view-sidebar",
                    "Toggle sidebar    F9",
                    Cmd::Sidebar(sidebar::Command::Show(0)),
                ),
                item(
                    "view-places",
                    "Shortcuts    Ctrl+B",
                    Cmd::Sidebar(sidebar::Command::Show(1)),
                ),
                item(
                    "view-tree",
                    "Tree    Ctrl+E",
                    Cmd::Sidebar(sidebar::Command::Show(2)),
                ),
                item("view-hidden", "Show hidden files", Cmd::Nav(Action::Hidden)),
                item("view-zoom-in", "Zoom in", Cmd::Zoom(true)),
                item("view-zoom-out", "Zoom out", Cmd::Zoom(false)),
                item("view-first", "Folders first", Cmd::First),
                item("view-multi", "Multiple selection", Cmd::Multi),
                item("view-columns", "Configure columns…", Cmd::Columns),
                item(
                    "view-preview",
                    if self.input.options.preview {
                        "✓ Preview pane"
                    } else {
                        "Preview pane"
                    },
                    Cmd::Preview,
                ),
                item("click-mode", self.input.options.caption(), Cmd::ClickMode),
                item(
                    "hover-select",
                    if self.input.options.hover {
                        "✓ Select on hover"
                    } else {
                        "Select on hover"
                    },
                    Cmd::Hover,
                ),
            ],
            Menu::Main(3) => vec![
                item("go-back", "Back    Alt+←", Cmd::Nav(Action::Back)),
                item("go-forward", "Forward    Alt+→", Cmd::Nav(Action::Forward)),
                item("go-up", "Parent    Alt+↑", Cmd::Nav(Action::Up)),
                item("go-home", "Home    Alt+Home", Cmd::Open(self.home.clone())),
                item(
                    "go-location",
                    "Open location…    Ctrl+L",
                    Cmd::Start(Edit::Location),
                ),
                op("Trash", Op::Bin),
            ],
            Menu::Main(4) => {
                let mut rows = vec![item("add-mark", "Add bookmark    Ctrl+D", Cmd::Bookmark)];
                for (i, mark) in self.marks.iter().enumerate() {
                    rows.push(item(
                        &format!("mark-{i}"),
                        &mark.label,
                        Cmd::Open(mark.path.clone()),
                    ))
                }
                rows
            }
            Menu::Main(_) => vec![item(
                "about",
                "About Hexface Thunar    ›",
                Cmd::Menu(Menu::About),
            )],
            Menu::About => vec![
                item(
                    "version",
                    &format!("Hexface Thunar {}", env!("CARGO_PKG_VERSION")),
                    Cmd::None,
                ),
                item("help-text", "F6 controls   •   F3 split", Cmd::None),
                item(
                    "help-location",
                    "Ctrl+L location   •   Tab complete",
                    Cmd::None,
                ),
            ],
            Menu::Views => [Mode::Details, Mode::Icons, Mode::Compact]
                .into_iter()
                .map(|mode| {
                    button(
                        &format!("choose-{mode:?}"),
                        &format!("{mode:?}"),
                        Cmd::View(mode),
                        p.layout.mode == mode,
                    )
                })
                .collect(),
            Menu::Tab(side, i) => {
                let action = |name, label, act| item(name, label, Cmd::Notebook(*side, *i, act));
                let mut rows = vec![
                    action("tab-duplicate", "Duplicate tab", TabAction::Duplicate),
                    action(
                        "tab-move-left",
                        "Move left",
                        TabAction::Move(i.saturating_sub(1)),
                    ),
                    action("tab-move-right", "Move right", TabAction::Move(i + 1)),
                ];
                if self.other.is_some() {
                    rows.push(action("tab-other", "Move to other pane", TabAction::Other))
                }
                if self.other.is_some() || self.work.tabs.len() > 1 {
                    rows.push(action(
                        "tab-detach",
                        "Move to new window",
                        TabAction::Detach,
                    ))
                }
                rows.push(action("tab-close", "Close tab", TabAction::Close));
                rows
            }
            Menu::Crumb(path) => vec![
                item("crumb-open", "Open", Cmd::Open(path.clone())),
                item(
                    "crumb-tab",
                    "Open in new tab",
                    Cmd::OpenTab(path.clone(), false),
                ),
                item(
                    "crumb-window",
                    "Open in new window",
                    Cmd::OpenTab(path.clone(), true),
                ),
                item("crumb-copy", "Copy path", Cmd::CopyPath(path.clone())),
            ],
            Menu::Fields => FIELDS
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    button(
                        &format!("status-{i}"),
                        &format!(
                            "{}  {name}",
                            if self.chrome.config.fields[i] {
                                "✓"
                            } else {
                                "○"
                            }
                        ),
                        Cmd::FieldToggle(i),
                        false,
                    )
                })
                .collect(),
            Menu::Tools => {
                let mut rows = vec![];
                for &id in &self.chrome.config.order {
                    let (name, label, _) = TOOLS[id];
                    rows.push(item(
                        &format!("tool-{name}"),
                        &format!(
                            "{}  {label}",
                            if self.chrome.config.hidden.contains(&id) {
                                "○"
                            } else {
                                "✓"
                            }
                        ),
                        Cmd::Tool(id, 0),
                    ));
                    rows.push(item(&format!("earlier-{name}"), "↑", Cmd::Tool(id, -1)));
                    rows.push(item(&format!("later-{name}"), "↓", Cmd::Tool(id, 1)));
                }
                rows.push(item("restore-tools", "Restore defaults", Cmd::ResetTools));
                rows
            }
        };
        for c in &mut items {
            for (i, old) in ["F5", "F2", "F3", "F9", "F12"].into_iter().enumerate() {
                if let Some(prefix) = c.label.strip_suffix(old)
                    && prefix.ends_with("    ")
                {
                    c.label = format!("{prefix}{}", self.settings.keys.0[i]);
                    break;
                }
            }
            if !self.enabled(&c.cmd) {
                c.cmd = Cmd::None
            }
        }
        items
    }
    pub(super) fn enabled(&self, c: &Cmd) -> bool {
        if self.trash_blocks(c) || self.network_blocks(c) {
            return false;
        }
        let p = self.work.pane();
        match c {
            Cmd::Nav(a) => p.can_navigate(*a),
            Cmd::File(
                Op::Copy(_) | Op::Open(_) | Op::Trash | Op::Bulk | Op::Edit(Form::Rename),
            ) => !p.selection.names.is_empty(),
            _ => true,
        }
    }
    pub(super) fn menu_key(&mut self, key: &str, mods: u32) -> bool {
        if mods & 8 != 0 {
            if let Some(i) = ["f", "e", "v", "g", "b", "h"]
                .iter()
                .position(|k| key.eq_ignore_ascii_case(k))
            {
                self.handle(Cmd::Menu(Menu::Main(i)), 0);
                return true;
            }
        }
        if self.menu.is_none() {
            if key == "F10" && mods & 1 == 0 {
                self.handle(Cmd::Menu(Menu::Main(0)), 0);
                return true;
            }
            return false;
        }
        let state = self.menu.as_ref().unwrap();
        let items = self.menu_items(&state.menu);
        let n = items.len();
        if n == 0 {
            self.handle(Cmd::DismissMenu, 0);
            return true;
        }
        let selected = state.cursor.min(n - 1);
        let command = items[selected].cmd.clone();
        let cmd = match key {
            "Escape" | "F10" => Cmd::DismissMenu,
            "Left" if matches!(state.menu, Menu::Selection(true)) => {
                Cmd::Menu(Menu::Selection(false))
            }
            "Left" if matches!(state.menu, Menu::Views) && self.context_anchor.is_some() => {
                Cmd::Menu(Menu::Background)
            }
            "Left" if state.parent.is_some() => Cmd::Menu(Menu::Main(state.parent.unwrap())),
            "Right" if matches!(command, Cmd::Menu(_)) => command,
            "Left" | "Right" => {
                if let Menu::Main(i) = state.menu {
                    Cmd::Menu(Menu::Main((i + if key == "Left" { 5 } else { 1 }) % 6))
                } else {
                    Cmd::DismissMenu
                }
            }
            "Return" | "KP_Enter" | "space" if command != Cmd::None => command,
            "Tab" | "Down" | "Up" | "Home" | "End" => {
                let reverse = key == "Up" || key == "End" || key == "Tab" && mods & 1 != 0;
                let mut i = match key {
                    "Home" => n - 1,
                    "End" => 0,
                    _ => selected,
                };
                for _ in 0..n {
                    i = if reverse {
                        (i + n - 1) % n
                    } else {
                        (i + 1) % n
                    };
                    if items[i].cmd != Cmd::None {
                        break;
                    }
                }
                self.menu.as_mut().unwrap().cursor = i;
                self.dirty = true;
                return true;
            }
            _ => return true,
        };
        self.handle(cmd, 0);
        true
    }
    pub(super) fn paint_menu(&self, out: &mut Vec<Control>, w: u32, h: u32) {
        let Some(state) = &self.menu else { return };
        let mut items = self.menu_items(&state.menu);
        let tools = matches!(state.menu, Menu::Tools);
        let start = match &state.menu {
            Menu::Main(i) => *i * 80,
            _ => 0,
        } as u32;
        let cols = if tools || items.len() as u32 * 28 + 62 <= h {
            1
        } else {
            (w / 220).clamp(1, 2)
        };
        let count = if tools {
            items.len() / 3 + 2
        } else {
            items.len().div_ceil(cols as usize) + 1
        } as u32;
        let rh = (h.saturating_sub(32) / count).clamp(10, 32);
        let max = (h.saturating_sub(32) / rh).saturating_sub(1).max(1) as usize;
        let cols = if !tools && items.len() > max { cols } else { 1 };
        let width = (cols * 256).min(w);
        let [ax, ay] = self.context_anchor.unwrap_or([start, 30]);
        let x = ax.min(w - width);
        let top = if self.context_anchor.is_some() {
            ay.min(h.saturating_sub(count * rh + 2)).max(1)
        } else {
            30
        };
        // Close on an outside click. Keep only the menubar live beneath a menu.
        for c in out.iter_mut().filter(|c| c.bounds[1] > 0) {
            c.cmd = Cmd::DismissMenu;
        }
        let base = out.len();
        let mut border = item("menu-border", "", Cmd::DismissMenu);
        border.bounds = [x.saturating_sub(1), top - 1, width + 2, 1];
        out.push(border);

        let mut y = top;
        if tools {
            for (i, entry) in items.iter_mut().enumerate() {
                entry.active = i == state.cursor;
                entry.bounds = match i % 3 {
                    0 => [x, y, width.saturating_sub(80), rh],
                    1 => [x + width.saturating_sub(80), y, 40, rh],
                    _ => [x + width.saturating_sub(40), y, 40, rh],
                };
                if i % 3 == 2 || i == TOOLS.len() * 3 {
                    y += rh
                }
            }
            out.extend(items);
        } else {
            let page = max * cols as usize;
            let skip = state.cursor / page * page;
            for (i, mut entry) in items.into_iter().enumerate().skip(skip).take(page) {
                entry.active = i == state.cursor;
                entry.bounds = [
                    x + ((i - skip) / max) as u32 * (width / cols),
                    top + ((i - skip) % max) as u32 * rh,
                    width / cols,
                    rh,
                ];
                out.push(entry);
                y = y.max(top + (((i - skip) % max + 1) as u32) * rh);
            }
        }
        row(
            out,
            [x, y, width, rh],
            vec![item("file-Dismiss", "Close    Esc", Cmd::DismissMenu)],
        );
        out[base].bounds[3] = y + rh + 2 - top;
        for c in &mut out[base..] {
            c.popup = true
        }
    }
}
