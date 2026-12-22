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
use hex_toolkit::widget::{WidgetEventKind, WidgetState};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MENU_TIMEOUT: Duration = Duration::from_secs(3);
const SCROLL_STEP: i32 = 120;
const SECONDARY: u32 = 3;
const MIDDLE: u32 = 2;
const MAX_STATUS_TEXT: usize = 256;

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
    deadline: Instant,
}
struct ItemButton {
    button: Button,
    item: NotifierItem,
    edge: u32,
    physical_edge: u32,
}
#[derive(Default)]
pub(super) struct TrayView {
    roots: BTreeMap<u64, WidgetBox>,
    buttons: BTreeMap<(u64, ItemKey), ItemButton>,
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
            "items":self.buttons.iter().map(|((plugin,key),view)|{let w=view.button.widget();let b=w.allocation();let(x,y)=window.and_then(|p|w.translate_coordinates(&p.widget(),0,0).ok().flatten()).unwrap_or((b.x,b.y));serde_json::json!({"plugin":plugin,"owner":key.owner,"path":key.path,"title":view.item.title.chars().take(MAX_STATUS_TEXT).collect::<String>(),"status":view.item.status,"bounds":[x,y,b.width,b.height]})}).collect::<Vec<_>>(),"menu_selected":self.menus.iter().filter_map(|m|m.shell().get_selected_item().and_then(|i|i.get_label().ok().flatten())).last(),"menu_open":self.menu_open()})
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
        view.buttons.retain(|(id, key), button| {
            let keep = records.get(id).is_some_and(|s| s.notifier)
                && snapshot
                    .items
                    .iter()
                    .any(|i| i.key == *key && i.status != "Passive");
            if !keep {
                button.button.widget().destroy();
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
            let edge = tray_edge(app, &self.panel_key, settings);
            if settings.notifier {
                for item in snapshot.items.iter().filter(|i| i.status != "Passive") {
                    let key = (*id, item.key.clone());
                    if !view.buttons.contains_key(&key) {
                        let button = Button::new("");
                        button.widget().set_name(Some(&format!(
                            "tray-notifier-{}-{}",
                            id,
                            view.buttons.len()
                        )))?;
                        let point = Rc::new(Cell::new((0, 0)));
                        let mouse = point.clone();
                        button.widget().connect_specific_event(
                            WidgetEventKind::ButtonPress,
                            move |e| {
                                if let Some(p) = e.event.get_root_coords() {
                                    mouse.set((p.x as i32, p.y as i32));
                                }
                                false
                            },
                        )?;
                        let (weak, action_key, point, menus) = (
                            Rc::downgrade(app),
                            item.key.clone(),
                            point.clone(),
                            view.pending.clone(),
                        );
                        let widget = button.widget();
                        widget.set_events(
                            widget
                                .get_events()
                                .union(hex_toolkit::gdk_event::GdkEventMask::SCROLL)
                                .union(hex_toolkit::gdk_event::GdkEventMask::SMOOTH_SCROLL),
                        )?;
                        let anchor = widget.clone();
                        let activate = move |context: bool, middle: bool| {
                            if let Some(app) = weak.upgrade() {
                                let fresh = app
                                    .tray
                                    .borrow()
                                    .snapshot()
                                    .items
                                    .into_iter()
                                    .find(|i| i.key == action_key);
                                if let Some(item) = fresh {
                                    let (x, y) = point.get();
                                    let menu = !middle && (context || item.item_is_menu);
                                    if menu && item.menu_path.is_some() {
                                        *menus.borrow_mut() = Some(PendingMenu {
                                            key: action_key.clone(),
                                            widget: anchor.clone(),
                                            generation: item.menu_generation,
                                            deadline: Instant::now() + MENU_TIMEOUT,
                                        });
                                        app.report(
                                            app.tray_action(action_key.clone(), TrayAction::Menu),
                                        );
                                    } else {
                                        app.report(app.tray_action(
                                            action_key.clone(),
                                            if middle {
                                                TrayAction::Secondary(x, y)
                                            } else if context {
                                                TrayAction::Context(x, y)
                                            } else {
                                                TrayAction::Activate(x, y)
                                            },
                                        ));
                                    }
                                }
                            }
                        };
                        let click = activate.clone();
                        button.connect_clicked(move |_| click(false, false))?;
                        widget.connect_specific_event(WidgetEventKind::ButtonPress, move |e| {
                            match e.event.get_button() {
                                Some(SECONDARY) => {
                                    activate(true, false);
                                    true
                                }
                                Some(MIDDLE) => {
                                    activate(false, true);
                                    true
                                }
                                _ => false,
                            }
                        })?;
                        let (weak, scroll_key) = (Rc::downgrade(app), item.key.clone());
                        widget.connect_specific_event(WidgetEventKind::Scroll, move |event| {
                            use hex_toolkit::gdk_event::GdkScrollDirection as D;
                            let delta = match event.event.get_scroll_direction() {
                                Some(D::Up) => Some((SCROLL_STEP, false)),
                                Some(D::Down) => Some((-SCROLL_STEP, false)),
                                Some(D::Left) => Some((SCROLL_STEP, true)),
                                Some(D::Right) => Some((-SCROLL_STEP, true)),
                                _ => event.event.get_scroll_deltas().map(|p| {
                                    if p.x.abs() > p.y.abs() {
                                        ((-p.x * f64::from(SCROLL_STEP)) as i32, true)
                                    } else {
                                        ((-p.y * f64::from(SCROLL_STEP)) as i32, false)
                                    }
                                }),
                            };
                            if let (Some(app), Some((delta, horizontal))) = (weak.upgrade(), delta)
                            {
                                app.report(app.tray_action(
                                    scroll_key.clone(),
                                    TrayAction::Scroll(delta, horizontal),
                                ));
                                true
                            } else {
                                false
                            }
                        })?;
                        add(root, OwnedWidget::new(button.clone()), false)?;
                        view.buttons.insert(
                            key.clone(),
                            ItemButton {
                                button,
                                item: item.clone(),
                                edge: 0,
                                physical_edge: 0,
                            },
                        );
                    }
                    let button = view.buttons.get_mut(&key).unwrap();
                    let physical = hex_toolkit::density_resources::physical_edge(edge, density)?;
                    if button.item != *item
                        || button.edge != edge
                        || button.physical_edge != physical
                    {
                        paint_item(app, &button.button, item, edge, physical)?;
                        button.item = item.clone();
                        button.edge = edge;
                        button.physical_edge = physical;
                    }
                }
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
                socket.widget().set_size_request(edge as i32, edge as i32)?;
                socket.widget().set_tooltip_text(Some(
                    icon.balloon
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&icon.name),
                ))?;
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
                    if let Some(item) = snapshot
                        .items
                        .iter()
                        .find(|i| i.key == pending.key && i.menu_generation > pending.generation)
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
    physical: u32,
) -> Result<()> {
    let (name, pixmaps) = item.display_icon();
    let mut image = Image::new_from_icon_name(
        Some(if name.is_empty() {
            "image-missing"
        } else {
            name
        }),
        hex_toolkit::icon_set::IconSize::BUTTON,
        Rc::new(app.runtime.window_environment().icon_theme()),
    )?;
    let candidates = pixmaps
        .iter()
        .map(|p| [p.width, p.height])
        .collect::<Vec<_>>();
    if let Some(index) = hex_toolkit::density_resources::raster_variant(&candidates, physical) {
        let pixmap = &pixmaps[index];
        let base = pixmap_surface(pixmap)?;
        let overlay_candidates = item
            .overlay_pixmaps
            .iter()
            .map(|p| [p.width, p.height])
            .collect::<Vec<_>>();
        let overlay = hex_toolkit::density_resources::raster_variant(
            &overlay_candidates,
            (physical / 2).max(1),
        )
        .map(|index| pixmap_surface(&item.overlay_pixmaps[index]))
        .transpose()?;
        let surface =
            hex_toolkit::density_resources::compose_raster(&base, overlay.as_ref(), physical)?;
        image = Image::new_from_scaled_pixels(
            Arc::new(hex_toolkit::image::ImagePixels::new(
                surface,
                hex_toolkit::color::RgbProfile::Srgb,
            )),
            hex_toolkit::geometry::PixelDimensions::new(edge, edge)?,
        )?;
    } else {
        image.set_from_icon_name(
            Some(if name.is_empty() {
                "image-missing"
            } else {
                name
            }),
            hex_toolkit::icon_set::IconSize::BUTTON,
        )?;
        image.set_pixel_size(edge as i32)?;
    }
    image.widget().show()?;
    if let Some(retired) = button.set_child(Some(&OwnedWidget::new(image)))? {
        retired.widget_state().destroy();
    }
    button.widget().set_size_request(edge as i32, edge as i32)?;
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
    use hex_toolkit::surface::{CpuSurface, RgbaPixel};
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
