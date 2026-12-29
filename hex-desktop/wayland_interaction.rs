//! Module: hexface.hex_desktop.wayland_interaction
//! Purpose: Adopt native seats/popups and compositor observations in shared desktop interaction.
//! Created: 2026-12-11
//! Architecture: Shared file/catalog/grid/selection/shortcut models supply logical targets.
//! Current native receipts authorize menus and actions; a seat's topmost menu receives keys
//! even when the compositor retains focus on its parent layer. No X11 identity is synthesized.
use super::{
    Action, Result, creation,
    devices::{self, Device},
    dnd,
    file_actions::{self, Operation, Target},
    icon_grid::{self, Area, DESKTOP_EXTRA_LEFT, DESKTOP_ICON_EDGE, Grid, Metrics},
    icon_policy::Kind,
    input, launcher,
    removal::Removal,
    selection::{Mode, Rect, Selection},
    wayland_menu::{self, Look, Sheet},
    wayland_session::switcher,
    wayland_transfer::NativeTransfers,
};
use crate::{
    OwnedWidget,
    geometry::GdkRectangle,
    image::ImagePixels,
    panel_applications::{MenuInventory, MenuNode},
    surface::RgbaPixel,
    wayland::{
        Client, Configure,
        data_device::{DataEvent, DragIcon, Offer},
        desktop_protocols::{
            CAN_ACTIVATE, HandleReceipt, ToplevelAction, WORKSPACE_HIDDEN, WorkspaceAction,
        },
        input::{InputEvent, InputReceipt},
    },
    xfconf::XfconfValue as V,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    thread::JoinHandle,
    time::{Duration, Instant},
};
const APP_REFRESH: Duration = Duration::from_millis(250);
const BTN_LEFT: u32 = 272;
const BTN_RIGHT: u32 = 273;
const BTN_MIDDLE: u32 = 274;
const SHIFT: u32 = 1;
const CONTROL: u32 = 4;
const TOPLEVEL_MINIMIZED: u32 = 1;
const TRASH: &str = "trash:///";
/// How often the templates for new documents and the user's keys are looked up.
const SLOW_REFRESH: Duration = Duration::from_secs(1);
/// Longer window titles are cut in the window list.
const TITLE_LENGTH: usize = 60;
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

#[derive(Clone)]
enum Command {
    Children(Vec<Row>),
    /// What the key for the same action does to the selected icons.
    Selection(input::Action),
    /// Something for the whole desktop.
    Desktop(Action),
    File(Operation, Vec<Target>),
    Shortcut(super::shortcuts::Shortcut),
    Paste(Target),
    App {
        id: String,
        catalog: u64,
        menu: u64,
    },
    Window(HandleReceipt),
    Workspace(HandleReceipt),
    /// Icons keep where they are dragged, or stay arranged.
    Placement(bool),
    Create(creation::Kind),
    Edit(launcher::Operation),
    Device(Device, devices::Operation),
    Settings,
    /// Files and built-in icons to remove after a question.
    Remove(Vec<Target>, Vec<&'static str>),
}

#[derive(Clone)]
struct Row {
    look: Look,
    command: Option<Command>,
}

impl Row {
    fn new(label: impl Into<String>, command: Option<Command>) -> Self {
        let look = Look {
            label: label.into(),
            ..Look::default()
        };
        Self { look, command }
    }

    fn enabled(label: impl Into<String>, command: Command) -> Self {
        Self::new(label, Some(command))
    }

    fn disabled(label: impl Into<String>) -> Self {
        Self::new(label, None)
    }

    fn separator() -> Self {
        let mut row = Self::disabled("");
        row.look.separator = true;
        row
    }

    fn with_icon(mut self, icon: Option<&str>) -> Self {
        self.look.icon = icon.map(str::to_owned);
        self
    }

    fn checked(mut self, checked: bool) -> Self {
        self.look.checked = Some(checked);
        self
    }
}

struct Menu {
    parent: u32,
    seat: u32,
    rows: Vec<Row>,
    sheet: Sheet,
    selected: Option<usize>,
    offset: usize,
    background: u32,
    targets: Vec<String>,
}

impl Menu {
    fn drawn(rows: &[Row], selected: Option<usize>) -> impl Iterator<Item = wayland_menu::Row<'_>> {
        rows.iter()
            .enumerate()
            .map(move |(n, row)| wayland_menu::Row {
                look: &row.look,
                enabled: row.command.is_some(),
                submenu: matches!(row.command, Some(Command::Children(_))),
                selected: selected == Some(n),
            })
    }

    fn row_at(&self, height: u32, point: [f64; 2]) -> Option<usize> {
        self.sheet
            .row_at(self.offset, height, point[1])
            .filter(|row| self.rows[*row].command.is_some())
    }
}

struct Tile {
    title: String,
    icon_key: String,
    emblems: Vec<String>,
    icon_size: u32,
    size: [u32; 2],
    scale: u32,
    /// With the whole name, for which the picture can be higher than the cell.
    whole: bool,
    pixels: Arc<ImagePixels>,
}

fn tile_icon_key(item: Option<&super::icon_metadata::Item>) -> String {
    match item {
        Some(i) if i.custom.is_some() => {
            format!("custom:{:p}", Arc::as_ptr(i.custom.as_ref().unwrap()))
        }
        Some(i) => format!("{}:{}", i.directory as u8, i.icons.join(",")),
        None => "window".into(),
    }
}

// Reuse the exact same desktop icon cell widget (icon, emblems, outlined 2-line caption)
// as X11, rendered once at the output scale and cached across selection/focus changes.
fn icon_cell(
    theme: &crate::icon_theme::IconTheme,
    item: Option<&super::icon_metadata::Item>,
    title: &str,
    icon_size: u32,
    scale: u32,
    mut size: [u32; 2],
    whole: bool,
) -> Result<Tile> {
    let fallback = match item {
        None => "application-x-executable",
        Some(i) if i.directory => "folder",
        _ => "text-x-generic",
    };
    let icons = item.map(|i| i.icons.as_slice()).unwrap_or(&[]);
    let emblems = item.map(|i| i.emblems.as_slice()).unwrap_or(&[]);
    let custom = item.and_then(|i| i.custom.as_ref());
    let (cell, caption, _) = super::caption::icon_cell_widget(
        theme,
        icons,
        fallback,
        custom,
        emblems,
        title,
        icon_size as i32,
        [size[0] as i32, size[1] as i32],
    )?;
    cell.widget().get_accessible()?.set_name(Some(title));
    if whole {
        super::caption::unfold(&caption, true)?;
        // The height is known only inside a window.
        let layer = crate::OffscreenWindow::new()?;
        layer.set_child(Some(&OwnedWidget::new(cell.clone())))?;
        layer.widget().show_all()?;
        let needed = cell
            .widget()
            .get_preferred_height_for_width(size[0] as i32)?;
        layer.set_child(None)?;
        layer.widget().destroy();
        size[1] = size[1].max(needed.natural.max(0) as u32);
    }
    let pixels = super::wayland_scene::widget_pixels(&OwnedWidget::new(cell), size, scale, false)?;
    Ok(Tile {
        title: title.into(),
        icon_key: tile_icon_key(item),
        emblems: emblems.to_vec(),
        icon_size,
        size,
        scale,
        whole,
        pixels,
    })
}

#[derive(Default)]
struct View {
    selection: Selection,
    page: u16,
    bounds: BTreeMap<String, Rect>,
    tiles: BTreeMap<String, Tile>,
    grid: Option<Grid>,
    cells: BTreeMap<String, (icon_grid::Cell, u16)>,
}

/// Icons of this desktop on their way to another place.
#[derive(Clone)]
struct Dragged {
    source: u32,
    seat: u32,
    surface: u32,
    anchor: String,
    ids: Vec<String>,
    /// Every dragged icon is a file, so folders and the trash can take them.
    files: bool,
    /// Where the pointer holds the anchor's cell.
    grab: [f64; 2],
}

/// What a drop at some point means for the desktop's own icons.
enum Landing {
    Desktop,
    Trash,
    Folder(Target),
}

pub struct Interaction {
    files: super::file_model::Worker,
    applications: super::applications_menu::Worker,
    app_snapshot: super::applications_menu::Snapshot,
    last_apps: Instant,
    actions: file_actions::Worker,
    settings: super::settings::Worker,
    settings_snapshot: Option<super::settings::Snapshot>,
    templates: creation::Catalog,
    template_worker: creation::Worker,
    slow_poll: Instant,
    /// The part of each output that the panel leaves free.
    work_areas: Vec<(String, GdkRectangle)>,
    editor: launcher::Worker,
    editing: bool,
    media: devices::Worker,
    registry: input::Registry,
    /// The file of the user's own keys, and as it was when read.
    keys: (PathBuf, Option<super::icon_metadata::Stamp>),
    /// Its icon theme is also the one of the desktop.
    menu_style: wayland_menu::Style,
    theme: crate::icon_theme::IconTheme,
    icon_preference: Option<crate::xfconf::Binding<String>>,
    /// The icon theme that the icons on screen come from.
    theme_revision: u64,
    layouts: super::icon_positions::Worker,
    saved: super::icon_positions::Document,
    transfers: NativeTransfers,
    views: BTreeMap<u32, View>,
    menus: BTreeMap<u32, Menu>,
    items: Vec<super::icon_metadata::Item>,
    directory: Option<PathBuf>,
    source: super::file_model::Source,
    policy: super::policy::Policy,
    positions: BTreeMap<u32, (u32, [f64; 2])>,
    grants: BTreeMap<u32, InputReceipt>,
    modifiers: BTreeMap<u32, u32>,
    clicks: BTreeMap<u32, (String, Instant)>,
    mode: u8,
    icon_size: u32,
    serial: u64,
    launch: Option<JoinHandle<std::io::Result<()>>>,
    pub error: Option<String>,
    /// Something from a menu for the program that owns the desktop.
    pub requested: Option<Action>,
    files_error: Option<String>,
    settings_error: Option<String>,
    request: String,
    dragged: Option<Dragged>,
}

impl Interaction {
    pub fn new(config: &Path, directory: Option<PathBuf>) -> Result<Self> {
        let source = super::file_model::Source::environment(config, directory, false);
        let files = super::file_model::Worker::new();
        files.submit(source.clone())?;
        let settings = super::settings::Worker::start();
        settings.topology(vec![], 0)?;
        let config_root = crate::uri_launcher::DesktopDirectories::from_environment()
            .config
            .first()
            .cloned()
            .unwrap_or_else(|| PathBuf::from("/invalid-config"));
        let accels = config_root.join("xfce4/desktop/accels.scm");
        let applications = super::applications_menu::Worker::new();
        let app_snapshot = applications.snapshot();
        let menu_style = wayland_menu::Style::new()?;
        let theme = menu_style.windows.icon_theme();
        // A private Wayland session can have only the application data root.
        let system = Path::new("/usr/share/icons");
        if !theme.get_search_path().iter().any(|dir| dir == system) {
            let _ = theme.append_search_path(system);
        }
        if !theme.has_icon("folder") {
            let _ = theme.set_custom_theme(Some("Adwaita"));
        }
        Ok(Self {
            files,
            applications,
            app_snapshot,
            last_apps: Instant::now(),
            actions: file_actions::Worker::new(accels.clone()),
            settings,
            settings_snapshot: None,
            templates: Default::default(),
            template_worker: creation::Worker::new(),
            slow_poll: Instant::now() - SLOW_REFRESH,
            work_areas: vec![],
            editor: launcher::Worker::new(),
            editing: false,
            media: Default::default(),
            registry: input::Registry::new(None)?,
            keys: (accels, None),
            menu_style,
            icon_preference: crate::xfconf::Binding::icon_theme(theme.clone()).ok(),
            theme_revision: theme.revision(),
            theme,
            layouts: super::icon_positions::Worker::new(
                config_root.join("xfce4/desktop/icons.screen0.yaml"),
            ),
            saved: Default::default(),
            transfers: NativeTransfers::default(),
            views: BTreeMap::new(),
            menus: BTreeMap::new(),
            items: vec![],
            directory: None,
            source,
            policy: Default::default(),
            positions: BTreeMap::new(),
            grants: BTreeMap::new(),
            modifiers: BTreeMap::new(),
            clicks: BTreeMap::new(),
            mode: 2,
            icon_size: DESKTOP_ICON_EDGE,
            serial: 0,
            launch: None,
            error: None,
            requested: None,
            files_error: None,
            settings_error: None,
            request: "none".into(),
            dragged: None,
        })
    }

    pub fn configure(&mut self, client: &Client, ticket: &Configure) -> Result<()> {
        if client.popup(ticket.surface).is_none() {
            self.views.entry(ticket.surface).or_default();
        }
        self.layout(client)
    }

    pub fn reload(
        &mut self,
        client: &mut Client,
        policy: super::policy::Policy,
        directory: Option<PathBuf>,
    ) -> Result<()> {
        self.close_all(client)?;
        self.policy = policy;
        self.layouts.reload();
        self.source.override_directory = directory;
        self.files.submit(self.source.clone())?;
        self.layout(client)
    }

    pub fn observations(
        &self,
        client: &Client,
    ) -> BTreeMap<super::capabilities::Feature, super::capabilities::Observation> {
        use super::capabilities::{Feature as F, Observation as O};
        let seats = client.seats();
        let layer = client
            .globals()
            .iter()
            .any(|g| g.interface == "zwlr_layer_shell_v1" && g.version >= 4);
        let input = layer
            && seats
                .iter()
                .any(|s| s.pointer || s.keyboard && s.keymap_ready);
        let popup = input && client.popup_supported();
        let active = !self.views.is_empty();
        let files = self.directory.is_some() && self.files_error.is_none();
        let status = self.actions.status();
        let mut map = BTreeMap::from([
            (
                F::FileIcons,
                O::local(
                    active && input && files && self.icon_mode() == 2,
                    "Observed native file model and logical grid; current seat receipts still authorize actions",
                ),
            ),
            (
                F::WindowIcons,
                O::local(
                    active && input && client.toplevels_supported() && self.icon_mode() == 1,
                    "Optional foreign-toplevel observations; unknown geometry and workspace membership are not synthesized",
                ),
            ),
            (
                F::ApplicationsMenu,
                O::local(
                    popup && self.policy.menu && self.app_snapshot.inventory.is_some(),
                    "Admitted popup service and bounded current XDG applications catalog",
                ),
            ),
            (
                F::WindowMenu,
                O::local(
                    popup
                        && self.policy.windowlist
                        && (client.toplevels_supported() || client.workspaces_supported()),
                    "Optional toplevel/workspace protocols; unsupported controls are disabled",
                ),
            ),
            (
                F::Shortcuts,
                O::local(
                    active && seats.iter().any(|s| s.keyboard && s.keymap_ready),
                    "Compositor keymap plus shared focused desktop shortcut policy; no global keyboard grab",
                ),
            ),
            (
                F::Clipboard,
                O::local(
                    active
                        && files
                        && self.icon_mode() == 2
                        && client.data_supported()
                        && seats.iter().any(|s| s.keyboard_focus.is_some()),
                    "Current seat data-device and owned keyboard focus; offer receipts fence each read",
                ),
            ),
            (
                F::DragDrop,
                O::local(
                    active && input && files && self.icon_mode() == 2 && client.data_supported(),
                    "Native literal URI negotiation; one qualified backend dispatch and bounded local completion witnesses",
                ),
            ),
        ]);
        let observation=O{available:if status.error.is_some()||!status.available(){Some(false)}else{None},owner:status.owner.clone().or(status.fdo_owner.clone()),reason:status.error.unwrap_or_else(||"Owner/activation observation only; fresh owner and method qualification occur per operation".into())};
        map.insert(F::FileBackend, observation.clone());
        map.insert(F::FileActivation, observation);
        map
    }

    pub fn icon_mode(&self) -> u8 {
        if self.policy.icons { self.mode } else { 0 }
    }

    pub fn snapshot(&self, client: &Client) -> Value {
        json!({"icon_mode":self.icon_mode(),"directory":self.directory,"files_error":self.files_error,"settings_error":self.settings_error,"error":self.error,"file_count":self.items.len(),"views":self.views.iter().map(|(surface,v)|json!({"surface":surface,"page":v.page,"selection":v.selection.status(),"items":v.bounds.iter().map(|(id,b)|json!({"id":id,"native_selected":v.tiles.contains_key(id).then(||v.selection.selected(id)),"native_cursor":v.tiles.contains_key(id).then(||v.selection.cursor()==Some(id.as_str())),"bounds":[b.x,b.y,b.width,b.height]})).collect::<Vec<_>>()})).collect::<Vec<_>>(),"menus":self.menus.iter().map(|(surface,m)|json!({"surface":surface,"seat":m.seat,"parent":m.parent,"selected":m.selected,"offset":m.offset,"rows":m.rows.iter().map(|r|json!({"label":r.look.label,"enabled":r.command.is_some(),"checked":r.look.checked,"icon":r.look.icon,"separator":r.look.separator})).collect::<Vec<_>>(),"placement":client.popup(*surface).map(|p|json!({"position":p.position,"logical":p.logical}))})).collect::<Vec<_>>(),"transfer":self.transfers.status(client),"last_request":self.request,"window_workspace_membership":"unavailable in foreign-toplevel protocol","workarea":"current compositor layer configure, not a global workarea claim","assignment":"saved connector when available, otherwise first admitted output; unknown window geometry remains unknown","keyboard_repeat":"individual compositor key events; compose/IME and repeat scheduling are separate"})
    }

    /// The monitors with icons, the first of them being the primary one.
    fn screens(&self, client: &Client) -> Vec<super::icon_positions::Screen> {
        let outputs = client.outputs();
        self.views
            .keys()
            .filter_map(|surface| client.configured(*surface))
            .filter_map(|t| Some((outputs.iter().find(|o| o.global == t.output)?, t)))
            .enumerate()
            .map(|(n, (output, ticket))| super::icon_positions::Screen {
                id: output.name.clone(),
                size: ticket.geometry.logical.map(|n| n as i32),
                primary: n == 0,
            })
            .collect()
    }

    fn ids(&self, client: &Client, surface: u32) -> Vec<String> {
        let Some(ticket) = client.configured(surface) else {
            return vec![];
        };
        let first = self.views.keys().next().copied();
        let outputs = client.outputs();
        let name = outputs
            .iter()
            .find(|o| o.global == ticket.output)
            .map(|o| o.name.as_str());
        let screens = self.screens(client);
        let visibility = self.visibility();
        let known = self.settings_snapshot.is_some() || self.settings_error.is_some();
        match self.icon_mode() {
            1 => client
                .toplevels()
                .iter()
                .filter(|t| t.states.contains(&TOPLEVEL_MINIMIZED))
                .filter(|t| {
                    t.outputs
                        .iter()
                        .next()
                        .copied()
                        .map(|o| o == ticket.output)
                        .unwrap_or(first == Some(surface))
                })
                .map(|t| format!("window:{}", t.receipt.identity()))
                .collect(),
            2 => self
                .items
                .iter()
                .filter(|i| visibility.accepts(&i.kind, i.available))
                // A hidden built-in icon must not flash up before the settings are known.
                .filter(|i| known || i.kind.built_in().is_none())
                .filter(|i| {
                    i.assigned
                        .as_deref()
                        .filter(|n| outputs.iter().any(|o| &o.name == n))
                        .or_else(|| self.saved.owner(&i.position_keys(), &screens))
                        .map(|n| Some(n) == name)
                        .unwrap_or(first == Some(surface))
                })
                .map(|i| i.identity_key().into())
                .collect(),
            _ => vec![],
        }
    }

    /// Where icons may be on an output: all of it, except what a panel takes.
    fn work_area(&self, client: &Client, ticket: &Configure) -> Area {
        let [width, height] = ticket.geometry.logical;
        let whole = GdkRectangle {
            x: 0,
            y: 0,
            width: width as i32,
            height: height as i32,
        };
        let output = client
            .outputs()
            .into_iter()
            .find(|o| o.global == ticket.output);
        let free = output.and_then(|output| {
            let [x, y] = output.logical_position?;
            let (_, area) = self.work_areas.iter().find(|(n, _)| *n == output.name)?;
            let mut area = *area;
            area.x -= x;
            area.y -= y;
            area.intersect(&whole).ok().flatten()
        });
        let free = free.unwrap_or(whole);
        Area {
            x: free.x,
            y: free.y,
            width: free.width as u32,
            height: free.height as u32,
        }
    }

    fn layout(&mut self, client: &Client) -> Result<()> {
        self.views
            .retain(|surface, _| client.configured(*surface).is_some());
        for surface in self.views.keys().copied().collect::<Vec<_>>() {
            let Some(ticket) = client.configured(surface) else {
                continue;
            };
            let ids = self.ids(client, surface);
            let mut area = self.work_area(client, &ticket);
            let inset = DESKTOP_EXTRA_LEFT.min(area.width / 8);
            area.x += inset as i32;
            area.width -= inset;
            let grid = Grid::new(area, Metrics::source(self.icon_size, 14)?, 0)?
                .ok_or("Empty native icon area")?;
            let mut saved = BTreeMap::new();
            if self.icon_mode() == 2
                && self.policy.manual_positions
                && let Some(output) = client.outputs().iter().find(|o| o.global == ticket.output)
            {
                saved = self.saved.cells(
                    &output.name,
                    &self.screens(client),
                    self.items
                        .iter()
                        .filter(|i| ids.iter().any(|id| id == i.identity_key()))
                        .map(|i| (i.identity_key(), i.position_keys())),
                );
            }
            let placed = grid.place(&ids, &saved)?;
            let max_page = placed.values().map(|p| p.page).max().unwrap_or(0);
            let view = self
                .views
                .get_mut(&surface)
                .ok_or("Native icon view retired")?;
            view.page = view.page.min(max_page);
            view.bounds.clear();
            view.cells = placed
                .iter()
                .map(|(id, p)| (id.clone(), (p.cell, p.page)))
                .collect();
            let mut selection = vec![];
            for (id, p) in placed {
                if p.page != view.page {
                    continue;
                }
                let bounds = Rect {
                    x: f64::from(p.bounds.x),
                    y: f64::from(p.bounds.y)
                        - f64::from(p.page) * f64::from(grid.area.height.max(grid.slot[1])),
                    width: f64::from(p.bounds.width),
                    height: f64::from(p.bounds.height),
                };
                view.bounds.insert(id.clone(), bounds);
                selection.push(super::selection::Item {
                    id,
                    bounds,
                    order: (p.page, p.cell.row, p.cell.col),
                });
            }
            view.grid = Some(grid);
            view.tiles.retain(|id, _| view.bounds.contains_key(id));
            view.selection
                .reconcile(Mode::Multiple, selection)
                .map_err(std::io::Error::other)?;
        }
        Ok(())
    }

    fn shortcut(&self, surface: u32) -> Option<super::shortcuts::Shortcut> {
        use super::{icon_policy::Kind, shortcuts::Shortcut};
        if self.icon_mode() != 2 {
            return None;
        }
        let ids = self.views.get(&surface)?.selection.ids();
        let [id] = ids.as_slice() else {
            return None;
        };
        let item = self.items.iter().find(|i| i.identity_key() == id)?;
        match item.kind {
            Kind::Shortcut(shortcut) => Some(shortcut),
            Kind::Filesystem if !self.actions.status().available() => Some(Shortcut::Computer),
            Kind::Trash if !self.actions.status().available() => Some(Shortcut::Trash),
            _ => None,
        }
    }

    fn targets(&self, surface: u32) -> Result<Vec<Target>> {
        let ids = self
            .views
            .get(&surface)
            .map(|v| v.selection.ids())
            .unwrap_or_default();
        ids.iter()
            .map(|id| {
                self.items
                    .iter()
                    .find(|i| i.identity_key() == id)
                    .ok_or_else(|| std::io::Error::other("Selected native file retired"))
                    .and_then(Target::capture)
                    .map_err(Into::into)
            })
            .collect()
    }

    /// The selected files that may be removed, and the names of the built-in icons.
    fn removable(&self, surface: u32) -> Result<(Vec<Target>, Vec<&'static str>)> {
        let view = self.views.get(&surface).ok_or("Icon view retired")?;
        let ids = view.selection.ids();
        let mut files = vec![];
        let mut built_in = vec![];
        for item in self
            .items
            .iter()
            .filter(|i| ids.iter().any(|id| id == i.identity_key()))
        {
            if super::transfers::deletable(item) {
                files.push(Target::capture(item)?);
            }
            built_in.extend(item.kind.built_in());
        }
        Ok((files, built_in))
    }

    /// A setting of the user, or the usual value.
    fn flag(&self, path: &str, usual: bool) -> bool {
        let values = self.settings_snapshot.as_ref().map(|s| &s.values);
        match values.and_then(|v| v.get(path)).map(|o| &o.value) {
            Some(V::Bool(value)) => *value,
            _ => usual,
        }
    }

    /// Which icons the user wants to see.
    fn visibility(&self) -> super::icon_policy::Visibility {
        super::icon_policy::Visibility::configured(true, |path, usual| self.flag(path, usual))
    }

    /// Whether icons keep where they are dragged.
    pub fn manual_positions(&self) -> bool {
        self.policy.manual_positions
    }

    /// Put the icons back in their usual order.
    pub fn arrange(&mut self, client: &Client) -> Result<()> {
        let shown: BTreeSet<_> = self
            .items
            .iter()
            .flat_map(|item| item.position_keys())
            .map(str::to_owned)
            .collect();
        let mut saved = self.saved.clone();
        saved.forget(&shown);
        let paths = self.items.iter().filter_map(|item| item.path.clone());
        super::shared_positions::forget(paths.collect());
        self.layouts.submit(saved.clone())?;
        self.saved = saved;
        self.layout(client)
    }

    fn destination(&self, surface: u32, position: Option<[f64; 2]>) -> Result<Target> {
        if let Some(id) =
            position.and_then(|p| self.views.get(&surface).and_then(|v| v.selection.hit(p)))
        {
            if let Some(item) = self
                .items
                .iter()
                .find(|i| i.identity_key() == id && i.directory)
            {
                return Ok(Target::capture(item)?);
            }
            return Err("Native drop target is not an admitted local folder".into());
        }
        self.desktop_target()
    }

    fn desktop_target(&self) -> Result<Target> {
        let directory = self.directory.clone();
        let directory = directory.ok_or("Desktop directory is not available")?;
        Ok(Target::directory(directory)?)
    }

    fn start_drag(&mut self, client: &mut Client, receipt: &InputReceipt) -> Result<()> {
        let surface = receipt.surface();
        let targets = self.targets(surface).unwrap_or_default();
        let units = client
            .configured(surface)
            .ok_or("Icon view retired")?
            .geometry
            .scale_120;
        let view = self.views.get_mut(&surface).ok_or("Icon view retired")?;
        let anchor = view.selection.drag_candidate().ok_or("No icon is held")?;
        let pressed = view.selection.pressed_at().ok_or("No icon is held")?;
        let ids = view.selection.ids();
        view.selection.cancel();
        let held = *view.bounds.get(&anchor).ok_or("Held icon retired")?;
        let corner = |b: &Rect| [b.x as i32, b.y as i32];
        let shown: Vec<_> = ids
            .iter()
            .filter_map(|id| Some((view.bounds.get(id)?, view.tiles.get(id)?)))
            .filter(|(b, _)| dnd::pictured(corner(&held), corner(b)))
            .collect();
        let left = shown.iter().fold(held.x, |edge, (b, _)| edge.min(b.x));
        let top = shown.iter().fold(held.y, |edge, (b, _)| edge.min(b.y));
        let right = shown.iter().map(|(b, _)| b.x + b.width).fold(0.0, f64::max);
        let bottom = shown
            .iter()
            .map(|(b, _)| b.y + b.height)
            .fold(0.0, f64::max);
        let parts: Vec<_> = shown
            .iter()
            .map(|(b, tile)| (tile.pixels.clone(), [b.x - left, b.y - top]))
            .collect();
        let logical = [(right - left) as u32, (bottom - top) as u32];
        let (pixels, size) = super::wayland_scene::sheet(&parts, logical, units);
        let icon = (!parts.is_empty()).then_some(DragIcon {
            pixels: &pixels,
            size,
            logical,
            hotspot: [(pressed[0] - left) as i32, (pressed[1] - top) as i32],
        });
        let (source, files) = self.transfers.drag(client, receipt, targets, icon)?;
        self.dragged = Some(Dragged {
            source,
            seat: receipt.seat(),
            surface,
            anchor,
            ids,
            files,
            grab: [pressed[0] - held.x, pressed[1] - held.y],
        });
        Ok(())
    }

    /// Where the desktop's own icons go when let go here. Anything that cannot take
    /// them is plain desktop, so they are only placed.
    fn landing(&self, drag: &Dragged, surface: u32, point: [f64; 2]) -> Landing {
        let item = self
            .views
            .get(&surface)
            .and_then(|v| v.selection.hit(point))
            .filter(|id| drag.files && !drag.ids.contains(id))
            .and_then(|id| self.items.iter().find(|i| i.identity_key() == id));
        match item {
            Some(item) if item.uri == TRASH => Landing::Trash,
            Some(item) if item.directory && item.path.as_deref().is_some_and(dnd::writable) => {
                Target::capture(item).map_or(Landing::Desktop, Landing::Folder)
            }
            _ => Landing::Desktop,
        }
    }

    /// Files move within a file system and are copied across, as on X11.
    fn moves_into(&self, drag: &Dragged, folder: &Target) -> bool {
        use std::os::unix::fs::MetadataExt;
        let device = |path: Option<&Path>| Some(std::fs::symlink_metadata(path?).ok()?.dev());
        let target = device(folder.path.as_deref());
        target.is_some()
            && self
                .items
                .iter()
                .filter(|i| drag.ids.iter().any(|id| id == i.identity_key()))
                .all(|i| device(i.path.as_deref()) == target)
    }

    /// One of the desktop's own icons hovers here.
    fn hover_own(
        &mut self,
        client: &mut Client,
        drag: &Dragged,
        offer: &Offer,
        surface: u32,
        point: [f64; 2],
    ) -> Result<()> {
        match self.landing(drag, surface, point) {
            Landing::Folder(target) => {
                let moves = self.moves_into(drag, &target);
                self.transfers.accept(client, offer, target, moves)?;
            }
            Landing::Desktop | Landing::Trash => self.transfers.hold(client, offer)?,
        }
        Ok(())
    }

    /// Finish a drop of own icons. False leaves it to the file transfer.
    fn drop_own(&mut self, client: &mut Client, drag: &Dragged, offer: &Offer) -> Result<bool> {
        let (surface, point) = *self
            .positions
            .get(&drag.seat)
            .ok_or("Missing native drop hit target")?;
        let result = match self.landing(drag, surface, point) {
            Landing::Folder(_) => return Ok(false),
            Landing::Trash => self
                .targets(drag.surface)
                .and_then(|targets| self.file(Operation::Trash, targets)),
            Landing::Desktop => self.place(client, drag, surface, point),
        };
        self.transfers.finish(client, offer)?;
        result.map(|()| true)
    }

    /// Put dragged icons where they were let go and remember it for every login.
    fn place(
        &mut self,
        client: &Client,
        drag: &Dragged,
        surface: u32,
        point: [f64; 2],
    ) -> Result<()> {
        let from = self.views.get(&drag.surface).ok_or("Icon view retired")?;
        let view = self.views.get(&surface).ok_or("Icon view retired")?;
        let grid = view.grid.as_ref().ok_or("Icon grid retired")?;
        let item = |id: &String| self.items.iter().find(|i| i.identity_key() == id);
        let icon = |id: &String, cells: &BTreeMap<String, (icon_grid::Cell, u16)>| {
            let (cell, page) = *cells.get(id)?;
            let item = item(id)?;
            Some(dnd::Icon {
                id: item.id,
                key: item.position_key().into(),
                uri: item.uri.clone(),
                cell,
                page,
            })
        };
        let selected: Vec<_> = drag
            .ids
            .iter()
            .filter_map(|id| icon(id, &from.cells))
            .collect();
        let shown: Vec<_> = view
            .cells
            .keys()
            .filter_map(|id| icon(id, &view.cells))
            .collect();
        let anchor = item(&drag.anchor).ok_or("Dragged icon retired")?.id;
        let corner = [0, 1].map(|i| (point[i] - drag.grab[i]).round() as i32);
        let cells = dnd::placement(&selected, anchor, grid, corner, &shown)?;

        let ticket = client.configured(surface).ok_or("Icon view retired")?;
        let output = client
            .outputs()
            .into_iter()
            .find(|o| o.global == ticket.output)
            .ok_or("Icon output retired")?;
        let [x, y] = output.logical_position.unwrap_or_default();
        let [width, height] = ticket.geometry.logical;
        let output_name = output.name.clone();
        let mut saved = self.saved.clone();
        let index = saved.ensure(
            super::icon_positions::Monitor {
                id: output.name.clone(),
                display_name: output.name,
                geometry: [x, y, width as i32, height as i32],
            },
            self.views.keys().next() == Some(&surface),
        )?;
        let mut shared = vec![];
        let first = !self.policy.manual_positions;
        // The other icons stay where the grid had put them.
        let kept = self.saved.cells(
            &output_name,
            &self.screens(client),
            shown
                .iter()
                .map(|i| (i.key.as_str(), vec![i.key.as_str(), i.uri.as_str()])),
        );
        let others = shown
            .iter()
            .filter(|i| i.page == 0 && !cells.contains_key(&i.id))
            .filter(|i| first || kept.get(&i.key) != Some(&i.cell))
            .map(|i| (i, i.cell));
        let moved = selected.iter().map(|i| (i, cells[&i.id]));
        for (icon, cell) in others.chain(moved).collect::<Vec<_>>() {
            saved.keep(index, &icon.key, &icon.uri, cell);
            let path = self.items.iter().find(|i| i.id == icon.id);
            if let Some(path) = path.and_then(|i| i.path.clone()) {
                let [left, top] = grid.origin(cell);
                shared.push((path, [x + left, y + top]));
            }
        }
        self.layouts.submit(saved.clone())?;
        super::shared_positions::write(shared);
        self.saved = saved;
        self.policy.manual_positions = true;
        self.layout(client)
    }

    fn apps(inventory: &MenuInventory, nodes: &[MenuNode], icons: bool, depth: usize) -> Vec<Row> {
        if depth > 16 {
            return vec![Row::disabled("Menu depth exceeds bounds")];
        }
        let picture = |icon: &Option<String>| icon.clone().filter(|_| icons);
        nodes
            .iter()
            .take(512)
            .filter_map(|node| match node {
                MenuNode::Application(id) => {
                    let entry = inventory.catalog.entries.get(id).filter(|e| e.visible)?;
                    let command = Command::App {
                        id: id.clone(),
                        catalog: inventory.catalog.revision,
                        menu: inventory.model.revision,
                    };
                    let row = Row::enabled(entry.name.clone(), command);
                    Some(row.with_icon(picture(&entry.icon).as_deref()))
                }
                MenuNode::Menu {
                    name,
                    icon,
                    children,
                    ..
                } => {
                    let children = Self::apps(inventory, children, icons, depth + 1);
                    let row = Row::enabled(name.clone(), Command::Children(children));
                    Some(row.with_icon(picture(icon).as_deref()))
                }
                MenuNode::Separator => Some(Row::separator()),
            })
            .collect()
    }

    fn window_rows(&self, client: &Client) -> Vec<Row> {
        let mut rows = if client.toplevels_supported() {
            let icons = self.flag("/windowlist-menu/show-icons", true);
            client
                .toplevels()
                .into_iter()
                .map(|t| {
                    let name = [&t.title, &t.app_id]
                        .into_iter()
                        .find(|name| !name.is_empty())
                        .map_or("Untitled window", String::as_str);
                    let mut label: String = name.chars().take(TITLE_LENGTH).collect();
                    if label.len() < name.len() {
                        label.push('…');
                    }
                    let icon = icons && self.theme.has_icon(&t.app_id);
                    Row::enabled(label, Command::Window(t.receipt))
                        .with_icon(icon.then_some(t.app_id.as_str()))
                })
                .collect()
        } else {
            vec![Row::disabled("Window controls unavailable from compositor")]
        };
        if rows.is_empty() {
            rows.push(Row::disabled("No observed windows"));
        }
        rows.push(Row::separator());
        if client.workspaces_supported() {
            let spaces = client
                .workspaces()
                .into_iter()
                .filter(|w| w.state & WORKSPACE_HIDDEN == 0)
                .map(|w| {
                    if w.capabilities & CAN_ACTIVATE != 0 {
                        Row::enabled(w.name, Command::Workspace(w.receipt))
                    } else {
                        Row::disabled(format!("{} (activation unavailable)", w.name))
                    }
                })
                .collect::<Vec<_>>();
            rows.push(if spaces.is_empty() {
                Row::disabled("No observed workspaces")
            } else {
                Row::enabled("Workspaces", Command::Children(spaces))
            });
        } else {
            rows.push(Row::disabled(
                "Workspace controls unavailable from compositor",
            ));
        }
        rows
    }

    /// What the file manager and the clipboard allow now.
    fn capabilities(&self, client: &Client, seat: u32) -> input::Capabilities {
        let status = self.actions.status();
        let clipboard = client.data_supported()
            && client
                .seats()
                .iter()
                .any(|s| s.id == seat && s.keyboard_focus.is_some());
        let copied = client.selection_offer(seat).is_some_and(|o| {
            client.offer_current(&o.receipt)
                && o.mime_types
                    .iter()
                    .any(|m| m == super::clipboard::COPIED || m == super::clipboard::URI_LIST)
        });
        input::Capabilities {
            file_open: status.available(),
            file_reveal: status.xfce_available() || status.fdo_available(),
            file_operations: status.xfce_available(),
            file_properties_multi: status.fdo_available(),
            creation: !self.editing && self.directory.as_deref().is_some_and(dnd::writable),
            clipboard,
            paste: clipboard && copied && status.xfce_available(),
            windows: true,
        }
    }

    /// The menu of the desktop itself, in the order of the one on X11.
    fn background_rows(&self, client: &Client, seat: u32) -> Vec<Row> {
        let desktop = |label, action| Row::enabled(label, Command::Desktop(action));
        let mut rows = vec![desktop("Arrange desktop icons", Action::Arrange)];
        let files = self.icon_mode() == 2;
        if files {
            let manual = self.policy.manual_positions;
            let placement = Command::Placement(!manual);
            rows.push(Row::enabled("Allow manual icon placement", placement).checked(manual));
        }
        rows.push(desktop("Next background", Action::Next));
        rows.push(desktop("Reload desktop", Action::Reload));
        if !files {
            return rows;
        }
        let allowed = self.capabilities(client, seat);
        let destination = self.desktop_target().ok();
        let paste = destination.filter(|_| allowed.paste).map(Command::Paste);
        rows.push(Row::new("Paste", paste));
        let create = |label: &str, command| Row::new(label, allowed.creation.then_some(command));
        rows.push(create(
            "Create folder",
            Command::Create(creation::Kind::Folder),
        ));
        let mut documents = Self::template_rows(&self.templates.entries, allowed.creation);
        if documents.is_empty() {
            documents.push(Row::disabled("No templates installed"));
        }
        documents.push(create("Empty File", Command::Create(creation::Kind::Empty)));
        rows.push(Row::enabled(
            "Create Document",
            Command::Children(documents),
        ));
        for (kind, label) in [
            (launcher::Kind::Application, "Create Launcher"),
            (launcher::Kind::Link, "Create URL Link"),
        ] {
            let new = launcher::Operation::Create {
                kind,
                name: String::new(),
                value: String::new(),
            };
            rows.push(create(label, Command::Edit(new)));
        }
        rows
    }

    fn template_rows(nodes: &[creation::Node], allowed: bool) -> Vec<Row> {
        nodes
            .iter()
            .map(|node| {
                let command = match &node.template {
                    Some(template) => {
                        let kind = creation::Kind::Template(template.clone());
                        allowed.then_some(Command::Create(kind))
                    }
                    None => Some(Command::Children(Self::template_rows(
                        &node.children,
                        allowed,
                    ))),
                };
                Row::new(node.label.clone(), command)
            })
            .collect()
    }

    /// The menu of a single icon that is not a file: a shortcut, a device or the Trash.
    fn special_rows(&self, item: &super::icon_metadata::Item) -> Option<Vec<Row>> {
        let status = self.actions.status();
        let open = Row::enabled("Open", Command::Selection(input::Action::Open));
        if let Some(device) = &item.device {
            use devices::Operation as O;
            let entries = [
                (
                    "Open",
                    O::Open,
                    device.mounted().is_some() || device.can_mount,
                ),
                ("Mount", O::Mount, device.can_mount),
                ("Unmount", O::Unmount, device.can_unmount),
                ("Eject", O::Eject, device.can_eject),
            ];
            let row = |(label, operation, able): (&str, O, bool)| {
                let able = able && !self.media.busy();
                let command = Command::Device(device.clone(), operation);
                Row::new(label, able.then_some(command))
            };
            return Some(entries.map(row).into());
        }
        let mut rows = vec![open];
        match &item.kind {
            Kind::Shortcut(_) => (),
            Kind::Trash => {
                let full = item.trash.as_ref().is_some_and(|t| t.full == Some(true));
                let empty = Command::File(Operation::EmptyTrash, vec![]);
                rows.push(Row::new(
                    "Empty Trash",
                    (full && status.xfce_available()).then_some(empty),
                ));
            }
            _ => return None,
        }
        let remove = Command::Remove(vec![], item.kind.built_in().into_iter().collect());
        rows.push(Row::enabled(super::removal::DELETE, remove));
        Some(rows)
    }

    /// The menu of the selected icons, in the order of the one on X11.
    fn selection_rows(&self, client: &Client, surface: u32, seat: u32) -> Vec<Row> {
        use input::Action as A;
        let ids = self.views[&surface].selection.ids();
        let selected: Vec<_> = self
            .items
            .iter()
            .filter(|i| ids.iter().any(|id| id == i.identity_key()))
            .collect();
        if let [item] = selected.as_slice()
            && let Some(rows) = self.special_rows(item)
        {
            return rows;
        }
        let mut allowed = self.capabilities(client, seat);
        let targets = self.targets(surface).unwrap_or_else(|_| {
            allowed = input::Capabilities {
                windows: true,
                ..Default::default()
            };
            vec![]
        });
        let (files, built_in) = self.removable(surface).unwrap_or_default();
        let movable = !targets.is_empty()
            && targets
                .iter()
                .all(|t| super::transfers::entry_current(t, true).is_ok());
        let mut rows = vec![];
        for (action, label, able) in input::menu_actions(self.icon_mode(), ids.len(), allowed) {
            let command = match action {
                // Built-in icons alone have one entry in place of both.
                A::Trash if files.is_empty() && !built_in.is_empty() => {
                    let remove = Command::Remove(vec![], built_in.clone());
                    rows.push(Row::enabled(super::removal::DELETE, remove));
                    continue;
                }
                A::Delete if files.is_empty() && !built_in.is_empty() => continue,
                A::Delete if !self.flag("/desktop-menu/show-delete", true) => continue,
                A::Trash => {
                    (!files.is_empty()).then(|| Command::Remove(files.clone(), built_in.clone()))
                }
                A::Delete => (able && !files.is_empty())
                    .then(|| Command::File(Operation::Delete, files.clone())),
                A::Paste => match targets.as_slice() {
                    [folder] if able && folder.directory => folder
                        .path
                        .as_deref()
                        .is_some_and(dnd::writable)
                        .then(|| Command::Paste(folder.clone())),
                    _ => None,
                },
                A::Cut => (able && movable).then_some(Command::Selection(action)),
                A::Copy => (able && selected.iter().any(|i| matches!(i.kind, Kind::File { .. })))
                    .then_some(Command::Selection(action)),
                A::Rename => (able && selected.iter().any(|i| super::rename::eligible(i)))
                    .then_some(Command::Selection(action)),
                _ => able.then_some(Command::Selection(action)),
            };
            rows.push(Row::new(label, command));
        }
        if let [target] = targets.as_slice()
            && let (Some(path), Some(stamp)) = (&target.path, &target.stamp)
            && path.extension().is_some_and(|s| s == "desktop")
        {
            let edit = launcher::Operation::Edit {
                path: path.clone(),
                stamp: stamp.clone(),
            };
            let command = allowed.creation.then_some(Command::Edit(edit));
            rows.push(Row::new("Edit Launcher", command));
        }
        rows
    }

    fn context_rows(&self, client: &Client, surface: u32, seat: u32) -> Vec<Row> {
        let mode = self.icon_mode();
        let blank = self.views[&surface].selection.ids().is_empty();
        let mut rows = match (mode, blank) {
            (0, _) => vec![],
            (_, true) => self.background_rows(client, seat),
            (_, false) => self.selection_rows(client, surface, seat),
        };
        if self.flag("/desktop-menu/show", self.policy.menu) {
            let icons = self.flag("/desktop-menu/show-icons", true);
            let apps = match &self.app_snapshot.inventory {
                Some(inventory) => Self::apps(inventory, &inventory.model.entries, icons, 0),
                None => vec![Row::disabled("Applications unavailable")],
            };
            if mode == 0 {
                return apps;
            }
            rows.push(Row::separator());
            let row = Row::enabled("Applications", Command::Children(apps));
            rows.push(row.with_icon(icons.then_some("applications-other")));
        }
        if mode == 2 && blank {
            rows.push(Row::enabled("Desktop Settings", Command::Settings));
        }
        rows
    }

    fn close_all(&mut self, client: &mut Client) -> Result<()> {
        let roots = self
            .menus
            .iter()
            .filter(|(_, m)| !self.menus.contains_key(&m.parent))
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in roots {
            client.retire_surface(id)?;
        }
        self.menus.clear();
        Ok(())
    }

    fn close_seat(&mut self, client: &mut Client, seat: u32) -> Result<()> {
        let roots = self
            .menus
            .iter()
            .filter(|(_, m)| m.seat == seat && !self.menus.contains_key(&m.parent))
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in roots {
            client.retire_surface(id)?;
        }
        self.menus.retain(|id, _| client.popup(*id).is_some());
        Ok(())
    }

    pub fn open(&mut self, client: &mut Client, seat: u32, windows: bool) -> Result<()> {
        let receipt = self
            .grants
            .get(&seat)
            .filter(|r| client.input_current(r))
            .cloned()
            .ok_or("A fresh native desktop seat press is required to open a menu")?;
        let surface = receipt.surface();
        if !self.views.contains_key(&surface) {
            return Err("Menu request has no current background seat focus".into());
        }
        let position = self
            .positions
            .get(&seat)
            .filter(|(s, _)| *s == surface)
            .map(|(_, p)| *p)
            .unwrap_or([8.0, 8.0]);
        self.close_seat(client, seat)?;
        let rows = if windows {
            self.window_rows(client)
        } else {
            self.context_rows(client, surface, seat)
        };
        if rows.is_empty() {
            return Ok(());
        }
        let sheet = Sheet::measure(&self.menu_style, Menu::drawn(&rows, None))?;
        let ticket = client
            .configured(surface)
            .ok_or("Menu background configure retired")?;
        let width = ticket.geometry.logical[0];
        let height = ticket.geometry.logical[1];
        let rect = [
            position[0]
                .floor()
                .clamp(0.0, f64::from(width.saturating_sub(1))) as i32,
            position[1]
                .floor()
                .clamp(0.0, f64::from(height.saturating_sub(1))) as i32,
            1,
            1,
        ];
        let popup = client.create_popup(&ticket, &receipt, rect, sheet.size([width, height]))?;
        self.menus.insert(
            popup,
            Menu {
                parent: surface,
                seat,
                rows,
                sheet,
                selected: None,
                offset: 0,
                background: surface,
                targets: if windows {
                    vec![]
                } else {
                    self.views[&surface].selection.ids()
                },
            },
        );
        Ok(())
    }

    fn child(
        &mut self,
        client: &mut Client,
        surface: u32,
        index: usize,
        rows: Vec<Row>,
    ) -> Result<()> {
        for id in self
            .menus
            .iter()
            .filter(|(_, m)| m.parent == surface)
            .map(|(id, _)| *id)
            .collect::<Vec<_>>()
        {
            client.retire_surface(id)?;
        }
        self.menus.retain(|id, _| client.popup(*id).is_some());
        let rows = if rows.is_empty() {
            vec![Row::disabled("No available items")]
        } else {
            rows
        };
        let menu = self.menus.get(&surface).ok_or("Parent menu retired")?;
        let ticket = client
            .configured(surface)
            .ok_or("Parent menu configure retired")?;
        let y = menu
            .sheet
            .submenu_top(menu.offset, index)
            .min(ticket.geometry.logical[1].saturating_sub(1));
        let sheet = Sheet::measure(&self.menu_style, Menu::drawn(&rows, None))?;
        let monitor = client
            .configured(menu.background)
            .ok_or("Menu background retired")?
            .geometry
            .logical;
        // Beside the whole row, on its other side near the edge of the monitor.
        let row = ticket.geometry.logical[0].saturating_sub(2).max(1);
        let beside = [1, y as i32, row as i32, 1];
        let popup = client.create_submenu(&ticket, beside, sheet.size(monitor))?;
        self.menus.insert(
            popup,
            Menu {
                parent: surface,
                seat: menu.seat,
                rows,
                sheet,
                selected: None,
                offset: 0,
                background: menu.background,
                targets: vec![],
            },
        );
        Ok(())
    }

    fn activate(
        &mut self,
        client: &mut Client,
        surface: u32,
        index: usize,
        receipt: &InputReceipt,
    ) -> Result<()> {
        if !client.input_current(receipt) {
            return Err("Menu input receipt retired".into());
        }
        let menu = self.menus.get(&surface).ok_or("Menu retired")?;
        let Some(command) = menu.rows.get(index).and_then(|r| r.command.clone()) else {
            return Ok(());
        };
        if receipt.seat() != menu.seat {
            return Ok(());
        }
        let background = menu.background;
        if let Command::Children(rows) = command {
            return self.child(client, surface, index, rows);
        }
        let seat = menu.seat;
        self.command(client, background, command, receipt)?;
        self.close_seat(client, seat)
    }

    fn command(
        &mut self,
        client: &mut Client,
        surface: u32,
        command: Command,
        receipt: &InputReceipt,
    ) -> Result<()> {
        if !client.input_current(receipt) {
            return Err("Native action input receipt retired".into());
        }
        if receipt.surface() != surface
            && !self
                .menus
                .get(&receipt.surface())
                .is_some_and(|m| m.background == surface && m.seat == receipt.seat())
        {
            return Err("Native action input belongs to another desktop surface".into());
        }
        match command {
            Command::Shortcut(shortcut) => {
                if self.shortcut(surface) != Some(shortcut) {
                    return Err("Desktop shortcut changed".into());
                }
                if shortcut == super::shortcuts::Shortcut::Settings {
                    let mut command = std::process::Command::new(
                        std::env::current_exe()?.with_file_name("hextk-desktop-session"),
                    );
                    command
                        .arg("--settings-manager")
                        .env("XDG_SESSION_TYPE", "wayland");
                    hexface_core::utils::launch::spawn(
                        &mut command,
                        hexface_core::utils::launch::Startup::Wayland { token: None },
                        None,
                    )?;
                    self.request = "settings-dashboard-requested".into();
                } else {
                    shortcut.open()?;
                }
            }
            Command::File(operation, targets) => self.file(operation, targets)?,
            Command::Selection(action) => self.key_action(client, surface, action, receipt)?,
            Command::Desktop(action) => self.requested = Some(action),
            Command::Paste(destination) => {
                self.transfers.paste(client, receipt.seat(), destination)?
            }
            Command::Window(handle) => {
                client.request_toplevel(&handle, ToplevelAction::Restore, None)?;
                client.request_toplevel(&handle, ToplevelAction::Activate, Some(receipt))?;
                self.request = "window-activation-requested-unconfirmed".into();
            }
            Command::Workspace(handle) => {
                client.request_workspace(&handle, WorkspaceAction::Activate)?;
                self.request = "workspace-activation-requested-unconfirmed".into();
            }
            Command::App { id, catalog, menu } => {
                if self.launch.is_some() {
                    return Err("An application launch is already pending".into());
                }
                self.launch = Some(
                    std::thread::Builder::new()
                        .name("hex-desktop-native-launch".into())
                        .spawn(move || {
                            let inventory = super::applications_menu::current()?;
                            if inventory.catalog.revision != catalog
                                || inventory.model.revision != menu
                                || !super::applications_menu::contains(
                                    &inventory.model.entries,
                                    &id,
                                )
                            {
                                return Err(std::io::Error::other(
                                    "Applications menu receipt changed",
                                ));
                            }
                            let entry = inventory
                                .catalog
                                .entries
                                .get(&id)
                                .filter(|e| e.visible)
                                .ok_or_else(|| std::io::Error::other("Application retired"))?;
                            crate::panel_applications::execute_plan_wayland(
                                crate::panel_applications::launch_plan(entry, &[], None)?,
                            )
                        })?,
                );
            }
            Command::Remove(files, built_in) => Removal::Trash.start(&files, &built_in)?,
            Command::Placement(manual) => {
                self.policy.manual_positions = manual;
                self.layout(client)?;
            }
            Command::Create(kind) => {
                creation::start(&kind, self.directory.as_deref().ok_or("No desktop folder")?)?
            }
            Command::Edit(operation) => self.edit(operation)?,
            Command::Device(device, operation) => {
                let manager = self.actions.status().owner;
                self.media.submit(move |current| {
                    devices::request(device, operation, manager, String::new(), 0, current)
                })?;
            }
            Command::Settings => super::shortcuts::settings()?,
            Command::Children(_) => return Err("Submenu requires a current menu parent".into()),
        }
        Ok(())
    }

    /// Create or change a launcher with the editor of X11.
    fn edit(&mut self, operation: launcher::Operation) -> Result<()> {
        if self.editing {
            return Err("A launcher editor is already open".into());
        }
        let directory = self.directory.clone().ok_or("No desktop folder")?;
        self.serial = self.serial.checked_add(1).ok_or("Too many requests")?;
        self.editor.submit(launcher::Request {
            id: self.serial,
            program: launcher::configured_program(),
            directory: launcher::Directory::capture(directory)?,
            display: std::env::var("WAYLAND_DISPLAY")?,
            operation,
        })?;
        self.editing = true;
        Ok(())
    }

    fn file(&mut self, operation: Operation, targets: Vec<Target>) -> Result<()> {
        let status = self.actions.status();
        self.serial = self
            .serial
            .checked_add(1)
            .ok_or("File request sequence exhausted")?;
        self.actions.submit_operation(
            file_actions::Request {
                serial: self.serial,
                epoch: status.revision,
                expected_owner: status.owner,
                targets,
                display: String::new(),
                time: 0,
            },
            operation,
        )?;
        self.request = "file-service-requested; completion owned by file manager".into();
        Ok(())
    }

    /// Plain hover over the wallpaper changes nothing on screen. Only an open menu or a
    /// press in progress makes pointer motion visible.
    pub fn hover_only(&self, event: &InputEvent) -> bool {
        match event {
            InputEvent::Enter { surface, .. } | InputEvent::Motion { surface, .. } => {
                !self.menus.contains_key(surface)
                    && self
                        .views
                        .get(surface)
                        .is_none_or(|view| !view.selection.tracking())
            }
            _ => false,
        }
    }

    pub fn input(&mut self, client: &mut Client, event: InputEvent) -> Result<Option<u32>> {
        let mut dirty_surface = None;
        match event {
            InputEvent::Enter {
                seat,
                surface,
                position,
            }
            | InputEvent::Motion {
                seat,
                surface,
                position,
            } => {
                let point = InputEvent::logical(position);
                self.positions.insert(seat, (surface, point));
                if let Some(menu) = self.menus.get_mut(&surface) {
                    if seat != menu.seat {
                        return Ok(None);
                    }
                    let height = client
                        .configured(surface)
                        .map_or(0, |t| t.geometry.logical[1]);
                    let selected = menu.row_at(height, point);
                    let row_changed = menu.selected != selected;
                    menu.selected = selected;
                    let children = selected.and_then(|i| match &menu.rows[i].command {
                        Some(Command::Children(rows)) => Some((i, rows.clone())),
                        _ => None,
                    });
                    if row_changed {
                        dirty_surface = Some(surface);
                        if let Some((index, rows)) = children {
                            self.child(client, surface, index, rows)?;
                        } else {
                            for id in self
                                .menus
                                .iter()
                                .filter(|(_, m)| m.parent == surface)
                                .map(|(id, _)| *id)
                                .collect::<Vec<_>>()
                            {
                                client.retire_surface(id)?;
                            }
                            self.menus.retain(|id, _| client.popup(*id).is_some());
                        }
                    }
                } else if let Some(view) = self.views.get_mut(&surface) {
                    let was_tracking = view.selection.tracking();
                    let old_band = view.selection.band();
                    view.selection.motion(point);
                    if was_tracking || view.selection.band() != old_band {
                        dirty_surface = Some(surface);
                    }
                    let dragging = view.selection.drag_candidate().is_some();
                    if dragging && self.icon_mode() == 2 {
                        if let Some(receipt) = self
                            .grants
                            .get(&seat)
                            .filter(|r| r.surface() == surface && client.input_current(r))
                            .cloned()
                        {
                            self.start_drag(client, &receipt)?;
                            dirty_surface = Some(surface);
                        }
                    }
                }
            }
            InputEvent::Button {
                seat,
                surface,
                button,
                pressed,
                receipt,
            } => {
                dirty_surface = Some(surface);
                if let Some(receipt) = receipt {
                    self.grants.insert(seat, receipt);
                }
                let point = self
                    .positions
                    .get(&seat)
                    .filter(|(s, _)| *s == surface)
                    .map(|(_, p)| *p)
                    .unwrap_or([0.0, 0.0]);
                let modifiers = *self.modifiers.get(&seat).unwrap_or(&0);
                if self.menus.contains_key(&surface) {
                    let height = client
                        .configured(surface)
                        .map_or(0, |t| t.geometry.logical[1]);
                    if pressed
                        && button == BTN_LEFT
                        && let Some(index) = self.menus[&surface].row_at(height, point)
                        && let Some(receipt) = self.grants.get(&seat).cloned()
                    {
                        self.activate(client, surface, index, &receipt)?;
                    }
                } else if self.views.contains_key(&surface) {
                    let gtk_button = match button {
                        BTN_LEFT => 1,
                        BTN_RIGHT => 3,
                        BTN_MIDDLE => 2,
                        _ => 0,
                    };
                    if pressed {
                        self.views
                            .get_mut(&surface)
                            .ok_or("Icon view retired")?
                            .selection
                            .press(gtk_button, modifiers, point);
                        if button == BTN_RIGHT {
                            self.open(client, seat, false)?;
                        } else if button == BTN_MIDDLE && self.policy.windowlist {
                            self.open(client, seat, true)?;
                        } else {
                            // The compositor ends a menu for clicks in other programs only.
                            self.close_seat(client, seat)?;
                        }
                    } else {
                        let clicked = self
                            .views
                            .get(&surface)
                            .and_then(|v| v.selection.click_target(point));
                        self.views
                            .get_mut(&surface)
                            .ok_or("Icon view retired")?
                            .selection
                            .release(gtk_button, modifiers, point);
                        if button == BTN_LEFT {
                            if let Some(id) = clicked {
                                let double = self.clicks.get(&seat).is_some_and(|(old, at)| {
                                    *old == id && at.elapsed() <= DOUBLE_CLICK
                                });
                                self.clicks.insert(seat, (id, Instant::now()));
                                if double {
                                    if let Some(receipt) = self.grants.get(&seat).cloned() {
                                        self.open_selection(client, surface, &receipt)?;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            InputEvent::Key {
                seat,
                surface,
                symbol,
                modifiers,
                pressed,
                receipt,
                ..
            } => {
                // A modifier key carries the mask from before the compositor's
                // modifier update. Button events have no mask of their own.
                let own = match symbol.as_deref() {
                    Some("Control_L" | "Control_R") => CONTROL,
                    Some("Shift_L" | "Shift_R") => SHIFT,
                    _ => 0,
                };
                let modifiers = if pressed {
                    modifiers | own
                } else {
                    modifiers & !own
                };
                self.modifiers.insert(seat, modifiers);
                if !pressed {
                    return Ok(None);
                }
                let Some(receipt) = receipt else {
                    return Ok(None);
                };
                self.grants.insert(seat, receipt.clone());
                let Some(symbol) = symbol else {
                    return Ok(None);
                };
                let top = self
                    .menus
                    .iter()
                    .filter(|(_, m)| m.seat == seat)
                    .map(|(id, _)| *id)
                    .next_back();
                if let Some(top) = top {
                    self.menu_key(client, top, &symbol, &receipt)?;
                    if self.menus.contains_key(&top) {
                        dirty_surface = Some(top);
                    }
                } else if self.views.contains_key(&surface) {
                    if let Some(key) = self.registry.resolve(
                        self.icon_mode(),
                        crate::keysym::keyval_from_name(&symbol),
                        modifiers,
                    ) {
                        match key {
                            super::input::Key::Move(direction) => self
                                .views
                                .get_mut(&surface)
                                .ok_or("Icon view retired")?
                                .selection
                                .navigate(direction, modifiers),
                            super::input::Key::Action(action) => {
                                self.key_action(client, surface, action, &receipt)?
                            }
                        }
                        dirty_surface = Some(surface);
                    }
                }
            }
            InputEvent::Axis {
                surface,
                seat,
                value,
                ..
            } => {
                if let Some(menu) = self.menus.get_mut(&surface) {
                    if seat != menu.seat {
                        return Ok(None);
                    }
                    let height = client
                        .configured(surface)
                        .map_or(0, |t| t.geometry.logical[1]);
                    let maximum = menu.sheet.last_offset(height);
                    let next = if value > 0 {
                        (menu.offset + 1).min(maximum)
                    } else {
                        menu.offset.saturating_sub(1)
                    };
                    if next != menu.offset {
                        menu.offset = next;
                        dirty_surface = Some(surface);
                    }
                } else if let Some(view) = self.views.get_mut(&surface) {
                    let next = if value > 0 {
                        view.page.saturating_add(1)
                    } else {
                        view.page.saturating_sub(1)
                    };
                    if next != view.page {
                        view.page = next;
                        self.layout(client)?;
                        dirty_surface = Some(surface);
                    }
                }
            }
            InputEvent::PopupDone(_) => {
                self.menus.retain(|id, _| client.popup(*id).is_some());
            }
            InputEvent::Focus {
                seat,
                surface: None,
            } => {
                self.modifiers.remove(&seat);
            }
            InputEvent::Removed(seat) => {
                self.positions.remove(&seat);
                self.grants.remove(&seat);
                self.modifiers.remove(&seat);
                self.clicks.remove(&seat);
                self.close_seat(client, seat)?;
            }
            _ => (),
        }
        Ok(dirty_surface)
    }

    fn open_selection(
        &mut self,
        client: &mut Client,
        surface: u32,
        receipt: &InputReceipt,
    ) -> Result<()> {
        if self.icon_mode() == 1 {
            let ids = self
                .views
                .get(&surface)
                .map(|v| v.selection.ids())
                .unwrap_or_default();
            for top in client.toplevels() {
                if ids.contains(&format!("window:{}", top.receipt.identity())) {
                    self.command(client, surface, Command::Window(top.receipt), receipt)?;
                }
            }
        } else if let Some(shortcut) = self.shortcut(surface) {
            self.command(client, surface, Command::Shortcut(shortcut), receipt)?;
        } else {
            let targets = self.targets(surface)?;
            if !targets.is_empty() {
                self.command(
                    client,
                    surface,
                    Command::File(Operation::Open, targets),
                    receipt,
                )?;
            }
        }
        Ok(())
    }

    fn key_action(
        &mut self,
        client: &mut Client,
        surface: u32,
        action: super::input::Action,
        receipt: &InputReceipt,
    ) -> Result<()> {
        use super::input::Action as A;
        match action {
            A::Open => self.open_selection(client, surface, receipt)?,
            A::PrimaryMenu => self.open(client, receipt.seat(), false)?,
            A::SecondaryMenu => self.open(client, receipt.seat(), true)?,
            A::SelectAll => self
                .views
                .get_mut(&surface)
                .ok_or("Icon view retired")?
                .selection
                .select_all(),
            A::Clear => self
                .views
                .get_mut(&surface)
                .ok_or("Icon view retired")?
                .selection
                .clear_selection(),
            A::Toggle => self
                .views
                .get_mut(&surface)
                .ok_or("Icon view retired")?
                .selection
                .toggle_cursor(),
            A::Copy | A::Cut => {
                let targets = self.targets(surface)?;
                self.transfers
                    .copy(client, receipt, targets, action == A::Cut)?;
            }
            A::Paste => {
                let destination = self.destination(surface, None)?;
                self.transfers.paste(client, receipt.seat(), destination)?;
            }
            A::Properties => {
                let targets = self.targets(surface)?;
                self.command(
                    client,
                    surface,
                    Command::File(Operation::Properties, targets),
                    receipt,
                )?;
            }
            A::Trash | A::Erase => {
                let (files, built_in) = self.removable(surface)?;
                let removal = if action == A::Erase {
                    Removal::Erase
                } else {
                    Removal::Trash
                };
                removal.start(&files, &built_in)?;
            }
            A::Close => {
                let ids = self
                    .views
                    .get(&surface)
                    .map(|v| v.selection.ids())
                    .unwrap_or_default();
                for top in client.toplevels() {
                    if ids.contains(&format!("window:{}", top.receipt.identity())) {
                        client.request_toplevel(&top.receipt, ToplevelAction::Close, None)?;
                    }
                }
            }
            A::Rename => {
                let ids = self
                    .views
                    .get(&surface)
                    .map(|v| v.selection.ids())
                    .unwrap_or_default();
                let selected: Vec<_> = self
                    .items
                    .iter()
                    .filter(|i| ids.iter().any(|id| id == i.identity_key()))
                    .cloned()
                    .collect();
                let plan = super::rename::plan(&selected)?;
                self.file(plan.operation, plan.targets)?;
            }
            A::Delete | A::Reveal | A::OpenWith | A::SetDefaultApp => {
                let operation = match action {
                    A::Delete => Operation::Delete,
                    A::Reveal => Operation::Reveal,
                    A::OpenWith => Operation::OpenWith {
                        open: true,
                        preselect_default: false,
                    },
                    _ => Operation::OpenWith {
                        open: false,
                        preselect_default: true,
                    },
                };
                let targets = self.targets(surface)?;
                self.command(client, surface, Command::File(operation, targets), receipt)?;
            }
            A::Reload => self.requested = Some(Action::Reload),
            _ => {
                self.error = Some(format!(
                    "Native action {} has no admitted UI consumer",
                    action.name()
                ))
            }
        }
        Ok(())
    }

    fn menu_key(
        &mut self,
        client: &mut Client,
        surface: u32,
        symbol: &str,
        receipt: &InputReceipt,
    ) -> Result<()> {
        if symbol == "Escape" {
            let seat = self.menus.get(&surface).ok_or("Menu retired")?.seat;
            return self.close_seat(client, seat);
        }
        if symbol == "Left" {
            let parent = self.menus.get(&surface).ok_or("Menu retired")?.parent;
            if self.menus.contains_key(&parent) {
                client.retire_surface(surface)?;
                self.menus.retain(|id, _| client.popup(*id).is_some());
            }
            return Ok(());
        }
        let menu = self.menus.get_mut(&surface).ok_or("Menu retired")?;
        let enabled = menu
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.command.is_some())
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        if enabled.is_empty() {
            return Ok(());
        }
        let index = menu
            .selected
            .and_then(|i| enabled.iter().position(|v| *v == i));
        match symbol {
            "Home" => menu.selected = enabled.first().copied(),
            "End" => menu.selected = enabled.last().copied(),
            "Down" | "Tab" => {
                menu.selected = Some(enabled[index.map(|i| (i + 1) % enabled.len()).unwrap_or(0)])
            }
            "Up" | "ISO_Left_Tab" => {
                menu.selected = Some(
                    enabled[index
                        .map(|i| (i + enabled.len() - 1) % enabled.len())
                        .unwrap_or(enabled.len() - 1)],
                )
            }
            "Right" => {
                let index = menu
                    .selected
                    .filter(|i| matches!(menu.rows[*i].command, Some(Command::Children(_))));
                if let Some(i) = index {
                    self.activate(client, surface, i, receipt)?;
                }
                return Ok(());
            }
            "Return" | "KP_Enter" | "space" => {
                if let Some(i) = menu.selected {
                    self.activate(client, surface, i, receipt)?;
                }
                return Ok(());
            }
            _ => (),
        }
        let height = client
            .configured(surface)
            .map_or(0, |t| t.geometry.logical[1]);
        if let Some(index) = menu.selected {
            menu.offset = menu.sheet.reveal(menu.offset, index, height);
        }
        Ok(())
    }

    /// Follow changes of the user's own keys.
    fn read_keys(&mut self) -> Result<()> {
        let (path, read) = &mut self.keys;
        let stamp = super::icon_metadata::Stamp::at(path);
        if *read != stamp {
            *read = stamp;
            let limit = super::clipboard::MAX_BYTES;
            let bytes = crate::panel_applications::read_bounded(path, limit).ok();
            self.registry = input::Registry::new(bytes.as_deref())?;
        }
        Ok(())
    }

    fn own_drag(&self, seat: u32) -> Option<Dragged> {
        self.dragged.clone().filter(|drag| drag.seat == seat)
    }

    pub fn data(&mut self, client: &mut Client, event: DataEvent) -> Result<()> {
        if self.icon_mode() != 2 {
            if let DataEvent::DragEnter {
                offer: Some(offer), ..
            }
            | DataEvent::Drop(offer) = &event
            {
                self.transfers.reject(client, offer.receipt.seat())?;
                client.cancel_offer(&offer.receipt)?;
                return Err("File drops are disabled in the current icon mode".into());
            }
        }
        match &event {
            DataEvent::SourceCancelled(id) | DataEvent::SourceFinished(id) => {
                self.dragged.take_if(|drag| drag.source == *id);
            }
            DataEvent::DragEnter {
                surface,
                position,
                offer: Some(offer),
            } => {
                let point = InputEvent::logical(*position);
                self.positions
                    .insert(offer.receipt.seat(), (*surface, point));
                if let Some(drag) = self.own_drag(offer.receipt.seat()) {
                    return self.hover_own(client, &drag, offer, *surface, point);
                }
                match self.destination(*surface, Some(point)) {
                    Ok(destination) => {
                        let modifiers = *self.modifiers.get(&offer.receipt.seat()).unwrap_or(&0);
                        self.transfers.accept(
                            client,
                            offer,
                            destination,
                            modifiers & SHIFT != 0,
                        )?;
                    }
                    Err(error) => {
                        self.transfers.reject(client, offer.receipt.seat())?;
                        client.cancel_offer(&offer.receipt)?;
                        return Err(error);
                    }
                }
            }
            DataEvent::DragMotion { seat, position } => {
                if let Some((surface, _)) = self.positions.get(seat).copied() {
                    let point = InputEvent::logical(*position);
                    self.positions.insert(*seat, (surface, point));
                    if let Some(offer) = self.transfers.drag_offer(*seat) {
                        if let Some(drag) = self.own_drag(*seat) {
                            return self.hover_own(client, &drag, &offer, surface, point);
                        }
                        match self.destination(surface, Some(point)) {
                            Ok(destination) => self.transfers.accept(
                                client,
                                &offer,
                                destination,
                                self.modifiers.get(seat).copied().unwrap_or(0) & SHIFT != 0,
                            )?,
                            Err(error) => {
                                self.transfers.reject(client, *seat)?;
                                return Err(error);
                            }
                        }
                    }
                }
            }
            DataEvent::Drop(offer) => {
                let seat = offer.receipt.seat();
                if let Some(drag) = self.own_drag(seat)
                    && self.drop_own(client, &drag, offer)?
                {
                    return Ok(());
                }
                let valid = (|| -> Result<()> {
                    let (surface, point) = self
                        .positions
                        .get(&seat)
                        .copied()
                        .ok_or("Missing native drop hit target")?;
                    let target = self.destination(surface, Some(point))?;
                    self.transfers.validate_destination(seat, &target)?;
                    Ok(())
                })();
                if let Err(error) = valid {
                    self.transfers.reject(client, seat)?;
                    return Err(error);
                }
            }
            _ => (),
        }
        self.transfers.event(client, &event)?;
        Ok(())
    }

    pub fn poll(&mut self, client: &mut Client) -> Result<bool> {
        let mut dirty = false;
        if let Some(binding) = &self.icon_preference {
            binding.sync();
        }
        if self.theme_revision != self.theme.revision() {
            self.theme_revision = self.theme.revision();
            for view in self.views.values_mut() {
                view.tiles.clear();
            }
            dirty = true;
        }
        if self.last_apps.elapsed() >= APP_REFRESH {
            self.last_apps = Instant::now();
            let next = self.applications.snapshot();
            let revisions = |s: &super::applications_menu::Snapshot| {
                s.inventory
                    .as_ref()
                    .map(|i| (i.catalog.revision, i.model.revision))
            };
            if revisions(&self.app_snapshot) != revisions(&next)
                || self.app_snapshot.error != next.error
            {
                self.app_snapshot = next;
                dirty = true;
            }
        }
        if let Some(update) = self.layouts.poll() {
            if let Some(error) = update.error {
                self.error = Some(error)
            } else if !update.saved {
                // What was just saved is shown already, and a newer move may follow it.
                self.saved = update.document;
                dirty = true;
            }
        }
        if let Some(snapshot) = self.files.poll() {
            self.directory = snapshot.directory;
            // A renamed file stays where it was.
            let mut saved = self.saved.clone();
            match super::rename::carry_positions(&mut saved, &self.items, &snapshot.items) {
                Ok(true) => {
                    self.layouts.submit(saved.clone())?;
                    self.saved = saved;
                }
                Ok(false) => (),
                Err(error) => self.error = Some(error.to_string()),
            }
            self.items = snapshot.items;
            self.files_error = snapshot.error;
            let live: BTreeSet<String> = self
                .items
                .iter()
                .map(|i| i.identity_key().to_owned())
                .collect();
            for view in self.views.values_mut() {
                view.tiles.retain(|id, _| live.contains(id));
            }
            dirty = true;
        }
        if let Some(snapshot) = self.settings.poll() {
            match snapshot {
                Ok(snapshot) => {
                    let old_mode = self.mode;
                    let old_size = self.icon_size;
                    if let Some(super::settings::Observation {
                        value: V::I32(mode),
                        ..
                    }) = snapshot.values.get("/desktop-icons/style")
                    {
                        self.mode = *mode as u8;
                    }
                    let icon_size = match snapshot.values.get("/desktop-icons/icon-size") {
                        Some(super::settings::Observation {
                            value: V::U32(size),
                            ..
                        }) => (*size).clamp(16, 192),
                        Some(super::settings::Observation {
                            value: V::I32(size),
                            ..
                        }) if *size > 0 => (*size as u32).clamp(16, 192),
                        _ => DESKTOP_ICON_EDGE,
                    };
                    self.icon_size = icon_size;
                    let err = if snapshot.errors.is_empty() {
                        None
                    } else {
                        Some(snapshot.errors.join("; "))
                    };
                    let changed = self.settings_snapshot.as_ref() != Some(&snapshot)
                        || self.settings_error != err
                        || old_mode != self.mode
                        || old_size != self.icon_size;
                    self.settings_error = err;
                    self.settings_snapshot = Some(snapshot);
                    dirty |= changed;
                }
                Err(error) => {
                    if self.settings_error.as_deref() != Some(error.as_str()) {
                        self.settings_error = Some(error);
                        dirty = true;
                    }
                }
            }
        }
        if self.slow_poll.elapsed() >= SLOW_REFRESH {
            self.slow_poll = Instant::now();
            if let Err(error) = self.read_keys() {
                self.error = Some(error.to_string());
            }
            // Other compositors do not tell; icons then use the whole output.
            let areas = switcher::work_areas().unwrap_or_default();
            dirty |= self.work_areas != areas;
            self.work_areas = areas;
            let source = creation::Source::environment();
            let limits = creation::Limits::default();
            // A busy worker looks them up next time.
            let _ = self.template_worker.catalog(0, source, limits);
        }
        for event in self.template_worker.poll() {
            if let creation::Event::Catalog(_, Ok(catalog)) = event {
                self.templates = catalog;
            }
        }
        for event in self.editor.poll() {
            if let launcher::Event::Finished(_, result) = event {
                self.editing = false;
                if let Err(error) = result {
                    self.error = Some(error);
                }
            }
        }
        if let Some(outcome) = self.media.poll()
            && outcome.error.is_some()
        {
            self.error = outcome.error;
        }
        for outcome in self.actions.poll() {
            self.error = outcome.error;
            self.request = if outcome.uncertain {
                "file-service-outcome-uncertain"
            } else if outcome.accepted > 0 {
                "file-service-admitted; operation completion not inferred"
            } else {
                "file-service-rejected"
            }
            .into();
            dirty = true;
        }
        if self.launch.as_ref().is_some_and(|job| job.is_finished()) {
            if let Some(job) = self.launch.take() {
                match job.join() {
                    Ok(Ok(())) => self.request = "application-launch-submitted".into(),
                    Ok(Err(error)) => self.error = Some(error.to_string()),
                    Err(_) => self.error = Some("Application launcher failed; no retry".into()),
                }
            }
            dirty = true;
        }
        dirty |= self.transfers.poll(client)?;
        self.menus.retain(|id, _| client.popup(*id).is_some());
        if dirty {
            self.layout(client)?;
        }
        let retired = self
            .menus
            .values()
            .filter(|menu| {
                self.views
                    .get(&menu.background)
                    .is_none_or(|view| menu.targets.iter().any(|id| !view.bounds.contains_key(id)))
            })
            .map(|menu| menu.seat)
            .collect::<BTreeSet<_>>();
        for seat in retired {
            self.close_seat(client, seat)?;
            dirty = true;
        }
        Ok(dirty)
    }

    pub fn paint(
        &mut self,
        client: &Client,
        ticket: &Configure,
        frame: &mut super::wayland_color::WorkingFrame,
    ) -> Result<()> {
        if let Some(menu) = self.menus.get(&ticket.surface) {
            let shown = menu.sheet.shown(menu.offset, ticket.geometry.logical[1]);
            let selected = menu.selected.and_then(|row| row.checked_sub(shown.start));
            let rows = Menu::drawn(&menu.rows[shown], selected);
            return wayland_menu::draw(ticket, frame, &self.menu_style, rows);
        }
        let windows = self.icon_mode() == 1;
        let icon_size = self.icon_size;
        if let Some(view) = self.views.get_mut(&ticket.surface) {
            let limit = view.grid.as_ref().map_or(f64::MAX, |grid| {
                f64::from(grid.area.y) + f64::from(grid.area.height)
            });
            let alone = view.selection.alone().map(str::to_owned);
            // The whole name lies above the other icons.
            let (front, others): (Vec<_>, Vec<_>) = view
                .bounds
                .iter()
                .partition(|(id, _)| Some(*id) == alone.as_ref());
            for (id, bounds) in others.into_iter().chain(front) {
                let whole = Some(id) == alone.as_ref();
                let item = (!windows)
                    .then(|| self.items.iter().find(|i| i.identity_key() == id))
                    .flatten();
                let title = if let Some(i) = item {
                    if i.label.is_empty() {
                        i.name.clone()
                    } else {
                        i.label.clone()
                    }
                } else if let Some(top) = client
                    .toplevels()
                    .into_iter()
                    .find(|t| format!("window:{}", t.receipt.identity()) == *id)
                {
                    if top.title.is_empty() {
                        top.app_id
                    } else {
                        top.title
                    }
                } else {
                    continue;
                };
                let scale = ticket.geometry.scale_120;
                let size = [bounds.width as u32, bounds.height as u32];
                let icon_key = tile_icon_key(item);
                let emblems = item.map(|i| i.emblems.as_slice()).unwrap_or(&[]);
                if view.tiles.get(id).is_none_or(|t| {
                    t.title != title
                        || t.icon_key != icon_key
                        || t.emblems.as_slice() != emblems
                        || t.icon_size != icon_size
                        || t.whole != whole
                        || t.size[0] != size[0]
                        || t.size[1] < size[1]
                        || (!whole && t.size != size)
                        || t.scale != scale
                }) {
                    let tile = icon_cell(&self.theme, item, &title, icon_size, scale, size, whole)?;
                    view.tiles.insert(id.clone(), tile);
                }
                let tile = &view.tiles[id];
                if whole {
                    view.selection.unfold(f64::from(tile.size[1]), limit);
                }
                let painted = view.selection.painted(id).unwrap_or(*bounds);
                if painted.height > bounds.height {
                    super::wayland_scene::blend(ticket, frame, painted, super::caption::NAME_BACK)?;
                }
                if view.selection.selected(id) {
                    super::wayland_scene::blend(
                        ticket,
                        frame,
                        painted,
                        RgbaPixel::new(56, 122, 219, 102),
                    )?;
                }
                super::wayland_scene::blit_slot(
                    ticket,
                    frame,
                    &tile.pixels,
                    [
                        painted.x as u32,
                        painted.y as u32,
                        tile.size[0],
                        tile.size[1],
                    ],
                )?;
            }
            // The desktop keeps its dashed keyboard cue even after clearing selection.
            for (bounds, light) in view.selection.focus_dashes() {
                let color = if light {
                    RgbaPixel::new(255, 255, 255, 235)
                } else {
                    RgbaPixel::new(15, 24, 48, 235)
                };
                super::wayland_scene::blend(ticket, frame, bounds, color)?;
            }
            if let Some(band) = view.selection.band() {
                super::wayland_scene::blend(ticket, frame, band, RgbaPixel::new(51, 122, 219, 64))?;
            }
        }
        Ok(())
    }

    pub fn popup_background(&self, surface: u32) -> Option<RgbaPixel> {
        self.menus
            .contains_key(&surface)
            .then_some(RgbaPixel::TRANSPARENT)
    }

    pub fn any_seat(&self, client: &Client) -> Option<u32> {
        self.grants
            .iter()
            .find(|(_, r)| client.input_current(r))
            .map(|(seat, _)| *seat)
    }

    pub fn reconcile(&mut self, client: &Client) -> Result<bool> {
        fn qualify(rows: &mut [Row], client: &Client) -> bool {
            let mut changed = false;
            for row in rows {
                let current = match row.command.as_mut() {
                    Some(Command::Children(children)) => {
                        changed |= qualify(children, client);
                        true
                    }
                    Some(Command::Window(receipt)) => client.toplevel_current(receipt),
                    Some(Command::Workspace(receipt)) => {
                        client.workspace_current(receipt)
                            && client.workspaces().iter().any(|w| {
                                w.receipt == *receipt && w.capabilities & CAN_ACTIVATE != 0
                            })
                    }
                    _ => true,
                };
                if !current && row.command.is_some() {
                    row.command = None;
                    changed = true;
                }
            }
            changed
        }
        let mut changed = false;
        for menu in self.menus.values_mut() {
            changed |= qualify(&mut menu.rows, client);
        }
        if self.icon_mode() == 1 {
            self.layout(client)?;
            changed = true;
        }
        Ok(changed)
    }

    pub fn shutdown(&mut self, client: &mut Client) {
        let _ = self.close_all(client);
        self.transfers.shutdown();
        self.files.shutdown();
        self.layouts.shutdown();
        self.applications.shutdown();
        self.actions.shutdown();
        self.template_worker.shutdown();
        self.editor.shutdown();
        self.media.shutdown();
        let _ = self.settings.shutdown();
        if let Some(job) = self.launch.take() {
            let _ = job.join();
        }
        self.views.clear();
    }
}
