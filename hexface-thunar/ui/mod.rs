//! Both native windows use the same page, navigation worker and path semantics.
use super::*;
use hexface_thunar::{Action, Browser, display, local_path, uri};
use hexface_thunar::{
    navigation::*,
    view::{Field, Mode},
    workspace::*,
};
use std::{
    ffi::{OsStr, OsString},
    fs, io,
    path::Path,
    time::Instant,
};
mod address;
mod chrome;
pub(super) mod creation;
mod drag;
mod notebook;
mod menus;
use menus::Menu;
#[cfg(test)]
#[path = "../tests/ui/menus.rs"]
mod menu_tests;
use notebook::{Gesture, TabAction};
mod files;
pub(crate) mod host;
mod locale;
mod preferences;
use files::Clipboard;
use files::{Files, Form, Op};
use hexface_thunar::exchange;
mod interaction;
mod menu_host;
mod native;
mod previews;
pub(super) mod removal;
mod scene;
mod viewport;
use hexface_thunar::viewport::{Rail, Viewport};
mod sidebar;
mod trash;
mod x11;
use scene::Control;
pub(crate) use x11::browser_targets;
/// The text in the language of this login.
pub(crate) fn translated(text: &'static str) -> &'static str {
    locale::Locale::current().tr(text)
}

/// A managed desktop installation may have only the session executable.
/// Send shortcut requests through the same parser as the standalone command.
/// Leave calls with display, scale or diagnostic options to the session host.
pub fn desktop_entry(args: &[String]) -> Option<Result<()>> {
    match args {
        [flag] if flag == "--show-trash" => Some(show_trash()),
        [flag, uri] if matches!(flag.as_str(), "--files" | "--files-all") => {
            let mut args = vec![OsString::from("--standalone")];
            if flag == "--files-all" {
                args.push("--show-hidden".into());
            }
            args.extend(["--".into(), uri.into()]);
            Some(command(args.into_iter()))
        }
        _ => None,
    }
}

pub fn command(args: impl Iterator<Item = OsString>) -> Result<()> {
    let args = args.collect::<Vec<_>>();
    if matches!(args.as_slice(), [flag] if flag == "--show-trash") {
        return show_trash();
    }
    let opts =
        hexface_thunar::integration::Options::parse(&std::env::current_dir()?, args.into_iter())?;
    if opts.help {
        println!(
            "hexface-thunar [--window] [--show-hidden] [--show-trash] [--bulk-rename] [--file-manager] [--daemon] [--standalone] [--list] [--display DISPLAY] [--] [PATH|URI ...]\nUse --save-session, --restore or --quit for instance control."
        );
        return Ok(());
    }
    if opts.version {
        println!("hexface-thunar {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    for warning in &opts.warnings {
        eprintln!("hexface-thunar: {warning}")
    }
    if opts.list {
        let path = opts.paths[0].clone();
        let show = opts.hidden;
        let browser = Browser::open(&path, show)?;
        let folder = browser.folder();
        let rows=folder.entries.iter().map(|e|Ok(serde_json::json!({"name":display(&e.name),"uri":uri(&folder.path.join(&e.name))?,
            "directory":e.directory,"link":e.link,"size":e.size}))).collect::<std::io::Result<Vec<_>>>()?;
        println!(
            "{}",
            serde_json::json!({"folder":uri(&folder.path)?,"items":rows,"selected":browser.selected(),"skipped":folder.skipped})
        );
        return Ok(());
    }
    host::launch(opts, false)
}

/// Open the native trash browser with its restore and empty actions.
fn show_trash() -> Result<()> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("No home directory")?;
    host::launch(
        hexface_thunar::integration::Options {
            paths: vec![home],
            independent: true,
            window: true,
            ..Default::default()
        },
        true,
    )
}
pub(super) fn run(location: String, hidden: bool, app: &Rc<App>) -> Result<()> {
    let path = local_path(Path::new("/"), location.as_ref())?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    let prefs = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("hexface/thunar");
    let view = View::initial(path, hidden, home, prefs)?;
    x11::open(app, view)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edit {
    File(Form),
    Location,
    Search,
    Pattern,
    Rename(usize),
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Cmd {
    Trash(trash::Command),
    Sidebar(sidebar::Command),
    Menu(Menu),
    Tool(usize, i8),
    ResetTools,
    WindowControl(crate::WindowControlRequest),
    Breadcrumbs,
    AlwaysShowTabs,
    FieldToggle(usize),
    Notebook(usize, usize, TabAction),
    Divider,
    NewAt(usize),
    OpenTab(PathBuf, bool),
    EditPoint,
    Completion(usize),
    CrumbBack,
    CrumbNext,
    CopyPath(PathBuf),
    File(Op),
    Nav(Action),
    Page(bool),
    Scroll(usize, bool, i8, Rail),
    Blank(usize),
    Resize(usize, Field),
    Preview,
    PreviewResize,
    SideResize,
    Network(String, bool),
    NetworkActions,
    ClickMode,
    MiddleTab,
    CloseMiddle,
    ActivateTab,
    Binary,
    Reset(preferences::Section),
    Hover,
    CancelSearch,
    Tab(usize),
    New,
    Close,
    CloseWindow,
    CloseAll,
    ShiftTab(bool),
    Window,
    Split,
    Focus(usize),
    Side,
    SidePage(bool),
    Start(Edit),
    Accept,
    Cancel,
    Complete,
    Insert(String),
    Open(PathBuf),
    Inspect(PathBuf),
    Document(PathBuf),
    Branch(PathBuf),
    Bookmark,
    BookmarkFolder(PathBuf),
    Manage(usize),
    Remove(usize),
    MoveMark(usize, bool),
    View(Mode),
    Zoom(bool),
    ResetZoom,
    DefaultView(Option<Mode>),
    Columns,
    Field(Field),
    Width(bool),
    Reorder,
    Toggle,
    First,
    Sort(Field),
    Pick(usize, usize),
    Multi,
    Invert,
    All,
    Unselect,
    ForgetView,
    Stop,
    None,
}
struct Editor {
    kind: Edit,
    text: String,
    anchor: Option<usize>,
    choices: Vec<String>,
    pending: Option<Task<Vec<String>>>,
    cursor: usize,
    caret: usize,
}
struct View {
    own_controls: bool,
    maximized: bool,
    window_action: Option<crate::WindowControlRequest>,
    /// A new window size the view asks for, as the transfers window does for its details.
    resize: Option<[u32; 2]>,
    /// Asks the window manager to minimize the window, as the transfers window's Hide does.
    iconify: bool,
    registration: host::Registration,
    additional: std::collections::VecDeque<Self>,
    initial_size: [u32; 2],
    origin: Option<[i32; 2]>,
    sidebar_width: Option<u32>,
    token: String,
    settings: preferences::Settings,
    keyboard: Option<usize>,
    outputs: Vec<String>,
    files: Files,
    work: Workspace,
    other: Option<Workspace>,
    focus_side: usize,
    split_ratio: u32,
    split_bounds: [u32; 2],
    gesture: Option<Gesture>,
    drag_point: [f64; 2],
    chrome: chrome::ChromeState,
    menu: Option<menus::Request>,
    /// What the highlighted menu row does, for the status bar.
    hint: Option<String>,
    context_anchor: Option<[u32; 2]>,
    prefs: PathBuf,
    home: PathBuf,
    places: Vec<PlaceRow>,
    marks: Vec<Bookmark>,
    place_check: Instant,
    sidebar: sidebar::Sidebar,
    submitted: Option<Editor>,
    side: u8,
    side_top: usize,
    side_len: usize,
    tree: Tree,
    follow: Option<PathBuf>,
    tree_focus: bool,
    managed: Option<usize>,
    editor: Option<Editor>,
    field: RefCell<Option<address::Field>>,
    column: Option<Field>,
    multi: bool,
    crumb_offset: usize,
    capacity: [usize; 2],
    dirty: bool,
    spawn: Option<Tab>,
    controls: Vec<Control>,
    size: [u32; 2],
    scale: u32,
    previews: previews::Previews,
    ports: [Viewport; 2],
    input: interaction::Input,
    drag: Option<drag::Drag>,
}
impl View {
    fn new(tab: Tab, home: PathBuf, prefs: PathBuf) -> Self {
        let sidebar = sidebar::Sidebar::new(&prefs);
        let mut v = Self {
            own_controls: false,
            maximized: false,
            window_action: None,
            resize: None,
            iconify: false,
            input: interaction::Input::new(&prefs),
            ports: [Viewport::default(); 2],
            registration: host::Registration::new(),
            additional: Default::default(),
            initial_size: [1060, 610],
            origin: None,
            sidebar_width: sidebar.saved_width(),
            token: String::new(),
            settings: Default::default(),
            keyboard: None,
            outputs: vec![],
            files: Files::default(),
            work: Workspace::new(tab),
            other: None,
            focus_side: 0,
            split_ratio: 500,
            split_bounds: [0; 2],
            gesture: None,
            drag_point: [0.; 2],
            chrome: chrome::ChromeState::new(&prefs),
            menu: None,
            hint: None,
            context_anchor: None,
            sidebar,
            submitted: None,
            prefs,
            home,
            places: vec![],
            marks: vec![],
            place_check: Instant::now(),
            side: 1,
            side_top: 0,
            side_len: 1,
            tree: Tree::default(),
            follow: None,
            tree_focus: false,
            managed: None,
            editor: None,
            field: RefCell::default(),
            column: None,
            multi: false,
            crumb_offset: 0,
            capacity: [10; 2],
            dirty: true,
            spawn: None,
            controls: vec![],
            size: [0; 2],
            scale: 120,
            previews: Default::default(),
            drag: None,
        };
        v.settings.check_local(&v.prefs);
        v.settings.check_policy();
        v.refresh_places();
        v
    }
    fn window_title(&self) -> String {
        if self.files.renaming() {
            return format!("{} — Hexface Thunar", self.settings.lang.tr("Bulk rename"));
        }
        if self.files.progress_window() {
            return format!("{} — Hexface Thunar", self.settings.lang.tr("Transfers"));
        }
        let pane = self.work.pane();
        let name = if let Some(f) = pane.remote() {
            hexface_thunar::remote::virtual_label(&f.address)
                .map_or_else(|| f.address.clone(), |s| self.settings.sidebar_label(s))
        } else if pane.in_trash() {
            self.settings.sidebar_label("Trash")
        } else {
            caption(&pane.path)
        };
        format!("{name} — Hexface Thunar")
    }
    fn child(&mut self) -> Option<Self> {
        if let Some(v) = self.progress_child(self.work.tabs.is_empty()) {
            return Some(v);
        }
        if let Some(child) = self.additional.pop_front() {
            return Some(child);
        }
        self.spawn
            .take()
            .map(|tab| Self::new(tab, self.home.clone(), self.prefs.clone()))
    }
    fn refresh_places(&mut self) {
        self.place_check = Instant::now();
        let marks = bookmarks(&self.prefs);
        let mut next = places(
            &self.home,
            &marks,
            &fs::read_to_string("/proc/self/mountinfo").unwrap_or_default(),
        );
        // UDisks owns managed devices. Keep independent kernel mounts as ordinary places.
        let managed = &self.files.storage.volumes;
        next.retain(|r| {
            r.bookmark.is_some()
                || r.kind != PlaceKind::Device
                || !managed.iter().any(|v| v.roots.contains(&r.path))
        });
        if next != self.places || marks != self.marks {
            let retired: Vec<_> = self
                .places
                .iter()
                .filter(|r| {
                    r.kind == PlaceKind::Network && !next.iter().any(|row| row.path == r.path)
                })
                .map(|r| r.path.clone())
                .collect();
            if !retired.is_empty() {
                if let Err(e) = self.retire_mounts(&retired) {
                    self.work.pane_mut().message = e.to_string();
                }
            }
            self.managed = self
                .managed
                .and_then(|i| self.marks.get(i))
                .and_then(|m| marks.iter().position(|b| b.path == m.path));
            self.places = next;
            self.marks = marks;
            self.dirty = true;
        }
    }
    fn poll(&mut self) {
        if self.work.tabs.is_empty() {
            return;
        }
        if self.files.progress_window() {
            self.poll_progress();
            return;
        }
        if let Err(e) = self.host_poll() {
            self.work.pane_mut().message = e.to_string();
            self.dirty = true
        }
        if self.work.tabs.is_empty() {
            return;
        }
        self.poll_settings();
        self.poll_chrome();
        if let Err(e) = self.poll_storage() {
            self.work.pane_mut().message = e.to_string();
            self.dirty = true
        }
        self.dirty |= self.files.poll_indicator(&self.home);
        if let Err(e) = self.poll_files() {
            self.work.pane_mut().message = e.to_string();
            self.dirty = true
        }
        self.input_tick();
        self.spring();
        self.dirty |= self.previews.poll();
        self.dirty |= self.sidebar.poll_history();
        for (index, p) in std::iter::once(self.work.pane_mut())
            .chain(self.other.iter_mut().map(Workspace::pane_mut))
            .enumerate()
        {
            match p.poll() {
                Ok(changed) => {
                    if index == 0 && !p.pending() {
                        self.submitted = None
                    }
                    self.dirty |= changed
                }
                Err(e) => {
                    if index == 0 && self.submitted.is_some() {
                        self.editor = self.submitted.take();
                    }
                    p.message = e.to_string();
                    self.dirty = true
                }
            }
        }
        if self.place_check.elapsed() > Duration::from_secs(2) && self.editor.is_none() {
            self.refresh_places()
        }
        let path = &self.work.pane().path;
        if self.follow.as_ref() != Some(path) {
            self.crumb_offset = 0;
            if self.side == 2 {
                if let Err(e) = self.tree.follow(path) {
                    self.work.pane_mut().message = e.to_string();
                }
                self.tree_focus = true;
            }
            self.follow = Some(self.work.pane().path.clone());
            self.dirty = true;
        }
        match if self.side == 2 {
            self.tree.poll()
        } else {
            Ok(false)
        } {
            Ok(true) => {
                self.dirty = true;
                if let Some(cursor) = &mut self.sidebar.cursor {
                    let entries = self.tree.rows();
                    while !entries.iter().any(|row| row.0 == *cursor)
                        && cursor
                            .parent()
                            .is_some_and(|parent| self.tree.children.contains_key(parent))
                    {
                        cursor.pop();
                        self.tree_focus = true;
                    }
                }
            }
            Err(e) => {
                self.work.pane_mut().message = e.to_string();
                self.dirty = true
            }
            _ => (),
        }
        if let Some(ed) = &mut self.editor {
            if let Some(done) = ed.pending.as_ref().and_then(|t| t.rx.try_recv().ok()) {
                ed.pending = None;
                match done {
                    Ok(opts) => {
                        ed.choices = opts;
                        if !ed.choices.is_empty() {
                            ed.choose(0)
                        } else {
                            self.work.pane_mut().message = "No matching location".into()
                        }
                    }
                    Err(e) => self.work.pane_mut().message = e.to_string(),
                }
                self.dirty = true;
            }
        }
    }
    fn location_text(&self) -> String {
        let p = self.work.pane();
        if p.in_trash() {
            "trash:///".into()
        } else if let Some(folder) = p.remote() {
            folder.address.clone()
        } else {
            p.path
                .to_str()
                .map(str::to_owned)
                .or_else(|| uri(&p.path).ok())
                .unwrap_or_else(|| display(p.path.as_os_str()))
        }
    }
    fn handle(&mut self, c: Cmd, mods: u32) {
        if self.work.tabs.is_empty() {
            return;
        }
        if !matches!(c, Cmd::Pick(..)) {
            self.input.last = None;
        }
        self.dirty = true;
        self.keyboard = None;
        self.sidebar.cursor = None;
        self.menu = None;
        self.hint = None;
        self.files.forget_context();
        if !matches!(c, Cmd::Menu(_) | Cmd::File(Op::Context)) {
            self.context_anchor = None
        }
        if !matches!(
            c,
            Cmd::Menu(_) | Cmd::Tool(..) | Cmd::FieldToggle(_) | Cmd::ResetTools
        ) {
            self.submitted = None;
            self.work.pane_mut().message.clear();
        }
        if let Err(e) = self.dispatch(c, mods) {
            if self.files.in_preferences() {
                self.settings.notice = e.to_string();
                return;
            }
            if !self.work.tabs.is_empty() {
                let _ = self.operation(Op::Dismiss);
                self.work.pane_mut().message = e.to_string()
            }
        }
    }
    fn dispatch(&mut self, c: Cmd, mods: u32) -> io::Result<()> {
        use Cmd::*;
        let active = self.focus_side;
        let step = self.capacity[active];
        if matches!(c, Cancel)
            && let Some(Edit::File(form)) = self.editor.as_ref().map(|e| e.kind)
        {
            self.files.cancel_form(form);
        }
        if matches!(c, Cancel)
            && self
                .editor
                .as_ref()
                .is_some_and(|e| matches!(e.kind, Edit::File(Form::Network(_))))
        {
            self.editor = Option::None;
            self.files.return_to_network(Option::None);
            return Ok(());
        }
        if !matches!(
            c,
            Accept | Complete | Insert(_) | Start(_) | EditPoint | Completion(_) | Cmd::None
        ) {
            self.editor = Option::None;
        }
        if !matches!(c, Field(_) | Width(_) | Reorder | Toggle | Columns) {
            self.column = Option::None;
        }
        match c {
            _ if self.trash_blocks(&c) || self.network_blocks(&c) => (),
            WindowControl(action) => self.window_action = Some(action),
            Trash(cmd) => self.trash_action(cmd)?,
            Sidebar(cmd) => self.sidebar_action(cmd)?,
            File(op) => self.operation(op)?,
            Menu(m) => self.open_menu(m),
            Tool(..) | ResetTools | Breadcrumbs | AlwaysShowTabs | FieldToggle(_) => {
                self.edit_chrome(c)?
            }
            Notebook(side, index, action) => self.tab_action(side, index, action)?,
            NewAt(side) => {
                self.focus_book(side);
                self.work.add()?
            }
            OpenTab(path, window) => {
                let t = hexface_thunar::workspace::Tab::single(Pane::new(
                    path,
                    self.work.pane().hidden,
                    self.prefs.clone(),
                )?);
                if window {
                    self.spawn = Some(t)
                } else {
                    self.insert_folder_tab(t)
                }
            }
            CopyPath(path) => {
                self.files.clipboard = Some(Clipboard::Text(display(path.as_os_str())))
            }
            Completion(i) => {
                if let Some(ed) = &mut self.editor {
                    ed.choose(i)
                }
            }
            New => self.work.add()?,
            Close => {
                self.tab_action(active, self.work.active, TabAction::Close)?;
            }
            CloseWindow => {
                self.window_action = Some(crate::WindowControlRequest::Close);
            }
            CloseAll => host::close_all(),
            Inspect(path) => self.inspect_path(&path)?,
            Document(path) => self.document_form(&path)?,
            Unselect => self.work.pane_mut().selection = Default::default(),
            ForgetView => self.work.pane_mut().forget_view()?,
            Window => {
                self.spawn = Some(hexface_thunar::workspace::Tab::single(
                    self.work.pane().duplicate()?,
                ))
            }
            ShiftTab(right) => {
                let n = self.work.active;
                self.work
                    .reorder(if right { n + 1 } else { n.saturating_sub(1) })
            }
            Tab(i) if i < self.work.tabs.len() => self.work.active = i,
            Split => self.split()?,
            Focus(i) => self.focus_book(i),
            Preview | ClickMode | Hover | MiddleTab | CloseMiddle | ActivateTab | Binary => {
                self.configure_view(c)?
            }
            Reset(section) => self.reset_section(section)?,
            CancelSearch => self.work.pane_mut().cancel_search(),
            Scroll(side, horiz, dir, _) => self.scroll_by(side, horiz, dir as isize, true),
            Blank(side) => {
                self.focus_book(side);
                if mods & 5 == 0 {
                    self.work.pane_mut().selection = Default::default()
                }
            }
            Page(next) if self.work.pane().trash().is_none() => {
                self.scroll_by(active, false, if next { 1 } else { -1 }, true)
            }
            Page(next) => {
                let p = self.work.pane_mut();
                if next {
                    if p.top + step < p.trash().map_or(p.order.len(), |list| list.items.len()) {
                        p.top += step
                    }
                } else {
                    p.top = p.top.saturating_sub(step)
                }
            }
            Nav(a) if self.work.pane().can_navigate(a) => {
                self.work.pane_mut().route(Route::Go(a))?
            }
            Network(address, connect) => self.network(address, connect)?,
            NetworkActions => self.network_actions(Option::None)?,
            Open(path) => self.work.pane_mut().route(Route::Open(path))?,
            Pick(p, i) if self.book(p).is_some() => {
                self.focus_book(p);
                self.click_file(i, mods)?;
            }
            CrumbBack => {
                self.crumb_offset = (self.crumb_offset + 1)
                    .min(crumbs(&self.work.pane().path).len().saturating_sub(2))
            }
            CrumbNext => self.crumb_offset = self.crumb_offset.saturating_sub(1),
            Side => {
                self.sidebar.cursor = Option::None;
                self.side = (self.side + 1) % 3;
                self.follow = Option::None;
                self.side_top = 0;
                self.managed = Option::None
            }
            SidePage(next) => {
                self.side_top = if next {
                    self.side_top.saturating_add(1)
                } else {
                    self.side_top.saturating_sub(1)
                };
                self.tree_focus = false
            }
            Branch(p) => {
                if self.tree.expanded.contains(&p) {
                    self.tree.collapse(&p)
                } else {
                    self.tree.expand(p)?
                }
            }
            Start(kind) => {
                let p = self.work.pane();
                let text = match kind {
                    Edit::File(form) => return self.operation(Op::Edit(form)),
                    Edit::Location => self.location_text(),
                    Edit::Search => p.query.clone().unwrap_or_default(),
                    Edit::Pattern => "*".into(),
                    Edit::Rename(i) => self
                        .marks
                        .get(i)
                        .map(|b| b.label.clone())
                        .unwrap_or_default(),
                };
                self.editor = Some(Editor {
                    kind,
                    caret: text.len(),
                    text,
                    anchor: Some(0),
                    pending: Option::None,
                    choices: vec![],
                    cursor: 0,
                })
            }
            Insert(s) => {
                if let Some(e) = &mut self.editor {
                    e.change(&s);
                }
            }
            Complete => {
                if let Some(ed) = &mut self.editor {
                    if ed.text.contains("://") && !ed.text.starts_with("file:") {
                        return Ok(());
                    }
                    if !ed.choices.is_empty() {
                        ed.choose((ed.cursor + 1) % ed.choices.len());
                    } else {
                        let path = self.work.pane().path.clone();
                        let text = ed.text.clone();
                        ed.pending = Some(Task::once(move |stop| complete(&path, &text, stop))?)
                    }
                }
            }
            Accept => {
                if let Some(ed) = self.editor.take() {
                    let p = self.work.pane_mut();
                    match ed.kind {
                        Edit::File(form) => {
                            if self.name_error(form, &ed.text).is_some() {
                                self.editor = Some(ed);
                                return Ok(());
                            }
                            return self.file_accept(form, ed.text);
                        }
                        Edit::Location => {
                            if matches!(ed.text.as_str(), "trash:///" | "trash://") {
                                return p.route(Route::Trash);
                            }
                            if ed.text.contains("://") && !ed.text.starts_with("file:") {
                                return self.network(ed.text, false);
                            }
                            if let Err(e) = local_path(&p.path, ed.text.as_ref())
                                .and_then(|path| p.route(Route::Open(path)))
                            {
                                self.editor = Some(ed);
                                return Err(e);
                            }
                            self.submitted = Some(ed);
                        }
                        Edit::Pattern => p.select_pattern(Some(&ed.text)),
                        Edit::Search => p.find(ed.text)?,
                        Edit::Rename(i) => {
                            let mut m = self.marks.clone();
                            if let Some(b) = m.get_mut(i) {
                                if !ed.text.trim().is_empty() {
                                    b.label = ed.text;
                                    save_bookmarks(&self.prefs, &m)?;
                                    self.refresh_places()
                                }
                            }
                        }
                    }
                }
            }
            Bookmark | BookmarkFolder(_) => {
                let path = match c {
                    BookmarkFolder(path) => path,
                    _ => self.work.pane().path.clone(),
                };
                if !self.marks.iter().any(|b| b.path == path) {
                    let mut marks = self.marks.clone();
                    marks.push(hexface_thunar::navigation::Bookmark {
                        label: caption(&path),
                        path: path.clone(),
                    });
                    save_bookmarks(&self.prefs, &marks)?;
                    self.refresh_places()
                }
                self.side = 1;
                if let Some(i) = self
                    .places
                    .iter()
                    .position(|r| r.bookmark.is_some() && r.path == path)
                {
                    self.side_top = (i + 2).saturating_sub(self.side_len)
                }
            }
            Manage(i) => {
                self.managed = if self.managed == Some(i) {
                    Option::None
                } else {
                    Some(i)
                }
            }
            Remove(i) | MoveMark(i, _) if i < self.marks.len() => {
                let mut m = self.marks.clone();
                match c {
                    Remove(_) => {
                        m.remove(i);
                    }
                    MoveMark(_, down) => {
                        let j = if down {
                            (i + 1).min(m.len() - 1)
                        } else {
                            i.saturating_sub(1)
                        };
                        m.swap(i, j)
                    }
                    _ => (),
                }
                save_bookmarks(&self.prefs, &m)?;
                self.managed = Option::None;
                self.refresh_places();
            }
            Multi => self.multi = !self.multi,
            All => self.work.pane_mut().select_pattern(Some("*")),
            Invert => self.work.pane_mut().select_pattern(Option::None),
            Stop => self.work.pane_mut().stop_search(),
            Columns => {
                self.column = if self.column.is_some() {
                    Option::None
                } else {
                    Some(hexface_thunar::view::Field::Name)
                }
            }
            Field(f) => self.column = Some(f),
            Zoom(_) | ResetZoom | View(_) if !self.enabled(&c) => return Ok(()),
            DefaultView(mode) if self.enabled(&c) => Mode::set_preferred(&self.prefs, mode)?,
            DefaultView(_) => (),
            View(_) | Zoom(_) | ResetZoom | Sort(_) | First | Toggle | Reorder | Width(_) => {
                let p = self.work.pane_mut();
                let l = &mut p.layout;
                match c {
                    View(mode) => p.change_mode(mode),
                    ResetZoom => l.zoom = 100,
                    Zoom(up) => {
                        l.zoom = if up {
                            (l.zoom + 25).min(hexface_thunar::view::Layout::MAX_ZOOM)
                        } else {
                            (l.zoom - 25).max(hexface_thunar::view::Layout::MIN_ZOOM)
                        }
                    }
                    Sort(f) => l.change_sort(f),
                    First => l.folders_first = !l.folders_first,
                    _ => {
                        if let Some(f) = self.column {
                            let pos = l.columns.iter().position(|(k, _)| *k == f);
                            if matches!(c, Toggle) {
                                l.toggle(f)
                            } else if let Some(i) = pos {
                                let count = l.columns.len();
                                match c {
                                    Reorder => l.columns.swap(i, (i + 1) % count),
                                    Width(up) => {
                                        if f == hexface_thunar::view::Field::Name && !l.fixed_name {
                                            let total = l.columns.iter().map(|v| v.1).sum::<u32>()
                                                + if p.query.is_some() { 230 } else { 0 };
                                            l.columns[i].1 +=
                                                self.ports[active].bounds[2].saturating_sub(total);
                                            l.fixed_name = true;
                                        }
                                        let w = &mut l.columns[i].1;
                                        *w = if up {
                                            (*w + 32).min(4096)
                                        } else {
                                            (*w - 32).max(64)
                                        }
                                    }
                                    _ => (),
                                }
                            }
                        }
                    }
                }
                p.save_view()?;
            }
            _ => (),
        }
        Ok(())
    }
    fn key(&mut self, key: &str, mods: u32) {
        self.input.last = None;
        if self.work.tabs.is_empty() {
            return;
        }
        if key == "Escape" && self.cancel_pointer() {
            return;
        }
        if (self.drag.is_some() || self.gesture.is_some()) && key == "Escape" {
            self.input.cancelled = true;
            self.gesture = None;
            self.drag = None;
            self.dirty = true;
            return;
        }
        if self.is_dragging() {
            return;
        }
        let ctrl = mods & 4 != 0;
        let shift = mods & 1 != 0 || key == "ISO_Left_Tab";
        let key = if key == "ISO_Left_Tab" { "Tab" } else { key };
        if !self.files.showing()
            && let Some(title) = self.title_key(key, mods)
        {
            self.handle(Cmd::Menu(Menu::Main(title)), 0);
            return;
        }
        if self
            .editor
            .as_ref()
            .is_some_and(|e| matches!(e.kind, Edit::Location | Edit::Search))
        {
            if ctrl && matches!(key, "l" | "L" | "f" | "F") {
                let kind = if key.eq_ignore_ascii_case("l") {
                    Edit::Location
                } else {
                    Edit::Search
                };
                self.handle(Cmd::Start(kind), 0);
                return;
            }
            if ctrl && matches!(key, "Tab" | "Page_Up" | "Page_Down" | "t" | "T" | "w" | "W") {
                self.editor = None;
            }
        }
        if let Some(edit) = &mut self.editor {
            match key {
                "Escape" => self.handle(Cmd::Cancel, 0),
                "Return" | "KP_Enter" => self.handle(Cmd::Accept, 0),
                "Tab" if edit.kind == Edit::Location => self.handle(Cmd::Complete, 0),
                "a" | "A" if ctrl => {
                    edit.pending = None;
                    edit.choices.clear();
                    edit.anchor = Some(0);
                    edit.caret = edit.text.len();
                    self.dirty = true
                }
                "c" | "C" | "x" | "X" if ctrl => self.copy_text(key.eq_ignore_ascii_case("x")),
                "Up" | "Down" if !edit.choices.is_empty() => {
                    let n = edit.choices.len();
                    edit.choose((edit.cursor + if key == "Up" { n - 1 } else { 1 }) % n);
                    self.dirty = true
                }
                "Left" | "Right" | "Home" | "End" | "BackSpace" | "Delete" => {
                    edit.movement(key, shift, ctrl);
                    self.dirty = true;
                }
                _ if !ctrl => {
                    if let Some(ch) = crate::keyval_to_unicode(crate::keyval_from_name(key))
                        .or_else(|| key.chars().next().filter(|_| key.chars().count() == 1))
                    {
                        self.handle(Cmd::Insert(ch.to_string()), 0)
                    }
                }
                _ => (),
            }
            return;
        }
        if !self.files.showing() && !ctrl {
            if (key == "Menu" || shift && key == "F10")
                && let Some(i) = self.keyboard
            {
                self.context_at(i);
                return;
            }
            if mods & 8 == 0
                && (self.sidebar_key(key) || self.keyboard.is_none() && self.trash_key(key, shift))
            {
                return;
            }
        }
        // Preserve tab switching and split-pane focus even when a toolbar
        // button already has keyboard focus.
        let pane_tab = key == "Tab" && !self.files.showing() && (ctrl || self.other.is_some());
        if pane_tab {
            self.keyboard = None;
        } else if !ctrl && self.traverse(key, shift) {
            return;
        }
        if self.files.showing() {
            match key {
                "Escape" => self.handle(Cmd::File(Op::Dismiss), 0),
                "Page_Down" => self.handle(Cmd::File(Op::More(true)), 0),
                "Page_Up" => self.handle(Cmd::File(Op::More(false)), 0),
                _ => (),
            }
            return;
        }
        let n = self.work.tabs.len();

        // X11 keymaps can supply Mod1 with an unmodified function key.
        // The window manager handles its own global bindings first.
        if !ctrl
            && !shift
            && let Some(i) = self.settings.keys.0.iter().position(|k| k == key)
        {
            let c = match i {
                0 => Cmd::Nav(Action::Refresh),
                1 if self.work.pane().selection.names.len() > 1 => Cmd::File(Op::Bulk),
                1 => Cmd::File(Op::Edit(Form::Rename)),
                2 => Cmd::Split,
                3 => Cmd::Sidebar(sidebar::Command::Show(0)),
                _ => Cmd::Preview,
            };
            self.handle(c, 0);
            return;
        }
        let c = match key {
            "0" | "KP_0" if ctrl => Cmd::ResetZoom,
            "1" | "KP_1" if ctrl => Cmd::View(Mode::Icons),
            "2" | "KP_2" if ctrl => Cmd::View(Mode::Details),
            "3" | "KP_3" if ctrl => Cmd::View(Mode::Compact),
            "plus" | "equal" | "KP_Add" if ctrl => Cmd::Zoom(true),
            "minus" | "KP_Subtract" if ctrl => Cmd::Zoom(false),
            "e" | "E" if ctrl => Cmd::Sidebar(sidebar::Command::Show(2)),
            "b" | "B" if ctrl && !shift => Cmd::Sidebar(sidebar::Command::Show(1)),
            "x" | "X" if ctrl => Cmd::File(Op::Copy(true)),
            "c" | "C" if ctrl => Cmd::File(Op::Copy(false)),
            "v" | "V" if ctrl => Cmd::File(Op::Paste(shift)),
            "Delete" | "KP_Delete" => Cmd::File(if shift { Op::Erase } else { Op::Trash }),
            "z" | "Z" if ctrl => Cmd::File(if shift { Op::Redo } else { Op::Undo }),
            "y" | "Y" if ctrl => Cmd::File(Op::Redo),
            "o" | "O" if ctrl => Cmd::File(Op::Open(shift)),
            "j" | "J" if ctrl => Cmd::File(Op::Jobs),
            "n" | "N" if ctrl && shift => Cmd::File(Op::Edit(Form::Folder)),
            "Menu" | "F10" if shift || key == "Menu" => {
                if let Some(n) = self.work.pane().focus()
                    && let Some(i) = self
                        .controls
                        .iter()
                        .position(|c| matches!(c.cmd,Cmd::Pick(s,j) if s==self.focus_side&&n==j))
                {
                    self.context_at(i);
                    return;
                }
                Cmd::File(Op::Context)
            }
            "b" | "B" if ctrl && shift => Cmd::File(Op::Bulk),
            "Return" | "KP_Enter" if mods & 8 != 0 => Cmd::File(Op::Info),
            "Return" | "KP_Enter"
                if !ctrl
                    && self.work.pane().query.is_none()
                    && (self.work.pane().selection.names.len() > 1
                        || self.work.pane().focus().is_some_and(|i| {
                            !self.work.pane().rows()[self.work.pane().order[i]].directory
                        })) =>
            {
                let p = self.work.pane_mut();
                if let Some(i) = p.focus()
                    && !p.selection.names.contains(&p.rows()[p.order[i]].name)
                {
                    p.pick(i, false, false);
                }
                Cmd::File(Op::Open(false))
            }
            "t" | "T" if ctrl => Cmd::New,
            "w" | "W" if ctrl && shift => Cmd::CloseAll,
            "w" | "W" if ctrl => Cmd::Close,
            "q" | "Q" if ctrl => Cmd::CloseWindow,
            "n" | "N" if ctrl => Cmd::Window,
            "l" | "L" if ctrl => Cmd::Start(Edit::Location),
            "f" | "F" if ctrl => Cmd::Start(Edit::Search),
            "h" | "H" if ctrl => Cmd::Nav(Action::Hidden),
            "a" | "A" if ctrl => Cmd::All,
            "i" | "I" if ctrl => Cmd::Invert,
            "s" | "S" if ctrl => Cmd::Start(Edit::Pattern),
            "d" | "D" if ctrl => Cmd::Bookmark,
            "Tab" if ctrl && shift => Cmd::Tab((self.work.active + n - 1) % n),
            "Tab" if ctrl => Cmd::Tab((self.work.active + 1) % n),
            "Tab" if self.other.is_some() => Cmd::Focus(1 - self.focus_side),
            "Page_Up" if ctrl && shift => Cmd::ShiftTab(false),
            "Page_Down" if ctrl && shift => Cmd::ShiftTab(true),
            "Page_Up" if ctrl => Cmd::Tab((self.work.active + n - 1) % n),
            "Page_Down" if ctrl => Cmd::Tab((self.work.active + 1) % n),
            "Home" if mods & 8 != 0 => Cmd::Open(self.home.clone()),
            "Up" if mods & 8 != 0 => Cmd::Nav(Action::Up),
            "Left" | "Right"
                if mods & 8 == 0
                    && self.work.pane().layout.mode != Mode::Details
                    && !self.work.pane().in_trash() =>
            {
                self.move_cursor(key, ctrl, shift);
                return;
            }
            "Left" => Cmd::Nav(Action::Back),
            "Right" => Cmd::Nav(Action::Forward),
            "BackSpace" => Cmd::Nav(Action::Up),
            "Page_Up" | "Page_Down" if !self.work.pane().in_trash() => {
                self.move_cursor(key, ctrl, shift);
                return;
            }
            "Page_Up" => Cmd::Page(false),
            "Page_Down" => Cmd::Page(true),
            "Escape" if self.work.pane().searching() => Cmd::CancelSearch,
            "Escape" => Cmd::Stop,
            "Down" | "Up" | "Home" | "End" => {
                self.move_cursor(key, ctrl, shift);
                return;
            }
            "Return" | "KP_Enter" | "space" => {
                let p = self.work.pane_mut();
                if let Some(i) = p.focus() {
                    if key == "space" {
                        p.pick(i, false, true)
                    } else if let Some(index) = p.order.get(i).copied()
                        && p.remote().is_some()
                        && !p.rows()[index].directory
                    {
                        if let Err(e) = self.operation(Op::Open(false)) {
                            self.work.pane_mut().message = e.to_string()
                        }
                    } else if let Err(e) = p.activate(i, ctrl) {
                        p.message = e.to_string()
                    }
                }
                self.dirty = true;
                return;
            }
            _ => return,
        };
        self.handle(c, mods)
    }
}
