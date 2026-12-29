//! Module: hexface.apps.tray
//! Purpose: Present XEmbed sockets and StatusNotifier icons, actions and DBusMenu popups.
//! Created: 2026-12-07
//! Architecture: Application services own selection/bus leases. Stable panel roots own SDK
//! widgets; retained sockets rescue foreign clients before host or output retirement.

use super::*;
use hex_toolkit::legacy_tray::LegacyTray;
use hex_toolkit::panel_plugins::{PluginSettings, TraySettings};
use hex_toolkit::panel_tray::{
    ItemKey, MenuEntry, NotifierItem, Pixmap, StatusNotifierHost, TrayAction, TraySnapshot,
};
use hex_toolkit::surface::RgbaPixel;
use hex_toolkit::widget::{WidgetEventKind, WidgetState};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "tray_arrow.rs"]
mod tray_arrow;

const MENU_TIMEOUT: Duration = Duration::from_secs(3);
const SCROLL_STEP: i32 = 120;
const SECONDARY: u32 = 3;
const MIDDLE: u32 = 2;
const MAX_STATUS_TEXT: usize = 256;
/// The colour of the other icons in the panel, for icons that are too pale for it.
const PALE_INK: RgbaPixel = RgbaPixel::new(0x17, 0x24, 0x3c, 255);

#[derive(Default)]
pub(in super::super) struct TrayHost {
    notifier: Option<StatusNotifierHost>,
    legacy: Option<Rc<RefCell<LegacyTray>>>,
    primary: Option<u64>,
    error: Option<String>,
}
impl TrayHost {
    pub(in super::super) fn snapshot(&self) -> TraySnapshot {
        self.notifier
            .as_ref()
            .map(StatusNotifierHost::snapshot)
            .unwrap_or_default()
    }
}
struct PendingMenu {
    key: ItemKey,
    widget: WidgetState,
    generation: u64,
    /// Whether the menu was asked for, not only the program. Some have nothing but a menu.
    asked: bool,
    deadline: Instant,
}
#[derive(Default)]
pub(super) struct TrayView {
    roots: BTreeMap<u64, WidgetBox>,
    arrows: BTreeMap<u64, Rc<tray_arrow::Arrow>>,
    sockets: BTreeMap<u32, hex_toolkit::xembed::Socket>,
    manager: Option<Rc<RefCell<LegacyTray>>>,
    pending: Rc<RefCell<Option<PendingMenu>>>,
    menus: Vec<Menu>,
    scale: Option<(u32, u32)>,
}
impl TrayView {
    pub(super) fn root(&mut self, id: u64) -> Result<WidgetBox> {
        if let Some(root) = self.roots.get(&id) {
            OwnedWidget::new(root.clone()).remove_from_parent()?;
            return Ok(root.clone());
        }
        let root = WidgetBox::new(BoxOrientation::Horizontal, 0);
        root.widget()
            .set_name(Some(&format!("plugin-systray-{id}")))?;
        self.roots.insert(id, root.clone());
        Ok(root)
    }
    pub(super) fn detach_roots(&mut self) -> Result<()> {
        // Detaching can unrealize native sockets, so rescue foreign children first.
        self.retire();
        for socket in self.sockets.values() {
            socket.widget().destroy();
        }
        self.sockets.clear();
        for root in self.roots.values() {
            OwnedWidget::new(root.clone()).remove_from_parent()?;
        }
        Ok(())
    }
    /// The arrows whose icons are shown.
    pub(super) fn open_arrows(&self) -> impl Iterator<Item = &Rc<tray_arrow::Arrow>> {
        self.arrows.values().filter(|arrow| arrow.is_open())
    }
    pub(super) fn menu_open(&self) -> bool {
        self.menus.iter().any(|m| m.widget().get_mapped())
    }
    pub(super) fn menus(&self) -> Vec<Menu> {
        self.menus.clone()
    }
    pub(super) fn retire(&self) {
        if let Some(manager) = &self.manager {
            for (id, socket) in &self.sockets {
                if socket.get_plug_window().is_some() {
                    if let Ok(host) = socket.get_id() {
                        manager.borrow_mut().rescue_from(*id, host);
                    }
                }
            }
        }
    }
    pub(super) fn status(&self, window: Option<&Window>) -> serde_json::Value {
        serde_json::json!({"legacy":self.sockets.iter().map(|(id,s)|serde_json::json!({"window":id,"socket":s.get_id().ok(),"embedded":s.get_plug_window().is_some()})).collect::<Vec<_>>(),
            "arrows":self.arrows.iter().map(|(id,arrow)|{let w=arrow.button.widget();let b=w.allocation();let(x,y)=window.and_then(|p|w.translate_coordinates(&p.widget(),0,0).ok().flatten()).unwrap_or((b.x,b.y));serde_json::json!({"plugin":id,"visible":w.is_visible(),"open":arrow.is_open(),"bounds":[x,y,b.width,b.height]})}).collect::<Vec<_>>(),
            "items":self.arrows.values().flat_map(|arrow|arrow.status()).collect::<Vec<_>>(),"menu_selected":self.menus.iter().filter_map(|m|m.shell().get_selected_item().and_then(|i|i.get_label().ok().flatten())).last(),"menu_open":self.menu_open()})
    }
}
impl Drop for TrayView {
    fn drop(&mut self) {
        self.retire();
    }
}

impl App {
    pub(in super::super) fn refresh_tray_host(
        self: &Rc<Self>,
        bindings: &[(String, GdkMonitorSnapshot)],
    ) -> Result<()> {
        let records = self.extensions.borrow().registry.instances.clone();
        let custom = self.customization.borrow().store.clone();
        let trays = records
            .iter()
            .filter_map(|item| {
                let PluginSettings::Tray(settings) = &item.settings else {
                    return None;
                };
                let (_, monitor) = bindings.iter().find(|(home, _)| home == &item.output)?;
                if custom.panels.get(&item.output).is_some_and(|p| {
                    p.items.iter().any(|i| {
                        i.id == hex_toolkit::panel_customization::PanelItemId::Plugin(item.id)
                            && !i.enabled
                    })
                }) {
                    return None;
                }
                Some((item.id, &item.output, settings, monitor))
            })
            .collect::<Vec<_>>();
        let mut host = self.tray.borrow_mut();
        if trays.iter().any(|(_, _, s, _)| s.notifier) {
            if host.notifier.is_none() {
                host.notifier = Some(StatusNotifierHost::connect(None)?);
            }
        } else {
            host.notifier = None;
        }
        let primary = (!self.display.is_wayland())
            .then(|| {
                trays
                    .iter()
                    .filter(|(_, _, s, _)| s.legacy)
                    .min_by_key(|(id, _, _, _)| *id)
            })
            .flatten();
        if let Some((id, home, settings, monitor)) = primary {
            if host.legacy.is_none() {
                match LegacyTray::connect(&self.display.get_name()) {
                    Ok(legacy) => host.legacy = Some(Rc::new(RefCell::new(legacy))),
                    Err(error) => host.error = Some(error.to_string()),
                }
            }
            if host.primary != Some(*id) {
                if let Some(manager) = &host.legacy {
                    let ids = manager.borrow().icons.keys().copied().collect::<Vec<_>>();
                    for window in ids {
                        manager.borrow_mut().rescue(window);
                    }
                }
                host.primary = Some(*id);
            }
            if let Some(manager) = host.legacy.clone() {
                let size = tray_edge(self, home, settings);
                let physical = monitor.scale.snap_edge(i64::from(size))?.max(1) as u32;
                let mut manager = manager.borrow_mut();
                manager.configure(!self.panel_layout_for(home).mode.horizontal(), physical)?;
                if let Err(error) = manager.poll() {
                    host.error = Some(error.to_string());
                }
            }
        } else {
            host.primary = None;
            host.legacy = None;
        }
        Ok(())
    }
    pub(in super::super) fn tray_status(&self) -> serde_json::Value {
        let host = self.tray.borrow();
        let snapshot = host.snapshot();
        serde_json::json!({"connected":snapshot.connected,"owns_watcher":snapshot.owns_watcher,"watcher_owner":snapshot.watcher_owner,"generation":snapshot.generation,"error":snapshot.error.or(host.error.clone()),"legacy_owner":host.legacy.as_ref().map(|m|m.borrow().owned()),"legacy_manager":host.legacy.as_ref().map(|m|m.borrow().owner_window()),"legacy_error":host.legacy.as_ref().and_then(|m|m.borrow().error.clone()),"primary_plugin":host.primary})
    }
    fn tray_action(&self, key: ItemKey, action: TrayAction) -> Result<()> {
        if let Some(host) = &self.tray.borrow().notifier {
            host.action(key, action)?;
        }
        Ok(())
    }
}

impl OutputSurfaces {
    pub(super) fn prepare_tray_retirement(&self, app: &App) {
        let primary = app.tray.borrow().primary;
        if primary.is_none_or(|id| !self.tray_view.roots.contains_key(&id)) {
            self.tray_view.retire();
        }
    }
    pub(super) fn refresh_tray(&mut self, app: &Rc<App>) -> Result<()> {
        let records = app
            .extensions
            .borrow()
            .registry
            .instances
            .iter()
            .filter_map(|i| {
                if i.output == self.panel_key {
                    if let PluginSettings::Tray(s) = &i.settings {
                        Some((i.id, s.clone()))
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
            .collect::<BTreeMap<_, _>>();
        let (snapshot, manager, primary) = {
            let host = app.tray.borrow();
            (host.snapshot(), host.legacy.clone(), host.primary)
        };
        let view = &mut self.tray_view;
        let live = records.keys().copied().collect::<BTreeSet<_>>();
        let density = self.placement.as_ref().map(|p| p.scale).unwrap_or_default();
        let scale = self
            .placement
            .as_ref()
            .map(|p| (p.scale.numerator(), p.scale.denominator()));
        if view.scale != scale {
            view.retire();
            for socket in view.sockets.values() {
                socket.widget().destroy();
            }
            view.sockets.clear();
            view.scale = scale;
        }
        let legacy_root = primary
            .filter(|id| live.contains(id))
            .and_then(|id| view.roots.get(&id).cloned());
        if legacy_root.is_none() {
            view.retire();
            for socket in view.sockets.values() {
                socket.widget().destroy();
            }
            view.sockets.clear();
        }
        view.manager = manager.clone();
        view.roots.retain(|id, root| {
            if live.contains(id) {
                true
            } else {
                root.widget().destroy();
                false
            }
        });
        view.arrows.retain(|id, arrow| {
            let keep = records.get(id).is_some_and(|s| s.notifier);
            if !keep {
                arrow.button.widget().destroy();
            }
            keep
        });
        for (id, settings) in &records {
            let Some(root) = view.roots.get(id) else {
                continue;
            };
            let orientation = if self.layout.as_ref().is_none_or(|l| l.mode.horizontal()) {
                BoxOrientation::Horizontal
            } else {
                BoxOrientation::Vertical
            };
            if root.orientation() != orientation {
                root.set_orientation(orientation)?;
            }
            if settings.notifier {
                let known = view.arrows.get(id).cloned();
                let arrow = match known {
                    Some(arrow) => arrow,
                    None => {
                        let arrow = tray_arrow::Arrow::new(app, *id, &view.pending)?;
                        add(root, OwnedWidget::new(arrow.button.clone()), false)?;
                        view.arrows.insert(*id, arrow.clone());
                        arrow
                    }
                };
                let shown = snapshot.items.iter().any(NotifierItem::shown);
                let height = app.panel_height_for(&self.panel_key);
                let size = app.panel_layout_for(&self.panel_key).effective_icon_size(height);
                let at = self.layout.as_ref().map_or(PanelEdge::Bottom, |layout| layout.edge);
                arrow.icon.set(settings.icon_size);
                arrow.refresh(shown, density, size.clamp(8, 128) as u32, at)?;
            }
        }
        if let (Some(root), Some(manager), Some(id)) = (legacy_root, manager, primary) {
            let icons = manager.borrow().icons.clone();
            let stale = view
                .sockets
                .keys()
                .filter(|id| !icons.contains_key(id))
                .copied()
                .collect::<Vec<_>>();
            for window in stale {
                if let Some(socket) = view.sockets.remove(&window) {
                    socket.widget().destroy();
                }
            }
            let edge = tray_edge(app, &self.panel_key, &records[&id]);
            for (window, icon) in icons {
                if !view.sockets.contains_key(&window) {
                    let socket = hex_toolkit::xembed::Socket::new();
                    socket
                        .widget()
                        .set_name(Some(&format!("tray-xembed-{window}")))?;
                    socket.connect_plug_removed(false, |_| true);
                    add(&root, OwnedWidget::new(socket.clone()), false)?;
                    view.sockets.insert(window, socket);
                }
                let socket = &view.sockets[&window];
                let widget = socket.widget();
                let request = widget.layout_properties().size_request();
                if request.width() != Some(edge) || request.height() != Some(edge) {
                    widget.set_size_request(edge as i32, edge as i32);
                }
                let tip = icon
                    .balloon
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&icon.name);
                if widget.get_tooltip_text().as_deref() != Some(tip) {
                    widget.set_tooltip_text(Some(tip))?;
                }
                if socket.get_plug_window().is_none() {
                    if let Err(error) = socket.add_id(window) {
                        app.tray.borrow_mut().error = Some(error.to_string());
                    }
                }
            }
        }
        if !view.menu_open() {
            let pending = view.pending.borrow_mut().take();
            if let Some(pending) = pending {
                if pending.deadline > Instant::now() && !pending.widget.is_destroyed() {
                    if let Some(item) = snapshot.items.iter().find(|i| {
                        i.key == pending.key
                            && i.menu_generation > pending.generation
                            && (pending.asked || i.menu_only)
                    })
                    {
                        if let Some(layout) = &item.menu {
                            let mut menus = Vec::new();
                            let menu = notifier_menu(app, &item.key, layout, &mut menus)?;
                            menu.attach_to_widget(&pending.widget, None)?;
                            menu.widget().show_all()?;
                            menu.popup_at_widget(
                                &pending.widget,
                                hex_toolkit::gdk_window::GdkGravity::SouthWest,
                                hex_toolkit::gdk_window::GdkGravity::NorthWest,
                            )?;
                            menus.push(menu);
                            view.menus = menus;
                        }
                    } else {
                        *view.pending.borrow_mut() = Some(pending);
                    }
                }
            }
        }
        Ok(())
    }
}
fn tray_edge(app: &App, home: &str, s: &TraySettings) -> u32 {
    if s.icon_size == 0 {
        panel_symbol_size(&app.panel_layout_for(home), app.panel_height_for(home), DEFAULT_ICON_SIZE)
            .clamp(8, 128)
    } else {
        s.icon_size
    }
}
fn paint_item(
    app: &App,
    button: &Button,
    item: &NotifierItem,
    edge: u32,
    scale: hex_toolkit::ScaleFactor,
) -> Result<()> {
    let physical = hex_toolkit::density_resources::physical_edge(edge, scale)?;
    let (name, pixmaps) = item.display_icon();
    let variant = |pixmaps: &[Pixmap], edge| {
        let sizes: Vec<_> = pixmaps.iter().map(|p| [p.width, p.height]).collect();
        let index = hex_toolkit::density_resources::raster_variant(&sizes, edge);
        index.map(|index| pixmap_surface(&pixmaps[index])).transpose()
    };
    let file = || {
        let file = item.icon_file()?;
        let asset = hex_toolkit::density_resources::file_asset(&file, edge, scale);
        Some(asset.ok()?.0.surface().clone())
    };
    let themed = || {
        let icons = app.runtime.window_environment().icon_theme();
        let load = |name| {
            let icon = icons.load_icon_for_scale(name, physical, 1, Default::default());
            icon.map(|pixels| pixels.surface().clone())
        };
        load(name).or_else(|_| load("image-missing"))
    };
    let base = match variant(pixmaps, physical)?.or_else(file) {
        Some(base) => base,
        None => themed()?,
    };
    let base = hex_toolkit::density_resources::inked(&base, PALE_INK).unwrap_or(base);
    let overlay = variant(&item.overlay_pixmaps, (physical / 2).max(1))?;
    let surface =
        hex_toolkit::density_resources::compose_raster(&base, overlay.as_ref(), physical)?;
    let image = Image::new_from_scaled_pixels(
        Arc::new(hex_toolkit::image::ImagePixels::new(
            surface,
            hex_toolkit::color::RgbProfile::Srgb,
        )),
        hex_toolkit::geometry::PixelDimensions::new(edge, edge)?,
    )?;
    image.widget().show()?;
    if let Some(retired) = button.set_child(Some(&OwnedWidget::new(image)))? {
        retired.widget_state().destroy();
    }
    button
        .widget()
        .set_tooltip_text(Some(if item.tooltip.is_empty() {
            &item.title
        } else {
            &item.tooltip
        }))?;
    Ok(())
}
fn pixmap_surface(pixmap: &Pixmap) -> Result<hex_toolkit::surface::CpuSurface> {
    use hex_toolkit::surface::CpuSurface;
    let mut surface = CpuSurface::new(
        hex_toolkit::geometry::PixelDimensions::new(pixmap.width, pixmap.height)?,
        RgbaPixel::new(0, 0, 0, 0),
    )?;
    for (y, row) in pixmap
        .argb
        .chunks_exact(pixmap.width as usize * 4)
        .enumerate()
    {
        for (x, pixel) in row.chunks_exact(4).enumerate() {
            surface.set_pixel(
                x as u32,
                y as u32,
                RgbaPixel::new(pixel[1], pixel[2], pixel[3], pixel[0]),
            )?;
        }
    }
    Ok(surface)
}
fn notifier_menu(
    app: &Rc<App>,
    key: &ItemKey,
    layout: &MenuEntry,
    menus: &mut Vec<Menu>,
) -> Result<Menu> {
    let menu = Menu::new(&app.menus)?;
    for entry in layout.children.iter().filter(|e| e.visible) {
        let item = if entry.separator {
            hex_toolkit::menu::SeparatorMenuItem::new()?.menu_item()
        } else if let Some(active) = entry.toggle {
            let item = hex_toolkit::menu::CheckMenuItem::new_with_label(&entry.label)?;
            item.set_active(active)?;
            item.item().clone()
        } else {
            MenuItem::new_with_label(&entry.label)?
        };
        item.widget()
            .set_name(Some(&format!("tray-menu-{}", entry.id)))?;
        item.widget().set_sensitive(entry.enabled)?;
        if !entry.children.is_empty() {
            let child = notifier_menu(app, key, entry, menus)?;
            item.set_submenu(Some(&child))?;
            menus.push(child);
        } else if !entry.separator {
            let (weak, key, id) = (Rc::downgrade(app), key.clone(), entry.id);
            item.connect_activate(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.report(app.tray_action(key.clone(), TrayAction::MenuEvent(id, 0)));
                }
            });
        }
        menu.shell().append(&item)?;
    }
    menu.widget().show_all()?;
    Ok(menu)
}
