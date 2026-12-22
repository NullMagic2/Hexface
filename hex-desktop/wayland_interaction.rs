//! Module: hexface.hex_desktop.wayland_interaction
//! Purpose: Adopt native seats/popups and compositor observations in shared desktop interaction.
//! Created: 2026-12-11
//! Architecture: Shared file/catalog/grid/selection/shortcut models supply logical targets.
//! Current native receipts authorize menus and actions; a seat's topmost menu receives keys
//! even when the compositor retains focus on its parent layer. No X11 identity is synthesized.
use super::{
    Result, dnd,
    file_actions::{self, Operation, Target},
    icon_grid::{self, Area, DESKTOP_EXTRA_LEFT, DESKTOP_ICON_EDGE, Grid, Metrics},
    selection::{Mode, Rect, Selection},
    wayland_scene::render_widget,
    wayland_transfer::NativeTransfers,
};
use crate::{
    Menu as NativeMenu, MenuEnvironment, MenuItem, OwnedWidget,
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
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    thread::JoinHandle,
    time::{Duration, Instant},
};
const ROW_HEIGHT: u32 = 32;
const MENU_WIDTH: u32 = 300;
const MENU_ROWS: usize = 12;
const APP_REFRESH: Duration = Duration::from_millis(250);
const BTN_LEFT: u32 = 272;
const BTN_RIGHT: u32 = 273;
const BTN_MIDDLE: u32 = 274;
const SHIFT: u32 = 1;
const CONTROL: u32 = 4;
const TOPLEVEL_MINIMIZED: u32 = 1;
const TRASH: &str = "trash:///";
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

#[derive(Clone)]
enum Command {
    Children(Vec<Row>),
    File(Operation, Vec<Target>),
    Shortcut(super::shortcuts::Shortcut),
    Copy(Vec<Target>, bool),
    Paste(Target),
    App {
        id: String,
        catalog: u64,
        menu: u64,
    },
    Window(HandleReceipt),
    Workspace(HandleReceipt),
    Reload,
    IconStyle {
        owner: String,
        expected: Option<V>,
        value: i32,
    },
}

#[derive(Clone)]
struct Row {
    label: String,
    command: Option<Command>,
}

impl Row {
    fn enabled(label: impl Into<String>, command: Command) -> Self {
        Self {
            label: label.into(),
            command: Some(command),
        }
    }

    fn disabled(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            command: None,
        }
    }
}

struct Menu {
    parent: u32,
    seat: u32,
    rows: Vec<Row>,
    selected: Option<usize>,
    offset: usize,
    background: u32,
    targets: Vec<String>,
    native: Option<PopupRows>,
}

// The compositor owns the xdg_popup, including its grab and geometry. Detach
// the menu from its automatic popup window and render just its native shell.
struct PopupRows {
    menu: NativeMenu,
    offset: usize,
    size: [u32; 2],
    selected: Option<usize>,
    items: Vec<MenuItem>,
    activated: Rc<Cell<Option<usize>>>,
}
impl Menu {
    fn visible(height: u32) -> usize {
        ((height / ROW_HEIGHT).max(1) as usize).min(MENU_ROWS)
    }

    fn mount(&mut self, width: u32, height: u32) -> Result<()> {
        let count = Self::visible(height);
        self.offset = self.offset.min(self.rows.len().saturating_sub(count));
        if self.native.as_ref().is_some_and(|n| {
            n.offset == self.offset
                && n.size == [width, height]
                && n.selected == self.selected
                && n.items
                    .iter()
                    .zip(&self.rows[self.offset..])
                    .all(|(item, row)| item.widget().is_sensitive() == row.command.is_some())
        }) {
            return Ok(());
        }
        // Leave surface positioning and grabs to the current compositor seat.
        // The same visible MenuItems dispatch activations and paint the popup.
        let menu = NativeMenu::new(&MenuEnvironment::default())?;
        menu.toplevel()
            .ok_or("Missing native menu window")?
            .set_child(None)?;
        let css = crate::css::CssProvider::new();
        css.load_from_data(
            "menuitem { background-color: #f9fafb; color: #17202e; padding-left: 10px; }
            menuitem:hover { background-color: #dce8f7; }
            menuitem:disabled { color: #66768a; }",
            701,
        )?;
        let activated = Rc::new(Cell::new(None));
        let mut items = Vec::new();
        for (index, row) in self.rows.iter().enumerate().skip(self.offset).take(count) {
            let item = MenuItem::new_with_label(&row.label)?;
            let widget = item.widget();
            widget.set_size_request(width as i32, ROW_HEIGHT as i32)?;
            widget.get_style_context()?.add_css_provider(&css, 701);
            widget.set_sensitive(row.command.is_some())?;
            widget.get_accessible()?.set_name(Some(&row.label));
            let signal = activated.clone();
            item.connect_activate(move |_| signal.set(Some(index)));
            menu.shell().append(&item)?;
            widget.show()?;
            if self.selected == Some(index) && row.command.is_some() {
                menu.shell().select_item(&item)?;
            }
            items.push(item);
        }
        self.native = Some(PopupRows {
            menu,
            offset: self.offset,
            selected: self.selected,
            size: [width, height],
            items,
            activated,
        });
        Ok(())
    }
}

struct Tile {
    title: String,
    icon_key: String,
    emblems: Vec<String>,
    icon_size: u32,
    size: [u32; 2],
    scale: u32,
    pixels: Arc<ImagePixels>,
}

fn tile_icon_key(item: Option<&super::icon_metadata::Item>) -> String {
    match item {
        Some(i) if i.custom.is_some() => {
            format!(
                "custom:{:p}",
                Arc::as_ptr(i.custom.as_ref().unwrap())
            )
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
    size: [u32; 2],
) -> Result<Tile> {
    let fallback = match item {
        None => "application-x-executable",
        Some(i) if i.directory => "folder",
        _ => "text-x-generic",
    };
    let icons = item.map(|i| i.icons.as_slice()).unwrap_or(&[]);
    let emblems = item.map(|i| i.emblems.as_slice()).unwrap_or(&[]);
    let custom = item.and_then(|i| i.custom.as_ref());
    let (cell, _, _) = super::caption::icon_cell_widget(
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
    let pixels =
        super::wayland_scene::widget_pixels(&OwnedWidget::new(cell), size, scale, false)?;
    Ok(Tile {
        title: title.into(),
        icon_key: tile_icon_key(item),
        emblems: emblems.to_vec(),
        icon_size,
        size,
        scale,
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
    settings_edits: Vec<std::sync::mpsc::Receiver<std::result::Result<(), String>>>,
    registry: super::input::Registry,
    theme: crate::icon_theme::IconTheme,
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
    pub reload_requested: bool,
    files_error: Option<String>,
    settings_error: Option<String>,
    request: String,
    dragged: Option<Dragged>,
    /// An icon was placed by hand, so the saved places count from now on.
    pub placed: bool,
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
        let bytes =
            crate::panel_applications::read_bounded(&accels, super::clipboard::MAX_BYTES).ok();
        let applications = super::applications_menu::Worker::new();
        let app_snapshot = applications.snapshot();
        let theme = crate::icon_theme::IconTheme::new();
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
            actions: file_actions::Worker::new(accels),
            settings,
            settings_snapshot: None,
            settings_edits: vec![],
            registry: super::input::Registry::new(bytes.as_deref())?,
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
            reload_requested: false,
            files_error: None,
            settings_error: None,
            request: "none".into(),
            dragged: None,
            placed: false,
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
        json!({"icon_mode":self.icon_mode(),"directory":self.directory,"files_error":self.files_error,"settings_error":self.settings_error,"error":self.error,"file_count":self.items.len(),"views":self.views.iter().map(|(surface,v)|json!({"surface":surface,"page":v.page,"selection":v.selection.status(),"items":v.bounds.iter().map(|(id,b)|json!({"id":id,"native_selected":v.tiles.contains_key(id).then(||v.selection.selected(id)),"native_cursor":v.tiles.contains_key(id).then(||v.selection.cursor()==Some(id.as_str())),"bounds":[b.x,b.y,b.width,b.height]})).collect::<Vec<_>>()})).collect::<Vec<_>>(),"menus":self.menus.iter().map(|(surface,m)|json!({"surface":surface,"seat":m.seat,"parent":m.parent,"selected":m.selected,"offset":m.offset,"rows":m.rows.iter().map(|r|json!({"label":r.label,"enabled":r.command.is_some()})).collect::<Vec<_>>(),"placement":client.popup(*surface).map(|p|json!({"position":p.position,"logical":p.logical}))})).collect::<Vec<_>>(),"transfer":self.transfers.status(client),"last_request":self.request,"window_workspace_membership":"unavailable in foreign-toplevel protocol","workarea":"current compositor layer configure, not a global workarea claim","assignment":"saved connector when available, otherwise first admitted output; unknown window geometry remains unknown","keyboard_repeat":"individual compositor key events; compose/IME and repeat scheduling are separate"})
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
        let connected: BTreeSet<_> = outputs.iter().map(|o| o.name.clone()).collect();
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
                .filter(|i| super::icon_policy::Visibility::default().accepts(&i.kind, i.available))
                .filter(|i| {
                    i.assigned
                        .as_deref()
                        .filter(|n| outputs.iter().any(|o| &o.name == n))
                        .or_else(|| self.saved.owner(i.position_key(), &connected))
                        .or_else(|| self.saved.owner(&i.uri, &connected))
                        .map(|n| Some(n) == name)
                        .unwrap_or(first == Some(surface))
                })
                .map(|i| i.identity_key().into())
                .collect(),
            _ => vec![],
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
            let inset = DESKTOP_EXTRA_LEFT.min(ticket.geometry.logical[0] / 8);
            let grid = Grid::new(
                Area {
                    x: inset as i32,
                    y: 0,
                    width: ticket.geometry.logical[0] - inset,
                    height: ticket.geometry.logical[1],
                },
                Metrics::source(self.icon_size, 14)?,
                0,
            )?
            .ok_or("Empty native icon area")?;
            let mut saved = BTreeMap::new();
            if self.icon_mode() == 2
                && let Some(output) = client.outputs().iter().find(|o| o.global == ticket.output)
                && let Ok(Some(index)) = self.saved.config(&output.name)
            {
                let icons = &self.saved.configs[index].icons;
                for item in &self.items {
                    if let Some(pos) = icons
                        .get(item.position_key())
                        .or_else(|| icons.get(&item.uri))
                        .or_else(|| {
                            item.path
                                .as_ref()
                                .and_then(|p| p.to_str())
                                .and_then(|p| icons.get(p))
                        })
                    {
                        saved.insert(item.identity_key().to_owned(), pos.cell);
                    }
                }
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
                        - f64::from(p.page)
                            * f64::from(ticket.geometry.logical[1].max(grid.slot[1])),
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
        Ok(Target::directory(
            self.directory
                .clone()
                .ok_or("Desktop directory is not available")?,
        )?)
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

        let output = client
            .configured(surface)
            .and_then(|t| client.outputs().into_iter().find(|o| o.global == t.output))
            .ok_or("Icon output retired")?;
        let [x, y] = output.logical_position.unwrap_or_default();
        let [width, height] = [grid.area.x as u32 + grid.area.width, grid.area.height];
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
        let first = !self.placed && !self.policy.manual_positions;
        // The other icons stay where the grid had put them.
        let others = shown
            .iter()
            .filter(|i| i.page == 0 && !cells.contains_key(&i.id))
            .filter(|i| first || saved.configs.iter().all(|c| !c.icons.contains_key(&i.key)))
            .map(|i| (i, i.cell));
        let moved = selected.iter().map(|i| (i, cells[&i.id]));
        for (icon, cell) in others.chain(moved).collect::<Vec<_>>() {
            for config in &mut saved.configs {
                config.icons.remove(&icon.key);
                config.icons.remove(&icon.uri);
            }
            saved.configs[index].icons.insert(
                icon.key.clone(),
                super::icon_positions::Position { cell, last_seen: 0 },
            );
            let path = self.items.iter().find(|i| i.id == icon.id);
            if let Some(path) = path.and_then(|i| i.path.clone()) {
                let [left, top] = grid.origin(cell);
                shared.push((path, [x + left, y + top]));
            }
        }
        self.layouts.submit(saved.clone())?;
        super::shared_positions::write(shared);
        self.saved = saved;
        self.placed = true;
        self.layout(client)
    }

    fn apps(inventory: &MenuInventory, nodes: &[MenuNode], depth: usize) -> Vec<Row> {
        if depth > 16 {
            return vec![Row::disabled("Menu depth exceeds bounds")];
        }
        nodes
            .iter()
            .take(512)
            .filter_map(|node| match node {
                MenuNode::Application(id) => inventory
                    .catalog
                    .entries
                    .get(id)
                    .filter(|e| e.visible)
                    .map(|e| {
                        Row::enabled(
                            e.name.clone(),
                            Command::App {
                                id: id.clone(),
                                catalog: inventory.catalog.revision,
                                menu: inventory.model.revision,
                            },
                        )
                    }),
                MenuNode::Menu { name, children, .. } => Some(Row::enabled(
                    format!("{name}  >"),
                    Command::Children(Self::apps(inventory, children, depth + 1)),
                )),
                MenuNode::Separator => None,
            })
            .collect()
    }

    fn window_rows(client: &Client) -> Vec<Row> {
        let mut rows = if client.toplevels_supported() {
            client
                .toplevels()
                .into_iter()
                .map(|t| {
                    Row::enabled(
                        if t.title.is_empty() {
                            if t.app_id.is_empty() {
                                "Untitled window".into()
                            } else {
                                t.app_id
                            }
                        } else {
                            t.title
                        },
                        Command::Window(t.receipt),
                    )
                })
                .collect()
        } else {
            vec![Row::disabled("Window controls unavailable from compositor")]
        };
        if rows.is_empty() {
            rows.push(Row::disabled("No observed windows"));
        }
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
                Row::enabled("Workspaces  >", Command::Children(spaces))
            });
        } else {
            rows.push(Row::disabled(
                "Workspace controls unavailable from compositor",
            ));
        }
        rows
    }

    fn context_rows(&self, client: &Client, surface: u32, seat: u32) -> Vec<Row> {
        let mut rows = vec![];
        if let Some(shortcut) = self.shortcut(surface) {
            return vec![Row::enabled("Open", Command::Shortcut(shortcut))];
        }
        let targets = self.targets(surface).unwrap_or_default();
        let status = self.actions.status();
        let clipboard = client.data_supported()
            && client
                .seats()
                .iter()
                .any(|s| s.id == seat && s.keyboard_focus.is_some());
        let paste = client.selection_offer(seat).is_some_and(|o| {
            client.offer_current(&o.receipt)
                && o.mime_types
                    .iter()
                    .any(|m| m == super::clipboard::COPIED || m == super::clipboard::URI_LIST)
        });
        if !targets.is_empty() && self.icon_mode() == 2 {
            rows.push(if status.available() {
                Row::enabled("Open", Command::File(Operation::Open, targets.clone()))
            } else {
                Row::disabled("Open (file service unavailable)")
            });
            rows.push(if clipboard {
                Row::enabled("Copy", Command::Copy(targets.clone(), false))
            } else {
                Row::disabled("Copy (native clipboard unavailable)")
            });
            rows.push(
                if clipboard
                    && targets
                        .iter()
                        .all(|t| super::transfers::entry_current(t, true).is_ok())
                {
                    Row::enabled("Cut", Command::Copy(targets.clone(), true))
                } else {
                    Row::disabled("Cut (source not writable)")
                },
            );
            rows.push(if status.available() {
                Row::enabled("Properties", Command::File(Operation::Properties, targets))
            } else {
                Row::disabled("Properties (file service unavailable)")
            });
        }
        if self.icon_mode() == 2
            && let Ok(destination) = self.destination(surface, None)
        {
            rows.push(if clipboard && paste && status.xfce_available() {
                Row::enabled("Paste", Command::Paste(destination))
            } else {
                Row::disabled("Paste (native data/file service unavailable)")
            });
        }
        if self.policy.menu {
            let snapshot = &self.app_snapshot;
            rows.push(if let Some(inventory) = &snapshot.inventory {
                Row::enabled(
                    "Applications  >",
                    Command::Children(Self::apps(&inventory, &inventory.model.entries, 0)),
                )
            } else {
                Row::disabled(
                    snapshot
                        .error
                        .clone()
                        .unwrap_or_else(|| "Applications unavailable".into()),
                )
            });
        }
        if self.policy.windowlist {
            rows.push(Row::enabled(
                "Windows  >",
                Command::Children(Self::window_rows(client)),
            ));
        }
        let styles = if !self.policy.icons {
            vec![Row::disabled("Icons disabled by desktop policy")]
        } else if let Some(snapshot) = &self.settings_snapshot {
            let path = "/desktop-icons/style";
            let locked = snapshot.values.get(path).is_none_or(|o| o.locked);
            [(0, "No icons"), (1, "Minimized windows"), (2, "Files")]
                .into_iter()
                .map(|(value, label)| {
                    let label = if self.icon_mode() == value as u8 {
                        format!("{label} (current)")
                    } else {
                        label.into()
                    };
                    if locked || value == 1 && !client.toplevels_supported() {
                        Row::disabled(label)
                    } else {
                        Row::enabled(
                            label,
                            Command::IconStyle {
                                owner: snapshot.owner.clone(),
                                expected: snapshot.raw_values.get(path).cloned(),
                                value,
                            },
                        )
                    }
                })
                .collect()
        } else {
            vec![Row::disabled("Icon settings service unavailable")]
        };
        rows.push(Row::enabled("Desktop icons  >", Command::Children(styles)));
        rows.push(Row::enabled("Reload desktop", Command::Reload));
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
            Self::window_rows(client)
        } else {
            self.context_rows(client, surface, seat)
        };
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
        let popup = client.create_popup(
            &ticket,
            &receipt,
            rect,
            [
                MENU_WIDTH.min(width.max(1)),
                (ROW_HEIGHT * rows.len().clamp(1, Menu::visible(height)) as u32).min(height.max(1)),
            ],
        )?;
        self.menus.insert(
            popup,
            Menu {
                parent: surface,
                seat,
                rows,
                selected: None,
                offset: 0,
                background: surface,
                targets: if windows {
                    vec![]
                } else {
                    self.views[&surface].selection.ids()
                },
                native: None,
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
        let y = ((index.saturating_sub(menu.offset) as u32) * ROW_HEIGHT)
            .min(ticket.geometry.logical[1].saturating_sub(1));
        let [width, height] = client
            .configured(menu.background)
            .ok_or("Menu background retired")?
            .geometry
            .logical;
        let popup = client.create_submenu(
            &ticket,
            [
                ticket.geometry.logical[0].saturating_sub(1) as i32,
                y as i32,
                1,
                1,
            ],
            [
                MENU_WIDTH.min(width.max(1)),
                (ROW_HEIGHT * rows.len().clamp(1, Menu::visible(height)) as u32).min(height.max(1)),
            ],
        )?;
        self.menus.insert(
            popup,
            Menu {
                parent: surface,
                seat: menu.seat,
                rows,
                selected: None,
                offset: 0,
                background: menu.background,
                targets: vec![],
                native: None,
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
        let menu = self.menus.get_mut(&surface).ok_or("Menu retired")?;
        if receipt.seat() != menu.seat
            || menu.rows.get(index).is_none_or(|row| row.command.is_none())
        {
            return Ok(());
        }
        let Some(ticket) = client.configured(surface) else {
            return Ok(());
        };
        let [w, h] = ticket.geometry.logical;
        menu.mount(w, h)?;
        let Some(native) = &menu.native else {
            return Ok(());
        };
        let Some(item) = index
            .checked_sub(native.offset)
            .and_then(|i| native.items.get(i))
        else {
            return Ok(());
        };
        item.activate()?;
        let Some(index) = native.activated.take() else {
            return Ok(());
        };
        let Some(command) = menu.rows.get(index).and_then(|r| r.command.clone()) else {
            return Ok(());
        };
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
            Command::Copy(targets, cut) => {
                self.transfers.copy(client, receipt, targets, cut)?
            }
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
            Command::IconStyle {
                owner,
                expected,
                value,
            } => {
                self.settings_edits.push(self.settings.edit(
                    owner,
                    "/desktop-icons/style".into(),
                    expected,
                    Some(V::I32(value)),
                )?);
                self.request = "icon-style-requested-awaiting-readback".into();
            }
            Command::Reload => self.reload_requested = true,
            Command::Children(_) => return Err("Submenu requires a current menu parent".into()),
        }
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
                    let index = (point[1].max(0.0) as u32 / ROW_HEIGHT) as usize + menu.offset;
                    let selected = menu
                        .rows
                        .get(index)
                        .and_then(|row| row.command.as_ref())
                        .map(|_| index);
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
                    if pressed && button == BTN_LEFT {
                        let index = (point[1].max(0.0) as u32 / ROW_HEIGHT) as usize
                            + self.menus[&surface].offset;
                        if let Some(receipt) = self.grants.get(&seat).cloned() {
                            self.activate(client, surface, index, &receipt)?;
                        }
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
                    let visible = client
                        .configured(surface)
                        .map_or(MENU_ROWS, |t| Menu::visible(t.geometry.logical[1]));
                    let maximum = menu.rows.len().saturating_sub(visible);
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
            A::Rename | A::Trash | A::Delete | A::Reveal | A::OpenWith | A::SetDefaultApp => {
                let operation = match action {
                    A::Rename => Operation::Rename,
                    A::Trash => Operation::Trash,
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
            A::Reload => self.reload_requested = true,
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
        let visible = client
            .configured(surface)
            .map_or(MENU_ROWS, |t| Menu::visible(t.geometry.logical[1]));
        if let Some(index) = menu.selected {
            if index < menu.offset {
                menu.offset = index;
            } else if index >= menu.offset + visible {
                menu.offset = index + 1 - visible;
            }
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
            } else {
                self.saved = update.document;
                dirty = true;
            }
        }
        if let Some(snapshot) = self.files.poll() {
            self.directory = snapshot.directory;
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
        let mut pending = vec![];
        for edit in self.settings_edits.drain(..) {
            match edit.try_recv() {
                Ok(Ok(())) => {
                    self.request = "icon-style-write-confirmed; renderer follows readback".into();
                    dirty = true;
                }
                Ok(Err(error)) => {
                    self.settings_error = Some(error);
                    dirty = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => pending.push(edit),
                Err(_) => {
                    self.settings_error = Some("Icon setting writer retired".into());
                    dirty = true;
                }
            }
        }
        self.settings_edits = pending;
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
        if let Some(menu) = self.menus.get_mut(&ticket.surface) {
            let [w, h] = ticket.geometry.logical;
            menu.mount(w, h)?;
            let rows = menu.native.as_ref().ok_or("Missing desktop menu")?;
            return render_widget(
                ticket,
                frame,
                &OwnedWidget::new(rows.menu.clone()),
                [0, 0, w, h],
                false,
            );
        }
        let windows = self.icon_mode() == 1;
        let icon_size = self.icon_size;
        if let Some(view) = self.views.get_mut(&ticket.surface) {
            for (id, bounds) in &view.bounds {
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
                if view.selection.selected(id) {
                    super::wayland_scene::blend(
                        ticket,
                        frame,
                        *bounds,
                        RgbaPixel::new(56, 122, 219, 102),
                    )?;
                }
                let scale = ticket.geometry.scale_120;
                let size = [bounds.width as u32, bounds.height as u32];
                let icon_key = tile_icon_key(item);
                let emblems = item.map(|i| i.emblems.as_slice()).unwrap_or(&[]);
                if view.tiles.get(id).is_none_or(|t| {
                    t.title != title
                        || t.icon_key != icon_key
                        || t.emblems.as_slice() != emblems
                        || t.icon_size != icon_size
                        || t.size != size
                        || t.scale != scale
                }) {
                    let tile = icon_cell(&self.theme, item, &title, icon_size, scale, size)?;
                    view.tiles.insert(id.clone(), tile);
                }
                super::wayland_scene::blit_slot(
                    ticket,
                    frame,
                    &view.tiles[id].pixels,
                    [bounds.x as u32, bounds.y as u32, size[0], size[1]],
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
                super::wayland_scene::blend(
                    ticket,
                    frame,
                    band,
                    RgbaPixel::new(51, 122, 219, 64),
                )?;
            }
        }
        Ok(())
    }

    pub fn popup_background(&self, surface: u32) -> Option<RgbaPixel> {
        self.menus
            .contains_key(&surface)
            .then_some(RgbaPixel::new(249, 250, 251, 255))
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
        let _ = self.settings.shutdown();
        if let Some(job) = self.launch.take() {
            let _ = job.join();
        }
        self.views.clear();
    }
}
