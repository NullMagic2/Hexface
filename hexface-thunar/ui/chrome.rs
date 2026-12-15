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
    Virtual,
    Sidebar(sidebar::Popup),
    Trash(usize, Option<trash::Identity>),
    Tools,
    Fields,
    Tab(usize, usize),
    Crumb(PathBuf),
    About,
    Views,
    DefaultViews,
}
pub(super) struct MenuState {
    pub menu: Menu,
    pub cursor: usize,
    pub parent: Option<usize>,
}
pub(super) struct ChromeState {
    pub theme: crate::icon_theme::IconTheme,
    pub icon_settings: Option<crate::xfconf::Binding<String>>,
    revision: u64,
    scale: u32,
    icons: BTreeMap<(&'static str, u32), Option<std::sync::Arc<crate::image::ImagePixels>>>,
    links: BTreeMap<(&'static str, u32), std::sync::Arc<crate::image::ImagePixels>>,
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
            icon_settings: crate::xfconf::Binding::icon_theme(theme.clone()).ok(),
            revision: theme.revision(),
            scale: 120,
            theme,
            icons: BTreeMap::new(),
            links: BTreeMap::new(),
            config: Chrome::load(dir),
            checked: Instant::now(),
            path: PathBuf::new(),
            space: None,
            reader: None,
            requested: Instant::now(),
        }
    }
}
// Native controls allocate square icon slots. Preserve the aspect ratio of
// rectangular theme artwork by centering it once, before caching the raster.
fn center_icon(
    pixels: std::sync::Arc<crate::image::ImagePixels>,
) -> Option<std::sync::Arc<crate::image::ImagePixels>> {
    use crate::geometry::PixelDimensions;
    use crate::surface::{CpuSurface, RgbaPixel};

    let dims = pixels.dimensions();
    let (w, h) = (dims.width(), dims.height());
    if w == h {
        return Some(pixels);
    }
    let side = w.max(h);
    let mut square = CpuSurface::new(
        PixelDimensions::new(side, side).ok()?,
        RgbaPixel::TRANSPARENT,
    )
    .ok()?;
    square
        .blit(
            pixels.surface(),
            dims.bounds(),
            i64::from((side - w) / 2),
            i64::from((side - h) / 2),
        )
        .ok()?;
    Some(std::sync::Arc::new(crate::image::ImagePixels::new(
        square,
        pixels.profile(),
    )))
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
            "zoom-out",
            "zoom-in",
            "view-grid",
            "view-list",
            "view-compact",
            "view-list-details",
            "view-reveal",
            "view-preview",
            "tab-new",
            "window-new",
            "edit-undo",
            "edit-redo",
        ]
        .get(id)?;
        let symbolic = match id {
            0 => "go-previous-symbolic",
            1 => "go-next-symbolic",
            2 => "go-up-symbolic",
            3 => "user-home-symbolic",
            4 => "view-refresh-symbolic",
            6 => "system-search-symbolic",
            _ => return self.raster(name, size, scale),
        };
        self.raster(symbolic, size, scale)
            .or_else(|| self.raster(name, size, scale))
    }
    pub fn file_icon(
        &mut self,
        name: &'static str,
        size: u32,
        scale: u32,
        link: bool,
    ) -> Option<(u32, std::sync::Arc<crate::image::ImagePixels>)> {
        let (_, pixels) = self
            .raster(name, size, scale)
            .or_else(|| match name {
                "application-x-deb" => self.raster("package-x-generic", size, scale),
                "text-x-patch" => self.raster("text-x-script", size, scale),
                _ => None,
            })
            .or_else(|| self.raster("text-x-generic", size, scale))?;
        if !link {
            return Some((size, pixels));
        }
        let side = pixels.dimensions().width();
        if let Some(icon) = self.links.get(&(name, side)) {
            return Some((size, icon.clone()));
        }
        let Some((_, badge)) =
            self.raster("emblem-symbolic-link", (side * 2 / 5).max(9).min(side), 120)
        else {
            return Some((size, pixels));
        };
        let mut surface = pixels.surface().clone();
        let y = side.saturating_sub(badge.dimensions().height());
        if surface
            .blit(
                badge.surface(),
                badge.dimensions().bounds(),
                0,
                i64::from(y),
            )
            .is_err()
        {
            return Some((size, pixels));
        }
        let marked = std::sync::Arc::new(crate::image::ImagePixels::new(surface, pixels.profile()));
        if self.links.len() >= 64 {
            self.links.clear();
        }
        self.links.insert((name, side), marked.clone());
        Some((size, marked))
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
                        .and_then(center_icon)
                })
        });
        image.as_ref().map(|p| (size, p.clone()))
    }
}
fn command_help(c: &Control, lang: &locale::Locale) -> String {
    let text = match &c.cmd {
        Cmd::Nav(Action::Back) => "Return to the previous folder",
        Cmd::Nav(Action::Forward) => "Go to the next folder in history",
        Cmd::Nav(Action::Up) => "Open the parent folder",
        Cmd::Nav(Action::Hidden) => "Show or hide files whose names begin with a dot",
        Cmd::Menu(Menu::Views) => "Choose how to display files in this folder",
        Cmd::Menu(Menu::Fields) => "Choose which details appear in the status bar",
        Cmd::Menu(Menu::Tools) => "Choose and arrange the toolbar buttons",
        Cmd::AlwaysShowTabs => "Keep the tab strip visible for a single folder",
        Cmd::Breadcrumbs => "Switch between an editable path and folder buttons",
        Cmd::View(Mode::Icons) => "Display files as a grid of icons",
        Cmd::View(Mode::Compact) => "Display files in compact columns",
        Cmd::View(Mode::Details) => "Display a list with file details",
        Cmd::Zoom(true) => "Increase the size of file icons",
        Cmd::Zoom(false) => "Decrease the size of file icons",
        Cmd::Preview => "Show or hide a preview of the selected file",
        Cmd::Columns => "Choose and arrange the columns in the detailed list",
        Cmd::New => "Open the current folder in a new tab",
        Cmd::Window => "Open the current folder in a new window",
        Cmd::Split => "Show or hide a second file pane",
        Cmd::Tool(id, delta) => {
            return format!(
                "{} {}",
                lang.tr(match delta {
                    -1 => "Move earlier ·",
                    1 => "Move later ·",
                    _ => "Show or hide ·",
                }),
                lang.tr(TOOLS[*id].1)
            );
        }
        Cmd::FieldToggle(i) => {
            if lang.pt {
                return format!(
                    "Mostrar ou ocultar {} na barra de status",
                    lang.tr(FIELDS[*i]).to_lowercase()
                );
            }
            return format!(
                "Show or hide {} in the status bar",
                FIELDS[*i].to_lowercase()
            );
        }
        Cmd::None if lang.pt => return format!("{} indisponível aqui", lang.tr(&c.label)),
        Cmd::None => return format!("{} is unavailable here", c.label),
        _ => {
            return c
                .tip
                .clone()
                .unwrap_or_else(|| c.label.replace("    ", "  ·  "));
        }
    };
    text.into()
}
fn op(label: &str, op: Op) -> Control {
    button(&format!("file-{op:?}"), label, Cmd::File(op), false)
}
fn item(name: &str, label: &str, cmd: Cmd) -> Control {
    button(name, label, cmd, false)
}
impl View {
    pub(super) fn poll_chrome(&mut self) {
        let chrome = &mut self.chrome;
        if let Some(binding) = &chrome.icon_settings {
            binding.sync();
        }
        if chrome.revision != chrome.theme.revision() || chrome.scale != self.scale {
            chrome.icons.clear();
            chrome.links.clear();
            chrome.revision = chrome.theme.revision();
            chrome.scale = self.scale;
            viewport::clear_widths();
            self.dirty = true;
        }
        if self.chrome.checked.elapsed() >= Duration::from_millis(300) {
            self.reload_options();
        }
        let state = &mut self.chrome;
        if state.checked.elapsed() >= Duration::from_millis(300) {
            state.checked = Instant::now();
            self.settings.check_local(&self.prefs);
            let next = Chrome::load(&self.prefs);
            if state.config != next {
                state.config = next;
                self.dirty = true
            }
        }
        let p = &self.work.pane().path;
        if !state.config.fields[1]
            || self.work.pane().remote().is_some()
            || self.work.pane().in_trash()
        {
            state.reader = None;
            state.space = None;
            state.path.clear();
            return;
        }
        if &state.path != p
            || state.reader.is_none() && state.requested.elapsed() >= Duration::from_secs(15)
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
        if let Some(state) = &self.menu {
            let items = self.menu_items(&state.menu);
            if let Some(c) = items.get(state.cursor) {
                return self
                    .settings
                    .lang
                    .caption(&command_help(c, &self.settings.lang));
            }
        }
        let lang = &self.settings.lang;
        let binary = self.input.options.binary;
        let fields = self.chrome.config.fields;
        let mut parts = vec![];
        if fields[0] || p.pending() || !p.message.is_empty() || p.query.is_some() {
            if p.pending() || !p.message.is_empty() || p.in_trash() || p.query.is_some() {
                if p.message.is_empty() && p.pending() {
                    parts.push(lang.tr("Reading folder…").into());
                } else if p.message.is_empty() && (p.in_trash() || p.query.is_some()) {
                    if let Some(list) = p.trash() {
                        parts.push(lang.tr("Trash").into());
                        parts.push(lang.count(list.items.len(), "item", "items"));
                        if !list.errors.is_empty() {
                            parts.push(format!("{} {}", list.errors.len(), lang.tr("unreadable")));
                        }
                    } else if let Some(q) = &p.query {
                        parts.push(format!(
                            "{} “{q}”",
                            lang.tr(if p.searching() {
                                "Searching"
                            } else {
                                "Results for"
                            })
                        ));
                        parts.push(lang.count(p.order.len(), "item", "items"));
                    }
                    if !p.selection.names.is_empty() {
                        parts.push(lang.selected(p.selection.names.len()));
                    }
                } else {
                    parts.push(lang.caption(&p.status()));
                }
            } else {
                let selected = &p.selection.names;
                let mut folders = 0;
                let mut files = 0;
                let mut bytes = Some(0u128);
                for e in p
                    .order
                    .iter()
                    .filter_map(|&i| p.rows().get(i))
                    .filter(|e| selected.is_empty() || selected.contains(&e.name))
                {
                    if e.directory {
                        folders += 1;
                    } else {
                        files += 1;
                        bytes = bytes.zip(e.size).map(|(n, b)| n + u128::from(b));
                    }
                }
                if !selected.is_empty() {
                    if selected.len() == 1 {
                        parts.push(display(selected.iter().next().unwrap()));
                    }
                    parts.push(lang.selected(selected.len()));
                }
                if folders > 0 {
                    parts.push(lang.count(folders, "folder", "folders"));
                }
                if files > 0 {
                    let mut totals = lang.count(files, "file", "files");
                    if let Some(n) = bytes {
                        totals.push_str(&format!(" ({})", lang.size(n, binary, true)));
                    }
                    parts.push(totals);
                } else if folders == 0 {
                    parts.push(lang.count(0, "item", "items"));
                }
                if p.unreadable() > 0 {
                    parts.push(format!("{} {}", p.unreadable(), lang.tr("unreadable")));
                }
            }
        }
        if fields[1] && !p.in_trash() && p.remote().is_none() && self.chrome.path == p.path {
            if let Some(bytes) = self.chrome.space {
                let space = lang.size(bytes.into(), binary, false);
                parts.push(if lang.pt {
                    format!("Espaço livre: {space}")
                } else {
                    format!("{space} free")
                })
            }
        }
        if p.selection.names.len() == 1 {
            if let Some(entry) = p
                .rows()
                .iter()
                .find(|e| p.selection.names.contains(&e.name))
            {
                if fields[2] {
                    parts.push(lang.field(Field::Kind, entry, binary))
                }
                if fields[3] {
                    parts.push(lang.field(Field::Modified, entry, binary))
                }
            }
        }
        if fields[4] {
            let n = p.rows().iter().filter(|e| e.hidden).count();
            parts.push(if lang.pt {
                format!("{n} ocultos exibidos")
            } else {
                format!("{n} hidden shown")
            })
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
        if !self.enabled(&cmd) {
            return Ok(());
        }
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
                let defaults = Chrome::default();
                next.order = defaults.order;
                next.hidden = defaults.hidden;
            }
            Cmd::AlwaysShowTabs => next.always_show_tabs = !next.always_show_tabs,
            Cmd::Breadcrumbs => {
                next.breadcrumbs = !next.breadcrumbs;
                next.hidden.retain(|&id| id != 5);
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
            Menu::Virtual => vec![op("Open", Op::Open(false))],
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
                item(
                    "view-breadcrumbs",
                    "Breadcrumb location bar",
                    Cmd::Breadcrumbs,
                ),
                item("view-tabs", "Always show tabs", Cmd::AlwaysShowTabs),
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
                item(
                    "view-hidden",
                    "Show hidden files    Ctrl+H",
                    Cmd::Nav(Action::Hidden),
                ),
                item("view-zoom-in", "Zoom in    Ctrl++", Cmd::Zoom(true)),
                item("view-zoom-out", "Zoom out    Ctrl+−", Cmd::Zoom(false)),
                item("view-zoom-reset", "Normal size    Ctrl+0", Cmd::ResetZoom),
                item("view-first", "Folders first", Cmd::First),
                item("view-multi", "Multiple selection", Cmd::Multi),
                item("view-columns", "Configure columns…", Cmd::Columns),
                item("view-preview", "Preview pane    F12", Cmd::Preview),
                item("click-mode", self.input.options.caption(), Cmd::ClickMode),
                item("hover-select", "Select on hover", Cmd::Hover),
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
            Menu::Views => vec![
                item("choose-Icons", "Icons    Ctrl+1", Cmd::View(Mode::Icons)),
                item(
                    "choose-Details",
                    "Detailed list    Ctrl+2",
                    Cmd::View(Mode::Details),
                ),
                item(
                    "choose-Compact",
                    "Compact list    Ctrl+3",
                    Cmd::View(Mode::Compact),
                ),
                item(
                    "default-views",
                    "Default for new folders    ›",
                    Cmd::Menu(Menu::DefaultViews),
                ),
            ],
            Menu::DefaultViews => {
                let current = Mode::preferred(&self.prefs);
                [
                    ("Last used view", None),
                    ("Icons", Some(Mode::Icons)),
                    ("Detailed list", Some(Mode::Details)),
                    ("Compact list", Some(Mode::Compact)),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (label, mode))| {
                    let mut c = button(
                        &format!("default-view-{i}"),
                        label,
                        Cmd::DefaultView(mode),
                        false,
                    );
                    c.checked = Some(current == mode);
                    c
                })
                .collect()
            }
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
                .map(|(i, name)| button(&format!("status-{i}"), name, Cmd::FieldToggle(i), false))
                .collect(),
            Menu::Tools => {
                let mut rows = vec![];
                for &id in &self.chrome.config.order {
                    let (name, label, _) = TOOLS[id];
                    rows.push(item(&format!("tool-{name}"), label, Cmd::Tool(id, 0)));
                    rows.push(item(&format!("earlier-{name}"), "↑", Cmd::Tool(id, -1)));
                    rows.push(item(&format!("later-{name}"), "↓", Cmd::Tool(id, 1)));
                }
                rows.push(item("restore-tools", "Restore defaults", Cmd::ResetTools));
                rows
            }
        };
        if matches!(m, Menu::Main(0)) && (self.other.is_some() || self.work.tabs.len() > 1) {
            items.insert(
                2,
                item(
                    "detach",
                    "Move tab to new window",
                    Cmd::Notebook(self.focus_side, self.work.active, TabAction::Detach),
                ),
            );
        }
        for c in &mut items {
            c.checked = match &c.cmd {
                Cmd::Nav(Action::Hidden) => Some(p.hidden),
                Cmd::First => Some(p.layout.folders_first),
                Cmd::Multi => Some(self.multi),
                Cmd::Split => Some(self.other.is_some()),
                Cmd::Preview => Some(self.input.options.preview),
                Cmd::Hover => Some(self.input.options.hover),
                Cmd::AlwaysShowTabs => Some(self.chrome.config.always_show_tabs),
                Cmd::Breadcrumbs => Some(self.chrome.config.breadcrumbs),
                Cmd::FieldToggle(i) => self.chrome.config.fields.get(*i).copied(),
                Cmd::Tool(id, 0) => Some(!self.chrome.config.hidden.contains(id)),
                Cmd::View(mode) => Some(p.layout.mode == *mode),
                Cmd::DefaultView(_) => c.checked,
                _ => None,
            };
            for (i, old) in ["F5", "F2", "F3", "F9", "F12"].into_iter().enumerate() {
                if let Some(prefix) = c.label.strip_suffix(old)
                    && prefix.ends_with("    ")
                {
                    c.label = format!("{prefix}{}", self.settings.keys.0[i]);
                    break;
                }
            }
            if !matches!(c.cmd, Cmd::Open(_) | Cmd::File(Op::Action(_)))
                && !c.name.starts_with("visibility-")
                && !c.name.starts_with("mark-")
            {
                c.label = self.settings.lang.caption(&c.label);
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
            Cmd::DefaultView(_) => !self.settings.locked("/default-view"),
            Cmd::ResetTools | Cmd::Tool(..) => !self.settings.locked("/toolbar"),
            Cmd::Breadcrumbs => !self.settings.locked("/breadcrumbs"),
            Cmd::AlwaysShowTabs => !self.settings.locked("/always-show-tabs"),
            Cmd::FieldToggle(_) => !self.settings.locked("/status-fields"),
            Cmd::Preview | Cmd::PreviewResize => !self.settings.locked("/preview-pane"),
            Cmd::Hover => !self.settings.locked("/hover-select"),
            Cmd::ClickMode => !self.settings.locked("/click-mode"),
            Cmd::Zoom(true) => p.layout.zoom < hexface_thunar::view::Layout::MAX_ZOOM,
            Cmd::Zoom(false) => p.layout.zoom > hexface_thunar::view::Layout::MIN_ZOOM,
            Cmd::ResetZoom => p.layout.zoom != 100,
            Cmd::File(
                Op::Copy(_) | Op::Open(_) | Op::Trash | Op::Bulk | Op::Edit(Form::Rename),
            ) => !p.selection.names.is_empty(),
            _ => true,
        }
    }
    pub(super) fn menu_key(&mut self, key: &str, mods: u32) -> bool {
        if mods & 8 != 0 {
            let mnemonics = if self.settings.lang.pt {
                ["a", "e", "v", "i", "f", "j"]
            } else {
                ["f", "e", "v", "g", "b", "h"]
            };
            if let Some(i) = mnemonics.iter().position(|k| key.eq_ignore_ascii_case(k)) {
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
            Menu::Main(i) => out
                .iter()
                .find(|c| c.name == MENUS[*i].0)
                .map_or(0, |c| c.bounds[0]),
            _ => 0,
        };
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
        let h = h.saturating_sub(30);
        let rh = (h.saturating_sub(32) / count).clamp(1, 32);
        let max = (h.saturating_sub(32) / rh).saturating_sub(1).max(1) as usize;
        let cols = if !tools && items.len() > max { cols } else { 1 };
        let tool_cols = if tools && count * 26 > h.saturating_sub(32) && w >= 520 {
            2
        } else {
            1
        };
        let cols = if tools { tool_cols } else { cols };
        let cell_width = items
            .iter()
            .map(|c| viewport::text_width(&c.label))
            .max()
            .unwrap_or(0)
            .saturating_add(if tools { 112 } else { 56 })
            .clamp(256, 460);
        let width = (cols * cell_width).min(w);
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
        let left = x.saturating_sub(1);
        border.bounds = [left, top - 1, (x + width + 1).min(w) - left, 1];
        out.push(border);

        let mut y = top;
        if tools {
            let rows = (count - 1).div_ceil(cols);
            let rh = (h.saturating_sub(32) / (rows + 1)).clamp(1, 32);
            let cell = width / cols;
            let arrow = 36.min(cell / 4);
            for (i, entry) in items.iter_mut().enumerate() {
                entry.menu_index = Some(i);
                entry.active = i == state.cursor;
                let index = i as u32 / 3;
                let left = x + index / rows * cell;
                let top = top + index % rows * rh;
                entry.bounds = match i % 3 {
                    0 if i == TOOLS.len() * 3 => [left, top, cell, rh],
                    0 => [left, top, cell - arrow * 2, rh],
                    1 => [left + cell - arrow * 2, top, arrow, rh],
                    _ => [left + cell - arrow, top, arrow, rh],
                };
            }
            y = top + rows * rh;
            out.extend(items);
        } else {
            let page = max * cols as usize;
            let skip = state.cursor / page * page;
            for (i, mut entry) in items.into_iter().enumerate().skip(skip).take(page) {
                entry.menu_index = Some(i);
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

#[cfg(test)]
#[test]
fn rectangular_icons_retain_their_pixels_and_centered_transparency() {
    use crate::color::RgbProfile;
    use crate::geometry::PixelDimensions;
    use crate::image::ImagePixels;
    use crate::surface::{CpuSurface, RgbaPixel};
    use std::sync::Arc;

    let ink = RgbaPixel::new(25, 65, 120, 200);
    for (w, h) in [(28, 14), (14, 28), (56, 28), (28, 56), (22, 11), (28, 28)] {
        let surface = CpuSurface::new(PixelDimensions::new(w, h).unwrap(), ink).unwrap();
        let original = Arc::new(ImagePixels::new(surface, RgbProfile::Srgb));
        let result = center_icon(original.clone()).unwrap();
        let side = w.max(h);
        assert_eq!(
            result.dimensions(),
            PixelDimensions::new(side, side).unwrap()
        );
        assert_eq!(Arc::ptr_eq(&original, &result), w == h);
        let left = (side - w) / 2;
        let top = (side - h) / 2;
        for y in 0..side {
            for x in 0..side {
                let inside = (left..left + w).contains(&x) && (top..top + h).contains(&y);
                let expected = if inside { ink } else { RgbaPixel::TRANSPARENT };
                assert_eq!(result.surface().pixel(x, y), Some(expected));
            }
        }
    }
}
