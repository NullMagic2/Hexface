//! Module: hexface.apps.application_panel
//! Purpose: Render live application hierarchies and configurable launcher groups with URI drops.
//! Created: 2026-12-07
//! Architecture: The application policy resolves menu and Exec records; installed SDK widgets,
//! menus, selection services and native drag completion own presentation and transport.

use super::*;
use hex_toolkit::panel_navigation::verano::StartState;
const START_SIZE: i32 = 36;
use hex_toolkit::desktop_panel::PanelItems;
use hex_toolkit::gdk_drag::{GdkDragAction, GdkDragActions, drag_finish};
use hex_toolkit::panel_applications::*;
use hex_toolkit::panel_customization::{PanelCustomizationStore, commit_customization};
use hex_toolkit::panel_plugins::PanelPluginRegistry;
use hex_toolkit::selection_data::{SelectionTarget, SelectionTargetEntry, SelectionTargetFlags};
use hex_toolkit::widget::{WidgetDragDataContext, WidgetDragDefaults, WidgetState};
use hex_toolkit::{CheckButton, Entry};
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

const RESCAN_INTERVAL: Duration = Duration::from_secs(1);
const URI_TARGET: u32 = 1;

pub(super) struct ApplicationsView {
    button: Button,
    pub(super) start_menu: start_menu::Host,
    start: Option<(Image, StartState, u32)>,
    checked: Option<Instant>,
    sources: MenuWatch,
    launcher_sources: MenuWatch,
    settings: ApplicationsSettings,
    revision: Option<u64>,
    submenus: Vec<Menu>,
    launcher_menus: Vec<Menu>,
    launcher_revision: Option<u64>,
    launcher_checked: Option<Instant>,
    launcher_catalog: Option<ApplicationCatalog>,
    note: Option<String>,
    nodes: Vec<MenuNode>,
}
impl ApplicationsView {
    pub(super) fn new(button: Button) -> Self {
        Self {
            button,
            start_menu: Default::default(),
            start: None,
            checked: None,
            sources: MenuWatch::default(),
            launcher_sources: MenuWatch::default(),
            settings: Default::default(),
            revision: None,
            submenus: Vec::new(),
            launcher_menus: Vec::new(),
            launcher_revision: None,
            launcher_checked: None,
            launcher_catalog: None,
            note: None,
            nodes: Vec::new(),
        }
    }
    pub(super) fn invalidate_launchers(&mut self) {
        self.launcher_revision = None;
    }
    pub(super) fn menu_open(&self) -> bool {
        self.start_menu.open() || self.classic_menu_open()
    }
    pub(super) fn classic_menu_open(&self) -> bool {
        self.menus().iter().any(|m| m.widget().get_mapped())
    }
    pub(super) fn start_animating(&self) -> bool {
        self.start_menu.animating()
    }
    pub(super) fn menus(&self) -> Vec<Menu> {
        self.submenus
            .iter()
            .chain(&self.launcher_menus)
            .cloned()
            .collect()
    }
    pub(super) fn status(&self, root: &Menu) -> serde_json::Value {
        fn nodes(v: &[MenuNode]) -> serde_json::Value {
            serde_json::Value::Array(
                v.iter()
                    .map(|n| match n {
                        MenuNode::Application(id) => serde_json::json!({"desktop_id":id}),
                        MenuNode::Menu {
                            id, name, children, ..
                        } => serde_json::json!({"id":id,"name":name,"children":nodes(children)}),
                        MenuNode::Separator => serde_json::json!({"separator":true}),
                    })
                    .collect(),
            )
        }
        serde_json::json!({"start":self.start_menu.status(),"open":self.start_menu.open() || root.widget().get_mapped(),"selected":root.shell().get_selected_item().and_then(|i|i.get_label().ok().flatten()),"submenus":self.submenus.iter().map(|m|serde_json::json!({"open":m.widget().get_mapped(),"selected":m.shell().get_selected_item().and_then(|i|i.get_label().ok().flatten())})).collect::<Vec<_>>(),"revision":self.revision,"settings":self.settings.value(),"menu":nodes(&self.nodes),"note":self.note})
    }
}

impl OutputSurfaces {
    pub(super) fn refresh_applications(
        &mut self,
        app: &Rc<App>,
        pointer: Option<(i64, i64, u16)>,
    ) -> Result<()> {
        let mut settings = app
            .customization
            .borrow()
            .store
            .panels
            .get(&self.panel_key)
            .map(|p| p.applications.clone())
            .unwrap_or_default();
        // A wide Start caption would widen every homogeneous column and
        // push plugins off a vertical panel. Keep the saved preference intact.
        if self.layout.as_ref().is_some_and(|l| !l.mode.horizontal())
            && !settings.button_icon.is_empty()
        {
            settings.show_title = false;
        }
        let start_size = self.panel_icon_size(START_SIZE);
        let view = &mut self.applications_view;
        if let Some((image, previous, previous_size)) = &mut view.start {
            use hex_toolkit::widget::WidgetStateFlags;
            let flags = view.button.widget().get_state_flags();
            let hovering = if let (Some(panel), Some(placement), Some((px, py, _))) =
                (&self.panel, &self.placement, pointer)
            {
                let button = view.button.widget();
                let alloc = button.allocation();
                let x = placement.scale.unscale_edge(px - placement.bounds.x())?;
                let y = placement.scale.unscale_edge(py - placement.bounds.y())?;
                button.get_mapped()
                    && button
                        .translate_coordinates(&panel.widget(), 0, 0)?
                        .is_some_and(|(left, top)| {
                            (i64::from(left)..i64::from(left) + i64::from(alloc.width)).contains(&x)
                                && (i64::from(top)..i64::from(top) + i64::from(alloc.height))
                                    .contains(&y)
                        })
            } else {
                false
            };
            let state = if view.start_menu.open() || self.application_menu.widget().get_mapped() {
                StartState::Open
            } else if hovering
                || flags.contains(WidgetStateFlags::PRELIGHT)
                || flags.contains(WidgetStateFlags::FOCUSED)
            {
                StartState::Ready
            } else {
                StartState::Idle
            };
            if state != *previous || *previous_size != start_size {
                image.set_icon_provider(Some(PanelMark::provider(Symbol::Start(state))))?;
                image.set_pixel_size(start_size as i32)?;
                *previous = state;
                *previous_size = start_size;
            }
        }
        if view.checked.is_some_and(|t| t.elapsed() < RESCAN_INTERVAL) && view.settings == settings
        {
            return Ok(());
        }
        if self.application_menu.widget().get_mapped() || view.menu_open() {
            return Ok(());
        }
        view.checked = Some(Instant::now());
        if !view.sources.changed(&app.directories, settings.custom_file.as_deref())
            && view.settings == settings && view.revision.is_some() && view.note.is_none()
        {
            return Ok(());
        }
        let inventory = match MenuInventory::load(&app.directories, &languages(), &settings) {
            Ok(inventory) => inventory,
            Err(error) => {
                view.note = Some(error.to_string());
                return Ok(());
            }
        };
        view.note = None;
        if view.revision == Some(inventory.model.revision) && view.settings == settings {
            return Ok(());
        }
        let (menu, submenus) =
            app.menu_for_inventory(&inventory, &settings, Some(&self.panel_key))?;
        if let Some(layout) = &self.layout {
            view.start_menu.set_policy(
                app, settings.clone(), &inventory, self.placement.as_ref(), layout.edge,
            );
        }
        let content = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        view.start = None;
        if !settings.button_icon.is_empty() {
            add(
                &content,
                OwnedWidget::new(
                    if settings.button_icon == "applications-other" && settings.title == "Start" {
                        let image = mark(Symbol::Start(StartState::Idle), start_size)?;
                        view.start = Some((image.clone(), StartState::Idle, start_size));
                        image
                    } else {
                        app.application_image(&settings.button_icon)?
                    },
                ),
                false,
            )?;
        }
        if settings.show_title {
            let caption = Label::new(&settings.title);
            caption
                .widget()
                .get_style_context()?
                .add_class("hex-start")?;
            add(&content, OwnedWidget::new(caption), false)?;
        }
        content.widget().show_all()?;
        view.button.set_child(Some(&OwnedWidget::new(content)))?;
        view.button
            .widget()
            .set_tooltip_text(settings.tooltips.then_some("Applications"))?;
        self.application_menu = menu;
        view.submenus = submenus;
        view.revision = Some(inventory.model.revision);
        view.settings = settings;
        view.nodes = inventory.model.entries;
        Ok(())
    }

    pub(super) fn refresh_launchers(&mut self, app: &Rc<App>) -> Result<()> {
        if self.panel.is_none() || self.applications_view.menu_open() {
            return Ok(());
        }
        let record = app
            .customization
            .borrow()
            .store
            .panels
            .get(&self.panel_key)
            .cloned()
            .unwrap_or_default();
        if self
            .applications_view
            .launcher_checked
            .is_none_or(|t| t.elapsed() >= RESCAN_INTERVAL)
        {
            let view = &mut self.applications_view;
            if view.launcher_sources.changed(&app.directories, None) || view.launcher_catalog.is_none() {
                let roots = app.directories.data.iter()
                    .map(|p| p.join("applications"))
                    .collect::<Vec<_>>();
                view.launcher_catalog = Some(ApplicationCatalog::load(
                    &roots,
                    &app.directories.desktops,
                    &languages(),
                )?);
            }
            self.applications_view.launcher_checked = Some(Instant::now());
        }
        let catalog = self.applications_view.launcher_catalog.as_ref().unwrap();
        let mut revision = std::collections::hash_map::DefaultHasher::new();
        let mut entries = Vec::new();
        for binding in &record.launchers {
            let settings = record
                .launcher_settings
                .get(&binding.id)
                .cloned()
                .unwrap_or_default();
            binding.id.hash(&mut revision);
            binding.desktop_id.hash(&mut revision);
            settings.value().to_string().hash(&mut revision);
            let ids = std::iter::once(&binding.desktop_id)
                .chain(settings.entries.iter())
                .cloned()
                .collect::<Vec<_>>();
            let applications = ids
                .iter()
                .map(|id| {
                    if app.panel_items.borrow().imports.contains_key(id) {
                        app.launcher_entry(id).ok()
                    } else {
                        catalog.entries.get(id).cloned()
                    }
                })
                .collect::<Vec<_>>();
            applications.hash(&mut revision);
            entries.push((binding.clone(), settings, ids, applications));
        }
        let icon_size = self.action_icon_size(DEFAULT_ICON_SIZE);
        icon_size.hash(&mut revision);
        let revision = revision.finish();
        if self.applications_view.launcher_revision == Some(revision) {
            return Ok(());
        }
        clear(&self.launcher_box)?;
        self.applications_view.launcher_menus.clear();
        for (index, (binding, settings, ids, entries)) in entries.into_iter().enumerate() {
            let row = WidgetBox::new(BoxOrientation::Horizontal, 0);
            row.widget()
                .set_name(Some(&format!("panel-launcher-{index}")))?;
            let entry = entries[0].as_ref();
            let caption = entry
                .map(|a| a.name.as_str())
                .unwrap_or(&binding.desktop_id);
            let button = Button::new(if settings.show_label { caption } else { "" });
            button
                .widget()
                .set_name(Some(&format!("launcher-launch-{}", binding.id)))?;
            button
                .widget()
                .set_tooltip_text(settings.tooltips.then_some(caption))?;
            button.widget().set_sensitive(entry.is_some())?;
            if let Some(icon) = entry.and_then(|a| a.icon.as_deref()) {
                let image = match binding.desktop_id.as_str() {
                    "thunar.desktop" | "org.gnome.Nautilus.desktop" => mark(Symbol::Folder, icon_size)?,
                    "xfce4-terminal.desktop" | "debian-xterm.desktop" => {
                        mark(Symbol::Terminal, icon_size)?
                    }
                    "xfce4-web-browser.desktop" => mark(Symbol::Browser, icon_size)?,
                    _ => app.application_image(icon)?,
                };
                image.set_pixel_size(icon_size as i32)?;
                button.set_image(Some(&image))?;
                button.set_always_show_image(true)?;
            }
            let menu = Menu::new(&app.menus)?;
            for (id, application) in ids.iter().zip(&entries) {
                let item = MenuItem::new_with_label(
                    application.as_ref().map(|a| a.name.as_str()).unwrap_or(id),
                )?;
                item.widget().set_sensitive(application.is_some())?;
                item.widget()
                    .set_name(Some(&format!("launcher-entry-{id}")))?;
                app.connect_launcher_drop(&item.widget(), &self.panel_key, binding.id, id)?;
                let (weak, home, id, stable) = (
                    Rc::downgrade(app),
                    self.panel_key.clone(),
                    id.clone(),
                    binding.id,
                );
                item.connect_activate(move |_| {
                    if let Some(app) = weak.upgrade() {
                        app.report(app.activate_launcher(&home, stable, &id, &[], None));
                    }
                });
                menu.shell().append(&item)?;
            }
            if let Some(entry) = entry {
                for action in &entry.actions {
                    let item = MenuItem::new_with_label(&action.name)?;
                    let (weak, home, id, action, stable) = (
                        Rc::downgrade(app),
                        self.panel_key.clone(),
                        binding.desktop_id.clone(),
                        action.id.clone(),
                        binding.id,
                    );
                    item.connect_activate(move |_| {
                        if let Some(app) = weak.upgrade() {
                            app.report(app.activate_launcher(
                                &home,
                                stable,
                                &id,
                                &[],
                                Some(&action),
                            ));
                        }
                    });
                    menu.shell().append(&item)?;
                }
            }
            let preferences = MenuItem::new_with_label("Launcher preferences…")?;
            let (weak, home, stable) = (Rc::downgrade(app), self.panel_key.clone(), binding.id);
            preferences.connect_activate(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.report(app.launcher_preferences(&home, stable));
                }
            });
            menu.shell().append(&preferences)?;
            menu.widget().show_all()?;
            if ids.len() <= 1 || settings.internal_arrow {
                menu.attach_to_widget(&row.widget(), None)?;
            }
            let popup = menu.clone();
            row.widget().connect_specific_event(
                hex_toolkit::widget::WidgetEventKind::ButtonPress,
                move |e| {
                    if e.event.get_button() == Some(SECONDARY_BUTTON) {
                        let _ = popup.popup_at_pointer(Some(&e.event));
                        true
                    } else {
                        false
                    }
                },
            )?;
            let (weak, home, id, stable) = (
                Rc::downgrade(app),
                self.panel_key.clone(),
                binding.desktop_id.clone(),
                binding.id,
            );
            if settings.internal_arrow && ids.len() > 1 {
                let popup = menu.clone();
                button.connect_clicked(move |_| {
                    let _ = popup.popup_at_pointer(None);
                })?;
            } else {
                button.connect_clicked(move |_| {
                    if let Some(app) = weak.upgrade() {
                        app.report(app.activate_launcher(&home, stable, &id, &[], None));
                    }
                })?;
            }
            app.connect_launcher_drop(
                &button.widget(),
                &self.panel_key,
                binding.id,
                &binding.desktop_id,
            )?;
            app.connect_launcher_drop(
                &row.widget(),
                &self.panel_key,
                binding.id,
                &binding.desktop_id,
            )?;
            add(&row, OwnedWidget::new(button), false)?;
            if ids.len() > 1 && !settings.internal_arrow {
                let arrow = MenuButton::new();
                arrow.set_caption("▾")?;
                arrow.set_popup(Some(&menu))?;
                arrow
                    .widget()
                    .set_name(Some(&format!("launcher-menu-{}", binding.id)))?;
                add(&row, OwnedWidget::new(arrow), false)?;
            }
            self.applications_view.launcher_menus.push(menu);
            add(&self.launcher_box, OwnedWidget::new(row), false)?;
        }
        self.applications_view.launcher_revision = Some(revision);
        self.launcher_box.widget().show_all()?;
        Ok(())
    }
}

pub(super) fn languages() -> Vec<String> {
    let values = std::env::var("LANGUAGE")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            ["LC_ALL", "LC_MESSAGES", "LANG"]
                .iter()
                .find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()))
                .unwrap_or_default()
        });
    let mut result = Vec::new();
    for value in values.split(':') {
        let value = value.split('.').next().unwrap_or(value);
        result.push(value.to_owned());
        if let Some((base, _)) = value.split_once('_') {
            result.push(base.to_owned());
        }
    }
    result
}

impl App {
    pub(super) fn application_image(&self, icon: &str) -> Result<Image> {
        let image = Image::new_from_icon_name(
            Some(icon),
            hex_toolkit::icon_set::IconSize::MENU,
            Rc::new(DeviceIcons(self.runtime.window_environment().icon_theme())),
        )?;
        image.set_pixel_size(DEFAULT_ICON_SIZE)?;
        Ok(image)
    }
    pub(in super::super) fn menu(self: &Rc<Self>) -> Result<Menu> {
        let settings = ApplicationsSettings::default();
        let inventory = MenuInventory::load(&self.directories, &languages(), &settings)?;
        Ok(self.menu_for_inventory(&inventory, &settings, None)?.0)
    }
    pub(super) fn open_desktop_id(&self, id: &str, policy: &ApplicationsSettings) -> Result<()> {
        let inventory = MenuInventory::load(&self.directories, &languages(), policy)?;
        fn includes(nodes: &[MenuNode], id: &str) -> bool {
            nodes.iter().any(|n| match n {
                MenuNode::Application(s) => s == id,
                MenuNode::Menu { children, .. } => includes(children, id),
                _ => false,
            })
        }
        if !includes(&inventory.model.entries, id) {
            return Err("Application was removed from the menu".into());
        }
        let a = inventory
            .catalog
            .entries
            .get(id)
            .ok_or("Application was removed or hidden")?;
        let plan = launch_plan(a, &[], None)?;
        if self.display.is_wayland() {
            hex_toolkit::panel_applications::execute_plan_wayland(plan)?;
        } else {
            execute_plan(plan, &self.display.get_name())?;
        }
        Ok(())
    }
    fn menu_for_inventory(
        self: &Rc<Self>,
        inventory: &MenuInventory,
        settings: &ApplicationsSettings,
        panel_key: Option<&str>,
    ) -> Result<(Menu, Vec<Menu>)> {
        let menu = self.menu_base()?;
        let mut submenus = Vec::new();
        self.append_application_nodes(
            &menu,
            &inventory.model.entries,
            &inventory.catalog,
            settings,
            &mut submenus,
        )?;
        menu.widget().show_all()?;
        // Keep the viewport negotiated by move_to_rect. A subsequent toplevel
        // layout must not grow a scrolling menu back to its full content height
        // over the panel. Reapply on each placement, including density changes.
        for (index, popup) in std::iter::once(&menu).chain(&submenus).enumerate() {
            // Only the Start menu follows the panel. Context menus and submenus
            // retain the native pointer or parent-item anchor.
            let key = panel_key.filter(|_| index == 0).map(str::to_owned);
            let app = Rc::downgrade(self);
            popup.connect_popped_up_after(move |event| {
                let (Some(app), Some(bounds), Some(binding)) = (
                    app.upgrade(),
                    event.geometry.final_rect,
                    event.menu.native_popup(),
                ) else {
                    return;
                };
                let bounds = key
                    .as_ref()
                    .and_then(|key| {
                        let surfaces = app.surfaces.try_borrow().ok()?;
                        let surface = surfaces.get(key)?;
                        if surface.layout.as_ref()?.edge != PanelEdge::Bottom {
                            return None;
                        }
                        let panel = surface.placement.as_ref()?;
                        let output = hexface_display::placement::Output {
                            bounds: panel.region,
                            scale: panel.scale,
                        };
                        output
                            .fit_bottom_menu(
                                panel.bounds,
                                bounds.x(),
                                bounds.width(),
                                bounds.height(),
                            )
                            .ok()
                    })
                    .unwrap_or(bounds);
                let native = binding.native();
                app.runtime.context().spawn_local(async move {
                    if !native.owner().widget().is_destroyed() {
                        let _ = native.set_physical_bounds(Some(bounds)).await;
                    }
                });
            });
        }
        Ok((menu, submenus))
    }
    fn append_application_nodes(
        self: &Rc<Self>,
        menu: &Menu,
        nodes: &[MenuNode],
        catalog: &ApplicationCatalog,
        settings: &ApplicationsSettings,
        submenus: &mut Vec<Menu>,
    ) -> Result<()> {
        for node in nodes {
            if matches!(node, MenuNode::Separator) {
                menu.shell()
                    .append(&hex_toolkit::menu::SeparatorMenuItem::new()?.menu_item())?;
                continue;
            }
            let (caption, icon, tooltip) = match node {
                MenuNode::Application(id) => {
                    let Some(a) = catalog.entries.get(id) else {
                        continue;
                    };
                    (
                        if settings.generic_names && !a.generic_name.is_empty() {
                            a.generic_name.as_str()
                        } else {
                            a.name.as_str()
                        },
                        a.icon.as_deref(),
                        a.comment.as_str(),
                    )
                }
                MenuNode::Menu { name, icon, .. } => {
                    (name.as_str(), icon.as_deref(), name.as_str())
                }
                MenuNode::Separator => unreachable!(),
            };
            let image_item = hex_toolkit::menu::ImageMenuItem::new_with_label(caption)?;
            if settings.icons {
                if let Some(icon) = icon {
                    let image = self.application_image(icon)?;
                    image_item.set_image(Some(&image))?;
                    // ImageMenuItem adopts the GTK menu size; the application chooses its size.
                    image.set_pixel_size(DEFAULT_ICON_SIZE)?;
                    image_item.set_always_show_image(true)?;
                }
            }
            let item = image_item.item();
            item.widget()
                .set_tooltip_text(settings.tooltips.then_some(tooltip))?;
            match node {
                MenuNode::Application(id) => {
                    item.widget().set_name(Some(&format!("application-{id}")))?;
                    let (weak, id, policy) = (Rc::downgrade(self), id.clone(), settings.clone());
                    item.connect_activate(move |_| {
                        if let Some(app) = weak.upgrade() {
                            app.report((|| -> Result<()> {
                                app.open_desktop_id(&id, &policy)?;
                                Ok(())
                            })());
                        }
                    });
                }
                MenuNode::Menu { children, .. } => {
                    let child = Menu::new(&self.menus)?;
                    self.append_application_nodes(&child, children, catalog, settings, submenus)?;
                    child.widget().show_all()?;
                    item.set_submenu(Some(&child))?;
                    submenus.push(child);
                }
                MenuNode::Separator => (),
            }
            menu.shell().append(&item)?;
        }
        Ok(())
    }
    pub(in super::super) fn launcher_entry(&self, id: &str) -> Result<ApplicationEntry> {
        let original = self.panel_items.borrow().imports.get(id).cloned();
        if let Some(original) = original {
            let path = PanelItems::imports_path_for(&self.config)
                .join(id)
                .join("applications")
                .join(&original);
            return ApplicationEntry::read(
                &original,
                &path,
                &self.directories.desktops,
                &languages(),
            )?
            .ok_or_else(|| "Launcher entry was removed".into());
        }
        let roots = self
            .directories
            .data
            .iter()
            .map(|p| p.join("applications"))
            .collect::<Vec<_>>();
        ApplicationCatalog::load(&roots, &self.directories.desktops, &languages())?
            .entries
            .remove(id)
            .ok_or_else(|| "Launcher entry was removed".into())
    }
    fn activate_launcher(
        self: &Rc<Self>,
        home: &str,
        stable: u64,
        id: &str,
        uris: &[String],
        action: Option<&str>,
    ) -> Result<()> {
        let path = PanelCustomizationStore::path_for(&self.config);
        let store = PanelCustomizationStore::load(&path)?;
        let panel = store.panels.get(home).ok_or("Panel was removed")?;
        let binding = panel
            .launchers
            .iter()
            .find(|l| l.id == stable)
            .ok_or("Launcher was removed")?;
        let settings = panel
            .launcher_settings
            .get(&stable)
            .cloned()
            .unwrap_or_default();
        if binding.desktop_id != id && !settings.entries.iter().any(|e| e == id) {
            return Err("Launcher membership changed".into());
        }
        let panels = PanelItems::load(&PanelItems::path_for(&self.config))?;
        let index = panel.launchers.iter().position(|l| l.id == stable).unwrap();
        if panels.panels.get(home).and_then(|p| p.launchers.get(index)) != Some(&binding.desktop_id)
        {
            return Err("Launcher membership changed".into());
        }
        let entry = self.launcher_entry(id)?;
        let plan = launch_plan(&entry, uris, action)?;
        if self.display.is_wayland() {
            hex_toolkit::panel_applications::execute_plan_wayland(plan)?;
        } else {
            execute_plan(plan, &self.display.get_name())?;
        }
        if settings.move_first && binding.desktop_id != id && action.is_none() && !panel.locked {
            let mut updated = store.clone();
            let p = updated.panels.get_mut(home).unwrap();
            let binding = p.launchers.iter_mut().find(|l| l.id == stable).unwrap();
            if !binding.desktop_id.starts_with("hexface-import-") {
                let old = std::mem::replace(&mut binding.desktop_id, id.to_owned());
                let opts = p.launcher_settings.get_mut(&stable).unwrap();
                *opts.entries.iter_mut().find(|s| *s == id).unwrap() = old;
                let mut next = panels.clone();
                let index = panel.launchers.iter().position(|l| l.id == stable).unwrap();
                next.panels.get_mut(home).ok_or("Panel removed")?.launchers[index] = id.to_owned();
                let plugins =
                    PanelPluginRegistry::load(&PanelPluginRegistry::path_for(&self.config))?;
                commit_customization(
                    &self.config,
                    &store,
                    &updated,
                    &panels,
                    &next,
                    &plugins,
                    &plugins,
                )?;
            }
        }
        Ok(())
    }
    fn connect_launcher_drop(
        self: &Rc<Self>,
        widget: &WidgetState,
        home: &str,
        stable: u64,
        id: &str,
    ) -> Result<()> {
        let targets = [SelectionTargetEntry::new(
            "text/uri-list",
            SelectionTargetFlags::default(),
            URI_TARGET,
        )?];
        widget.drag_dest_set(
            WidgetDragDefaults::new(
                WidgetDragDefaults::MOTION.bits() | WidgetDragDefaults::HIGHLIGHT.bits(),
            )?,
            Some(&targets),
            GdkDragActions::new([GdkDragAction::Copy]),
        )?;
        let context = self.runtime.context().clone();
        widget.connect_drag_drop(false, move |event| {
            let WidgetDragDataContext::Destination(drop) = &event.context else {
                return false;
            };
            let Some(service) = event.widget.drop_selection_service(drop) else {
                return false;
            };
            let request = event.widget.drag_get_data(
                drop,
                &service,
                SelectionTarget::new("text/uri-list").expect("static URI target"),
                event.position,
                event.time,
            );
            let (drop, time) = (drop.clone(), event.time);
            context.spawn_local(async move {
                if let Ok(request) = request {
                    if request.await.is_ok() {
                        return;
                    }
                }
                let _ = drag_finish(&drop, &service, false, false, time).await;
            });
            true
        })?;
        let (weak, home, id, context) = (
            Rc::downgrade(self),
            home.to_owned(),
            id.to_owned(),
            self.runtime.context().clone(),
        );
        widget.connect_drag_data_received(false, move |received| {
            let WidgetDragDataContext::Destination(drop) = &received.event.context else {
                return;
            };
            let Some(service) = received.event.widget.drop_selection_service(drop) else {
                return;
            };
            let result = (|| -> Result<()> {
                let app = weak.upgrade().ok_or("Panel closed")?;
                if app.customization.borrow().drag_active() {
                    return Err("Panel item drag is not a file drop".into());
                }
                let data = received.data()?;
                if data.get_length() <= 0 || data.get_length() as usize > MAX_DROP_BYTES {
                    return Err("Drop URI data limit".into());
                }
                let uris = data.uris()?;
                validate_uris(&uris)?;
                app.activate_launcher(&home, stable, &id, &uris, None)
            })();
            let success = result.is_ok();
            if let Err(error) = result {
                if let Some(app) = weak.upgrade() {
                    app.error_dialog(&error.to_string());
                }
            }
            let (drop, time) = (drop.clone(), received.event.time);
            context.spawn_local(async move {
                let _ = drag_finish(&drop, &service, success, false, time).await;
            });
        })?;
        Ok(())
    }
    pub(in super::super) fn application_controls(
        self: &Rc<Self>,
        root: &WidgetBox,
        home: &str,
    ) -> Result<()> {
        let button = Button::new("Applications menu and launcher preferences");
        button
            .widget()
            .set_name(Some("panel-applications-preferences-open"))?;
        let (weak, home) = (Rc::downgrade(self), home.to_owned());
        button.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report(app.application_preferences(&home));
            }
        })?;
        add(root, OwnedWidget::new(button), false)
    }
    fn application_preferences(self: &Rc<Self>, home: &str) -> Result<()> {
        let store =
            PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&self.config))?;
        let panel = store.panels.get(home).ok_or("Panel removed")?;
        let initial = panel.applications.clone();
        let root = column();
        let mut fields = Vec::new();
        for (caption, key, value) in [
            (
                "Custom menu file (empty uses XDG menu)",
                "custom_file",
                initial
                    .custom_file
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ),
            ("Button title", "title", initial.title.clone()),
            ("Button icon", "button_icon", initial.button_icon.clone()),
        ] {
            add(&root, OwnedWidget::new(Label::new(caption)), false)?;
            let entry = Entry::new(&value)?;
            entry
                .widget()
                .set_name(Some(&format!("applications-setting-{key}")))?;
            add(&root, OwnedWidget::new(entry.clone()), false)?;
            fields.push(entry);
        }
        let mut checks = Vec::new();
        for (caption, key, value) in [
            (
                "Show generic application names",
                "generic_names",
                initial.generic_names,
            ),
            ("Show menu icons", "icons", initial.icons),
            ("Show tooltips", "tooltips", initial.tooltips),
            ("Show button title", "show_title", initial.show_title),
        ] {
            let button = CheckButton::new(caption);
            button.set_active(value)?;
            button
                .widget()
                .set_name(Some(&format!("applications-setting-{key}")))?;
            add(&root, OwnedWidget::new(button.clone()), false)?;
            checks.push(button);
        }
        let save = Button::new("Save application menu");
        save.widget().set_name(Some("applications-settings-save"))?;
        let (weak, home_save) = (Rc::downgrade(self), home.to_owned());
        save.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report((|| -> Result<()> {
                    app.ensure_panel_layout_unlocked(&home_save)?;
                    let path = PanelCustomizationStore::path_for(&app.config);
                    let mut store = PanelCustomizationStore::load(&path)?;
                    let p = store.panels.get_mut(&home_save).ok_or("Panel removed")?;
                    if p.applications != initial {
                        return Err("Application preferences changed; reopen this dialog".into());
                    }
                    let custom = fields[0].get_text()?;
                    let s = ApplicationsSettings {
                        custom_file: (!custom.is_empty()).then(|| PathBuf::from(custom)),
                        title: fields[1].get_text()?,
                        button_icon: fields[2].get_text()?,
                        generic_names: checks[0].is_active(),
                        icons: checks[1].is_active(),
                        tooltips: checks[2].is_active(),
                        show_title: checks[3].is_active(),
                    };
                    MenuInventory::load(&app.directories, &languages(), &s)?;
                    p.applications = s;
                    store.save(&path)?;
                    app.refresh()
                })());
            }
        })?;
        add(&root, OwnedWidget::new(save), false)?;
        for launcher in &panel.launchers {
            let button = Button::new(format!("Launcher: {}", launcher.desktop_id));
            let (weak, home, stable) = (Rc::downgrade(self), home.to_owned(), launcher.id);
            button.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.report(app.launcher_preferences(&home, stable));
                }
            })?;
            add(&root, OwnedWidget::new(button), false)?;
        }
        self.dialog("Applications menu preferences — Hexface", &root)?;
        Ok(())
    }
    fn launcher_preferences(self: &Rc<Self>, home: &str, stable: u64) -> Result<()> {
        let store =
            PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&self.config))?;
        let panel = store.panels.get(home).ok_or("Panel removed")?;
        let binding = panel
            .launchers
            .iter()
            .find(|l| l.id == stable)
            .ok_or("Launcher removed")?
            .clone();
        let initial = panel
            .launcher_settings
            .get(&stable)
            .cloned()
            .unwrap_or_default();
        let root = column();
        add(
            &root,
            OwnedWidget::new(Label::new(format!("Primary: {}", binding.desktop_id))),
            false,
        )?;
        add(
            &root,
            OwnedWidget::new(Label::new(
                "Additional installed desktop IDs (semicolon separated)",
            )),
            false,
        )?;
        let entries = Entry::new(&initial.entries.join(";"))?;
        entries
            .widget()
            .set_name(Some("launcher-setting-entries"))?;
        add(&root, OwnedWidget::new(entries.clone()), false)?;
        let mut checks = Vec::new();
        for (caption, key, value) in [
            ("Show label", "show_label", initial.show_label),
            ("Show tooltips", "tooltips", initial.tooltips),
            (
                "Move selected application to primary",
                "move_first",
                initial.move_first,
            ),
            (
                "Main button opens group menu",
                "internal_arrow",
                initial.internal_arrow,
            ),
        ] {
            let button = CheckButton::new(caption);
            button.set_active(value)?;
            button
                .widget()
                .set_name(Some(&format!("launcher-setting-{key}")))?;
            add(&root, OwnedWidget::new(button.clone()), false)?;
            checks.push(button);
        }
        let save = Button::new("Save launcher");
        save.widget().set_name(Some("launcher-settings-save"))?;
        let (weak, home) = (Rc::downgrade(self), home.to_owned());
        save.connect_clicked(move |_|{if let Some(app)=weak.upgrade(){app.report((||->Result<()>{
            app.ensure_panel_layout_unlocked(&home)?;
            let path=PanelCustomizationStore::path_for(&app.config);let mut store=PanelCustomizationStore::load(&path)?;
            let p=store.panels.get_mut(&home).ok_or("Panel removed")?;
            if !p.launchers.contains(&binding) || p.launcher_settings.get(&stable).cloned().unwrap_or_default()!=initial{return Err("Launcher changed; reopen preferences".into());}
            let s=LauncherSettings{entries:entries.get_text()?.split(';').map(str::trim).filter(|s|!s.is_empty()).map(str::to_owned).collect(),
                show_label:checks[0].is_active(),tooltips:checks[1].is_active(),move_first:checks[2].is_active(),internal_arrow:checks[3].is_active()};
            s.validate()?;
            if s.entries.contains(&binding.desktop_id){return Err("Primary entry cannot be repeated in its menu".into());}
            if s.move_first && binding.desktop_id.starts_with("hexface-import-"){return Err("Imported primary launchers retain their original identity; disable move-first".into());}
            for id in &s.entries{app.launcher_entry(id)?;}
            p.launcher_settings.insert(stable,s);store.save(&path)?;app.refresh()
        })());}})?;
        add(&root, OwnedWidget::new(save), false)?;
        self.dialog("Launcher preferences — Hexface", &root)?;
        Ok(())
    }
}
