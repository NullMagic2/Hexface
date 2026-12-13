//! Module: hexface.apps.settings_dashboard
//! Purpose: Present live registry-backed settings discovery, category filters and keyboard launch.
//! Created: 2026-12-07
//! Architecture: Bounded application-owned catalog observations feed installed SDK controls.
//! Standalone activation revalidates current membership and executable availability.

use super::*;
use hex_toolkit::Entry;
use hex_toolkit::settings_catalog::{SettingsCatalog, SettingsLaunch, SettingsModule};
const RELOAD_MS: u64 = 1000;
impl App {
    fn settings_catalog(&self) -> Result<SettingsCatalog> {
        let roots = self
            .directories
            .data
            .iter()
            .map(|p| p.join("applications"))
            .collect::<Vec<_>>();
        let languages = std::env::var("LANGUAGE")
            .or_else(|_| std::env::var("LC_MESSAGES"))
            .or_else(|_| std::env::var("LANG"))
            .unwrap_or_default()
            .split(':')
            .map(|s| s.split('.').next().unwrap_or(s).to_owned())
            .collect::<Vec<_>>();
        Ok(SettingsCatalog::load(
            &roots,
            &self.directories.desktops,
            &languages,
        )?)
    }

    pub(super) fn settings_manager(self: &Rc<Self>) -> Result<()> {
        let root = column();
        let query = Entry::new("")?;
        query.widget().set_name(Some("settings-manager-search"))?;
        let category = Entry::new("")?;
        category
            .widget()
            .set_name(Some("settings-manager-category"))?;
        for (title, entry) in [
            ("Search names, descriptions and keywords", &query),
            ("Category (empty shows all)", &category),
        ] {
            add(&root, OwnedWidget::new(Label::new(title)), false)?;
            add(&root, OwnedWidget::new(entry.clone()), false)?;
        }
        let catalog = Rc::new(RefCell::new(self.settings_catalog()?));
        let categories = Label::new(format!(
            "Categories: {}",
            catalog
                .borrow()
                .categories()
                .into_iter()
                .collect::<Vec<_>>()
                .join(", ")
        ));
        categories.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(categories.clone()), false)?;
        let status = Label::new(
            "Enter opens the only result or focuses the first result. Tab navigates modules. Embedded modules open standalone.",
        );
        status.widget().set_name(Some("settings-manager-status"))?;
        status.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(status.clone()), false)?;
        let list = column();
        let rows = Rc::new(RefCell::new(Vec::<(SettingsModule, Button)>::new()));
        self.settings_rows(&list, &catalog.borrow(), &rows, &status)?;
        let update = Rc::new({
            let (rows, query, category) = (rows.clone(), query.clone(), category.clone());
            move || {
                let text = query.get_text().unwrap_or_default();
                let category = category.get_text().unwrap_or_default();
                for (module, button) in rows.borrow().iter() {
                    let _ = button
                        .widget()
                        .set_visible(module.matches(&text, category.trim()));
                }
            }
        });
        let filter = update.clone();
        query.editable().connect_text_changed(move |_| filter());
        let filter = update.clone();
        category.editable().connect_text_changed(move |_| filter());
        let (weak, results, query_copy, category_copy, status_copy) = (
            Rc::downgrade(self),
            rows.clone(),
            query.clone(),
            category.clone(),
            status.clone(),
        );
        query.connect_activate(move |_| {
            let query = query_copy.get_text().unwrap_or_default();
            let category = category_copy.get_text().unwrap_or_default();
            let matches = results
                .borrow()
                .iter()
                .filter(|(m, _)| m.unavailable.is_none() && m.matches(&query, category.trim()))
                .cloned()
                .collect::<Vec<_>>();
            if matches.len() == 1 {
                if let Some(app) = weak.upgrade() {
                    if let Err(e) = app.launch_settings_module(&matches[0].0) {
                        let _ = status_copy.set_text(e.to_string());
                    }
                }
            } else if let Some((_, button)) = matches.first() {
                let _ = button.widget().grab_focus();
            }
        });
        add(&root, OwnedWidget::new(list.clone()), true)?;
        let window = self.dialog(&format!("Desktop Settings — {DESKTOP_SESSION_NAME}"), &root)?;
        let weak_window = window.downgrade();
        let weak = Rc::downgrade(self);
        self.session_application
            .main_loop()
            .timeout_add(RELOAD_MS, move || {
                if weak_window.upgrade().is_none_or(|w| closed_window(&w)) {
                    return false;
                }
                let Some(app) = weak.upgrade() else {
                    return false;
                };
                match app.settings_catalog() {
                    Ok(next) => {
                        if *catalog.borrow() != next {
                            let _ = categories.set_text(format!(
                                "Categories: {}",
                                next.categories().into_iter().collect::<Vec<_>>().join(", ")
                            ));
                            if let Err(e) = app.settings_rows(&list, &next, &rows, &status) {
                                let _ = status.set_text(e.to_string());
                            } else {
                                *catalog.borrow_mut() = next;
                                update();
                            }
                        }
                    }
                    Err(e) => {
                        let _ = status.set_text(format!("Settings discovery failed: {e}"));
                    }
                }
                true
            })?;
        Ok(())
    }

    fn settings_rows(
        self: &Rc<Self>,
        list: &WidgetBox,
        catalog: &SettingsCatalog,
        rows: &RefCell<Vec<(SettingsModule, Button)>>,
        status: &Label,
    ) -> Result<()> {
        shell::clear(list)?;
        let mut next = Vec::new();
        for module in &catalog.modules {
            let button = Button::new(&module.name);
            button
                .widget()
                .set_name(Some(&format!("settings-module-{}", module.id)))?;
            button
                .widget()
                .set_sensitive(module.unavailable.is_none())?;
            let tooltip = module.unavailable.as_deref().unwrap_or(&module.comment);
            button.widget().set_tooltip_text(Some(tooltip))?;
            let (weak, module, status) = (Rc::downgrade(self), module.clone(), status.clone());
            let record = module.clone();
            button.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() {
                    let result = app.launch_settings_module(&module);
                    let _ = status.set_text(match result {
                        Ok(()) => format!(
                            "Opened {}{}",
                            module.name,
                            if module.standalone_notice {
                                " standalone; embedding is not supported"
                            } else {
                                ""
                            }
                        ),
                        Err(e) => e.to_string(),
                    });
                }
            })?;
            add(list, OwnedWidget::new(button.clone()), false)?;
            next.push((record, button));
        }
        *rows.borrow_mut() = next;
        Ok(())
    }

    fn launch_settings_module(self: &Rc<Self>, module: &SettingsModule) -> Result<()> {
        let fresh = self.settings_catalog()?;
        fresh.revalidate(module)?;
        match &module.launch {
            SettingsLaunch::Native(role) => match role.as_str() {
                "accessibility-settings" => self.accessibility_settings(),
                "power-settings" | "saver-settings" => {
                    power_settings::open(self, role == "saver-settings", None)
                }
                "default-applications" => self.default_applications(),
                "appearance-themes" => self.theme_settings(),
                "color-settings" => self.color_settings(),
                "display-modes" => self.display_modes_dialog(),
                "scaling" => self.scaling(),
                "appearance" => self.appearance(),
                "configuration-editor" => self.configuration_editor(),
                "input-devices" => self.input_devices(),
                "panel" => self.preferences_dialog(true),
                "panel-items" => self.request_panel_items(),
                "session-autostart" => self.session_autostart_preferences(),
                "session-clients" => self.session_client_preferences(),
                "session-general" => self.session_settings_preferences(false),
                "session-saved" => self.session_settings_preferences(true),
                "workspaces" => self.workspace_preferences(),
                "desktop" => self.preferences_dialog(false),
                _ => self.logout_dialog(),
            },
            SettingsLaunch::Desktop(entry) => Ok(hex_toolkit::panel_applications::execute_plan(
                hex_toolkit::panel_applications::launch_plan(entry, &[], None)?,
                &self.display.get_name(),
            )?),
        }
    }
}

impl App {
    pub(super) fn session_autostart_preferences(self: &Rc<Self>) -> Result<()> {
        use hex_toolkit::session_manager::{
            AutostartEditor, AutostartPreferences, SessionEnvironment, SessionPreferences,
        };
        let view = AutostartPreferences::new(
            &self.runtime,
            AutostartEditor::new(SessionEnvironment::capture(&self.display.get_name())?)?,
        )?;
        view.show()?;
        self.session_editors
            .borrow_mut()
            .retain(|v| !v.window().widget().is_destroyed());
        self.session_editors
            .borrow_mut()
            .push(SessionPreferences::Autostart(view));
        Ok(())
    }
    pub(super) fn session_settings_preferences(self: &Rc<Self>, saved: bool) -> Result<()> {
        use hex_toolkit::session_manager::{
            GeneralPreferences, SavedPreferences, SessionPreferences, SessionSettingsEditor,
        };
        let editor = SessionSettingsEditor::new(
            hex_toolkit::desktop_bus::DesktopBusConnection::connect_session()?,
        )?;
        let view = if saved {
            let view = SavedPreferences::new(&self.runtime, editor)?;
            view.show()?;
            SessionPreferences::Saved(view)
        } else {
            let view = GeneralPreferences::new(&self.runtime, editor)?;
            view.show()?;
            SessionPreferences::General(view)
        };
        self.session_editors
            .borrow_mut()
            .retain(|v| !v.window().widget().is_destroyed());
        self.session_editors.borrow_mut().push(view);
        Ok(())
    }
    pub(super) fn session_client_preferences(self: &Rc<Self>) -> Result<()> {
        use hex_toolkit::session_manager::{
            RunningClientEditor, RunningPreferences, SessionPreferences,
        };
        let editor = RunningClientEditor::new(
            hex_toolkit::desktop_bus::DesktopBusConnection::connect_session()?,
        )?;
        let view = RunningPreferences::new(&self.runtime, editor)?;
        view.show()?;
        self.session_editors
            .borrow_mut()
            .retain(|v| !v.window().widget().is_destroyed());
        self.session_editors
            .borrow_mut()
            .push(SessionPreferences::Running(view));
        Ok(())
    }
}
