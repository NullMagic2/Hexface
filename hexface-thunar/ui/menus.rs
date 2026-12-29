//! Module: hexface_thunar.ui.menus
//! Purpose: List the commands of every Thunar menu for the current folder and selection.
//! Created: 2026-12-22
//! Architecture: The view model asks for a menu and the menu host shows it with HexTk popups.
//! Rows are the controls that the rest of the window uses, so one command serves the menus,
//! the toolbar and the keys. A label holds its shortcut after four spaces, a rule divides
//! groups, and a row whose command cannot run now has no command.
use super::*;
use files::storage::Action as Drive;
use hexface_thunar::chrome::{FIELDS, TOOLS};
use scene::button;

pub(super) const MENUS: [(&str, &str); 6] = [
    ("file", "File"),
    ("edit", "Edit"),
    ("view", "View"),
    ("go-menu", "Go"),
    ("bookmarks", "Bookmarks"),
    ("help", "Help"),
];

/// What stands between a label and its shortcut.
const SHORTCUT_GAP: &str = "    ";

/// The most document templates that one menu lists.
const TEMPLATE_LIMIT: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Menu {
    Main(usize),
    Selection,
    Background,
    Virtual,
    Sidebar(sidebar::Popup),
    Trash(usize, Option<trash::Identity>),
    Toolbar,
    Fields,
    Tab(usize, usize),
    Crumb(PathBuf),
    Views,
    DefaultViews,
    Location,
    SidePane,
    Arrange,
    Documents,
    SendTo,
}

/// A menu that the window has to show, at a point of its scene.
pub(super) struct Request {
    pub menu: Menu,
    pub at: [u32; 2],
}

/// The selection as the menus see it. The folder is set for a single one only.
pub(super) struct Picked {
    count: usize,
    pub(super) folder: Option<PathBuf>,
    files: bool,
}

fn op(label: &str, op: Op) -> Control {
    button(&format!("file-{op:?}"), label, Cmd::File(op), false)
}

fn item(name: &str, label: &str, cmd: Cmd) -> Control {
    button(name, label, cmd, false)
}

fn marked(mut row: Control, on: bool) -> Control {
    row.checked = Some(on);
    row
}

/// Joins the groups that have rows, with a rule between each two.
fn grouped(groups: impl IntoIterator<Item = Vec<Control>>) -> Vec<Control> {
    let mut rows = vec![];
    for group in groups.into_iter().filter(|group| !group.is_empty()) {
        if !rows.is_empty() {
            let mut rule = item("menu-rule", "", Cmd::None);
            rule.kind = native::Kind::Rule;
            rows.push(rule);
        }
        rows.extend(group);
    }
    rows
}

/// The name of a row and its shortcut. A template or bookmark name stays whole.
pub(super) fn split_label(row: &Control) -> (&str, Option<&str>) {
    if matches!(row.cmd, Cmd::Document(_)) || row.name.starts_with("mark-") {
        return (&row.label, None);
    }
    match row.label.split_once(SHORTCUT_GAP) {
        Some((name, "›")) => (name, None),
        Some((name, keys)) => (name, Some(keys)),
        None => (&row.label, None),
    }
}

/// Rows of a set in which exactly one is chosen.
pub(super) fn exclusive(cmd: &Cmd) -> bool {
    matches!(
        cmd,
        Cmd::View(_) | Cmd::DefaultView(_) | Cmd::Sort(_) | Cmd::Breadcrumbs
    )
}

/// The status bar's description of a highlighted row.
pub(super) fn command_help(c: &Control, lang: &locale::Locale) -> String {
    let text = match &c.cmd {
        Cmd::Nav(Action::Back) => "Return to the previous folder",
        Cmd::Nav(Action::Forward) => "Go to the next folder in history",
        Cmd::Nav(Action::Up) => "Open the parent folder",
        Cmd::Nav(Action::Hidden) => "Show or hide files whose names begin with a dot",
        Cmd::Menu(Menu::Views) => "Choose how to display files in this folder",
        Cmd::Menu(Menu::Fields) => "Choose which details appear in the status bar",
        Cmd::File(Op::Toolbar) => "Choose and arrange the toolbar buttons",
        Cmd::AlwaysShowTabs => "Keep the tab strip visible for a single folder",
        Cmd::Breadcrumbs | Cmd::Menu(Menu::Location) => {
            "Switch between an editable path and folder buttons"
        }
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
        Cmd::FieldToggle(i) if lang.pt => {
            return format!(
                "Mostrar ou ocultar {} na barra de status",
                lang.tr(FIELDS[*i]).to_lowercase()
            );
        }
        Cmd::FieldToggle(i) => {
            return format!(
                "Show or hide {} in the status bar",
                FIELDS[*i].to_lowercase()
            );
        }
        Cmd::None if lang.pt => return format!("{} indisponível aqui", split_label(c).0),
        Cmd::None => return format!("{} is unavailable here", split_label(c).0),
        _ => {
            return c.tip.clone().unwrap_or_else(|| match split_label(c) {
                (name, Some(keys)) => format!("{name}  ·  {keys}"),
                (name, None) => name.into(),
            });
        }
    };
    lang.caption(text)
}

impl View {
    /// Asks the window to show a menu where the request came from, or at the pointer.
    pub(super) fn open_menu(&mut self, menu: Menu) {
        let at = self
            .context_anchor
            .take()
            .unwrap_or_else(|| self.drag_point.map(|v| v.max(0.) as u32));
        self.menu = Some(Request { menu, at });
    }

    /// The menu bar title that a key opens, with the letter that the title underlines.
    pub(super) fn title_key(&self, key: &str, mods: u32) -> Option<usize> {
        let alt = mods & crate::accelerator::ACCEL_ALT != 0;
        if key == "F10" && !alt && mods & crate::accelerator::ACCEL_SHIFT == 0 {
            return Some(0);
        }
        self.mnemonics()
            .iter()
            .position(|letter| alt && key.eq_ignore_ascii_case(letter))
    }

    pub(super) fn mnemonics(&self) -> [&'static str; 6] {
        if self.settings.lang.pt {
            ["a", "e", "v", "i", "f", "j"]
        } else {
            ["f", "e", "v", "g", "b", "h"]
        }
    }

    pub(super) fn picked(&self) -> Picked {
        let p = self.work.pane();
        let rows: Vec<_> = p
            .order
            .iter()
            .filter_map(|&i| p.rows().get(i))
            .filter(|e| p.selection.names.contains(&e.name))
            .collect();
        let local = p.remote().is_none();
        Picked {
            count: rows.len(),
            folder: match rows[..] {
                [e] if local && e.directory => Some(p.path.join(&e.name)),
                _ => None,
            },
            files: !rows.is_empty() && rows.iter().all(|e| !e.directory),
        }
    }

    fn open_rows(&self) -> Vec<Control> {
        let picked = self.picked();
        let mut rows = vec![op("Open    Ctrl+O", Op::Open(false))];
        if let Some(folder) = picked.folder {
            for (name, label, window) in [
                ("open-tab", "Open in new tab", false),
                ("open-window", "Open in new window", true),
            ] {
                rows.push(item(name, label, Cmd::OpenTab(folder.clone(), window)))
            }
        }
        if picked.files {
            rows.push(op("Open with…    Ctrl+Shift+O", Op::Open(true)))
        }
        rows
    }

    fn rename_row(&self) -> Control {
        if self.picked().count > 1 {
            op("Bulk rename…    F2", Op::Bulk)
        } else {
            op("Rename…    F2", Op::Edit(Form::Rename))
        }
    }

    fn file_menu(&self) -> Vec<Control> {
        let p = self.work.pane();
        let mut tab = vec![];
        if self.other.is_some() || self.work.tabs.len() > 1 {
            tab.push(item(
                "detach",
                "Move tab to new window",
                Cmd::Notebook(self.focus_side, self.work.active, TabAction::Detach),
            ))
        }
        tab.extend([
            item("close-tab", "Close tab    Ctrl+W", Cmd::Close),
            item("close-window", "Close window    Ctrl+Q", Cmd::CloseWindow),
            item(
                "close-all",
                "Close all windows    Ctrl+Shift+W",
                Cmd::CloseAll,
            ),
        ]);
        let trash = if self.files.indicator() {
            "Browse Trash ●"
        } else {
            "Browse Trash"
        };
        grouped([
            vec![
                item("new-tab", "New tab    Ctrl+T", Cmd::New),
                item("new-window", "New window    Ctrl+N", Cmd::Window),
            ],
            vec![
                op("New folder…    Ctrl+Shift+N", Op::Edit(Form::Folder)),
                item(
                    "new-document",
                    "New document    ›",
                    Cmd::Menu(Menu::Documents),
                ),
            ],
            self.open_rows(),
            vec![item("send-to", "Send to    ›", Cmd::Menu(Menu::SendTo))],
            self.files.action_rows(false),
            vec![
                op(trash, Op::Bin),
                op("Empty Trash…", Op::EmptyTrash),
                op("Devices", Op::Storage(Drive::List)),
                op("Media settings", Op::Storage(Drive::Defaults)),
                op("Transfers    Ctrl+J", Op::Jobs),
            ],
            vec![
                op("Properties    Alt+Enter", Op::Info),
                if p.remote().is_some() {
                    item("network-actions", "Network actions…", Cmd::NetworkActions)
                } else {
                    op("All file actions…", Op::Menu)
                },
            ],
            tab,
        ])
    }

    fn edit_menu(&self) -> Vec<Control> {
        let mut organize = vec![
            op("Duplicate", Op::Duplicate),
            op("Create link…", Op::Edit(Form::Link)),
            self.rename_row(),
        ];
        if self.picked().count == 1 {
            organize.push(op("Bulk rename…    Ctrl+Shift+B", Op::Bulk))
        }
        organize.extend([
            op("Copy into…", Op::Edit(Form::Copy)),
            op("Move into…", Op::Edit(Form::Move)),
            op("Use as template…", Op::Edit(Form::Template)),
        ]);
        grouped([
            vec![
                op("Undo    Ctrl+Z", Op::Undo),
                op("Redo    Ctrl+Shift+Z", Op::Redo),
            ],
            vec![
                op("Cut    Ctrl+X", Op::Copy(true)),
                op("Copy    Ctrl+C", Op::Copy(false)),
                op("Paste    Ctrl+V", Op::Paste(false)),
                op("Paste into folder    Ctrl+Shift+V", Op::Paste(true)),
            ],
            vec![
                op("Move to Trash…    Delete", Op::Trash),
                op("Delete permanently…    Shift+Delete", Op::Erase),
            ],
            vec![
                item("select-all", "Select all    Ctrl+A", Cmd::All),
                item(
                    "select-pattern",
                    "Select by pattern…    Ctrl+S",
                    Cmd::Start(Edit::Pattern),
                ),
                item("invert", "Invert selection    Ctrl+I", Cmd::Invert),
                item("select-none", "Clear selection", Cmd::Unselect),
            ],
            organize,
            if self.work.pane().in_trash() {
                self.trash_menu(self.focus_side, &self.trash_item())
            } else {
                vec![]
            },
            vec![op("Preferences…", Op::Preferences)],
        ])
    }

    fn view_rows(&self) -> Vec<Control> {
        let current = self.work.pane().layout.mode;
        [
            ("choose-Icons", "Icons    Ctrl+1", Mode::Icons),
            ("choose-Details", "Detailed list    Ctrl+2", Mode::Details),
            ("choose-Compact", "Compact list    Ctrl+3", Mode::Compact),
        ]
        .into_iter()
        .map(|(name, label, mode)| marked(item(name, label, Cmd::View(mode)), current == mode))
        .collect()
    }

    fn zoom_rows(&self) -> Vec<Control> {
        vec![
            item("view-zoom-in", "Zoom in    Ctrl++", Cmd::Zoom(true)),
            item("view-zoom-out", "Zoom out    Ctrl+−", Cmd::Zoom(false)),
            item("view-zoom-reset", "Normal size    Ctrl+0", Cmd::ResetZoom),
        ]
    }

    fn arrange_rows(&self) -> Vec<Control> {
        vec![
            item(
                "view-arrange",
                "Arrange items    ›",
                Cmd::Menu(Menu::Arrange),
            ),
            item("view-columns", "Configure columns…", Cmd::Columns),
        ]
    }

    fn view_menu(&self) -> Vec<Control> {
        let mut views = self.view_rows();
        views.push(item(
            "default-views",
            "Default for new folders    ›",
            Cmd::Menu(Menu::DefaultViews),
        ));
        grouped([
            vec![item(
                "view-reload",
                "Reload    F5",
                Cmd::Nav(Action::Refresh),
            )],
            vec![marked(
                item("view-split", "Split view    F3", Cmd::Split),
                self.other.is_some(),
            )],
            vec![
                item(
                    "view-location",
                    "Location selector    ›",
                    Cmd::Menu(Menu::Location),
                ),
                item("view-side", "Side pane    ›", Cmd::Menu(Menu::SidePane)),
                item("view-status", "Status bar    ›", Cmd::Menu(Menu::Fields)),
                op("Edit toolbar…", Op::Toolbar),
                marked(
                    item("view-tabs", "Always show tabs", Cmd::AlwaysShowTabs),
                    self.chrome.config.always_show_tabs,
                ),
            ],
            vec![
                marked(
                    item(
                        "view-hidden",
                        "Show hidden files    Ctrl+H",
                        Cmd::Nav(Action::Hidden),
                    ),
                    self.work.pane().hidden,
                ),
                item("view-forget", "Clear saved folder view", Cmd::ForgetView),
            ],
            self.arrange_rows(),
            self.zoom_rows(),
            views,
            vec![
                marked(
                    item("view-multi", "Multiple selection", Cmd::Multi),
                    self.multi,
                ),
                marked(
                    item("hover-select", "Select on hover", Cmd::Hover),
                    self.input.options.hover,
                ),
            ],
        ])
    }

    fn go_menu(&self) -> Vec<Control> {
        use hexface_thunar::remote::provider;
        let address = |name, label, uri: &str| item(name, label, Cmd::Network(uri.into(), false));
        let folder = |name, label, path: &Path| item(name, label, Cmd::Open(path.into()));
        let mut places = vec![];
        if provider("computer") {
            places.push(address("go-computer", "Computer", "computer:///"))
        }
        places.push(folder("go-home", "Home    Alt+Home", &self.home));
        if let Some(desktop) = self.desktop() {
            places.push(folder("go-desktop", "Desktop", &desktop))
        }
        if self.sidebar.recent {
            places.push(address("go-recent", "Recent", "recent:///"))
        }
        places.push(op("Trash", Op::Bin));
        if let Some(templates) = templates(&self.home) {
            places.push(folder("go-templates", "Templates", &templates))
        }
        let mut system = vec![folder("go-root", "File system", Path::new("/"))];
        if provider("network") {
            system.push(address("go-network", "Browse Network", "network:///"))
        }
        system.push(item(
            "go-server",
            "Connect to server…",
            Cmd::Sidebar(sidebar::Command::Connect),
        ));
        grouped([
            vec![
                item("go-up", "Parent    Alt+↑", Cmd::Nav(Action::Up)),
                item("go-back", "Back    Alt+←", Cmd::Nav(Action::Back)),
                item("go-forward", "Forward    Alt+→", Cmd::Nav(Action::Forward)),
            ],
            places,
            system,
            vec![
                item(
                    "go-location",
                    "Open location…    Ctrl+L",
                    Cmd::Start(Edit::Location),
                ),
                item("go-search", "Search…    Ctrl+F", Cmd::Start(Edit::Search)),
            ],
        ])
    }

    fn bookmark_menu(&self) -> Vec<Control> {
        let path = &self.work.pane().path;
        let current = match self.marks.iter().position(|m| m.path == *path) {
            Some(i) => item("remove-mark", "Remove bookmark", Cmd::Remove(i)),
            None => item("add-mark", "Add bookmark    Ctrl+D", Cmd::Bookmark),
        };
        let marks = self.marks.iter().enumerate().map(|(i, mark)| {
            item(
                &format!("mark-{i}"),
                &mark.label,
                Cmd::Open(mark.path.clone()),
            )
        });
        grouped([vec![current], marks.collect()])
    }

    fn selection_menu(&self) -> Vec<Control> {
        let picked = self.picked();
        let mut clipboard = vec![
            op("Cut    Ctrl+X", Op::Copy(true)),
            op("Copy    Ctrl+C", Op::Copy(false)),
        ];
        if picked.folder.is_some() {
            clipboard.push(op("Paste into folder    Ctrl+Shift+V", Op::Paste(true)))
        }
        let mut organize = vec![op("Duplicate", Op::Duplicate)];
        if picked.count == 1 {
            organize.push(op("Create link…", Op::Edit(Form::Link)))
        }
        organize.push(self.rename_row());
        organize.extend([
            op("Copy into…", Op::Edit(Form::Copy)),
            op("Move into…", Op::Edit(Form::Move)),
        ]);
        if picked.count == 1 && picked.files {
            organize.push(op("Use as template…", Op::Edit(Form::Template)))
        }
        grouped([
            self.open_rows(),
            vec![item("send-to", "Send to    ›", Cmd::Menu(Menu::SendTo))],
            clipboard,
            vec![
                op("Move to Trash…    Delete", Op::Trash),
                op("Delete permanently…    Shift+Delete", Op::Erase),
            ],
            organize,
            self.files.action_rows(false),
            self.files.wallpaper_rows(),
            vec![op("Properties    Alt+Enter", Op::Info)],
        ])
    }

    fn background_menu(&self) -> Vec<Control> {
        grouped([
            vec![
                op("New folder…    Ctrl+Shift+N", Op::Edit(Form::Folder)),
                item(
                    "new-document",
                    "New document    ›",
                    Cmd::Menu(Menu::Documents),
                ),
            ],
            vec![op("Paste    Ctrl+V", Op::Paste(false))],
            vec![
                item(
                    "background-reload",
                    "Reload    F5",
                    Cmd::Nav(Action::Refresh),
                ),
                item("background-view", "File views    ›", Cmd::Menu(Menu::Views)),
            ],
            self.arrange_rows(),
            self.zoom_rows(),
            vec![
                op("Preferences…", Op::Preferences),
                op("Properties    Alt+Enter", Op::Info),
            ],
        ])
    }

    fn arrange_menu(&self) -> Vec<Control> {
        let layout = &self.work.pane().layout;
        let fields = [Field::Name, Field::Size, Field::Kind, Field::Modified];
        let order = [("Ascending", false), ("Descending", true)];
        grouped([
            fields
                .into_iter()
                .map(|f| {
                    let label = f.label();
                    marked(
                        item(&format!("arrange-{label}"), label, Cmd::Sort(f)),
                        layout.sort == f,
                    )
                })
                .collect(),
            // Sorting by the current field again reverses it.
            order
                .into_iter()
                .map(|(label, descending)| {
                    marked(
                        item(&format!("arrange-{label}"), label, Cmd::Sort(layout.sort)),
                        layout.descending == descending,
                    )
                })
                .collect(),
            vec![marked(
                item("view-first", "Folders first", Cmd::First),
                layout.folders_first,
            )],
        ])
    }

    fn side_menu(&self) -> Vec<Control> {
        let pane = |name, label, mode: u8, on| {
            marked(
                item(name, label, Cmd::Sidebar(sidebar::Command::Show(mode))),
                on,
            )
        };
        grouped([
            vec![
                pane("view-places", "Shortcuts    Ctrl+B", 1, self.side == 1),
                pane("view-tree", "Tree    Ctrl+E", 2, self.side == 2),
            ],
            vec![pane(
                "view-sidebar",
                "Show side pane    F9",
                0,
                self.side > 0,
            )],
            vec![marked(
                item("view-preview", "Preview pane    F12", Cmd::Preview),
                self.input.options.preview,
            )],
        ])
    }

    fn document_menu(&self) -> Vec<Control> {
        let mut files: Vec<_> = templates(&self.home)
            .and_then(|dir| fs::read_dir(dir).ok())
            .into_iter()
            .flatten()
            .flatten()
            .take(TEMPLATE_LIMIT)
            .map(|entry| entry.path())
            .filter(|path| path.is_file() && !caption(path).starts_with('.'))
            .collect();
        files.sort();
        let files = files
            .into_iter()
            .map(|path| item("document", &caption(&path), Cmd::Document(path)));
        grouped([
            files.collect(),
            vec![op("Empty file…", Op::Edit(Form::File))],
        ])
    }

    fn send_menu(&self) -> Vec<Control> {
        let mut places = vec![];
        if let Some(folder) = self.picked().folder {
            places.push(item(
                "send-side",
                "Side pane (Add bookmark)",
                Cmd::BookmarkFolder(folder),
            ))
        }
        if self.desktop().is_some_and(|d| d != self.work.pane().path) {
            places.push(op("Desktop (Create link)", Op::LinkDesktop))
        }
        let devices = self.files.storage.volumes.iter().enumerate();
        let devices = devices
            .filter(|(_, v)| v.removable && v.filesystem && !v.readonly)
            .map(|(i, v)| {
                let label = if v.label.trim().is_empty() {
                    caption(&v.node)
                } else {
                    v.label.clone()
                };
                op(&label, Op::Storage(Drive::Send(i)))
            });
        grouped([places, devices.collect(), self.files.action_rows(true)])
    }

    fn tab_menu(&self, side: usize, i: usize) -> Vec<Control> {
        let action = |name, label, act| item(name, label, Cmd::Notebook(side, i, act));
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
        grouped([
            rows,
            vec![action("tab-close", "Close tab", TabAction::Close)],
        ])
    }

    /// The rows of a menu as they stand now, with labels in the user's language.
    pub(super) fn menu_items(&self, m: &Menu) -> Vec<Control> {
        let mut items = match m {
            Menu::Main(0) => self.file_menu(),
            Menu::Main(1) => self.edit_menu(),
            Menu::Main(2) => self.view_menu(),
            Menu::Main(3) => self.go_menu(),
            Menu::Main(4) => self.bookmark_menu(),
            Menu::Main(_) => vec![op("About Hexface Thunar", Op::About)],
            Menu::Selection => self.selection_menu(),
            Menu::Background => self.background_menu(),
            Menu::Virtual => vec![op("Open", Op::Open(false))],
            Menu::Sidebar(popup) => self.sidebar_menu(popup),
            Menu::Trash(side, entry) => self.trash_menu(*side, entry),
            Menu::Toolbar => vec![op("Edit toolbar…", Op::Toolbar)],
            Menu::Tab(side, i) => self.tab_menu(*side, *i),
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
                item("crumb-info", "Properties", Cmd::Inspect(path.clone())),
            ],
            Menu::Views => self.view_rows(),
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
                    let row = item(&format!("default-view-{i}"), label, Cmd::DefaultView(mode));
                    marked(row, current == mode)
                })
                .collect()
            }
            Menu::Location => {
                let buttons = self.chrome.config.breadcrumbs;
                [
                    ("location-buttons", "Folder buttons", buttons),
                    ("location-text", "Text entry", !buttons),
                ]
                .into_iter()
                .map(|(name, label, on)| marked(item(name, label, Cmd::Breadcrumbs), on))
                .collect()
            }
            Menu::SidePane => self.side_menu(),
            Menu::Arrange => self.arrange_menu(),
            Menu::Documents => self.document_menu(),
            Menu::SendTo => self.send_menu(),
            Menu::Fields => FIELDS
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let row = item(&format!("status-{i}"), name, Cmd::FieldToggle(i));
                    marked(row, self.chrome.config.fields[i])
                })
                .collect(),
        };
        for c in &mut items {
            self.finish_row(c);
        }
        items
    }

    /// Shows the assigned function key, translates the label and disables what cannot run.
    fn finish_row(&self, c: &mut Control) {
        let defaults = hexface_thunar::chrome::Keys::default().0;
        for (key, assigned) in defaults.iter().zip(&self.settings.keys.0) {
            if let Some(name) = c.label.strip_suffix(key.as_str())
                && name.ends_with(SHORTCUT_GAP)
            {
                c.label = format!("{name}{assigned}");
                break;
            }
        }
        let own_name = matches!(
            c.cmd,
            Cmd::Document(_) | Cmd::File(Op::Action(_) | Op::Storage(Drive::Send(_)))
        ) || c.name.starts_with("visibility-")
            || c.name.starts_with("mark-");
        if !own_name {
            c.label = self.settings.lang.caption(&c.label);
        }
        if !self.enabled(&c.cmd) {
            c.cmd = Cmd::None
        }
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
            Cmd::ForgetView => p.remote().is_none() && !p.in_trash(),
            Cmd::Menu(Menu::Documents) => p.remote().is_none() && !p.in_trash(),
            Cmd::Menu(Menu::SendTo) => p.remote().is_none() && !p.selection.names.is_empty(),
            Cmd::File(Op::Edit(Form::Link)) => self.picked().count == 1,
            Cmd::File(Op::Edit(Form::Template)) => {
                let picked = self.picked();
                picked.count == 1 && picked.files
            }
            Cmd::File(Op::Paste(true)) => self.picked().folder.is_some(),
            Cmd::Unselect
            | Cmd::File(
                Op::Copy(_)
                | Op::Open(_)
                | Op::Trash
                | Op::Erase
                | Op::Bulk
                | Op::Duplicate
                | Op::LinkDesktop
                | Op::Edit(Form::Rename | Form::Copy | Form::Move),
            ) => !p.selection.names.is_empty(),
            _ => true,
        }
    }

    pub(super) fn desktop(&self) -> Option<PathBuf> {
        let row = self
            .places
            .iter()
            .find(|r| r.kind == PlaceKind::User("Desktop"))?;
        Some(row.path.clone())
    }

    /// The rows of the toolbar editor: shown or hidden, earlier and later, for each button.
    pub(super) fn toolbar_rows(config: &hexface_thunar::chrome::Chrome) -> Vec<Vec<Control>> {
        let mut rows = vec![];
        for &id in &config.order {
            let (name, label, _) = TOOLS[id];
            let mark = if config.hidden.contains(&id) {
                "□"
            } else {
                "✓"
            };
            rows.push(vec![
                item(
                    &format!("tool-{name}"),
                    &format!("{mark} {label}"),
                    Cmd::Tool(id, 0),
                ),
                item(&format!("earlier-{name}"), "↑", Cmd::Tool(id, -1)),
                item(&format!("later-{name}"), "↓", Cmd::Tool(id, 1)),
            ]);
        }
        rows.push(vec![item(
            "restore-tools",
            "Restore defaults",
            Cmd::ResetTools,
        )]);
        rows
    }
}
