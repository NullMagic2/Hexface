//! Module: hexface.apps.customization
//! Purpose: Render complete ordered panel items and edit native panel appearance/packing.
//! Created: 2026-12-06
//! Architecture: Policy and records live in panel_customization; this adapter owns installed-SDK
//! grids, CSS and drag markers. Provider processes and callbacks remain owned by existing hosts.

use super::*;
use crate::settings_choosers as pick;
use hex_toolkit::WidgetLayoutAxis;
use hex_toolkit::desktop_panel::{PanelConfiguration, PanelItems};
use hex_toolkit::geometry::PixelRect;
use hex_toolkit::grid::{Grid, GridAttachment};
use hex_toolkit::panel_customization::*;
use hex_toolkit::panel_plugins::{PanelPluginRegistry, PluginSettings};
use hex_toolkit::widget::WidgetEventKind;
use hex_toolkit::x11::{
    X11AtomName, X11DesktopOperation, X11DesktopResult, X11NativeDesktopOperation, X11PropertyData,
};
use hex_toolkit::{CheckButton, Entry, SpinButton};
use std::collections::BTreeSet;
use std::time::SystemTime;

use crate::session_host::window_kit::{CONTROL_MASK, KEY_ESCAPE as ESCAPE, MIDDLE_BUTTON};
const CUSTOM_STYLE_PRIORITY: u32 = STYLE_PRIORITY + 1;
const DRAG_LIMIT_MS: u64 = 30_000;

#[derive(Clone)]
struct DropTarget {
    bounds: PixelRect,
    horizontal: bool,
    scale: hex_toolkit::ScaleFactor,
    items: Vec<ItemBounds>,
    locked: bool,
}

struct DragEdit {
    source: String,
    id: PanelItemId,
    original: PanelCustomizationStore,
    panels: PanelItems,
    plugins: PanelPluginRegistry,
    target: Option<(String, DropPosition)>,
    started: std::time::Instant,
    grip: hex_toolkit::widget::WeakWidgetState,
}

#[derive(Default)]
pub(super) struct CustomizationHost {
    pub(super) store: PanelCustomizationStore,
    targets: BTreeMap<String, DropTarget>,
    drag: Option<DragEdit>,
    marker: Option<Window>,
    marker_epoch: hex_toolkit::density_resources::ResourceEpoch,
    pub(super) composited: bool,
    pub(super) error: Option<String>,
}

impl CustomizationHost {
    pub(super) fn drag_active(&self) -> bool {
        self.drag.is_some()
    }

    pub(super) fn load(config: &std::path::Path) -> Result<Self> {
        Ok(Self {
            store: PanelCustomizationStore::load(&PanelCustomizationStore::path_for(config))?,
            ..Default::default()
        })
    }

    pub(super) fn retire(&mut self, key: &str) {
        self.targets.remove(key);
        if self.drag.as_ref().is_some_and(|drag| {
            drag.source == key
                || drag
                    .target
                    .as_ref()
                    .is_some_and(|(target, _)| target == key)
        }) {
            if let Some(drag) = self.drag.take() {
                if let Some(grip) = drag.grip.upgrade() {
                    let _ = grip.grab_remove();
                }
            }
            self.marker_epoch.retire();
            if let Some(marker) = self.marker.take() {
                marker.widget().destroy();
            }
        }
    }
}

struct AppearanceBinding {
    provider: hex_toolkit::css::CssProvider,
    styles: hex_toolkit::style_context::StyleEnvironment,
    screen: hex_toolkit::gdk_desktop::GdkScreen,
    appearance: PanelAppearance,
    image_stamp: Option<(u64, SystemTime)>,
    effective_opacity: u32,
    note: Option<String>,
}

impl Drop for AppearanceBinding {
    fn drop(&mut self) {
        self.styles
            .remove_css_provider_for_screen(&self.screen, &self.provider);
    }
}

#[derive(Default)]
pub(super) struct ItembarView {
    objects: BTreeMap<PanelItemId, OwnedWidget>,
    rendered: Vec<PanelItem>,
    grip: Option<OwnedWidget>,
    look: Option<AppearanceBinding>,
    hooked: BTreeMap<PanelItemId, hex_toolkit::widget::WidgetState>,
    rendered_bounds: Vec<ItemBounds>,
    layout_shape: Option<(u32, hex_toolkit::desktop_panel::layout::PanelMode)>,
    base_requests: BTreeMap<
        PanelItemId,
        (
            hex_toolkit::widget::WidgetState,
            hex_toolkit::widget_layout::WidgetSizeRequest,
        ),
    >,
}

impl ItembarView {
    // Only balance standard horizontal bars where the task viewport takes
    // the spare space. Honor user-defined expansion and item ordering, and
    // never shrink the task viewport below the requested task width.
    pub(super) fn centered_inset(&self, width: i32, tasks: i32) -> Result<Option<i16>> {
        let mut group = 0;
        let mut tail = 0;
        let mut after = false;
        for item in &self.rendered {
            if item.id == PanelItemId::Builtin(BuiltinItem::Tasks) {
                if !item.packing.expand {
                    return Ok(None);
                }
                group += tasks + i32::from(SPACING);
                after = true;
            } else if item.packing.expand {
                return Ok(None);
            } else {
                let Some(object) = self.objects.get(&item.id) else {
                    continue;
                };
                let w = object
                    .widget_state()
                    .get_preferred_width()?
                    .natural
                    + i32::from(SPACING);
                if after {
                    tail += w;
                } else {
                    group += w;
                }
            }
        }
        if !after {
            return Ok(None);
        }
        if let Some(grip) = &self.grip {
            tail += grip.widget_state().get_preferred_width()?.natural;
        }
        Ok(Some(
            ((width - group) / 2)
                .min(width - group - tail)
                .clamp(0, i16::MAX as i32) as i16,
        ))
    }

    pub(super) fn plugin_objects(&self) -> Vec<OwnedWidget> {
        self.rendered
            .iter()
            .filter_map(|i| {
                if matches!(i.id, PanelItemId::Plugin(_)) {
                    self.objects.get(&i.id).cloned()
                } else {
                    None
                }
            })
            .collect()
    }

    pub(super) fn status(&self) -> serde_json::Value {
        serde_json::json!({"items":self.rendered.iter().filter_map(|i|{let widget=self.objects.get(&i.id)?.widget_state();let b=widget.allocation();Some(serde_json::json!({"id":i.id.key(),"sensitive":widget.is_sensitive(),"bounds":[b.x,b.y,b.width,b.height],"physical_bounds":self.rendered_bounds.iter().find(|r|r.id==i.id).map(|r|[r.bounds.x(),r.bounds.y(),i64::from(r.bounds.width()),i64::from(r.bounds.height())]),"expand":i.packing.expand,"row_span":i.packing.row_span}))}).collect::<Vec<_>>(),"appearance":self.look.as_ref().map(|look|serde_json::json!({"requested":look.appearance.value(),"effective_opacity":look.effective_opacity,"note":look.note}))})
    }

    pub(super) fn refresh(
        &mut self,
        app: &Rc<App>,
        home: &str,
        window: &Window,
        grid: &Grid,
        sections: &[(OwnedWidget, hex_toolkit::grid::GridChildId)],
        launcher_box: &WidgetBox,
        plugins_box: &WidgetBox,
        show_power: bool,
        placement: &hex_toolkit::desktop_panel::layout::PanelPlacement,
        layout: &hex_toolkit::desktop_panel::layout::PanelLayout,
    ) -> Result<()> {
        let record = app
            .customization
            .borrow()
            .store
            .panels
            .get(home)
            .cloned()
            .unwrap_or_default();
        let source = app
            .panel_items
            .borrow()
            .for_panel(home)
            .cloned()
            .ok_or("panel disappeared")?;
        let plugins = app
            .extensions
            .borrow()
            .views(home)
            .iter()
            .filter(|p| match &p.settings {
                PluginSettings::Clock(_)
                | PluginSettings::Notifications
                | PluginSettings::Mixer
                | PluginSettings::Tray(_)
                | PluginSettings::Directory(_)
                | PluginSettings::Windows(_) => true,
                PluginSettings::Separator(_) => p.label.is_some(),
                PluginSettings::Unavailable(_) => false,
            })
            .map(|p| p.id)
            .collect::<Vec<_>>();
        let mut changed = self.layout_shape != Some((layout.rows, layout.mode));
        self.layout_shape = Some((layout.rows, layout.mode));
        for (index, kind) in [
            (0, BuiltinItem::Applications),
            (2, BuiltinItem::Workspaces),
            (3, BuiltinItem::ShowDesktop),
            (4, BuiltinItem::Tasks),
            (6, BuiltinItem::PowerIndicator),
        ] {
            let id = PanelItemId::Builtin(kind);
            let object = sections[index].0.clone();
            if self
                .objects
                .get(&id)
                .is_none_or(|old| !same_widget(&old.widget_state(), &object.widget_state()))
            {
                self.objects.insert(id, object);
                changed = true;
            }
        }
        self.grip = Some(sections[7].0.clone());
        // Detaching directly through OwnedWidget bypasses Grid's layout
        // records. Keep replacements alive until their cells are removed.
        let mut retired = Vec::new();
        let fresh_launchers = launcher_box.snapshot().children;
        if !fresh_launchers.is_empty() {
            let mut prepared = Vec::with_capacity(fresh_launchers.len());
            for child in fresh_launchers {
                let index = child
                    .widget
                    .get_name()
                    .strip_prefix("panel-launcher-")
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or("launcher view has no stable index")?;
                let binding = record
                    .launchers
                    .get(index)
                    .ok_or("launcher binding changed")?;
                prepared.push((binding.id, child));
            }
            for key in self
                .objects
                .keys()
                .filter(|key| matches!(key, PanelItemId::Launcher(_)))
                .cloned()
                .collect::<Vec<_>>()
            {
                if let Some(old) = self.objects.remove(&key) {
                    retired.push(old);
                }
            }
            for (binding_id, child) in prepared {
                launcher_box.remove(child.id)?;
                self.objects
                    .insert(PanelItemId::Launcher(binding_id), child.object);
            }
            changed = true;
        }
        let fresh_plugins = plugins_box.snapshot().children;
        if !fresh_plugins.is_empty() {
            for child in fresh_plugins {
                let name = child.widget.get_name();
                let id = name
                    .rsplit('-')
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
                    .ok_or("plugin view has no stable identity")?;
                plugins_box.remove(child.id)?;
                let widget = child.object.widget_state();
                if let Some(old) = self.objects.insert(PanelItemId::Plugin(id), child.object) {
                    if !same_widget(&old.widget_state(), &widget) {
                        retired.push(old);
                    }
                }
                changed = true;
            }
        }
        let desired = record
            .items
            .iter()
            .filter(|i| match i.id {
                PanelItemId::Plugin(id) => plugins.contains(&id),
                PanelItemId::Launcher(id) => record.launchers.iter().any(|l| l.id == id),
                PanelItemId::Builtin(_) => true,
            })
            .map(|i| i.id.clone())
            .collect::<BTreeSet<_>>();
        for key in self
            .objects
            .keys()
            .filter(|key| !desired.contains(*key))
            .cloned()
            .collect::<Vec<_>>()
        {
            if let Some(old) = self.objects.remove(&key) {
                retired.push(old);
                changed = true;
            }
        }
        let rendered = record
            .items
            .iter()
            .filter(|i| i.enabled && self.objects.contains_key(&i.id))
            .filter(|i| show_power || i.id != PanelItemId::Builtin(BuiltinItem::PowerIndicator))
            .cloned()
            .collect::<Vec<_>>();
        if changed || rendered != self.rendered {
            for child in grid.snapshot().children {
                grid.remove(child.id)?;
            }
            for old in retired {
                old.widget_state().destroy();
            }
            for object in self.objects.values() {
                object.remove_from_parent()?;
            }
            if let Some(grip) = &self.grip {
                grip.remove_from_parent()?;
            }
            // The grip and the keyboard switcher stand before the modules at the end.
            let module = |item: &PanelItem| {
                matches!(
                    item.id,
                    PanelItemId::Plugin(_) | PanelItemId::Builtin(BuiltinItem::PowerIndicator)
                )
            };
            let first = rendered.iter().rposition(|item| !module(item));
            let (items, modules) = rendered.split_at(first.map_or(0, |index| index + 1));
            let mut cells = pack_items(items, layout.rows)?;
            let edge = cells.iter().map(|c| c.major + 1).max().unwrap_or(0);
            cells.extend(pack_items(modules, layout.rows)?.into_iter().map(|cell| {
                let major = cell.major + edge + 1;
                ItemCell { major, ..cell }
            }));
            let horizontal = layout.mode.horizontal();
            for (item, cell) in rendered.iter().zip(&cells) {
                let Some(object) = self.objects.get(&item.id) else {
                    continue;
                };
                let widget = object.widget_state();
                widget.set_expand(
                    WidgetLayoutAxis::Horizontal,
                    item.packing.expand && horizontal,
                )?;
                widget.set_expand(
                    WidgetLayoutAxis::Vertical,
                    item.packing.expand && !horizontal,
                )?;
                if self
                    .base_requests
                    .get(&item.id)
                    .is_none_or(|(old, _)| !same_widget(old, &widget))
                {
                    self.base_requests.insert(
                        item.id.clone(),
                        (widget.clone(), widget.layout_properties().size_request()),
                    );
                }
                let base = self.base_requests[&item.id].1;
                let width = base.width().map_or(-1, |n| n as i32);
                let height = base.height().map_or(-1, |n| n as i32);
                let minimum = item.packing.minimum_size as i32;
                let separator = if let PanelItemId::Plugin(id) = item.id {
                    app.extensions
                        .borrow()
                        .registry
                        .instances
                        .iter()
                        .find(|p| p.id == id)
                        .and_then(|p| {
                            if let PluginSettings::Separator(s) = &p.settings {
                                Some(s.clone())
                            } else {
                                None
                            }
                        })
                } else {
                    None
                };
                let (width, height) = separator
                    .as_ref()
                    .map(|s| {
                        let (w, h) = s.request(
                            horizontal,
                            app.panel_height_for(home).max(1) as u32,
                            layout.rows,
                            cell.span,
                        );
                        (w as i32, h as i32)
                    })
                    .unwrap_or((width, height));
                widget.set_size_request(
                    if horizontal && minimum > 0 {
                        width.max(minimum)
                    } else {
                        width
                    },
                    if !horizontal && minimum > 0 {
                        height.max(minimum)
                    } else {
                        height
                    },
                );
                let attachment = if horizontal {
                    GridAttachment::new(cell.major as i32, cell.cross as i32, 1, cell.span)?
                } else {
                    GridAttachment::new(cell.cross as i32, cell.major as i32, cell.span, 1)?
                };
                grid.attach_object(object.clone(), attachment)?;
                widget.show()?;
            }
            if let Some(grip) = &self.grip {
                grid.attach_object(
                    grip.clone(),
                    if horizontal {
                        GridAttachment::new(edge as i32, 0, 1, layout.rows)?
                    } else {
                        GridAttachment::new(0, edge as i32, layout.rows, 1)?
                    },
                )?;
                grip.widget_state().show()?;
            }
            self.rendered = rendered;
        }
        self.rendered
            .retain(|item| self.objects.contains_key(&item.id));
        for item in &self.rendered {
            let Some(object) = self.objects.get(&item.id) else {
                continue;
            };
            let widget = object.widget_state();
            if self
                .hooked
                .get(&item.id)
                .is_none_or(|old| !same_widget(old, &widget))
            {
                app.connect_item_drag(&widget, home, &item.id)?;
                self.hooked.insert(item.id.clone(), widget);
            }
        }
        self.hooked.retain(|id, _| self.objects.contains_key(id));
        self.base_requests
            .retain(|id, _| self.objects.contains_key(id));
        let mut bounds = Vec::new();
        for item in &self.rendered {
            let Some(object) = self.objects.get(&item.id) else {
                continue;
            };
            let widget = object.widget_state();
            let allocation = widget.allocation();
            if allocation.width <= 0 || allocation.height <= 0 {
                continue;
            }
            if let Some((x, y)) = widget.translate_coordinates(&window.widget(), 0, 0)? {
                let scale = placement.scale;
                let left = placement.bounds.x() + scale.snap_edge(i64::from(x))?;
                let top = placement.bounds.y() + scale.snap_edge(i64::from(y))?;
                let right = placement.bounds.x()
                    + scale.snap_edge(i64::from(x) + i64::from(allocation.width))?;
                let bottom = placement.bounds.y()
                    + scale.snap_edge(i64::from(y) + i64::from(allocation.height))?;
                bounds.push(ItemBounds {
                    id: item.id.clone(),
                    bounds: PixelRect::new(
                        left,
                        top,
                        (right - left).max(1) as u32,
                        (bottom - top).max(1) as u32,
                    )?,
                });
            }
        }
        self.rendered_bounds = bounds.clone();
        app.customization.borrow_mut().targets.insert(
            home.into(),
            DropTarget {
                bounds: placement.bounds,
                horizontal: layout.mode.horizontal(),
                scale: placement.scale,
                items: bounds,
                locked: record.locked || !window.widget().is_visible(),
            },
        );
        self.refresh_appearance(app, window, &source, placement, &record.appearance)?;
        Ok(())
    }

    fn refresh_appearance(
        &mut self,
        app: &Rc<App>,
        window: &Window,
        source: &PanelConfiguration,
        placement: &hex_toolkit::desktop_panel::layout::PanelPlacement,
        appearance: &PanelAppearance,
    ) -> Result<()> {
        let class = format!("hexface-panel-{}", source.id);
        let child = window.child().ok_or("panel viewport disappeared")?;
        let child_style = child.widget_state().get_style_context()?;
        if !child_style.has_class(&class) {
            child_style.add_class(&class)?;
        }
        let stamp = appearance
            .image
            .as_ref()
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| Some((m.len(), m.modified().ok()?)));
        let new = self
            .look
            .as_ref()
            .is_none_or(|look| look.appearance != *appearance || look.image_stamp != stamp);
        if new {
            let image = appearance.image_ready();
            let note = image
                .as_ref()
                .err()
                .map(|e| format!("Background image unavailable; using panel color: {e}"));
            let css = appearance.css(&class, image.is_ok());
            if let Some(look) = &mut self.look {
                look.provider.load_from_data(&css, CUSTOM_STYLE_PRIORITY)?;
                look.appearance = appearance.clone();
                look.image_stamp = stamp;
                look.note = note;
            } else {
                let provider = hex_toolkit::css::CssProvider::new();
                provider.load_from_data(&css, CUSTOM_STYLE_PRIORITY)?;
                let styles = app.runtime.window_environment().style_environment();
                let screen = app.display.get_default_screen().identity();
                styles.add_css_provider_for_screen(&screen, &provider, CUSTOM_STYLE_PRIORITY);
                self.look = Some(AppearanceBinding {
                    provider,
                    styles,
                    screen,
                    appearance: appearance.clone(),
                    image_stamp: stamp,
                    effective_opacity: u32::MAX,
                    note,
                });
            }
        }
        let composited = app.customization.borrow().composited;
        let inside = if !app.display.is_wayland()
            && composited
            && appearance.enter_opacity != appearance.leave_opacity
        {
            app.customization_pointer().is_some_and(|(x, y)| {
                x >= placement.bounds.x()
                    && x < placement.bounds.right()
                    && y >= placement.bounds.y()
                    && y < placement.bounds.bottom()
            })
        } else {
            false
        };
        let effective = appearance.effective_opacity(inside, composited);
        if let Some(look) = self.look.as_mut()
            && look.effective_opacity != effective
        {
            if !app.display.is_wayland() {
                let native = window
                    .widget()
                    .get_window()
                    .ok_or("panel window disappeared")?;
                let peer = match app.panel_x11(X11DesktopOperation::PeerWindow {
                    id: native.native_window().id(),
                })? {
                    X11DesktopResult::PeerWindow(peer) => peer,
                    _ => return Err("missing panel peer".into()),
                };
                let property = app.task_atom(b"_NET_WM_WINDOW_OPACITY")?;
                let cardinal = app.task_atom(b"CARDINAL")?;
                let opacity = ((u64::from(u32::MAX) * u64::from(effective)) / 100) as u32;
                app.panel_x11(X11DesktopOperation::Native(
                    X11NativeDesktopOperation::PeerPropertyChange {
                        window: peer,
                        property,
                        property_type: cardinal,
                        data: X11PropertyData::from_words(vec![opacity])?,
                    },
                ))?;
            }
            look.effective_opacity = effective;
        }
        Ok(())
    }
}

impl App {
    pub(super) fn ensure_panel_layout_unlocked(&self, home: &str) -> Result<()> {
        let store =
            PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&self.config))?;
        if store.panels.get(home).is_some_and(|panel| panel.locked) {
            return Err("Panel item layout is locked.".into());
        }
        Ok(())
    }

    pub(super) fn refresh_customizations(self: &Rc<Self>) -> Result<()> {
        let composited = if self.display.is_wayland() {
            true
        } else {
            let screen = match self.panel_x11(X11DesktopOperation::Setup)? {
                X11DesktopResult::Setup {
                    selected_screen, ..
                } => selected_screen,
                _ => return Err("missing screen for compositor discovery".into()),
            };
            let selection = X11AtomName::new(format!("_NET_WM_CM_S{screen}").into_bytes())?;
            matches!(
                self.panel_x11(X11DesktopOperation::SelectionOwner { name: selection })?,
                X11DesktopResult::SelectionOwner(Some(_))
            )
        };
        let mut host = self.customization.borrow_mut();
        host.composited = composited;
        match PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&self.config)) {
            Ok(mut store) => {
                if store.synchronize(
                    &self.panel_items.borrow(),
                    &self.extensions.borrow().registry,
                )? {
                    store.save(&PanelCustomizationStore::path_for(&self.config))?;
                }
                host.store = store;
                host.error = None;
            }
            Err(e) => host.error = Some(format!("Panel customization reload failed: {e}")),
        }
        let stale = host.drag.as_ref().is_some_and(|drag| {
            host.error.is_some()
                || host.store != drag.original
                || *self.panel_items.borrow() != drag.panels
                || self.extensions.borrow().registry != drag.plugins
        });
        drop(host);
        if stale {
            self.cancel_item_drag();
        }
        Ok(())
    }

    fn customization_pointer(&self) -> Option<(i64, i64)> {
        let screen = match self.panel_x11(X11DesktopOperation::Setup).ok()? {
            X11DesktopResult::Setup {
                selected_screen, ..
            } => selected_screen,
            _ => return None,
        };
        match self
            .panel_x11(X11DesktopOperation::RootPointer { screen })
            .ok()?
        {
            X11DesktopResult::Pointer(p) if p.same_screen => {
                Some((i64::from(p.root_x), i64::from(p.root_y)))
            }
            _ => None,
        }
    }

    pub(super) fn customization_controls(
        self: &Rc<Self>,
        root: &WidgetBox,
        home: &str,
    ) -> Result<()> {
        for (caption, appearance) in [
            ("Panel background and opacity", true),
            ("Complete panel item layout", false),
        ] {
            let button = Button::new(caption);
            button.widget().set_name(Some(if appearance {
                "panel-appearance-open"
            } else {
                "panel-composition-open"
            }))?;
            let weak = Rc::downgrade(self);
            let home = home.to_owned();
            button.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.report(if appearance {
                        app.panel_appearance_dialog(&home)
                    } else {
                        app.panel_composition_dialog(&home)
                    });
                }
            })?;
            add(root, OwnedWidget::new(button), false)?;
        }
        Ok(())
    }

    fn panel_appearance_dialog(self: &Rc<Self>, home: &str) -> Result<()> {
        let path = PanelCustomizationStore::path_for(&self.config);
        let original = PanelCustomizationStore::load(&path)?;
        let appearance = original
            .panels
            .get(home)
            .map(|p| p.appearance.clone())
            .unwrap_or_default();
        let baseline = Rc::new(RefCell::new(original));
        let root = column();
        let entry = |label: &str, name: &str, value: &str| -> Result<Entry> {
            add(&root, OwnedWidget::new(Label::new(label)), false)?;
            let entry = Entry::new(value)?;
            entry.widget().set_name(Some(name))?;
            add(&root, OwnedWidget::new(entry.clone()), false)?;
            Ok(entry)
        };
        let style = pick::panel_style(appearance.style)?;
        add(
            &root,
            OwnedWidget::new(Label::new("Background style")),
            false,
        )?;
        add(&root, OwnedWidget::new(style.clone()), false)?;
        let color = entry(
            "Background color (#RRGGBB)",
            "panel-background-color",
            &appearance.color,
        )?;
        add(
            &root,
            OwnedWidget::new(pick::color(
                &color,
                "panel-background-picker",
                "Choose panel background color",
                false,
            )?),
            false,
        )?;
        let foreground = entry(
            "Text and plugin color (#RRGGBB)",
            "panel-foreground-color",
            &appearance.foreground,
        )?;
        add(
            &root,
            OwnedWidget::new(pick::color(
                &foreground,
                "panel-foreground-picker",
                "Choose text and plugin color",
                false,
            )?),
            false,
        )?;
        let image = entry(
            "Background PNG (absolute path; empty clears it)",
            "panel-background-image",
            appearance
                .image
                .as_ref()
                .and_then(|p| p.to_str())
                .unwrap_or(""),
        )?;
        let picker = pick::path_button(
            &self.runtime,
            &image,
            "panel-image-picker",
            "Choose panel background PNG",
            crate::file_chooser::FileChooserAction::Open,
        )?;
        add(&root, OwnedWidget::new(picker), false)?;
        let opacity = |label: &str, name: &str, value: u32| -> Result<SpinButton> {
            add(&root, OwnedWidget::new(Label::new(label)), false)?;
            let spin = SpinButton::with_range(0.0, 100.0, 1.0)?;
            spin.widget().set_name(Some(name))?;
            spin.set_value(f64::from(value))?;
            add(&root, OwnedWidget::new(spin.clone()), false)?;
            Ok(spin)
        };
        let enter = opacity(
            "Opacity while pointer is inside (%)",
            "panel-enter-opacity",
            appearance.enter_opacity,
        )?;
        let leave = opacity(
            "Opacity while pointer is outside (%)",
            "panel-leave-opacity",
            appearance.leave_opacity,
        )?;
        let capability = if self.customization.borrow().composited {
            "A compositor owns this screen; requested opacity is available."
        } else {
            "No compositor owns this screen. The panel remains opaque for readable fallback."
        };
        let status = Label::new(capability);
        status.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(status.clone()), false)?;
        let save = Button::new("Apply appearance");
        save.widget().set_name(Some("panel-appearance-apply"))?;
        let weak = Rc::downgrade(self);
        let home = home.to_owned();
        save.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                let result = (|| -> Result<()> {
                    let updated_appearance = PanelAppearance {
                        style: BackgroundStyle::parse(
                            &style.get_active_id().ok_or("Choose a background style")?,
                        )?,
                        color: color.get_text()?,
                        foreground: foreground.get_text()?,
                        image: match image.get_text()? {
                            s if s.is_empty() => None,
                            s => Some(s.into()),
                        },
                        enter_opacity: enter.value_as_int()? as u32,
                        leave_opacity: leave.value_as_int()? as u32,
                    };
                    updated_appearance.validate()?;
                    updated_appearance.image_ready()?;
                    let mut updated = baseline.borrow().clone();
                    updated
                        .panels
                        .get_mut(&home)
                        .ok_or("panel disappeared")?
                        .appearance = updated_appearance;
                    if PanelCustomizationStore::load(&path)? != *baseline.borrow() {
                        return Err(
                            "Panel appearance changed elsewhere; reopen this dialog.".into()
                        );
                    }
                    updated.save(&path)?;
                    baseline.replace(updated);
                    app.refresh()?;
                    status.set_text("Panel appearance saved.")?;
                    Ok(())
                })();
                if let Err(e) = result {
                    let _ = status.set_text(e.to_string());
                }
            }
        })?;
        add(&root, OwnedWidget::new(save), false)?;
        self.dialog(&format!("Panel Appearance — {DESKTOP_SESSION_NAME}"), &root)?;
        Ok(())
    }

    fn panel_composition_dialog(self: &Rc<Self>, home: &str) -> Result<()> {
        let original =
            PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&self.config))?;
        let panel = original
            .panels
            .get(home)
            .cloned()
            .ok_or("panel disappeared")?;
        let root = column();
        add(
            &root,
            OwnedWidget::new(Label::new(
                "Middle-drag panel items to reorder or move between panels. The blue line marks the drop position.",
            )),
            false,
        )?;
        let lock = CheckButton::new("Lock item layout");
        lock.set_active(panel.locked)?;
        let weak = Rc::downgrade(self);
        let home_owned = home.to_owned();
        lock.connect_toggled(move |change| {
            if let Some(app) = weak.upgrade() {
                app.report((|| -> Result<()> {
                    let path = PanelCustomizationStore::path_for(&app.config);
                    let mut store = PanelCustomizationStore::load(&path)?;
                    store
                        .panels
                        .get_mut(&home_owned)
                        .ok_or("panel disappeared")?
                        .locked = change.current;
                    store.save(&path)?;
                    app.refresh()
                })());
            }
        })?;
        add(&root, OwnedWidget::new(lock), false)?;
        let status = Label::new("Configure expansion, row span and minimum size for each item.");
        status.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(status.clone()), false)?;
        for item in &panel.items {
            let row = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
            add(&row, OwnedWidget::new(Label::new(item.id.key())), true)?;
            let enabled = CheckButton::new("Visible");
            enabled.set_active(item.enabled)?;
            add(&row, OwnedWidget::new(enabled.clone()), false)?;
            let expand = CheckButton::new("Expand");
            expand.set_active(item.packing.expand)?;
            add(&row, OwnedWidget::new(expand.clone()), false)?;
            let span = SpinButton::with_range(
                0.0,
                f64::from(hex_toolkit::desktop_panel::layout::MAX_ROWS),
                1.0,
            )?;
            span.set_value(f64::from(item.packing.row_span))?;
            span.widget()
                .set_tooltip_text(Some("Row span; zero spans all rows"))?;
            add(&row, OwnedWidget::new(span.clone()), false)?;
            let minimum = SpinButton::with_range(0.0, f64::from(MAX_ITEM_SIZE), 1.0)?;
            minimum.set_value(f64::from(item.packing.minimum_size))?;
            minimum
                .widget()
                .set_tooltip_text(Some("Minimum logical length; zero is automatic"))?;
            add(&row, OwnedWidget::new(minimum.clone()), false)?;
            let apply = Button::new("Apply");
            let weak = Rc::downgrade(self);
            let id = item.id.clone();
            let home = home.to_owned();
            let status = status.clone();
            let baseline = Rc::new(RefCell::new(item.clone()));
            apply.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() {
                    let result = (|| -> Result<()> {
                        let path = PanelCustomizationStore::path_for(&app.config);
                        let original = PanelCustomizationStore::load(&path)?;
                        if original
                            .panels
                            .get(&home)
                            .and_then(|p| p.items.iter().find(|i| i.id == id))
                            != Some(&*baseline.borrow())
                        {
                            return Err(
                                "This item changed elsewhere; reopen its layout dialog.".into()
                            );
                        }
                        let mut updated = original.clone();
                        let panels = PanelItems::load(&PanelItems::path_for(&app.config))?;
                        let plugins =
                            PanelPluginRegistry::load(&PanelPluginRegistry::path_for(&app.config))?;
                        let packing = ItemPacking {
                            expand: expand.is_active(),
                            row_span: span.value_as_int()? as u32,
                            minimum_size: minimum.value_as_int()? as u32,
                        };
                        updated.configure_item(&home, &id, packing, enabled.is_active())?;
                        let mut updated_plugins = plugins.clone();
                        if let PanelItemId::Plugin(id) = id {
                            if let Some(instance) =
                                updated_plugins.instances.iter_mut().find(|i| i.id == id)
                            {
                                if let PluginSettings::Separator(settings) = &mut instance.settings
                                {
                                    settings.expand = packing.expand;
                                }
                            }
                        }
                        commit_customization(
                            &app.config,
                            &original,
                            &updated,
                            &panels,
                            &panels,
                            &plugins,
                            &updated_plugins,
                        )?;
                        baseline.replace(
                            updated.panels[&home]
                                .items
                                .iter()
                                .find(|i| i.id == id)
                                .cloned()
                                .ok_or("item disappeared")?,
                        );
                        app.refresh()?;
                        status.set_text("Item layout saved.")?;
                        Ok(())
                    })();
                    if let Err(e) = result {
                        let _ = status.set_text(e.to_string());
                    }
                }
            })?;
            add(&row, OwnedWidget::new(apply), false)?;
            add(&root, OwnedWidget::new(row), false)?;
        }
        self.dialog(
            &format!("Panel Item Layout — {DESKTOP_SESSION_NAME}"),
            &root,
        )?;
        Ok(())
    }

    fn connect_item_drag(
        self: &Rc<Self>,
        widget: &hex_toolkit::widget::WidgetState,
        home: &str,
        id: &PanelItemId,
    ) -> Result<()> {
        let weak = Rc::downgrade(self);
        let home = home.to_owned();
        let id = id.clone();
        let grip = widget.clone();
        widget.connect_specific_event(WidgetEventKind::ButtonPress, move |event| {
            if event.event.get_button() != Some(MIDDLE_BUTTON) {
                return false;
            }
            // Plain middle-click belongs to Show Desktop; Ctrl+middle-drag retains item moves.
            if id == PanelItemId::Builtin(BuiltinItem::ShowDesktop)
                && !event
                    .event
                    .get_state()
                    .is_some_and(|s| s & CONTROL_MASK != 0)
            {
                return false;
            }
            let Some(app) = weak.upgrade() else {
                return false;
            };
            app.report((|| -> Result<()> {
                let store =
                    PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&app.config))?;
                if store.panels.get(&home).is_none_or(|p| p.locked) {
                    return Err("Panel item layout is locked.".into());
                }
                let panels = PanelItems::load(&PanelItems::path_for(&app.config))?;
                let plugins =
                    PanelPluginRegistry::load(&PanelPluginRegistry::path_for(&app.config))?;
                if grip.grab_add()? {
                    let mut host = app.customization.borrow_mut();
                    host.drag = Some(DragEdit {
                        source: home.clone(),
                        id: id.clone(),
                        original: store,
                        panels,
                        plugins,
                        target: None,
                        started: std::time::Instant::now(),
                        grip: grip.downgrade(),
                    });
                    let weak = Rc::downgrade(&app);
                    let grip = grip.clone();
                    app.session_application
                        .main_loop()
                        .timeout_add(DRAG_LIMIT_MS, move || {
                            if let Some(app) = weak.upgrade() {
                                if app.customization.borrow().drag.as_ref().is_some_and(|d| {
                                    d.started.elapsed() >= Duration::from_millis(DRAG_LIMIT_MS)
                                }) {
                                    app.cancel_item_drag();
                                    let _ = grip.grab_remove();
                                }
                            }
                            false
                        })?;
                }
                Ok(())
            })());
            true
        })?;
        let weak = Rc::downgrade(self);
        widget.connect_specific_event(WidgetEventKind::Motion, move |event| {
            let Some(app) = weak.upgrade() else {
                return false;
            };
            if app.customization.borrow().drag.is_none() {
                return false;
            }
            if let Some(point) = event.event.get_root_coords() {
                app.report(app.preview_item_drop(point.x.round() as i64, point.y.round() as i64));
            }
            true
        })?;
        let weak = Rc::downgrade(self);
        let grip = widget.clone();
        widget.connect_specific_event(WidgetEventKind::ButtonRelease, move |event| {
            if event.event.get_button() != Some(MIDDLE_BUTTON) {
                return false;
            }
            let Some(app) = weak.upgrade() else {
                return false;
            };
            let _ = grip.grab_remove();
            if let Some(point) = event.event.get_root_coords() {
                app.report(app.preview_item_drop(point.x.round() as i64, point.y.round() as i64));
            }
            app.report(app.finish_item_drop());
            true
        })?;
        let weak = Rc::downgrade(self);
        let grip = widget.clone();
        widget.connect_specific_event(WidgetEventKind::KeyPress, move |event| {
            if event.event.get_keyval() == Some(ESCAPE) {
                if let Some(app) = weak.upgrade() {
                    app.cancel_item_drag();
                    let _ = grip.grab_remove();
                    return true;
                }
            }
            false
        })?;
        Ok(())
    }

    fn cancel_item_drag(&self) {
        let (drag, marker) = {
            let mut host = self.customization.borrow_mut();
            host.marker_epoch.retire();
            (host.drag.take(), host.marker.take())
        };
        if let Some(drag) = drag {
            if let Some(grip) = drag.grip.upgrade() {
                let _ = grip.grab_remove();
            }
        }
        if let Some(marker) = marker {
            marker.widget().destroy();
        }
    }

    pub(super) fn refresh_item_preview(self: &Rc<Self>) -> Result<()> {
        if self.customization.borrow().drag.is_some() {
            if let Some((x, y)) = self.customization_pointer() {
                self.preview_item_drop(x, y)?;
            } else {
                self.cancel_item_drag();
            }
        }
        Ok(())
    }

    fn preview_item_drop(self: &Rc<Self>, x: i64, y: i64) -> Result<()> {
        if self.customization.borrow().drag.is_none() {
            return Ok(());
        }
        let target = {
            let host = self.customization.borrow();
            host.targets
                .iter()
                .filter(|(_, t)| {
                    !t.locked
                        && x >= t.bounds.x()
                        && x < t.bounds.right()
                        && y >= t.bounds.y()
                        && y < t.bounds.bottom()
                })
                .min_by_key(|(name, _)| *name)
                .map(|(name, t)| -> Result<(String, DropPosition)> {
                    let mut position = drop_position(&t.items, x, y, t.horizontal, t.bounds)?;
                    position.marker = hex_toolkit::density_resources::drag_marker(
                        position.marker,
                        t.bounds,
                        t.horizontal,
                        t.scale,
                    )?;
                    Ok((name.clone(), position))
                })
                .transpose()?
        };
        let target_scale = target.as_ref().and_then(|(key, _)| {
            self.customization
                .borrow()
                .targets
                .get(key)
                .map(|target| target.scale)
        });
        let marker = target.as_ref().map(|(_, p)| p.marker);
        let mut publication = None;
        let mut window = self.customization.borrow_mut().marker.take();
        if let Some(bounds) = marker {
            if window.is_none() {
                let created = Window::with_environment(&self.runtime.window_environment())?;
                created.set_title(Some("Panel item drop position"))?;
                created.request_decorated(false)?;
                let root = WidgetBox::new(BoxOrientation::Horizontal, 0);
                let provider = hex_toolkit::css::CssProvider::new();
                provider.load_from_data(
                    "* {background-color:#3584e4;min-width:0;min-height:0;border:0;padding:0;}",
                    CUSTOM_STYLE_PRIORITY,
                )?;
                root.widget()
                    .get_style_context()?
                    .add_css_provider(&provider, CUSTOM_STYLE_PRIORITY);
                created.set_child(Some(&OwnedWidget::new(root)))?;
                created.widget().realize()?;
                let native = created.widget().get_window().ok_or("drop marker missing")?;
                self.runtime.context().wait_future(
                    native.set_type_hint(hex_toolkit::gdk_window::GdkWindowTypeHint::Tooltip),
                    NATIVE_TIMEOUT,
                )??;
                self.runtime
                    .context()
                    .wait_future(native.set_accept_focus(false), NATIVE_TIMEOUT)??;
                self.runtime
                    .context()
                    .wait_future(native.set_override_redirect(true), NATIVE_TIMEOUT)??;
                self.runtime
                    .context()
                    .wait_future(native.set_skip_taskbar_hint(true), NATIVE_TIMEOUT)??;
                self.runtime
                    .context()
                    .wait_future(native.set_skip_pager_hint(true), NATIVE_TIMEOUT)??;
                window = Some(created);
            }
            let window_ref = window.as_ref().unwrap();
            let native = window_ref
                .widget()
                .get_window()
                .ok_or("drop marker disappeared")?;
            let scale = target_scale.ok_or("drop target disappeared")?;
            native.set_scale_factor(scale)?;
            let target = hex_toolkit::density_resources::RasterTarget::new(
                native.native_window().id(),
                self.runtime
                    .context()
                    .wait_future(native.get_parent(), NATIVE_TIMEOUT)??
                    .map_or(0, |p| p.native_id()),
                bounds,
                scale,
            )?;
            let ticket = {
                let host = self.customization.borrow();
                host.marker_epoch.bind(target)?;
                host.marker_epoch
                    .ticket()
                    .ok_or("drop marker target missing")?
            };
            self.runtime.context().wait_future(
                window_ref
                    .native_adapter()
                    .ok_or("drop marker binding missing")?
                    .set_physical_bounds(Some(bounds)),
                NATIVE_TIMEOUT,
            )??;
            self.runtime
                .context()
                .wait_future(native.refresh_scaled_cursors(), NATIVE_TIMEOUT)??;
            if !self.customization.borrow().marker_epoch.accepts(&ticket)
                || self.customization.borrow().drag.is_none()
            {
                window_ref.widget().destroy();
                return Ok(());
            }
            publication = Some(ticket);
            window_ref.widget().show_all()?;
        } else if let Some(old) = window.take() {
            self.customization.borrow().marker_epoch.retire();
            old.widget().destroy();
        }
        let mut host = self.customization.borrow_mut();
        if host.drag.is_none()
            || publication
                .as_ref()
                .is_some_and(|ticket| !host.marker_epoch.accepts(ticket))
        {
            drop(host);
            if let Some(window) = window {
                window.widget().destroy();
            }
            return Ok(());
        }
        host.marker = window;
        if let Some(drag) = &mut host.drag {
            drag.target = target;
        }
        Ok(())
    }

    fn finish_item_drop(self: &Rc<Self>) -> Result<()> {
        self.customization.borrow().marker_epoch.retire();
        let drag = self.customization.borrow_mut().drag.take();
        if let Some(marker) = self.customization.borrow_mut().marker.take() {
            marker.widget().destroy();
        }
        let Some(drag) = drag else {
            return Ok(());
        };
        let Some((target, position)) = drag.target else {
            return Ok(());
        };
        let mut updated = drag.original.clone();
        let mut panels = drag.panels.clone();
        let mut plugins = drag.plugins.clone();
        updated.move_item(
            &mut panels,
            &mut plugins,
            &drag.source,
            &target,
            &drag.id,
            position.before.as_ref(),
        )?;
        commit_customization(
            &self.config,
            &drag.original,
            &updated,
            &drag.panels,
            &panels,
            &drag.plugins,
            &plugins,
        )?;
        self.refresh()
    }
}

fn same_widget(a: &hex_toolkit::widget::WidgetState, b: &hex_toolkit::widget::WidgetState) -> bool {
    hex_toolkit::widget::WidgetParentCapture::capture(a)
        .check(b)
        .is_ok()
}
