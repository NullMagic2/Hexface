//! Module: hexface.apps.auxiliary_menus
//! Purpose: Present directory/window plugin menus and checked preference edits.
//! Created: 2026-12-07
//! Architecture: Fresh registry/composition checks fence callbacks. Bounded filesystem snapshots
//! and current EWMH observations feed installed SDK menus; no legacy plugin ABI is loaded.

use super::*;
use hex_toolkit::desktop_shell::DesktopTaskAction;
use hex_toolkit::panel_customization::{PanelCustomizationStore, PanelItemId};
use hex_toolkit::panel_menus::*;
use hex_toolkit::panel_plugins::{PanelPluginRegistry, PluginSettings};
use hex_toolkit::widget::WidgetState;
use std::collections::BTreeSet;

impl App {
    pub(super) fn auxiliary_menu_status(&self) -> serde_json::Value {
        let menus = self.plugin_menus.borrow();
        serde_json::json!({"generation":self.plugin_menu_generation.get(),"open":menus.iter().any(|m|m.widget().get_mapped()),"selected":menus.iter().filter(|m|m.widget().get_mapped()).find_map(|m|m.shell().get_selected_item().and_then(|i|i.get_label().ok().flatten()))})
    }

    pub(super) fn menu_current(&self, id: u64, settings: &PluginSettings) -> Result<bool> {
        let registry = PanelPluginRegistry::load(&PanelPluginRegistry::path_for(&self.config))?;
        let Some(item) = registry
            .instances
            .iter()
            .find(|p| p.id == id && p.settings == *settings)
        else {
            return Ok(false);
        };
        let custom =
            PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&self.config))?;
        Ok(custom.panels.get(&item.output).is_none_or(|p| {
            p.items
                .iter()
                .find(|i| i.id == PanelItemId::Plugin(id))
                .is_none_or(|i| i.enabled)
        }))
    }
    pub(super) fn popup_auxiliary(self: &Rc<Self>, id: u64, anchor: &WidgetState) -> Result<()> {
        let registry = PanelPluginRegistry::load(&PanelPluginRegistry::path_for(&self.config))?;
        let item = registry
            .instances
            .iter()
            .find(|p| p.id == id)
            .ok_or("Menu instance disappeared")?;
        if !self.menu_current(id, &item.settings)? {
            return Ok(());
        }
        let previous = std::mem::take(&mut *self.plugin_menus.borrow_mut());
        for menu in previous {
            if menu.widget().is_destroyed() {
                continue;
            }
            menu.popdown()?;
            menu.widget().destroy();
        }
        let mut menus = Vec::new();
        let root = Menu::new(&self.menus)?;
        match &item.settings {
            PluginSettings::Directory(settings) => {
                let mut budget = MAX_DIRECTORY_ITEMS;
                let mut seen = BTreeSet::new();
                self.directory_nodes(
                    id,
                    settings,
                    &settings.base,
                    None,
                    &root,
                    &mut menus,
                    &mut seen,
                    &mut budget,
                    0,
                )?;
            }
            PluginSettings::Windows(settings) => {
                let (scene, metadata) = self.task_scene()?;
                let urgent = metadata
                    .iter()
                    .filter(|(_, m)| m.urgent)
                    .map(|(id, _)| *id)
                    .collect::<BTreeSet<_>>();
                let mut windows = settings.windows(&scene, &urgent);
                windows.sort_by_key(|t| {
                    (
                        t.workspace.unwrap_or(scene.workspace),
                        t.title.to_lowercase(),
                        t.window,
                    )
                });
                let mut workspace = None;
                for task in &windows {
                    let group = task.workspace.unwrap_or(scene.workspace);
                    if settings.workspace_names && workspace != Some(group) {
                        let title = scene
                            .workspace_names
                            .get(group as usize)
                            .cloned()
                            .unwrap_or_else(|| format!("Workspace {}", group + 1));
                        let header = MenuItem::new_with_label(&title)?;
                        let (weak, original) = (Rc::downgrade(self), item.settings.clone());
                        header.connect_activate(move |_| {
                            if let Some(app) = weak.upgrade() {
                                app.report((|| -> Result<()> {
                                    if app.menu_current(id, &original)? {
                                        app.runtime.context().wait_future(
                                            app.backend.switch_workspace(group),
                                            NATIVE_TIMEOUT,
                                        )??;
                                    }
                                    Ok(())
                                })());
                            }
                        });
                        root.shell().append(&header)?;
                        workspace = Some(group);
                    }
                    let title = format!(
                        "{}{}{}",
                        if urgent.contains(&task.window) {
                            "! "
                        } else {
                            ""
                        },
                        if task.minimized { "[minimized] " } else { "" },
                        task.title
                    );
                    let row = MenuItem::new_with_label(&title)?;
                    row.widget()
                        .set_name(Some(&format!("windowmenu-window-{}", task.window)))?;
                    let (weak, original, window, settings) = (
                        Rc::downgrade(self),
                        item.settings.clone(),
                        task.window,
                        settings.clone(),
                    );
                    row.connect_activate(move |_| {
                        if let Some(app) = weak.upgrade() {
                            app.report((|| -> Result<()> {
                                if !app.menu_current(id, &original)? {
                                    return Ok(());
                                }
                                let (fresh, meta) = app.task_scene()?;
                                let urgent = meta
                                    .iter()
                                    .filter(|(_, m)| m.urgent)
                                    .map(|(id, _)| *id)
                                    .collect();
                                let Some(task) = fresh.tasks.iter().find(|t| {
                                    t.window == window && settings.includes(t, &fresh, &urgent)
                                }) else {
                                    return Ok(());
                                };
                                if let Some(workspace) =
                                    task.workspace.filter(|w| *w != fresh.workspace)
                                {
                                    app.runtime.context().wait_future(
                                        app.backend.switch_workspace(workspace),
                                        NATIVE_TIMEOUT,
                                    )??;
                                }
                                if let Err(e) = app.runtime.context().wait_future(
                                    app.backend.task_action(window, DesktopTaskAction::Activate),
                                    NATIVE_TIMEOUT,
                                )? {
                                    if app.task_scene()?.0.tasks.iter().any(|t| t.window == window)
                                    {
                                        return Err(e);
                                    }
                                }
                                Ok(())
                            })());
                        }
                    });
                    root.shell().append(&row)?;
                }
                if windows.is_empty() {
                    append_note(&root, "No matching windows")?;
                }
            }
            _ => return Err("This instance has no directory/window menu".into()),
        }
        root.attach_to_widget(anchor, None)?;
        root.widget().show_all()?;
        root.popup_at_widget(
            anchor,
            hex_toolkit::gdk_window::GdkGravity::SouthWest,
            hex_toolkit::gdk_window::GdkGravity::NorthWest,
        )?;
        menus.push(root);
        *self.plugin_menus.borrow_mut() = menus;
        self.plugin_menu_generation
            .set(self.plugin_menu_generation.get().wrapping_add(1));
        Ok(())
    }
    fn directory_nodes(
        self: &Rc<Self>,
        id: u64,
        settings: &DirectorySettings,
        path: &std::path::Path,
        root: Option<&DirectoryEntry>,
        menu: &Menu,
        menus: &mut Vec<Menu>,
        seen: &mut BTreeSet<PathBuf>,
        budget: &mut usize,
        depth: usize,
    ) -> Result<()> {
        let listing = match list_directory(path, settings) {
            Ok(v) => v,
            Err(e) => {
                append_note(menu, &format!("Cannot read directory: {e}"))?;
                return Ok(());
            }
        };
        let root = root.unwrap_or(&listing.directory);
        let open = MenuItem::new_with_label("Open Folder")?;
        open.widget().set_name(Some("directorymenu-open-folder"))?;
        self.connect_directory_action(id, settings, root, &listing.directory, &open)?;
        menu.shell().append(&open)?;
        if depth >= MAX_DIRECTORY_DEPTH || !seen.insert(listing.directory.target.clone()) {
            append_note(menu, "Open Folder to browse beyond this point")?;
            return Ok(());
        }
        let truncated = listing.truncated;
        for entry in listing.entries {
            if *budget == 0 {
                append_note(menu, "More entries are available in the folder")?;
                break;
            }
            *budget -= 1;
            let desktop =
                if !entry.directory && entry.path.extension().is_some_and(|s| s == "desktop") {
                    match hex_toolkit::panel_applications::ApplicationEntry::read(
                        &entry.name,
                        &entry.path,
                        &["XFCE".into(), "Hexface".into()],
                        &[],
                    ) {
                        Ok(Some(a)) if a.visible => Some(a),
                        _ => continue,
                    }
                } else {
                    None
                };
            let row = hex_toolkit::menu::ImageMenuItem::new_with_label(
                desktop
                    .as_ref()
                    .map(|a| a.name.as_str())
                    .unwrap_or(&entry.name),
            )?;
            let icon =
                desktop
                    .as_ref()
                    .and_then(|a| a.icon.as_deref())
                    .unwrap_or(if entry.directory {
                        "folder"
                    } else {
                        "text-x-generic"
                    });
            let image = hex_toolkit::Image::new_from_icon_name(
                Some(icon),
                hex_toolkit::icon_set::IconSize::MENU,
                Rc::new(self.runtime.window_environment().icon_theme()),
            )?;
            row.set_image(Some(&image))?;
            row.set_always_show_image(true)?;
            let item = row.item();
            item.widget()
                .set_tooltip_text(Some(&entry.path.to_string_lossy()))?;
            if entry.directory {
                let submenu = Menu::new(&self.menus)?;
                self.directory_nodes(
                    id,
                    settings,
                    &entry.path,
                    Some(root),
                    &submenu,
                    menus,
                    seen,
                    budget,
                    depth + 1,
                )?;
                item.set_submenu(Some(&submenu))?;
                menus.push(submenu);
            } else {
                self.connect_directory_action(id, settings, root, &entry, &item)?;
            }
            menu.shell().append(&item)?;
        }
        if truncated {
            append_note(menu, "Listing limited; open the folder for all entries")?;
        }
        seen.remove(&listing.directory.target);
        Ok(())
    }
    fn connect_directory_action(
        self: &Rc<Self>,
        id: u64,
        settings: &DirectorySettings,
        root: &DirectoryEntry,
        entry: &DirectoryEntry,
        item: &MenuItem,
    ) -> Result<()> {
        let (weak, settings, root, entry) = (
            Rc::downgrade(self),
            settings.clone(),
            root.clone(),
            entry.clone(),
        );
        item.connect_activate(move |_| {
            if let Some(app) = weak.upgrade() {
                let result = (|| -> Result<()> {
                    if !app.menu_current(id, &PluginSettings::Directory(settings.clone()))? {
                        return Ok(());
                    }
                    validate_selection(&root, &entry, &settings)?;
                    if !entry.directory && entry.path.extension().is_some_and(|s| s == "desktop") {
                        let entry = hex_toolkit::panel_applications::ApplicationEntry::read(
                            &entry.name,
                            &entry.path,
                            &["XFCE".into(), "Hexface".into()],
                            &[],
                        )?
                        .filter(|a| a.visible)
                        .ok_or("Desktop entry is no longer available")?;
                        hex_toolkit::panel_applications::execute_plan(
                            hex_toolkit::panel_applications::launch_plan(&entry, &[], None)?,
                            &app.display.get_name(),
                        )?;
                    } else {
                        app.open_file(&entry.path);
                    }
                    Ok(())
                })();
                if let Err(error) = result {
                    app.error_dialog(&error.to_string());
                }
            }
        });
        Ok(())
    }
}
fn append_note(menu: &Menu, text: &str) -> Result<()> {
    let row = MenuItem::new_with_label(text)?;
    row.widget().set_sensitive(false)?;
    menu.shell().append(&row)?;
    Ok(())
}
