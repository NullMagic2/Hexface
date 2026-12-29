//! Module: hex_toolkit.apps.xfce_session.shell
//! Purpose: Replace panel/task/workspace/application menus and desktop icons with native widgets.
//! Created: 2026-11-26
//! Architecture: Per-output windows share one runtime and explicit physical placement. Task
//! actions use EWMH; application/file launches use the native desktop-entry registry. Window
//! identities survive density changes; removed outputs retire their windows and reconnect anew.

use super::*;
use hex_toolkit::panel_navigation::artwork::{self, Symbol};

// Use ImageIconProvider's default scale handling. It requests the actual
// backing dimensions directly, avoiding an intermediate integer-scale raster
// on fractional outputs.
// Rasters are kept until the theme changes, as an animation asks for the same ones every frame.
struct DeviceIcons(hex_toolkit::icon_theme::IconTheme);
impl ImageIconProvider for DeviceIcons {
    fn load(&self, r: &ImageIconRequest) -> std::result::Result<Option<Arc<ImagePixels>>, ImageError> {
        type Loaded = (u64, ImageIconRequest, Arc<ImagePixels>);
        const LIMIT: usize = 64;
        thread_local!(static CACHE: RefCell<Vec<Loaded>> = const { RefCell::new(Vec::new()) });
        // A file can change without a new theme revision.
        if !matches!(&r.icon, hex_toolkit::image::ImageIcon::Name(name) if !name.starts_with('/')) {
            return self.0.load(r);
        }
        let revision = self.0.revision();
        let same = |(v, k, _): &Loaded| {
            *v == revision
                && k.icon == r.icon
                && k.semantic_size == r.semantic_size
                && (k.width, k.height) == (r.width, r.height)
                && (k.use_fallback, k.force_size) == (r.use_fallback, r.force_size)
                && k.symbolic == r.symbolic
        };
        if let Some(pixels) =
            CACHE.with_borrow(|cache| cache.iter().find(|e| same(e)).map(|e| e.2.clone()))
        {
            return Ok(Some(pixels));
        }
        let loaded = self.0.load(r)?;
        if let Some(pixels) = &loaded {
            CACHE.with_borrow_mut(|cache| {
                cache.retain(|(v, ..)| *v == revision);
                if cache.len() == LIMIT {
                    cache.remove(0);
                }
                cache.push((revision, r.clone(), pixels.clone()));
            });
        }
        Ok(loaded)
    }
}

// Cache rasterized panel marks across state transitions (e.g. Start button
// Idle/Ready/Open) and output densities so hover/click never re-runs the 16x
// supersampled CPU loop.
struct PanelMark {
    symbol: Symbol,
}

impl PanelMark {
    fn provider(symbol: Symbol) -> Rc<Self> {
        Rc::new(Self { symbol })
    }
}

impl ImageIconProvider for PanelMark {
    fn load(&self, r: &ImageIconRequest) -> std::result::Result<Option<Arc<ImagePixels>>, ImageError> {
        use std::sync::{Mutex, OnceLock};
        static CACHE: OnceLock<Mutex<Vec<((u8, Symbol, u32), Arc<ImagePixels>)>>> = OnceLock::new();
        let side = r.width.min(r.height);
        let theme = hex_toolkit::panel_navigation::verano::current() as u8;
        let key = (theme, self.symbol, side);
        let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
        if let Ok(guard) = cache.lock()
            && let Some((_, pixels)) = guard.iter().find(|(k, _)| *k == key)
        {
            return Ok(Some(pixels.clone()));
        }
        let art = artwork::symbol(self.symbol, side).map_err(|_| hex_toolkit::ToolkitError::new(hex_toolkit::ErrorDomain::Render, hex_toolkit::ErrorKind::InvalidArgument, "image: invalid source"))?;
        let pixels = Arc::new(ImagePixels::new(art, hex_toolkit::color::RgbProfile::Srgb));
        if let Ok(mut guard) = cache.lock() {
            if guard.len() >= 64 {
                guard.remove(0);
            }
            guard.push((key, pixels.clone()));
        }
        Ok(Some(pixels))
    }
}

fn mark(symbol: Symbol, size: u32) -> Result<Image> {
    let image = Image::new_from_icon_name(
        Some("hexface-panel-symbol"),
        hex_toolkit::icon_set::IconSize::MENU,
        PanelMark::provider(symbol),
    )?;
    image.set_pixel_size(size as i32)?;
    Ok(image)
}

// Only offer the switcher when the native Keyway package is present.
// Older keyway-settings binaries would launch the GNOME extension editor.
fn divider(horizontal: bool) -> Result<Image> {
    use hex_toolkit::{
        geometry::PixelDimensions,
        surface::{CpuSurface, RgbaPixel},
    };
    let (w, h) = if horizontal { (11, 30) } else { (30, 11) };
    let mut art = CpuSurface::new(PixelDimensions::new(w, h)?, RgbaPixel::TRANSPARENT)?;
    let (x, y, width, height) = if horizontal {
        (5, 0, 1, h)
    } else {
        (0, 5, w, 1)
    };
    art.fill_rect(
        hex_toolkit::geometry::PixelRect::new(x, y, width, height)?,
        RgbaPixel::new(117, 116, 145, 255),
    );
    Ok(Image::new_from_surface(
        art,
        hex_toolkit::color::RgbProfile::Srgb,
    ))
}

use hex_toolkit::image::{ImageError, ImageIconProvider, ImageIconRequest, ImagePixels};
use std::sync::Arc;

// Blend the theme icon 50% with the caption highlight (#0048e0). Keep
// its alpha so transparent edges still show the wallpaper at each scale.
struct PressedIcon(Rc<dyn ImageIconProvider>);
impl ImageIconProvider for PressedIcon {
    fn load(
        &self,
        request: &ImageIconRequest,
    ) -> std::result::Result<Option<Arc<ImagePixels>>, ImageError> {
        self.load_for_scale(request, Default::default())
    }
    fn load_for_scale(
        &self,
        request: &ImageIconRequest,
        scale: hex_toolkit::scaling::ScaleFactor,
    ) -> std::result::Result<Option<Arc<ImagePixels>>, ImageError> {
        let Some(source) = self.0.load_for_scale(request, scale)? else {
            return Ok(None);
        };
        let mut surface = source.surface().clone();
        let size = source.dimensions();
        for y in 0..size.height() {
            for x in 0..size.width() {
                if let Some(mut color) = surface.pixel(x, y) {
                    color.red /= 2;
                    color.green = color.green / 2 + 36;
                    color.blue = color.blue / 2 + 112;
                    surface.set_pixel(x, y, color)?;
                }
            }
        }
        Ok(Some(Arc::new(ImagePixels::new(surface, source.profile()))))
    }
}

fn shortcut_feedback(button: &Button, icon: &Image, name: &'static str) -> Result<()> {
    use hex_toolkit::ButtonAction::{Enter, Leave, Pressed, Released};
    let normal = icon.icon_provider();
    let blue = normal
        .clone()
        .map(|p| Rc::new(PressedIcon(p)) as Rc<dyn ImageIconProvider>);
    let weak = button.downgrade();
    let image = icon.clone();
    let state = Cell::new(false);
    let update = Rc::new(move |cancel: bool| {
        let Some(button) = weak.upgrade() else { return };
        let active = !cancel && button.interaction().paint_active();
        if state.replace(active) == active {
            return;
        }
        let apply = || -> Result<()> {
            let style = button.widget().get_style_context()?;
            if active {
                style.add_class("shortcut-pressed")?;
            } else {
                style.remove_class("shortcut-pressed");
            }
            image.set_icon_provider(if active { blue.clone() } else { normal.clone() })?;
            image.set_from_icon_name(Some(name), hex_toolkit::icon_set::IconSize::DIALOG)?;
            button.widget().queue_draw()?;
            Ok(())
        };
        if let Err(e) = apply() {
            eprintln!("Desktop shortcut feedback: {e}");
        }
    });
    for action in [Pressed, Released, Enter, Leave] {
        let update = update.clone();
        button.connect_action_after(action, move |_| update(false))?;
    }
    button.widget().connect_specific_event(
        hex_toolkit::widget::WidgetEventKind::GrabBroken,
        move |_| {
            update(true);
            false
        },
    )?;
    Ok(())
}

use hex_toolkit::hex_desktop::icon_grid::{DESKTOP_EXTRA_LEFT, DESKTOP_ICON_EDGE};
const PLACE_WIDTH: u32 = DESKTOP_ICON_EDGE + 52;
const PLACE_HEIGHT: u32 = DESKTOP_ICON_EDGE + 36;

// The focus cue belongs to the last shortcut, independently of the
// transient blue press. Alternate light and dark dashes for busy wallpaper.
fn shortcut_outline() -> Result<Arc<ImagePixels>> {
    use hex_toolkit::{
        geometry::PixelDimensions,
        surface::{CpuSurface, RgbaPixel},
    };
    let mut art = CpuSurface::new(
        PixelDimensions::new(PLACE_WIDTH, PLACE_HEIGHT)?,
        RgbaPixel::TRANSPARENT,
    )?;
    let dash = |offset: u32| {
        if offset % 6 < 3 {
            RgbaPixel::new(255, 255, 255, 238)
        } else {
            RgbaPixel::new(15, 24, 48, 196)
        }
    };
    for x in 1..PLACE_WIDTH - 1 {
        for y in [1, PLACE_HEIGHT - 2] {
            art.set_pixel(x, y, dash(x))?;
        }
    }
    for y in 2..PLACE_HEIGHT - 2 {
        for x in [1, PLACE_WIDTH - 2] {
            art.set_pixel(x, y, dash(y))?;
        }
    }
    Ok(Arc::new(ImagePixels::new(
        art,
        hex_toolkit::color::RgbProfile::Srgb,
    )))
}

// The shortcut grid uses native child windows. Reuse the desktop pixels
// in each transparent button's local coordinates, without copying the raster.
fn shortcut_background(button: &Button, desktop: &WidgetBox, wallpaper: &Rc<RefCell<Image>>) -> Result<()> {
    let root = desktop.widget().downgrade();
    let source = wallpaper.clone();
    let layer = RefCell::new(Image::new());
    button.widget().connect_draw(move |draw| {
        let paint = || -> Result<()> {
            let Some(root) = root.upgrade() else { return Ok(()) };
            let source = source.borrow().clone();
            let Some(pixels) = source.pixels() else {
                if layer.borrow().pixels().is_some() {
                    layer.borrow().clear()?;
                }
                return Ok(());
            };
            let Some((x, y)) = draw.widget.translate_coordinates(&root, 0, 0)? else {
                return Ok(());
            };
            let local = draw.widget.allocation();
            let mut area = root.allocation();
            if layer.borrow().pixels().is_none_or(|old| !Arc::ptr_eq(&old, &pixels)) {
                let logical = hex_toolkit::geometry::PixelDimensions::new(
                    area.width.max(1) as u32, area.height.max(1) as u32,
                )?;
                let image = Image::new_from_scaled_pixels(pixels, logical)?;
                image.widget().show()?;
                layer.replace(image);
            }
            let layer = layer.borrow().clone();
            area.x = local.x - x;
            area.y = local.y - y;
            if layer.widget().allocation() != area {
                layer.widget().size_allocate(area)?;
            }
            layer.widget().draw(&draw.context)?;
            Ok(())
        };
        if let Err(error) = paint() {
            eprintln!("Desktop shortcut background: {error}");
        }
        false
    })?;
    Ok(())
}

fn desktop_caption(title: &str) -> Result<Label> {
    let caption = hex_toolkit::hex_desktop::caption::label(title, false)?;
    caption.widget().get_style_context()?.add_class("desktop-caption")?;
    Ok(caption)
}

fn control(symbol: Symbol, size: u32, name: &str, tip: &str) -> Result<Button> {
    let button = Button::new("");
    button.widget().set_name(Some(name))?;
    settings_access::name(button.widget(), tip)?;
    button.widget().set_tooltip_text(Some(tip))?;
    button
        .widget()
        .get_style_context()?
        .add_class("hex-control")?;
    button.set_child(Some(&OwnedWidget::new(mark(symbol, size)?)))?;
    button.widget().show_all()?;
    Ok(button)
}
use hex_toolkit::desktop_panel::layout::{PanelEdge, PanelLayout, PanelPlacement};
use hex_toolkit::desktop_shell::{DesktopSnapshot, DesktopTaskAction};
use hex_toolkit::gdk_window::GdkWindowTypeHint;
use hex_toolkit::grid::{GridAttachment, GridChildId};
use hex_toolkit::menu_button::MenuButton;
#[path = "application_panel.rs"]
mod application_panel;
#[path = "start_menu.rs"]
mod start_menu;
#[path = "../../hexface-notifications/indicator/mod.rs"]
pub(super) mod indicator;
#[path = "calendar.rs"]
pub(super) mod calendar;
#[path = "../../hexface-mixer/mod.rs"]
mod mixer;
#[path = "navigation.rs"]
mod navigation;
#[path = "../../hex-power_management/ui/panel.rs"]
mod power;
#[path = "task_icons.rs"]
mod task_icons;
#[path = "task_stack.rs"]
mod task_stack;
#[path = "tasks.rs"]
mod tasks;
#[path = "tray.rs"]
pub(super) mod tray;
use hex_toolkit::{FlowBox, Grid, Image};
use std::collections::BTreeSet;
use std::path::Path;

use crate::session_host::window_kit::SECONDARY_BUTTON;
const MAX_FILES: usize = 256;
const MAX_COMPONENT_STATUS_BYTES: u64 = 64 * 1024;
const TASK_TITLE_CHARACTERS: usize = 24;
const DESKTOP_ICON_COLUMNS: u32 = 12;
/// NotifyInferior, the X11 detail of a crossing between a window and one inside it.
const CROSSING_INFERIOR: u8 = 2;

pub(super) struct OutputSurfaces {
    itembar: customization::ItembarView,
    resource_epoch: hex_toolkit::density_resources::ResourceEpoch,
    panel: Option<Window>,
    /// Closes an open Start menu or calendar on a press elsewhere on the bar.
    _presses: Option<hex_toolkit::GestureMultiPress>,
    desktop: Option<Window>,
    reveal: Option<Window>,
    visibility: hex_toolkit::desktop_panel::visibility::PanelVisibility,
    manual_hide: Rc<Cell<bool>>,
    hidden_since: Option<std::time::Instant>,
    /// Hidden for a fullscreen window.
    covered: bool,
    /// Whether the pointer is on the bar, and on the strip that brings it back. Wayland tells
    /// only this.
    on_panel: Rc<Cell<bool>>,
    on_edge: Rc<Cell<bool>>,
    wallpaper: Rc<RefCell<Image>>,
    wallpaper_size: Option<(hex_toolkit::geometry::PixelDimensions, hex_toolkit::geometry::PixelDimensions)>,
    visibility_started: std::time::Instant,
    reveal_geometry: Option<hex_toolkit::geometry::PixelRect>,
    reservation: Option<[u32; hex_toolkit::desktop_panel::reservation::RESERVATION_WORDS]>,
    menus: Vec<Menu>,
    drag_hover: bool,
    interaction_freezes:
        BTreeMap<&'static str, (u64, hex_toolkit::desktop_panel::visibility::FreezeToken)>,
    task_box: WidgetBox,
    task_buttons: BTreeMap<u32, Button>,
    task_viewport: hex_toolkit::ScrolledWindow,
    task_view: tasks::TaskView,
    launcher_box: WidgetBox,
    applications_view: application_panel::ApplicationsView,
    application_menu: Menu,
    application_button: hex_toolkit::widget::WidgetState,
    workspace_box: WidgetBox,
    navigation: navigation::NavigationView,
    files: FlowBox,
    file_scroll: hex_toolkit::ScrolledWindow,
    panel_root: WidgetBox,
    plugins_box: WidgetBox,
    panel_key: String,
    panel_grid: Grid,
    sections: Vec<(OwnedWidget, GridChildId)>,
    layout: Option<PanelLayout>,
    placement: Option<PanelPlacement>,
    plugin_views: Vec<plugins::PluginView>,
    plugin_buttons: BTreeMap<u64, Button>,
    indicators: BTreeMap<u64, Rc<indicator::Indicator>>,
    mixers: BTreeMap<u64, Rc<mixer::Mixer>>,
    sunsets: sunset::Sunsets,
    /// The grip and the keyboard switcher.
    edge: WidgetBox,
    power: Option<Rc<power::Power>>,
    tray_view: tray::TrayView,
    spacer: Label,
    places: Grid,
    shortcuts: Vec<GridChildId>,
    panel_height: i32,
    snapshot: Option<GdkMonitorSnapshot>,
    tasks: Option<DesktopSnapshot>,
    file_names: Vec<PathBuf>,
}

// Sizes are logical. HexTk applies the output scale once. Keep explicit
// icon preferences while allowing automatic icons to follow the row height.
fn panel_symbol_size(layout: &PanelLayout, row: i32, normal: i32) -> u32 {
    let size = if layout.icon_size == 0 {
        (normal * row + PANEL_ART_HEIGHT / 2) / PANEL_ART_HEIGHT
    } else {
        layout.effective_icon_size(row) * normal / DEFAULT_ICON_SIZE
    };
    size.clamp(1, (row - 10).max(1)) as u32
}

const GRIP_SIZE: u32 = 24;

// Show Desktop and the launcher group use three quarters of the row.
const ACTION_ICON_SIZE: i32 = PANEL_ART_HEIGHT * 3 / 4;

/// Keeps in a cell whether the pointer is on a surface of the panel.
fn follow_pointer(window: &Window, inside: &Rc<Cell<bool>>) -> Result<()> {
    use hex_toolkit::x11::X11EventKind;
    let inside = inside.clone();
    let native = window.widget().get_window();
    native
        .ok_or("Panel surface missing")?
        .connect_event(move |event| {
            // Between the surface and a part inside it the pointer stays on the surface.
            if let X11EventKind::Crossing(crossing) = &event.kind
                && crossing.detail != CROSSING_INFERIOR
            {
                inside.set(crossing.entered);
            }
        });
    Ok(())
}

impl OutputSurfaces {
    fn action_icon_size(&self, configured_base: i32) -> u32 {
        let automatic = self.layout.as_ref().is_none_or(|layout| layout.icon_size == 0);
        self.panel_icon_size(if automatic { ACTION_ICON_SIZE } else { configured_base })
    }

    fn panel_icon_size(&self, normal: i32) -> u32 {
        self.layout.as_ref().map_or(normal as u32, |layout| {
            panel_symbol_size(layout, self.panel_height, normal)
        })
    }

    pub(super) fn redraw_color(&self) -> Result<()> {
        for window in self
            .panel
            .iter()
            .chain(self.desktop.iter())
            .chain(self.reveal.iter())
        {
            window.widget().queue_draw()?;
        }
        Ok(())
    }

    pub(super) fn menu_anchor(&self, id: u64) -> Option<hex_toolkit::widget::WidgetState> {
        self.plugin_buttons
            .get(&id)
            .filter(|b| b.widget().is_sensitive())
            .map(|b| b.widget().clone())
    }

    /// Whether a point of this panel lies on `button`.
    fn pressed_on(
        &self,
        button: &hex_toolkit::widget::WidgetState,
        point: hex_toolkit::gdk_event::GdkEventPoint,
    ) -> bool {
        let origin = self
            .panel
            .as_ref()
            .and_then(|panel| button.translate_coordinates(&panel.widget(), 0, 0).ok().flatten());
        origin.is_some_and(|(x, y)| {
            let b = button.allocation();
            let inside = |at: f64, start: i32, size: i32| {
                at >= f64::from(start) && at < f64::from(start + size)
            };
            inside(point.x, x, b.width) && inside(point.y, y, b.height)
        })
    }

    /// Where a button of this panel is on the screen.
    pub(super) fn button_bounds(
        &self,
        button: &hex_toolkit::widget::WidgetState,
    ) -> Option<hex_toolkit::geometry::PixelRect> {
        let panel = self.panel.as_ref()?;
        let placement = self.placement.as_ref()?;
        let (x, y) = button.translate_coordinates(&panel.widget(), 0, 0).ok()??;
        let b = button.allocation();
        let local = hex_toolkit::desktop_ui::physical_rect(
            x.into(),
            y.into(),
            b.width.into(),
            b.height.into(),
            placement.scale,
        )
        .ok()?;
        hex_toolkit::geometry::PixelRect::new(
            placement.bounds.x() + local.x(),
            placement.bounds.y() + local.y(),
            local.width(),
            local.height(),
        )
        .ok()
    }

    /// Anchor a panel popup to a mapped widget on this panel surface.
    pub(super) fn anchor(
        &self,
        button: &hex_toolkit::widget::WidgetState,
    ) -> Option<start_menu::PanelAnchor> {
        if !button.get_mapped() {
            return None;
        }
        Some(start_menu::PanelAnchor {
            placement: self.placement.clone()?,
            edge: self.layout.as_ref()?.edge,
            button: self.button_bounds(button),
        })
    }

    pub(super) fn destroy(&self) {
        self.applications_view.start_menu.close();
        if let Some(p) = &self.power {
            p.close()
        }
        self.resource_epoch.retire();
        self.tray_view.retire();
        for window in self
            .panel
            .iter()
            .chain(self.desktop.iter())
            .chain(self.reveal.iter())
        {
            window.widget().destroy();
        }
    }

    fn new(app: &Rc<App>, key: &str, snapshot: &GdkMonitorSnapshot) -> Result<Self> {
        let panel_root = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        panel_root
            .widget()
            .get_style_context()?
            .add_class("hextk-panel")?;
        let applications = Button::new("");
        let (weak, home) = (Rc::downgrade(app), key.to_owned());
        applications.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report(app.toggle_start(&home, false).map(|_| ()));
            }
        })?;
        applications.widget().set_can_focus(true)?;
        settings_access::name(&applications.widget(), "Start")?;
        // The panel installs the live inventory during refresh. Only a
        // desktop surface needs an independent right-click menu.
        let application_menu = Menu::new(&app.menus)?;
        let application_button = applications.widget().clone();
        add(&panel_root, OwnedWidget::new(applications.clone()), false)?;
        let launcher_box = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        add(&panel_root, OwnedWidget::new(launcher_box.clone()), false)?;
        let workspace_box = WidgetBox::new(BoxOrientation::Horizontal, 0);
        add(&panel_root, OwnedWidget::new(workspace_box.clone()), false)?;
        let show_desktop = control(
            Symbol::Desktop,
            ACTION_ICON_SIZE as u32,
            "panel-show-desktop",
            "Show desktop",
        )?;
        show_desktop
            .widget()
            .set_tooltip_text(Some("Show desktop"))?;
        add(&panel_root, OwnedWidget::new(show_desktop.clone()), false)?;
        let task_box = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        let scroll = hex_toolkit::ScrolledWindow::new()?;
        configure_panel_scroll(&scroll)?;
        scroll
            .widget()
            .get_style_context()?
            .add_class("hex-task-strip")?;
        scroll.set_child(Some(OwnedWidget::new(task_box.clone())))?;
        panel_gradient(&scroll, true)?;
        // Centering and monitor changes can resize the strip after the task
        // rows were measured. Recalculate overflow once the new size is known.
        let weak = Rc::downgrade(app);
        let size = Cell::new(None);
        scroll.widget().connect_size_allocate(move |bounds| {
            let next = Some((bounds.width, bounds.height));
            if size.replace(next) != next && let Some(app) = weak.upgrade() {
                app.task_layout_changed.set(true);
            }
        })?;
        let task_view = tasks::TaskView::default();
        tasks::connect_task_events(app, &task_box.widget(), key, task_view.input.clone())?;
        tasks::connect_task_events(app, &scroll.widget(), key, task_view.input.clone())?;
        add(&panel_root, OwnedWidget::new(scroll.clone()), true)?;
        let plugins_box = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        plugins_box.widget().show()?;
        panel_root.pack_start(OwnedWidget::new(plugins_box.clone()), false, true, 0)?;
        let power_slot = WidgetBox::new(BoxOrientation::Horizontal, 0);
        let power = power::Power::new(app, &power_slot)?;
        add(&panel_root, OwnedWidget::new(power_slot), false)?;
        let grip = control(
            Symbol::Grip,
            GRIP_SIZE,
            "panel-drag-handle",
            "Hide taskbar · Drag to move it",
        )?;
        app.connect_panel_drag(&grip, key)?;
        let edge = WidgetBox::new(BoxOrientation::Horizontal, 0);
        let manual_hide = Rc::new(Cell::new(false));
        let trigger = manual_hide.clone();
        grip.connect_clicked(move |_| trigger.set(true))?;
        add(&edge, OwnedWidget::new(grip), false)?;
        if app.role == "panel" {
            keyway::attach(app, &edge)?;
        }
        add(&panel_root, OwnedWidget::new(edge.clone()), false)?;
        let panel_grid = Grid::new();
        panel_grid.set_column_spacing(SPACING as u32);
        panel_grid.set_row_spacing(0);
        let sunsets = sunset::Sunsets::new(&panel_grid.widget())?;
        let mut sections = Vec::new();
        for (index, child) in panel_root.snapshot().children.into_iter().enumerate() {
            panel_root.remove(child.id)?;
            let id = panel_grid.attach_object(
                child.object.clone(),
                GridAttachment::new(index as i32, 0, 1, 1)?,
            )?;
            sections.push((child.object, id));
        }
        add(&panel_root, OwnedWidget::new(panel_grid.clone()), true)?;
        let panel = if app.role == "panel" {
            Some(surface(
                app,
                &format!("{DESKTOP_SESSION_NAME} Panel — {}", key),
                &panel_root,
                GdkWindowTypeHint::Dock,
                snapshot,
                true,
            )?)
        } else {
            None
        };
        let presses = panel
            .as_ref()
            .map(|panel| app.watch_panel_presses(panel, key))
            .transpose()?;
        let on_panel = Rc::new(Cell::new(false));
        if let Some(panel) = &panel {
            follow_pointer(panel, &on_panel)?;
        }
        let on_edge = Rc::new(Cell::new(false));
        let reveal = if app.role == "panel" {
            // A scrolling area would take the pointer in a window of its own.
            let strip = WidgetBox::new(BoxOrientation::Horizontal, 0);
            strip.widget().get_style_context()?.add_class("hextk-panel")?;
            let window = surface(
                app,
                &format!("{DESKTOP_SESSION_NAME} Panel Reveal — {key}"),
                &strip,
                GdkWindowTypeHint::Dock,
                snapshot,
                false,
            )?;
            window.widget().hide()?;
            follow_pointer(&window, &on_edge)?;
            Some(window)
        } else {
            None
        };
        let desktop_root = WidgetBox::new(BoxOrientation::Vertical, 0);
        let wallpaper = Rc::new(RefCell::new(Image::new()));
        let icons = column();
        add(&desktop_root, OwnedWidget::new(icons.clone()), true)?;
        desktop_root
            .widget()
            .get_style_context()?
            .add_class("hextk-desktop")?;
        let context = if matches!(app.role, "session" | "desktop") {
            app.menu()?
        } else {
            Menu::new(&app.menus)?
        };
        context.attach_to_widget(&desktop_root.widget(), None)?;
        let keyboard_menu = context.clone();
        desktop_root.widget().connect_specific_event(
            hex_toolkit::widget::WidgetEventKind::ButtonPress,
            move |event| {
                if event.event.get_button() == Some(SECONDARY_BUTTON) {
                    let _ = context.popup_at_pointer(Some(&event.event));
                    true
                } else {
                    false
                }
            },
        )?;
        let files = FlowBox::new();
        files.set_max_children_per_line(DESKTOP_ICON_COLUMNS);
        files.set_column_spacing(MARGIN as u32);
        files.set_row_spacing(MARGIN as u32);
        let spacer = Label::new("");
        spacer.widget().set_size_request(1, PANEL_HEIGHT);
        add(&icons, OwnedWidget::new(spacer.clone()), false)?;
        let mut outlines = BTreeMap::new();
        let desktop_row = WidgetBox::new(BoxOrientation::Horizontal, MARGIN);
        desktop_row.widget().set_margins(hex_toolkit::widget_layout::WidgetMargins {
            left: DESKTOP_EXTRA_LEFT as i16,
            ..Default::default()
        });
        let places = Grid::new();
        let mut shortcuts = Vec::new();
        if matches!(app.role, "session" | "desktop") {
            places.set_row_spacing(SPACING as u32);
            places.set_column_spacing(SPACING as u32);
            for place in hex_toolkit::hex_desktop::shortcuts::Shortcut::ALL {
                let (key, title, icon_name) = place.info();
                let button = Button::new(title);
                let widget = button.widget();
                widget.set_name(Some(&format!("desktop-place-{key}")))?;
                widget.get_style_context()?.add_class("desktop-place")?;
                widget.set_size_request(PLACE_WIDTH as i32, PLACE_HEIGHT as i32);
                settings_access::name(widget, title)?;
                let icon = Image::new_from_icon_name(
                    Some(icon_name),
                    hex_toolkit::icon_set::IconSize::DIALOG,
                    Rc::new(DeviceIcons(app.runtime.window_environment().icon_theme())),
                )?;
                icon.set_pixel_size(DESKTOP_ICON_EDGE as i32)?;
                shortcut_background(&button, &desktop_root, &wallpaper)?;
                shortcut_feedback(&button, &icon, icon_name)?;
                let content = WidgetBox::new(BoxOrientation::Vertical, 3);
                add(&content, OwnedWidget::new(icon), false)?;
                add(
                    &content,
                    OwnedWidget::new(desktop_caption(title)?),
                    false,
                )?;
                button.set_child(Some(&OwnedWidget::new(content)))?;
                let weak = Rc::downgrade(app);
                let last_release = Cell::new(None::<u32>);
                button.connect_clicked(move |_| {
                    if let Some(app) = weak.upgrade() {
                        // Launch on the first click. A second release on this
                        // shortcut belongs to the same double click. Keyboard
                        // activation remains independent of pointer timing.
                        if let Some(event) = app
                            .runtime
                            .event_runtime()
                            .and_then(|events| events.get_current_event())
                            .filter(|e| {
                                e.get_event_type()
                                    == hex_toolkit::gdk_event::GdkEventType::ButtonRelease
                            })
                        {
                            let time = event.get_time();
                            if last_release.replace(Some(time)).is_some_and(|last| {
                                time.wrapping_sub(last)
                                    <= hex_toolkit::settings::DEFAULT_DOUBLE_CLICK_MILLISECONDS
                            }) {
                                return;
                            }
                        }
                        let result =
                            if place == hex_toolkit::hex_desktop::shortcuts::Shortcut::Settings {
                                app.settings_manager()
                            } else {
                                place
                                    .open_with_scale_config(Some(&app.config))
                                    .map_err(Into::into)
                            };
                        if let Err(error) = result {
                            app.error_dialog(&error.to_string());
                        }
                    }
                })?;
                // Keep the focus outline and the shortcut in the same paint pass.
                let outline = Image::new();
                outline.widget().show()?;
                outlines.insert(widget.get_name(), (outline.clone(), button.downgrade()));
                widget.connect_draw(move |draw| {
                    if outline.pixels().is_some() {
                        let area = draw.widget.allocation();
                        if outline.widget().allocation() != area {
                            let _ = outline.widget().size_allocate(area);
                        }
                        let _ = outline.widget().draw(&draw.context);
                    }
                    false
                })?;
                shortcuts.push(places.attach_object(
                    OwnedWidget::new(button),
                    GridAttachment::new(0, shortcuts.len() as i32, 1, 1)?,
                )?);
            }
            let column = WidgetBox::new(BoxOrientation::Vertical, 0);
            add(&column, OwnedWidget::new(places.clone()), false)?;
            add(&desktop_row, OwnedWidget::new(column), false)?;
        }
        // Keep scrolling local to desktop files. The wallpaper and fixed
        // shortcuts share the desktop window even when the directory grows.
        let file_scroll = hex_toolkit::ScrolledWindow::new()?;
        file_scroll.set_child(Some(OwnedWidget::new(files.clone())))?;
        add(&desktop_row, OwnedWidget::new(file_scroll.clone()), true)?;
        add(&icons, OwnedWidget::new(desktop_row), true)?;
        let desktop = if matches!(app.role, "session" | "desktop") {
            Some(surface(
                app,
                &format!("{DESKTOP_SESSION_NAME} Desktop — {}", snapshot.plug_name),
                &desktop_root,
                GdkWindowTypeHint::Desktop,
                snapshot,
                false,
            )?)
        } else {
            None
        };
        if let Some(window) = &desktop {
            let source = wallpaper.clone();
            window.widget().connect_draw(move |draw| {
                let background = source.borrow().widget();
                let area = draw.widget.allocation();
                if background.allocation() != area {
                    let _ = background.size_allocate(area);
                }
                if let Err(error) = background.draw(&draw.context) {
                    eprintln!("Desktop wallpaper draw: {error}");
                }
                false
            })?;
            // show_all can preselect Computer before we subscribe. Release
            // that implicit focus so the first press or FocusIn emits a
            // real transition, even when the user chooses Computer first.
            window.set_focus(None)?;
            let pixels = shortcut_outline()?;
            let last = RefCell::new(None::<Rc<str>>);
            window.connect_set_focus(true, move |request| {
                // A click on the wallpaper or a newly opened window leaves
                // the dotted keyboard position in place.
                let Some(target) = &request.target else {
                    return;
                };
                let name = target.widget_state().get_name();
                if let Some(previous) = last.borrow_mut().take()
                    && let Some((image, button)) = outlines.get(&previous)
                {
                    let _ = image.clear();
                    if let Some(button) = button.upgrade() {
                        let _ = button.widget().queue_draw();
                    }
                }
                if let Some((image, _)) = outlines.get(&name) {
                    let _ = image.set_from_pixels(Some(pixels.clone()));
                    let _ = target.widget_state().queue_draw();
                    last.replace(Some(name));
                }
            });
            let menu = keyboard_menu;
            let weak = window.downgrade();
            window.widget().connect_specific_event(
                hex_toolkit::widget::WidgetEventKind::KeyPress,
                move |event| {
                    let modifiers = event.event.get_state().unwrap_or_default() & (1 | 4 | 8 | 64);
                    if !matches!(
                        (event.event.get_keyval(), modifiers),
                        (Some(0xff67), 0) | (Some(0xffc7), 1)
                    ) {
                        return false;
                    }
                    let Some(window) = weak.upgrade() else {
                        return false;
                    };
                    let anchor = window
                        .get_focus()
                        .map(|w| w.widget_state())
                        .unwrap_or_else(|| window.widget());
                    use hex_toolkit::gdk_window::GdkGravity;
                    menu.popup_at_widget(&anchor, GdkGravity::SouthWest, GdkGravity::NorthWest)
                        .is_ok()
                },
            )?;
            keyboard::install(window, false, true)?;
        }
        if let Some(window) = &panel {
            // On Wayland the panel only gets the keyboard for its popups.
            keyboard::install(window, true, !app.display.is_wayland())?;
        }
        let mut surface = Self {
            itembar: Default::default(),
            resource_epoch: Default::default(),
            panel,
            _presses: presses,
            desktop,
            reveal,
            visibility: Default::default(),
            manual_hide,
            hidden_since: None,
            covered: false,
            on_panel,
            on_edge,
            wallpaper,
            wallpaper_size: None,
            visibility_started: std::time::Instant::now(),
            reveal_geometry: None,
            reservation: None,
            menus: Vec::new(),
            drag_hover: false,
            interaction_freezes: BTreeMap::new(),
            task_box,
            task_viewport: scroll,
            task_view,
            launcher_box,
            applications_view: application_panel::ApplicationsView::new(applications),
            application_menu,
            application_button,
            workspace_box,
            navigation: Default::default(),
            files,
            file_scroll,
            panel_root,
            plugins_box,
            panel_key: key.to_owned(),
            panel_grid,
            sections,
            layout: None,
            placement: None,
            plugin_views: Vec::new(),
            plugin_buttons: BTreeMap::new(),
            indicators: BTreeMap::new(),
            mixers: BTreeMap::new(),
            sunsets,
            edge,
            power,
            tray_view: Default::default(),
            spacer,
            places,
            shortcuts,
            panel_height: 0,
            snapshot: None,
            tasks: None,
            task_buttons: BTreeMap::new(),
            file_names: Vec::new(),
        };
        surface.connect_navigation(app, show_desktop)?;
        Ok(surface)
    }

    pub(super) fn application_menu(&self) -> (Menu, hex_toolkit::widget::WidgetState) {
        (
            self.application_menu.clone(),
            self.application_button.clone(),
        )
    }

    fn place(
        &mut self,
        app: &Rc<App>,
        snapshot: &GdkMonitorSnapshot,
        monitors: &[GdkMonitorSnapshot],
    ) -> Result<()> {
        let row_size = app.panel_height_for(&self.panel_key);
        let layout = app.panel_layout_for(&self.panel_key);
        let changed = self.layout.as_ref() != Some(&layout) || self.panel_height != row_size;
        let horizontal = layout.mode.horizontal();
        if changed && self.panel.is_some() {
            let orientation = if horizontal {
                BoxOrientation::Horizontal
            } else {
                BoxOrientation::Vertical
            };
            for container in [
                &self.launcher_box,
                &self.task_box,
                &self.workspace_box,
                &self.plugins_box,
                &self.edge,
            ] {
                container.set_orientation(orientation)?;
            }
            self.panel_grid.widget().set_margins(hex_toolkit::widget_layout::WidgetMargins {
                left: if horizontal { PANEL_START_INSET } else { 0 },
                ..Default::default()
            });
            // Gaps belong on the long axis. Each row consumes its full
            // share of the reserved panel thickness on the other axis.
            self.panel_grid
                .set_column_spacing(if horizontal { SPACING as u32 } else { 0 });
            self.panel_grid
                .set_row_spacing(if horizontal { 0 } else { SPACING as u32 });
            self.panel_grid.set_row_homogeneous(horizontal);
            self.panel_grid.set_column_homogeneous(!horizontal);
            self.panel_grid.widget().set_size_request(
                if horizontal {
                    -1
                } else {
                    row_size.saturating_mul(layout.rows as i32)
                },
                if horizontal {
                    row_size.saturating_mul(layout.rows as i32)
                } else {
                    -1
                },
            );
            self.applications_view.invalidate_launchers();
            self.tasks = None;
            self.plugin_views.clear();
        }
        let natural = if layout.auto_length {
            let axis = if horizontal {
                hex_toolkit::WidgetLayoutAxis::Horizontal
            } else {
                hex_toolkit::WidgetLayoutAxis::Vertical
            };
            self.panel_root
                .measure_widgets(axis, -1)?
                .size
                .natural
                .max(1) as u32
        } else {
            1
        };
        let placement = layout.place(&self.panel_key, monitors, row_size, natural)?;
        let context = app.runtime.context();
        if let Some(panel) = &self.panel {
            let placement = placement
                .as_ref()
                .ok_or("panel output disappeared during placement")?;
            let native = panel.widget().get_window().ok_or("panel disappeared")?;
            let binding = hex_toolkit::density_resources::RasterTarget::new(
                native.native_window().id(),
                context
                    .wait_future(native.get_parent(), NATIVE_TIMEOUT)??
                    .map_or(0, |p| p.native_id()),
                placement.bounds,
                placement.scale,
            )?;
            let binding_changed = self.resource_epoch.bind(binding)?;
            if binding_changed {
                // Physical bounds can change on every configure event. Let
                // HexTk reallocate the live controls and scale their images.
                self.panel_grid.widget().queue_resize()?;
                panel.widget().queue_draw()?;
            }
            if self.placement.as_ref() != Some(placement) || changed || binding_changed {
                prefer_large_image_renderer(panel, placement.bounds.width(), placement.bounds.height());
                native.set_scale_factor(placement.scale)?;
                context.wait_future(
                    panel
                        .native_adapter()
                        .ok_or("panel binding missing")?
                        .set_physical_bounds(Some(placement.bounds)),
                    NATIVE_TIMEOUT,
                )??;
                context.wait_future(native.refresh_scaled_cursors(), NATIVE_TIMEOUT)??;
                self.visibility.invalidate()?;
                self.reservation = None;
            }
            let button = self.button_bounds(&self.application_button);
            let start = &self.applications_view.start_menu;
            start.reposition(app, placement, layout.edge, button)?;
        }
        if let Some(desktop) = &self.desktop {
            let logical = |side: u32| {
                let scale = snapshot.scale;
                (u64::from(side) * u64::from(scale.denominator()))
                    .div_ceil(u64::from(scale.numerator())) as u32
            };
            // Rasterize once at the snapped device size. Scaling the whole
            // wallpaper on each expose makes even small invalidations costly.
            use hex_toolkit::geometry::PixelDimensions;
            let size = PixelDimensions::new(
                logical(snapshot.native_bounds.width()),
                logical(snapshot.native_bounds.height()),
            )?;
            let physical = PixelDimensions::new(
                snapshot.scale.snap_edge(i64::from(size.width()))? as u32,
                snapshot.scale.snap_edge(i64::from(size.height()))? as u32,
            )?;
            let waves = app
                .preferences
                .borrow()
                .as_ref()
                .is_some_and(|p| p.desktop_color.eq_ignore_ascii_case("#253b53"))
                && size.pixel_count() <= 16_777_216;
            let raster = if physical.pixel_count() <= 16_777_216 { physical } else { size };
            let native = desktop.widget().get_window().ok_or("desktop disappeared")?;
            let background = |pixels| {
                if !app.display.get_default_screen().is_composited()
                    && let Err(e) = wallpaper::install(app.display.get_name(),native.native_window().id(),pixels) {
                    eprintln!("Desktop background pixmap: {e}");
                }
            };
            if waves && self.wallpaper_size != Some((size, raster)) {
                prefer_large_image_renderer(desktop, raster.width(), raster.height());
                let pixels = artwork::landscape(raster, false)?;
                background((raster == physical).then_some(&pixels));
                let image = Image::new_from_scaled_pixels(
                    Arc::new(ImagePixels::new(pixels, hex_toolkit::color::RgbProfile::Srgb)),
                    size,
                )?;
                image.widget().show()?;
                self.wallpaper.replace(image);
                self.wallpaper_size = Some((size, raster));
                desktop.widget().set_app_paintable(true)?;
                desktop.widget().queue_draw()?;
            } else if !waves && self.wallpaper_size.take().is_some() {
                background(None);
                self.wallpaper.replace(Image::new());
                desktop.widget().set_app_paintable(false)?;
                desktop.widget().queue_draw()?;
            }
            let binding = hex_toolkit::density_resources::RasterTarget::new(
                native.native_window().id(),
                context
                    .wait_future(native.get_parent(), NATIVE_TIMEOUT)??
                    .map_or(0, |p| p.native_id()),
                snapshot.native_bounds,
                snapshot.scale,
            )?;
            let binding_changed = self.resource_epoch.bind(binding)?;
            if binding_changed {
                desktop.widget().queue_draw()?;
            }
            if self.snapshot.as_ref() != Some(snapshot) || binding_changed {
                native.set_scale_factor(snapshot.scale)?;
                context.wait_future(
                    desktop
                        .native_adapter()
                        .ok_or("desktop binding missing")?
                        .set_physical_bounds(Some(snapshot.native_bounds)),
                    NATIVE_TIMEOUT,
                )??;
                context.wait_future(native.refresh_scaled_cursors(), NATIVE_TIMEOUT)??;
            }
        }
        let spacer_height = if layout.edge == PanelEdge::Top {
            row_size.saturating_mul(layout.rows as i32)
        } else {
            1
        };
        if self
            .spacer
            .widget()
            .get_preferred_height()
            .ok()
            .map(|p| p.natural)
            != Some(spacer_height)
        {
            self.spacer.widget().set_size_request(1, spacer_height);
        }
        if !self.shortcuts.is_empty() && (changed || self.snapshot.as_ref() != Some(snapshot)) {
            // Fit complete icon rows above the reserved edge. Move existing
            // cells, keeping their focus, click handlers and selection state.
            let spacing = i32::from(SPACING);
            let top = self.spacer.widget().get_preferred_height()?.natural + spacing;
            let bottom = (snapshot.geometry.y + snapshot.geometry.height
                - snapshot.workarea.y
                - snapshot.workarea.height)
                .ceil() as i32;
            let height = snapshot.geometry.height.floor() as i32 - top - bottom.max(0);
            let rows = hexface_display::placement::complete_rows(
                height.max(0) as u32, MARGIN as u32, PLACE_HEIGHT, spacing as u32
            ) as i32;
            for (i, &cell) in self.shortcuts.iter().enumerate() {
                let i = i as i32;
                self.places
                    .set_attachment(cell, GridAttachment::new(i / rows, i % rows, 1, 1)?)?;
            }
        }
        self.panel_height = row_size;
        self.layout = Some(layout);
        self.placement = placement;
        self.snapshot = Some(snapshot.clone());
        Ok(())
    }

    /// Whether something that the panel opened is there.
    fn popup_open(&self, app: &App) -> bool {
        self.application_menu.widget().get_mapped()
            || self.menus.iter().any(|m| m.widget().get_mapped())
            || self.task_view.stack_open()
            || self.applications_view.menu_open()
            || self.power.as_ref().is_some_and(|p| p.opened())
            || self.tray_view.menu_open()
            || self.tray_view.open_arrows().next().is_some()
            || self.indicators.values().any(|i| i.is_open())
            || self.mixers.values().any(|mixer| mixer.is_open())
            || (app.clock.borrow().calendars.iter())
                .any(|c| self.plugin_buttons.contains_key(&c.id))
            || app
                .plugin_menus
                .borrow()
                .iter()
                .any(|m| m.widget().get_mapped())
    }

    fn refresh_visibility(
        &mut self,
        app: &Rc<App>,
        observation: &panel::PanelObservation,
    ) -> Result<()> {
        use hex_toolkit::desktop_panel::reservation::PanelReservation;
        use hex_toolkit::desktop_panel::visibility::{VisibilityInput, reveal_bounds};
        const POINTER_BUTTON_MASK: u16 = 0x1f00;
        let Some(panel) = &self.panel else {
            return Ok(());
        };
        let Some(placement) = &self.placement else {
            return Ok(());
        };
        let layout = self.layout.as_ref().ok_or("panel layout missing")?;
        let settings = app
            .panel_items
            .borrow()
            .for_panel(&self.panel_key)
            .map(|p| p.visibility.clone())
            .unwrap_or_default();
        self.visibility.configure(settings.clone())?;
        let size =
            u32::try_from(placement.scale.snap_edge(i64::from(settings.reveal_size))?)?.max(1);
        let strip = reveal_bounds(placement.bounds, layout.edge, size)?;
        let contains = |bounds: hex_toolkit::geometry::PixelRect, x: i64, y: i64| {
            x >= bounds.x() && x < bounds.right() && y >= bounds.y() && y < bounds.bottom()
        };
        let revealed = self.visibility.shown();
        let pointer_inside = if app.display.is_wayland() {
            let inside = if revealed { &self.on_panel } else { &self.on_edge };
            inside.get()
        } else {
            observation.pointer.is_none_or(|(x, y, _)| {
                contains(if revealed { placement.bounds } else { strip }, x, y)
            })
        };
        let buttons = observation
            .pointer
            .is_some_and(|(_, _, mask)| mask & POINTER_BUTTON_MASK != 0);
        if !buttons {
            self.drag_hover = false;
        } else if pointer_inside {
            self.drag_hover = true;
        }
        let menu_open = self.popup_open(app);
        let reasons = [
            (
                "grab",
                panel.get_group().get_current_grab().is_some_and(|grab| {
                    grab.widget_state().get_toplevel().is_ok_and(|root| {
                        hex_toolkit::widget::WidgetParentCapture::capture(&panel.widget())
                            .check(&root)
                            .is_ok()
                    })
                }),
            ),
            ("menu", menu_open),
            ("drag", self.drag_hover),
        ];
        for (reason, active) in reasons {
            if self
                .interaction_freezes
                .get(reason)
                .is_some_and(|(generation, _)| *generation != self.visibility.generation())
            {
                self.interaction_freezes.remove(reason);
            }
            if active && !self.interaction_freezes.contains_key(reason) {
                let token = self.visibility.freeze()?;
                self.interaction_freezes
                    .insert(reason, (self.visibility.generation(), token));
            } else if !active {
                if let Some((_, token)) = self.interaction_freezes.remove(reason) {
                    self.visibility.thaw(token);
                }
            }
        }
        // Wayland tells the place of a window in logical pixels, the panel has its own in device
        // pixels.
        let active_bounds = match (observation.active_bounds, &self.snapshot) {
            (Some(b), Some(monitor)) if app.display.is_wayland() => {
                let native = |edge: i64, start: f64| {
                    placement.scale.snap_edge(edge - start.round() as i64)
                };
                let (left, top) = (monitor.geometry.x, monitor.geometry.y);
                let [x, right] = [native(b.x(), left)?, native(b.right(), left)?];
                let [y, bottom] = [native(b.y(), top)?, native(b.bottom(), top)?];
                Some(hex_toolkit::geometry::PixelRect::new(
                    placement.region.x() + x,
                    placement.region.y() + y,
                    u32::try_from(right - x)?.max(1),
                    u32::try_from(bottom - y)?.max(1),
                )?)
            }
            (bounds, _) => bounds,
        };
        let overlap = active_bounds.is_some_and(|b| b.intersection(placement.bounds).is_some());
        let covers_monitor = active_bounds.is_some_and(|b| {
            b.x() <= placement.region.x()
                && b.y() <= placement.region.y()
                && b.right() >= placement.region.right()
                && b.bottom() >= placement.region.bottom()
        });
        let fullscreen_on_output = observation.fullscreen_global
            || observation.fullscreen_outputs.contains(&self.panel_key)
            || (observation.active_fullscreen
                && active_bounds
                    .is_none_or(|b| b.intersection(placement.region).is_some()))
            || (observation.active_borderless && covers_monitor);
        // A Wayland compositor draws a fullscreen window over the panel by itself. A hidden panel
        // would also give its space to the maximized windows.
        let fullscreen_hidden = fullscreen_on_output && !menu_open && !app.display.is_wayland();
        self.covered = fullscreen_hidden;
        // A one-shot hide uses the same edge surface and strut path as autohide.
        // Ignore the click that hid the bar until the pointer has left the strip.
        let on_strip = if app.display.is_wayland() {
            self.on_edge.get()
        } else {
            observation
                .pointer
                .is_none_or(|(x, y, _)| contains(strip, x, y) && !buttons)
        };
        if self.manual_hide.replace(false) {
            self.on_edge.set(false);
            self.hidden_since = Some(std::time::Instant::now());
        } else if let Some(started) = self.hidden_since
            && on_strip
            && (observation.pointer.is_none() || started.elapsed() >= Duration::from_millis(400))
        {
            self.hidden_since = None;
        }
        let visibility_shown = self.visibility.step(
            self.visibility_started.elapsed(),
            VisibilityInput {
                pointer_inside,
                active_overlap: overlap,
                interacting: false,
            },
        ) && self.hidden_since.is_none();
        let shown = visibility_shown && !fullscreen_hidden;
        // Keep struts reserved while hidden solely for a fullscreen window so
        // non-fullscreen windows behind it do not jump or resize on entry/exit.
        let reserve = (shown || (visibility_shown && fullscreen_hidden))
            && settings.reserves()
            && layout.edge != PanelEdge::Floating;
        let record = PanelReservation::encode(if reserve {
            Some(PanelReservation {
                edge: layout.edge,
                bounds: placement.bounds,
            })
        } else {
            None
        });
        // Publish struts before the first map so Wayland layer surfaces receive
        // their exclusive zone on initial configure without a second layout pass.
        if self.reservation != Some(record) {
            let native = panel.widget().get_window().ok_or("panel disappeared")?;
            app.publish_panel_reservation(
                native.native_window().id(),
                layout.edge,
                placement.bounds,
                reserve,
            )?;
            self.reservation = Some(record);
        }
        window_kit::set_shown(&panel.widget(), shown)?;
        if !shown {
            self.on_panel.set(false);
        }
        if let Some(reveal) = &self.reveal {
            let native = reveal
                .widget()
                .get_window()
                .ok_or("reveal surface missing")?;
            if self.reveal_geometry != Some(strip) || native.get_scale_factor() != placement.scale {
                native.set_scale_factor(placement.scale)?;
                app.runtime.context().wait_future(
                    reveal
                        .native_adapter()
                        .ok_or("reveal binding missing")?
                        .set_physical_bounds(Some(strip)),
                    NATIVE_TIMEOUT,
                )??;
                self.reveal_geometry = Some(strip);
            }
            let show_reveal = !shown && !fullscreen_hidden;
            window_kit::set_shown(&reveal.widget(), show_reveal)?;
            if !show_reveal {
                self.on_edge.set(false);
            }
        }
        Ok(())
    }

    fn refresh_customization(&mut self, app: &Rc<App>) -> Result<()> {
        if let (Some(panel), Some(placement), Some(layout)) =
            (&self.panel, &self.placement, &self.layout)
        {
            self.itembar.refresh(
                app,
                &self.panel_key,
                panel,
                &self.panel_grid,
                &self.sections,
                &self.launcher_box,
                &self.plugins_box,
                self.power.as_ref().is_some_and(|p| p.on_panel()),
                placement,
                layout,
            )?;
        }
        Ok(())
    }

    fn refresh_plugins(&mut self, app: &Rc<App>) -> Result<()> {
        use hex_toolkit::panel_plugins::PluginSettings;
        if self.snapshot.is_none() {
            return Ok(());
        }
        let horizontal = self
            .layout
            .as_ref()
            .is_none_or(|layout| layout.mode.horizontal());
        let views = app.extensions.borrow().views(&self.panel_key);
        if views == self.plugin_views {
            return Ok(());
        }
        let same_structure = views.len() == self.plugin_views.len()
            && views.iter().zip(&self.plugin_views).all(|(next, old)| {
                next.id == old.id
                    && next.kind == old.kind
                    && next.settings == old.settings
                    && next.error == old.error
                    && next.label.is_some() == old.label.is_some()
            });
        if same_structure {
            for (view, old) in views.iter().zip(&self.plugin_views) {
                if view == old {
                    continue;
                }
                if let Some(button) = self.plugin_buttons.get(&view.id) {
                    if let PluginSettings::Clock(clock) = &view.settings {
                        app.paint_clock(button, clock)?;
                    } else {
                        let label = view.label.as_deref().unwrap_or("Clock…");
                        if button.label() != label {
                            button.set_label(label)?;
                        }
                    }
                }
            }
            self.plugin_views = views;
            return Ok(());
        }
        // Retained tray roots own foreign XEmbed clients; detach before destroying old children.
        if let Some(power) = &self.power {
            power.reset_tray();
        }
        self.tray_view.detach_roots()?;
        clear(&self.plugins_box)?;
        self.plugin_buttons.clear();
        self.indicators.clear();
        self.mixers.clear();
        self.sunsets.clear();
        let mut expand = false;
        for view in &views {
            let acknowledged = view.label.is_some();
            match &view.settings {
                PluginSettings::Clock(clock) => {
                    let button = Button::new(view.label.as_deref().unwrap_or("Clock…"));
                    button
                        .widget()
                        .set_name(Some(&format!("plugin-clock-{}", view.id)))?;
                    button.widget().set_sensitive(acknowledged)?;
                    button
                        .widget()
                        .set_tooltip_text(Some(view.error.as_deref().unwrap_or(&clock.timezone)))?;
                    let weak = Rc::downgrade(app);
                    let id = view.id;
                    button.connect_clicked(move |_| {
                        if let Some(app) = weak.upgrade() {
                            app.report(app.plugin_calendar(id));
                        }
                    })?;
                    if acknowledged && horizontal && sunset::suits(clock, self.panel_height) {
                        self.sunsets.add(&button, clock, self.panel_height)?;
                    }
                    if acknowledged {
                        app.paint_clock(&button, clock)?;
                    }
                    self.plugin_buttons.insert(view.id, button.clone());
                    add(&self.plugins_box, OwnedWidget::new(button), false)?;
                }
                PluginSettings::Directory(_) | PluginSettings::Windows(_) => {
                    let button =
                        Button::new(if matches!(&view.settings, PluginSettings::Directory(_)) {
                            "Folders"
                        } else {
                            "Windows"
                        });
                    button
                        .widget()
                        .set_name(Some(&format!("plugin-menu-{}", view.id)))?;
                    button.widget().set_sensitive(acknowledged)?;
                    let (weak, id, anchor) =
                        (Rc::downgrade(app), view.id, button.widget().downgrade());
                    button.connect_clicked(move |_| {
                        if let Some(app) = weak.upgrade() {
                            if let Some(anchor) = anchor.upgrade() {
                                app.report(app.popup_auxiliary(id, &anchor));
                            }
                        }
                    })?;
                    self.plugin_buttons.insert(view.id, button.clone());
                    add(&self.plugins_box, OwnedWidget::new(button), false)?;
                }
                PluginSettings::Notifications => {
                    let indicator = indicator::Indicator::new(app, view.id)?;
                    add(
                        &self.plugins_box,
                        OwnedWidget::new(indicator.button.clone()),
                        false,
                    )?;
                    self.indicators.insert(view.id, indicator);
                }
                PluginSettings::Mixer => {
                    let mixer = mixer::Mixer::new(app, view.id)?;
                    let button = OwnedWidget::new(mixer.button.clone());
                    add(&self.plugins_box, button, false)?;
                    self.mixers.insert(view.id, mixer);
                }
                PluginSettings::Tray(_) => {
                    let root = self.tray_view.root(view.id)?;
                    let row = WidgetBox::new(
                        if horizontal {
                            BoxOrientation::Horizontal
                        } else {
                            BoxOrientation::Vertical
                        },
                        0,
                    );
                    row.widget()
                        .set_name(Some(&format!("tray-row-{}", view.id)))?;
                    if let Some(power) = &self.power {
                        power.tray_slot(app, &row)?;
                    }
                    add(&row, OwnedWidget::new(root), false)?;
                    add(&self.plugins_box, OwnedWidget::new(row), false)?;
                }
                PluginSettings::Separator(settings) if acknowledged => {
                    let child = plugins::separator_widget(settings.style, horizontal, self.panel_height as i32)?;
                    child
                        .widget_state()
                        .set_name(Some(&format!("plugin-separator-{}", view.id)))?;
                    let (width, height) =
                        settings.request(horizontal, self.panel_height.max(1) as u32, 1, 1);
                    child
                        .widget_state()
                        .set_size_request(width as i32, height as i32);
                    add(&self.plugins_box, child, settings.expand)?;
                    expand |= settings.expand;
                }
                _ => (),
            }
        }
        self.plugins_box.widget().set_expand(
            hex_toolkit::WidgetLayoutAxis::Horizontal,
            expand && horizontal,
        )?;
        self.plugins_box.widget().set_expand(
            hex_toolkit::WidgetLayoutAxis::Vertical,
            expand && !horizontal,
        )?;
        self.plugin_views = views;
        Ok(())
    }

    fn refresh_files(&mut self, app: &Rc<App>) -> Result<()> {
        if self.desktop.is_none() {
            return Ok(());
        }
        let directory = app
            .preferences
            .borrow()
            .as_ref()
            .and_then(|preferences| preferences.desktop_directory.clone())
            .unwrap_or_else(|| app.desktop_dir.clone());
        let mut files = if directory.is_dir() {
            std::fs::read_dir(&directory)?
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| {
                    path.file_name()
                        .is_some_and(|name| !name.to_string_lossy().starts_with('.'))
                })
                .take(MAX_FILES)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        files.sort();
        window_kit::set_shown(&self.file_scroll.widget(), !files.is_empty())?;
        if self.file_names == files {
            return Ok(());
        }
        for child in self.files.children() {
            self.files.remove(&child)?;
            child.widget().destroy();
        }
        for path in &files {
            let Some(file_name) = path.file_name() else {
                continue;
            };
            let name = file_name.to_string_lossy();
            let button = Button::new(name.chars().take(TASK_TITLE_CHARACTERS).collect::<String>());
            let icon = Image::new_from_icon_name(
                Some(if path.is_dir() {
                    "folder"
                } else {
                    "text-x-generic"
                }),
                hex_toolkit::icon_set::IconSize::DIALOG,
                Rc::new(DeviceIcons(app.runtime.window_environment().icon_theme())),
            )?;
            button.set_image(Some(&icon))?;
            button.set_always_show_image(true)?;
            button.set_image_position(hex_toolkit::ButtonImagePosition::Top)?;
            button
                .widget()
                .set_tooltip_text(Some(&path.to_string_lossy()))?;
            let weak = Rc::downgrade(app);
            let path = path.clone();
            button.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.open_file(&path);
                }
            })?;
            button.widget().show_all()?;
            self.files.insert(OwnedWidget::new(button), -1)?;
        }
        self.file_names = files;
        Ok(())
    }
}

impl App {
    pub(super) fn refresh(self: &Rc<Self>) -> Result<()> {
        if self.busy.replace(true) {
            return Ok(());
        }
        struct Busy<'a>(&'a Cell<bool>);
        impl Drop for Busy<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let _busy = Busy(&self.busy);
        let context = self.runtime.context();
        context.wait_future(self.display.sync(), NATIVE_TIMEOUT)??;
        if self.output_watch.borrow_mut().due() {
            let refresh = context.wait_future(
                self.display.refresh_outputs(Default::default()),
                NATIVE_TIMEOUT,
            );
            if !matches!(refresh, Ok(Ok(()))) {
                self.output_watch.borrow_mut().retry();
                // A busy or reconfiguring monitor must not freeze the task list.
                if self.display.is_closed() || self.display.get_n_monitors() == 0 {
                    refresh??;
                }
            }
        }

        self.observe_clock();
        self.report(self.apply_appearance());
        self.report(self.update_preferences());
        // Notifications have no task list. Avoid querying every client and
        // writing the panel profile from a second process on each tick.
        if app_no_surfaces(self.role) {
            // The fast notification timer drains the queue independently.
            return Ok(());
        }
        let observed = self.backend.snapshot_observing(|clients| {
            if let Some(watch) = self.shell_watch.borrow_mut().as_mut() {
                watch.observe(clients.iter().copied());
            }
        });
        let snapshot = context
            .wait_future(observed, NATIVE_TIMEOUT)?
            .map_err(|e| format!("Task snapshot: {e}"))?;
        let monitors: Vec<_> = (0..self.display.get_n_monitors())
            .filter_map(|index| {
                self.display
                    .get_monitor(index)
                    .map(|monitor| monitor.snapshot())
            })
            .collect();
        self.bind_panel_outputs(
            &monitors
                .iter()
                .map(|m| m.plug_name.clone())
                .collect::<Vec<_>>(),
        )?;
        let bindings: Vec<_> = if self.role == "panel" {
            self.panel_items
                .borrow()
                .panels
                .iter()
                .filter_map(|(key, panel)| {
                    panel
                        .layout
                        .monitor(key, &monitors)
                        .map(|monitor| (key.clone(), monitor.clone()))
                })
                .collect()
        } else {
            monitors
                .iter()
                .map(|m| (m.plug_name.clone(), m.clone()))
                .collect()
        };
        let names: BTreeSet<_> = bindings.iter().map(|(key, _)| key.clone()).collect();
        let removed: Vec<_> = self
            .surfaces
            .borrow()
            .keys()
            .filter(|key| !names.contains(*key))
            .cloned()
            .collect();
        for key in removed {
            self.customization.borrow_mut().retire(&key);
            if let Some(surface) = self.surfaces.borrow_mut().remove(&key) {
                surface.retire_navigation(self)?;
                surface.destroy();
            }
        }
        if self.role == "panel" {
            self.report(self.extensions.borrow_mut().refresh(self, &bindings));
            self.report(self.refresh_customizations());
            self.report(self.refresh_tray_host(&bindings));
        }
        let task_metadata = if self.role == "panel" {
            self.observe_task_metadata(&snapshot, &monitors)
        } else {
            BTreeMap::new()
        };
        let pager_windows = if self.role == "panel" && self.status_file.is_some() {
            self.observe_pager_windows(&snapshot)
        } else {
            Vec::new()
        };
        let observation = if self.role == "panel" {
            self.panel_observation(&snapshot)
        } else {
            panel::PanelObservation::default()
        };
        for (key, monitor) in &bindings {
            if !self.surfaces.borrow().contains_key(key) {
                let surface = OutputSurfaces::new(self, key, monitor)?;
                self.surfaces.borrow_mut().insert(key.clone(), surface);
            }
            // Remove the host while native waits dispatch callbacks, so no RefCell borrow crosses
            // reentrant widget/native work. The busy guard prevents a second refresh owning it.
            let Some(mut surface) = self.surfaces.borrow_mut().remove(key) else {
                continue;
            };
            let result = (|| -> Result<()> {
                surface.place(self, monitor, &monitors)?;
                surface.refresh_tasks(self, &snapshot, &task_metadata, observation.pointer)?;
                surface.refresh_navigation(
                    self,
                    &snapshot,
                    &pager_windows,
                    &monitors,
                    observation.pointer,
                )?;
                if surface.panel.is_some() {
                    surface.refresh_applications(self, observation.pointer)?;
                }
                surface.refresh_launchers(self)?;
                surface.refresh_files(self)?;
                if let Some(desktop) = &surface.desktop
                    && !desktop.widget().is_visible()
                {
                    desktop.widget().show()?;
                    desktop.set_focus(None)?;
                    // A concurrently launched dock may have mapped first.
                    let native = desktop.widget().get_window().ok_or("desktop disappeared")?;
                    context.wait_future(native.lower(), NATIVE_TIMEOUT)??;
                }
                surface.prepare_tray_retirement(self);
                surface.refresh_customization(self)?;
                surface.center_start_group(self)?;
                surface.refresh_indicators(self)?;
                surface.refresh_mixers(self)?;
                surface.refresh_tray(self)?;
                if let Some(p) = &surface.power {
                    p.tick(
                        self,
                        surface.placement.as_ref(),
                        surface
                            .layout
                            .as_ref()
                            .is_some_and(|l| !l.mode.horizontal()),
                        surface.panel_height,
                    )?;
                }
                surface.refresh_visibility(self, &observation)?;
                Ok(())
            })();
            self.surfaces.borrow_mut().insert(key.clone(), surface);
            result?;
        }
        self.refresh_item_preview()?;
        for surface in self.surfaces.borrow().values() {
            for window in surface
                .panel
                .iter()
                .chain(surface.desktop.iter())
                .chain(surface.reveal.iter())
            {
                report_window_errors(window)?;
            }
        }
        for window in self.dialogs.borrow().iter().filter(|w| !closed_window(w)) {
            report_window_errors(window)?;
        }
        if let Some(path) = &self.status_file {
            let windows: Vec<_> = self.surfaces.borrow().iter().map(|(name, surface)| {
                let window = |window: &Window| window.widget().get_window().map(|window| serde_json::json!({
                    "gpu": presentation_device(&window),
                    "id": window.native_window().id(), "scale": { "numerator": window.get_scale_factor().numerator(), "denominator": window.get_scale_factor().denominator() }
                }));
                let panel = surface.panel.as_ref().and_then(window).or_else(|| {
                    let process = self.panel_process.borrow();
                    let child = process.as_ref()?;
                    let path = child.status.as_ref()?;
                    let metadata = std::fs::metadata(path).ok()?;
                    if metadata.len() > MAX_COMPONENT_STATUS_BYTES { return None; }
                    let state: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
                    if state["pid"].as_u64() != Some(u64::from(child.pid())) { return None; }
                    state["components"].as_array()?.iter().find(|component| component["output"].as_str() == Some(name.as_str()))?.get("panel").cloned()
                });
                let plugins: Vec<_> = surface.itembar.plugin_objects().iter().map(|child| {
                    let widget=child.widget_state();let bounds=widget.allocation();
                    serde_json::json!({"name":widget.get_name().to_string(),"bounds":[bounds.x,bounds.y,bounds.width,bounds.height]})
                }).collect();
                serde_json::json!({"output": name,"bound_output":surface.placement.as_ref().map(|p|&p.output),"panel_bounds":surface.placement.as_ref().map(|p|[p.bounds.x(),p.bounds.y(),i64::from(p.bounds.width()),i64::from(p.bounds.height())]),"layout":surface.layout.as_ref().map(PanelLayout::value),"customization":surface.itembar.status(),"visibility":{"shown":surface.visibility.shown() && surface.hidden_since.is_none(),"phase":if surface.hidden_since.is_some(){"hidden"}else{surface.visibility.phase()},"generation":surface.visibility.generation()},"reveal":surface.reveal.as_ref().and_then(window),"reservation":surface.reservation,"reveal_bounds":surface.reveal_geometry.map(|b|[b.x(),b.y(),i64::from(b.width()),i64::from(b.height())]),"sections":surface.sections.iter().map(|(w,_)|{let b=w.widget_state().allocation();let (x,y)=surface.panel.as_ref().and_then(|panel|w.widget_state().translate_coordinates(&panel.widget(),0,0).ok().flatten()).unwrap_or((b.x,b.y));serde_json::json!([x,y,b.width,b.height])}).collect::<Vec<_>>(), "applications":surface.applications_view.status(&surface.application_menu),"notifications":surface.indicator_status(),"power":surface.power.as_ref().map(|p|p.status(surface.panel.as_ref())),"tray":surface.tray_view.status(surface.panel.as_ref()),"navigation":surface.navigation.status(surface.panel.as_ref()),"task_policy":surface.task_view.status(surface.panel.as_ref()),"task_buttons":surface.task_buttons.iter().map(|(id,button)|{let w=button.widget();let b=w.allocation();let (x,y)=surface.panel.as_ref().and_then(|p|w.translate_coordinates(&p.widget(),0,0).ok().flatten()).unwrap_or((b.x,b.y));serde_json::json!({"id":id,"caption":button.widget().get_tooltip_text().unwrap_or_default(),"active":w.get_style_context().is_ok_and(|style|style.has_class("hextk-task-active")),"bounds":[x,y,b.width,b.height]})}).collect::<Vec<_>>(), "panel": panel, "desktop": surface.desktop.as_ref().and_then(window),"plugins":plugins})
            }).collect();
            let record = serde_json::to_vec_pretty(
                &serde_json::json!({"version": 1, "pid":std::process::id(), "panel_owner":self.panel_service.as_ref().map(|service| service.owner()),"profile_editor_pid":self.profile_editor.borrow().as_ref().map(|p|p.pid()), "role":self.role, "color_policy":self.color.snapshot().summary(), "components":windows, "extensions":self.extensions.borrow().status(),"plugin_diagnostics":self.extensions.borrow().diagnostics(),"tray":self.tray_status(),"clock":self.clock.borrow().status(),"auxiliary_menus":self.auxiliary_menu_status(),
                "dialogs": self.dialogs.borrow().iter().filter(|w|!closed_window(w)).map(dialog_status).chain(self.scale_dialogs.borrow().iter().filter(|d|!closed_window(&d.window)).map(|d|dialog_status(&d.window))).collect::<Vec<_>>(),
                "workspace": snapshot.workspace, "showing_desktop":snapshot.showing_desktop, "active":snapshot.active, "tasks": snapshot.tasks.iter().map(|task| serde_json::json!({"id":task.window,"title":task.title,"workspace":task.workspace,"minimized":task.minimized})).collect::<Vec<_>>() }),
            )?;
            let temporary = path.with_extension("tmp");
            std::fs::write(&temporary, record)?;
            std::fs::rename(temporary, path)?;
        }
        Ok(())
    }

    pub(super) fn open_file(self: &Rc<Self>, path: &Path) {
        let uri = hexface_core::utils::files::file_uri(path);
        match hex_toolkit::uri_launcher::launch_default_for_uri(
            &uri,
            &self.directories,
            &UriLaunchEnvironment {
                display: (!self.display.is_wayland()).then(|| self.display.get_name().into()),
                parent: None,
            },
        ) {
            Ok(true) => (),
            Ok(false) => self.error_dialog("No application is configured to open this file."),
            Err(error) => self.error_dialog(&error.to_string()),
        }
    }
}

const MAX_DIALOG_STATUS_WIDGETS: usize = 256;

pub(super) fn dialog_status(window: &Window) -> serde_json::Value {
    let file_browser = window.widget().get_name().as_ref() == "hexface-thunar-browser";
    let mut pending = vec![OwnedWidget::new(window.clone())];
    let mut widgets = Vec::new();
    while let Some(widget) = pending.pop() {
        if widgets.len() >= MAX_DIALOG_STATUS_WIDGETS {
            break;
        }
        let w = widget.widget_state();
        let b = w.allocation();
        let (x, y) = w
            .translate_coordinates(&window.widget(), 0, 0)
            .ok()
            .flatten()
            .unwrap_or((b.x, b.y));
        // New ListBox rows have a provisional 1x1 allocation until the
        // next frame. Report only rows with a usable pointer target.
        if (b.width <= 1 || b.height <= 1)
            && widget.downcast_ref::<crate::ListBoxRow>().is_some()
            && w.get_name().starts_with("finder-")
        {
            continue;
        }
        let text = if w.get_name().starts_with("finder-") {
            widget
                .downcast_ref::<Button>()
                .map(Button::label)
                .or_else(|| widget.downcast_ref::<Label>().map(Label::text))
        } else if w.get_name().starts_with("panel-task-sort-")
            || w.get_name().starts_with("separator-style-")
        {
            widget
                .downcast_ref::<crate::RadioButton>()
                .map(|b| b.is_active().to_string())
        } else if w.get_name().starts_with("display-position-") {
            widget
                .downcast_ref::<crate::SpinButton>()
                .and_then(|spin| spin.entry().get_text().ok())
        } else if matches!(
            w.get_name().as_ref(),
            "panel-edge" | "panel-mode" | "panel-autohide-mode"
        ) {
            widget
                .downcast_ref::<crate::ComboBoxText>()
                .and_then(|c| c.get_active_id())
        } else if w.get_name().as_ref() == "color-file"
            || w.get_name().as_ref() == "panel-profile-path"
            || w.get_name().starts_with("settings-manager-")
                && widget.downcast_ref::<hex_toolkit::Entry>().is_some()
            || w.get_name().starts_with("default-applications-mime")
            || w.get_name().starts_with("configuration-")
                && widget.downcast_ref::<hex_toolkit::Entry>().is_some()
            || w.get_name().starts_with("workspace-name-")
            || w.get_name().as_ref() == "workspace-new-name"
            || w.get_name().as_ref() == "application-search"
            || w.get_name().as_ref() == "run-command"
        {
            widget
                .downcast_ref::<hex_toolkit::Entry>()
                .or_else(|| {
                    widget
                        .downcast_ref::<crate::SearchEntry>()
                        .map(|s| s.entry())
                })
                .and_then(|entry| entry.get_text().ok())
        } else if w.get_name().starts_with("appearance-")
            && widget.downcast_ref::<hex_toolkit::ComboBoxText>().is_some()
            || w.get_name().starts_with("default-applications-choice")
            || w.get_name().starts_with("default-applications-preset")
            || matches!(
                w.get_name().as_ref(),
                "color-output" | "color-profile" | "color-renderer" | "color-calibration"
            )
            || w.get_name().starts_with("display-mode-")
            || w.get_name().starts_with("display-rotation-")
        {
            widget
                .downcast_ref::<hex_toolkit::ComboBoxText>()
                .and_then(|c| c.get_active_text().ok().flatten())
        } else if [
            "color-status",
            "color-details",
            "panel-profile-status",
            "workspace-status",
            "session-action-status",
            "display-modes-status",
            "display-confirm-status",
            "settings-manager-status",
            "notification-settings-status",
            "power-settings-status",
            "power-settings-service",
            "notification-settings-service",
            "appearance-theme-status",
            "configuration-status",
            "accessibility-status",
            "default-applications-status",
            "default-applications-current",
            "scaling-compatibility",
        ]
        .contains(&w.get_name().as_ref())
        {
            widget.downcast_ref::<Label>().map(Label::text)
        } else {
            None
        };
        let event_window = widget.downcast_ref::<Button>().and_then(Button::get_event_window).map(|window| serde_json::json!({"id":window.native_window().id(),"scale":[window.get_scale_factor().numerator(),window.get_scale_factor().denominator()]}));
        let mut state = serde_json::json!({"name":w.get_name().to_string(),"bounds":[x,y,b.width,b.height],"visible":w.is_visible(),"sensitive":w.is_sensitive(),"text":text,"event_window":event_window,"access":dialog_accessibility(&widget)});
        if w.get_name().starts_with("finder-") {
            state["tooltip"] = serde_json::json!(w.get_tooltip_text());
            if let Some(b) = widget.downcast_ref::<Button>() {
                state["icon"] = serde_json::json!(b.image().map(|i| i.pixel_size()));
            }
        }
        if w.get_name().as_ref() == "finder-grid"
            && let Some(grid) = widget.downcast_ref::<crate::IconView>()
            && let Ok(layout) = grid.allocation()
        {
            if let Some(model) = grid.get_model() {
                state["titles"] = serde_json::json!(
                    layout
                        .items
                        .iter()
                        .take(MAX_DIALOG_STATUS_WIDGETS)
                        .filter_map(|item| match model.get_value(&item.iter, 0) {
                            Ok(crate::ColumnValue::String(s)) => s,
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                );
            }
            state["cells"] = serde_json::json!(
                layout
                    .items
                    .iter()
                    .take(MAX_DIALOG_STATUS_WIDGETS)
                    .map(|item| [
                        item.background.x(),
                        item.background.y(),
                        item.background.width() as i64,
                        item.background.height() as i64
                    ])
                    .collect::<Vec<_>>()
            );
            state["selection"] = serde_json::json!(
                grid.get_selected_items()
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|p| p.indices().first().copied())
                    .collect::<Vec<_>>()
            );
        }
        if (w.get_name().starts_with("finder-category-")
            || w.get_name().starts_with("finder-result-"))
            && let Some(row) = widget.downcast_ref::<crate::ListBoxRow>()
            && let Some(content) = row.child()
            && let Ok(children) = content.all_children()
        {
            state["access"]["selected"] = serde_json::json!(row.is_selected());
            state["host_window"] =
                serde_json::json!(w.get_window().map(|win| win.native_window().id()));
            for child in children {
                if let Some(label) = child.downcast_ref::<Label>() {
                    state["text"] = serde_json::json!(label.text());
                }
                if let Some(image) = child.downcast_ref::<crate::Image>() {
                    state["icon"] = serde_json::json!(image.pixel_size());
                }
            }
        }
        if w.get_name().as_ref() == "run-command" {
            state["popup"] =
                serde_json::json!(crate::session_host::launcher::completion::popup_id(&w));
        }
        widgets.push(state);
        // Buttons already report their label and icon. Keep their internal
        // presentation widgets out of the bounded dialog inventory.
        if w.get_name().starts_with("finder-")
            && widget.downcast_ref::<crate::ListBoxRow>().is_some()
        {
            continue;
        }
        if (file_browser || w.get_name().starts_with("finder-"))
            && widget.downcast_ref::<Button>().is_some()
        {
            continue;
        }
        if let Ok(children) = widget.all_children() {
            pending.extend(children);
        }
    }
    let focus_owner = window.get_focus().and_then(|focus| {
        let mut current = Some(focus.widget_state());
        for _ in 0..MAX_DIALOG_STATUS_WIDGETS {
            let widget = current?;
            if let Some(name) = widget.name() {
                return Some(name.to_string());
            }
            current = widget.container_parent();
        }
        None
    });
    let mut status = serde_json::json!({"title":window.title().map(|s|s.to_string()),"id":window.widget().get_window().map(|w|w.native_window().id()),"scale":window.widget().get_window().map(|w|serde_json::json!({"numerator":w.get_scale_factor().numerator(),"denominator":w.get_scale_factor().denominator()})),"focus":window.get_focus().map(|w|w.widget_state().get_name().to_string()),"focus_owner":focus_owner,"widgets":widgets});
    if file_browser && let Some(targets) = super::thunar::browser_targets(window) {
        status["controls"] = targets;
    }
    status
}

// HexTk 0.6's Vulkan image atlas is 2048² including padding and is
// shared by every image in the pass. Large wallpaper/glass images can
// exceed it or leave no room for the icons. GL uses individual textures.
pub(crate) fn prefer_large_image_renderer(window: &Window, width: u32, height: u32) {
    use crate::gpu::{GpuPreference, gpu_preference};
    // A popup can submit both a full glass layer and a full group for
    // its child widgets. Leave room for glyphs, controls and aligned rows.
    let large = width.max(height) > 1800 || (width > 1023 && height > 900);
    if large && gpu_preference() == GpuPreference::Auto {
        static BACKEND: std::sync::OnceLock<GpuPreference> = std::sync::OnceLock::new();
        let backend = BACKEND.get_or_init(|| {
            if crate::gpu::probe_gpu(GpuPreference::OpenGl).is_some_and(|info| info.hardware) {
                GpuPreference::OpenGl
            } else {
                GpuPreference::Cpu
            }
        });
        window.set_gpu_preference(Some(*backend));
    }
}

fn presentation_device(window: &crate::gdk_window::GdkWindow) -> Option<serde_json::Value> {
    window.gpu_device_info().map(|info| serde_json::json!({
        "backend": format!("{:?}", info.backend),
        "device": info.name,
        "hardware": info.hardware,
    }))
}

fn report_window_errors(window: &Window) -> Result<()> {
    if let Some(error) = window.take_native_error() {
        eprintln!("native desktop window: {error}");
    }
    let mut widgets = vec![OwnedWidget::new(window.clone())];
    while let Some(widget) = widgets.pop() {
        if let Some(error) = widget.widget_state().take_native_draw_error() {
            eprintln!("native desktop draw: {error}");
        }
        if let Some(error) = widget.widget_state().take_frame_class_error() {
            eprintln!("native desktop layout/draw: {error}");
        }
        if let Some(error) = widget.widget_state().take_frame_error() {
            eprintln!("native desktop frame: {error}");
        }
        if let Ok(children) = widget.all_children() {
            widgets.extend(children);
        }
    }
    Ok(())
}

fn task_active(task: &hex_toolkit::desktop_shell::DesktopTask, snapshot: &DesktopSnapshot) -> bool {
    snapshot.active == Some(task.window) && !task.minimized && !snapshot.showing_desktop
}

pub(super) fn clear(parent: &WidgetBox) -> Result<()> {
    for child in OwnedWidget::new(parent.clone()).children()? {
        child.widget_state().destroy();
    }
    Ok(())
}

// A horizontal gradient repeats the same row for the entire dock. Merge
// equal columns into opaque fills once per width so exposes reuse cached
// spans without per-pixel float work. The viewport paints user-selected CSS
// backgrounds over this.
fn panel_gradient(scroll: &hex_toolkit::ScrolledWindow, tasks: bool) -> Result<()> {
    use hex_toolkit::geometry::PixelRect;
    use hex_toolkit::surface::RgbaPixel;
    let Some(viewport) = scroll.viewport() else { return Ok(()) };
    let theme = hex_toolkit::panel_navigation::verano::current();
    let cached: RefCell<Option<((i32, u64), Vec<(i32, i32, RgbaPixel)>)>> = RefCell::new(None);
    viewport.widget().connect_draw(move |draw| {
        let a = draw.widget.allocation();
        if a.width <= 0 || a.height <= 0 {
            return false;
        }
        let Ok(bounds) = PixelRect::new(
            i64::from(a.x),
            i64::from(a.y),
            a.width as u32,
            a.height as u32,
        ) else {
            return false;
        };
        let Some(visible) = bounds.intersection(draw.context.clip) else {
            return false;
        };
        let x0 = (visible.x() - i64::from(a.x)).clamp(0, i64::from(a.width)) as i32;
        let x1 = (visible.right() - i64::from(a.x)).clamp(0, i64::from(a.width)) as i32;
        if x1 <= x0 {
            return false;
        }
        let Ok(mut cache) = cached.try_borrow_mut() else {
            return false;
        };
        let span_key = (a.width, hex_toolkit::effects::effect_generation());
        let rebuild = cache.as_ref().is_none_or(|(prev, _)| *prev != span_key);
        if rebuild {
            let mut runs = Vec::new();
            let mut start = 0;
            let mut color = theme.panel_color(0.0, tasks);
            for x in 1..=a.width {
                let next = theme.panel_color(x as f32 / a.width as f32, tasks);
                if next != color || x == a.width {
                    runs.push((start, x, color));
                    color = next;
                    start = x;
                }
            }
            *cache = Some((span_key, runs));
        }
        if let Some((_, runs)) = cache.as_ref() {
            for &(run_start, run_end, color) in runs {
                if run_end <= x0 {
                    continue;
                }
                if run_start >= x1 {
                    break;
                }
                let start = run_start.max(x0);
                let end = run_end.min(x1);
                if let Ok(rect) = PixelRect::new(
                    i64::from(a.x + start),
                    visible.y(),
                    (end - start) as u32,
                    visible.height(),
                ) {
                    let _ = draw.context.fill(rect, color);
                }
            }
        }
        false
    })?;
    Ok(())
}

impl App {
    /// The Start menu and the calendar see presses outside this program only. A press on the bar
    /// closes them as well, except on their own button, which does so itself.
    fn watch_panel_presses(
        self: &Rc<Self>,
        panel: &Window,
        key: &str,
    ) -> Result<hex_toolkit::GestureMultiPress> {
        let gesture = hex_toolkit::GestureMultiPress::new(&panel.widget())?;
        gesture.gesture().set_button(0);
        gesture
            .controller()
            .set_propagation_phase(hex_toolkit::PropagationPhase::Capture)?;
        let (weak, key) = (Rc::downgrade(self), key.to_owned());
        let main_loop = self.session_application.main_loop();
        gesture.connect_pressed(move |press| {
            let (weak, key, at) = (weak.clone(), key.clone(), press.position);
            // The pressed button loses its click when a menu closes in the same event.
            let _ = main_loop.timeout_add(1, move || {
                if let Some(app) = weak.upgrade() {
                    app.close_menus_beside(&key, at);
                }
                false
            });
        });
        Ok(gesture)
    }

    /// Close the menus whose button on the panel `key` is not at `point`.
    fn close_menus_beside(&self, key: &str, point: hex_toolkit::gdk_event::GdkEventPoint) {
        let (menus, centers, mixers, arrows) = {
            let Ok(surfaces) = self.surfaces.try_borrow() else {
                return;
            };
            let menus: Vec<_> = surfaces
                .iter()
                .filter(|(home, surface)| {
                    *home != key || !surface.pressed_on(&surface.application_button, point)
                })
                .map(|(_, surface)| surface.applications_view.start_menu.clone())
                .collect();
            let centers: Vec<_> = surfaces
                .iter()
                .flat_map(|(home, surface)| {
                    surface.indicators.values().map(move |i| (home, surface, i))
                })
                .filter(|(home, surface, i)| {
                    *home != key || !surface.pressed_on(&i.button.widget(), point)
                })
                .filter(|(.., indicator)| indicator.is_open())
                .map(|(.., indicator)| indicator.clone())
                .collect();
            let mixers: Vec<_> = surfaces
                .iter()
                .flat_map(|(home, surface)| {
                    surface.mixers.values().map(move |m| (home, surface, m))
                })
                .filter(|(home, surface, mixer)| {
                    *home != key || !surface.pressed_on(&mixer.button.widget(), point)
                })
                .filter(|(.., mixer)| mixer.is_open())
                .map(|(.., mixer)| mixer.clone())
                .collect();
            let arrows: Vec<_> = surfaces
                .iter()
                .flat_map(|(home, surface)| {
                    let arrows = surface.tray_view.open_arrows();
                    arrows.map(move |arrow| (home, surface, arrow))
                })
                .filter(|(home, surface, arrow)| {
                    *home != key || !surface.pressed_on(&arrow.button.widget(), point)
                })
                .map(|(.., arrow)| arrow.clone())
                .collect();
            (menus, centers, mixers, arrows)
        };
        for menu in menus {
            menu.close();
        }
        for center in centers {
            center.close(self);
        }
        for mixer in mixers {
            mixer.close();
        }
        for arrow in arrows {
            arrow.close();
        }
        self.close_calendars(|id| {
            self.surfaces
                .try_borrow()
                .ok()
                .and_then(|surfaces| {
                    surfaces.get(key).map(|surface| {
                        surface
                            .plugin_buttons
                            .get(&id)
                            .is_some_and(|button| surface.pressed_on(&button.widget(), point))
                    })
                })
                .unwrap_or(false)
        });
    }
}

/// The panel holds the keyboard while a popup of it is open. Return it to the same window after.
fn return_focus(app: &App, panel: &Window) -> Result<()> {
    use hex_toolkit::widget::WidgetEventKind;
    const CHECK_MS: u64 = 20;
    const CHECKS: u32 = 8;
    // None while a popup is open, so that its predecessor's checks end.
    let closed = Rc::new(Cell::new(None));
    let window = Rc::new(Cell::new(None));
    let (backend, opened, before) = (app.backend.clone(), closed.clone(), window.clone());
    panel
        .widget()
        .connect_specific_event(WidgetEventKind::FocusIn, move |_| {
            // Still set when this popup follows another one at once.
            if opened.take().is_none() || before.get().is_none() {
                before.set(backend.focused_window().unwrap_or(None));
            }
            false
        })?;
    let backend = app.backend.clone();
    let main_loop = app.session_application.main_loop();
    panel
        .widget()
        .connect_specific_event(WidgetEventKind::FocusOut, move |_| {
            closed.set(window.get());
            let (backend, closed, window) = (backend.clone(), closed.clone(), window.clone());
            let mut checks = 0;
            let _ = main_loop.timeout_add(CHECK_MS, move || {
                let Some(id) = closed.get() else {
                    return false;
                };
                checks += 1;
                if checks < CHECKS && !backend.return_focus(id).unwrap_or(true) {
                    return true;
                }
                closed.set(None);
                window.set(None);
                false
            });
            false
        })?;
    Ok(())
}

fn surface(
    app: &App,
    title: &str,
    root: &WidgetBox,
    hint: GdkWindowTypeHint,
    monitor: &GdkMonitorSnapshot,
    scrollable: bool,
) -> Result<Window> {
    let height = app.panel_height_for(&monitor.plug_name);
    let window = Window::with_environment(&app.runtime.window_environment())?;
    window.set_title(Some(title))?;
    window.request_decorated(false)?;
    window.set_default_size(1, 1);
    if hint == GdkWindowTypeHint::Dock {
        window.set_accept_focus(false);
        if app.display.is_wayland() {
            return_focus(app, &window)?;
        }
    }
    if hint == GdkWindowTypeHint::Desktop {
        window.widget().get_style_context()?.add_class("hextk-desktop")?;
        window.set_child(Some(&OwnedWidget::new(root.clone())))?;
        root.widget().show_all()?;
    } else if scrollable {
        let viewport = hex_toolkit::ScrolledWindow::new()?;
        configure_panel_scroll(&viewport)?;
        viewport.set_child(Some(OwnedWidget::new(root.clone())))?;
        panel_gradient(&viewport, false)?;
        viewport.widget().get_style_context()?.add_class("hextk-panel")?;
        window.set_child(Some(&OwnedWidget::new(viewport.clone())))?;
        viewport.widget().show_all()?;
    } else {
        window.set_child(Some(&OwnedWidget::new(root.clone())))?;
        root.widget().show_all()?;
    }
    window.widget().realize()?;
    let native = window
        .widget()
        .get_window()
        .ok_or("desktop surface realization failed")?;
    let context = app.runtime.context();
    context.wait_future(native.set_type_hint(hint), NATIVE_TIMEOUT)??;
    context.wait_future(native.set_skip_taskbar_hint(true), NATIVE_TIMEOUT)??;
    context.wait_future(
        native.set_accept_focus(hint != GdkWindowTypeHint::Dock),
        NATIVE_TIMEOUT,
    )??;
    if hint == GdkWindowTypeHint::Dock {
        context.wait_future(native.set_focus_on_map(false), NATIVE_TIMEOUT)??;
    }
    context.wait_future(native.stick(), NATIVE_TIMEOUT)??;
    native.set_scale_factor(monitor.scale)?;
    let height = if hint == GdkWindowTypeHint::Dock {
        u32::try_from(monitor.scale.snap_edge(i64::from(height))?)?
    } else {
        monitor.native_bounds.height()
    };
    let adapter = window
        .native_adapter()
        .ok_or("desktop surface has no native owner")?;
    context.wait_future(
        adapter.set_physical_bounds(Some(hex_toolkit::geometry::PixelRect::new(
            monitor.native_bounds.x(),
            monitor.native_bounds.y(),
            monitor.native_bounds.width(),
            height,
        )?)),
        NATIVE_TIMEOUT,
    )??;
    // Map only after placement, contents and initial visibility are known.
    if let Some(error) = window.take_native_error() {
        return Err(error.into());
    }
    Ok(window)
}

fn configure_panel_scroll(scroll: &hex_toolkit::ScrolledWindow) -> Result<()> {
    use hex_toolkit::scrolled_window::{ScrolledWindowPolicies, ScrolledWindowPolicy};
    scroll.set_min_content_width(1);
    scroll.set_min_content_height(1);
    scroll.set_policies(ScrolledWindowPolicies {
        horizontal: ScrolledWindowPolicy::External,
        vertical: ScrolledWindowPolicy::External,
    })?;
    Ok(())
}

fn app_no_surfaces(role: &str) -> bool {
    role == "notifications"
}

fn dialog_accessibility(widget: &OwnedWidget) -> serde_json::Value {
    let state = widget.widget_state();
    let a = state.peek_accessible();
    serde_json::json!({"role":a.as_ref().map(|a|a.get_role().0),"selected":state.get_state_flags().contains(crate::widget::WidgetStateFlags::SELECTED),"focusable":state.can_focus(),"focused":state.is_focus(),"accessible_name":a.as_ref().and_then(|a|a.get_name()),"description":a.as_ref().and_then(|a|a.get_description())})
}

// Keep the main-loop heartbeat for shutdown, RPCs and job completions.
// A heartbeat alone is not a reason to query every client and rebuild the dock.
pub(super) struct IdleRefresh {
    config: Option<crate::file_watch::FileWatch>,
    tray: crate::panel_tray::TraySnapshot,
    clock: i64,
    last: std::time::Instant,
    retry: bool,
}
impl IdleRefresh {
    fn watch(app: &App) -> Option<crate::file_watch::FileWatch> {
        let mut watch = crate::file_watch::FileWatch::new()?;
        // The scale publisher closes its advisory lock files once a second.
        // Only committed preferences should invalidate a surface.
        watch.add(&app.config, false)?;
        for extension in ["desktop.json", "appearance-extra.json", "bridge.json"] {
            watch.add(&app.config.with_extension(extension), false)?;
        }
        if app.role == "panel" {
            for extension in [
                "panel.json",
                "panel-customization.json",
                "extensions.json",
                "start.json",
            ] {
                watch.add(&app.config.with_extension(extension), false)?;
            }
        }
        Some(watch)
    }
    pub(super) fn new(app: &App) -> Self {
        Self {
            config: Self::watch(app),
            tray: Default::default(),
            clock: 0,
            last: std::time::Instant::now(),
            retry: false,
        }
    }
    pub(super) fn record_result(&mut self, ok: bool) {
        self.retry = !ok;
    }
    pub(super) fn due(&mut self, app: &Rc<App>) -> bool {
        if app.busy.get() {
            return false;
        }
        if !matches!(app.role, "panel" | "notifications") || app.status_file.is_some() {
            return true;
        }
        let config_changed = self.config.as_ref().is_none_or(|w| w.changed());
        if config_changed {
            self.config = Self::watch(app);
        }
        let mut dirty = self.retry
            || config_changed
            || app.output_watch.borrow_mut().is_due();
        self.retry = false;
        if app.role == "notifications" {
            return dirty;
        }
        dirty |= app
            .shell_watch
            .borrow_mut()
            .as_mut()
            .is_none_or(|watch| watch.changed());
        dirty |= app.task_layout_changed.replace(false);
        let tray = app.tray.borrow().snapshot();
        dirty |= self.tray != tray;
        self.tray = tray;
        let now = hex_toolkit::local_time::unix_now();
        let mut clocks = Vec::new();
        let Ok(surfaces) = app.surfaces.try_borrow() else {
            return false;
        };
        for surface in surfaces.values() {
            if surface.applications_view.start_animating() {
                return false;
            }
            // A clock tick is local to the button. It must not invalidate
            // preferences, the application list or the task snapshot.
            if self.clock != now {
                for view in &surface.plugin_views {
                    if let hex_toolkit::panel_plugins::PluginSettings::Clock(clock) = &view.settings
                        && (self.clock / 60 != now / 60 || clock.displays_seconds())
                        && let Some(button) = surface.plugin_buttons.get(&view.id)
                    {
                        clocks.push((button.clone(), clock.clone()));
                    }
                }
            }
            dirty |= surface.application_menu.widget().get_mapped()
                || surface.applications_view.classic_menu_open()
                || surface.tray_view.menu_open()
                || surface.task_view.late_icons.due()
                || surface.power.as_ref().is_some_and(|power| power.opened())
                || surface.indicators.values().any(|i| i.stirred())
                || surface.mixers.values().any(|mixer| mixer.stirred())
                || surface.hidden_since.is_some()
                || surface.manual_hide.get()
                || app
                    .panel_items
                    .borrow()
                    .for_panel(&surface.panel_key)
                    .is_some_and(|p| {
                        p.visibility.mode
                            != hex_toolkit::desktop_panel::visibility::AutohideMode::Never
                    });
        }
        drop(surfaces);
        self.clock = now;
        for (button, clock) in clocks {
            app.report(app.paint_clock(&button, &clock));
        }
        // Non-X11 extensions can publish without a window property change.
        dirty |= self.last.elapsed() >= Duration::from_secs(15) || app.pending_jobs.get() > 0;
        if dirty {
            self.last = std::time::Instant::now();
        }
        dirty
    }
}
