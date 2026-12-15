//! Module: hex_toolkit.apps.xfce_session.appearance
//! Purpose: Replace the required appearance and session confirmation GTK UI with native HexTk.
//! Created: 2026-11-26
//! Architecture: Appearance edits the shared profile; the native session consumes logical values.
//! Confirmed session actions use Xfce's D-Bus manager on a worker, never a legacy GTK dialog.

use super::*;
use crate::settings_choosers as pick;
use hex_toolkit::desktop_scale_bridge::{
    DesktopScaleBridgeProfile, MAX_FONT_DPI, MAX_LOGICAL_CURSOR_SIZE, MIN_FONT_DPI,
};
use hex_toolkit::settings::{SettingSource, SettingValue};
use hex_toolkit::{CheckButton, Entry, SpinButton};
use std::sync::mpsc;

const DPI_UNITS: u32 = 1024;
const ESCAPE_KEY: u32 = 0xff1b;
const APPEARANCE_ORIGIN: &str = "hextk-native-desktop-appearance";

impl App {
    pub(super) fn appearance(self: &Rc<Self>) -> Result<()> {
        let path = DesktopScaleBridgeProfile::path_for(&self.config);
        let profile = DesktopScaleBridgeProfile::load(&path)?;
        let root = column();
        let themes = Button::new("Themes and text rendering");
        let weak = Rc::downgrade(self);
        themes.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report(app.theme_settings());
            }
        })?;
        add(&root, OwnedWidget::new(themes), false)?;
        let font = entry_row(
            &root,
            "Interface font",
            "appearance-font",
            profile.font_name.as_deref().unwrap_or(""),
        )?;
        add(
            &root,
            OwnedWidget::new(pick::font(
                &self.runtime,
                &font,
                "interface-font-picker",
                "Choose interface font",
            )?),
            false,
        )?;
        let mono = entry_row(
            &root,
            "Monospace font (external clients)",
            "appearance-monospace",
            profile.monospace_font.as_deref().unwrap_or(""),
        )?;
        add(
            &root,
            OwnedWidget::new(pick::font(
                &self.runtime,
                &mono,
                "monospace-font-picker",
                "Choose monospace font",
            )?),
            false,
        )?;
        let theme = entry_row(
            &root,
            "Cursor theme",
            "appearance-cursor-theme",
            profile.cursor_theme.as_deref().unwrap_or(""),
        )?;
        let dpi = SpinButton::with_range(f64::from(MIN_FONT_DPI), f64::from(MAX_FONT_DPI), 1.0)?;
        dpi.set_value(f64::from(profile.font_dpi))?;
        dpi.widget().set_name(Some("appearance-font-dpi"))?;
        add(
            &root,
            OwnedWidget::new(Label::new("Font DPI (logical)")),
            false,
        )?;
        add(&root, OwnedWidget::new(dpi.clone()), false)?;
        let size = SpinButton::with_range(1.0, f64::from(MAX_LOGICAL_CURSOR_SIZE), 1.0)?;
        size.set_value(f64::from(profile.cursor_size))?;
        size.widget().set_name(Some("appearance-cursor-size"))?;
        add(
            &root,
            OwnedWidget::new(Label::new("Cursor size (logical pixels)")),
            false,
        )?;
        add(&root, OwnedWidget::new(size.clone()), false)?;
        let compatibility = CheckButton::new("Share appearance with other applications");
        compatibility.set_active(profile.enabled)?;
        add(&root, OwnedWidget::new(compatibility.clone()), false)?;
        let preview = Label::new("Aa Bb Cc — Interface preview");
        add(&root, OwnedWidget::new(preview), false)?;
        let status = Label::new("Empty font/theme fields use the desktop defaults.");
        status.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(status.clone()), false)?;
        let apply = Button::new("Apply");
        apply.widget().set_name(Some("appearance-apply"))?;
        let weak = Rc::downgrade(self);
        let baseline = RefCell::new(profile);
        apply.connect_clicked(move |_| {
            let Some(app) = weak.upgrade() else {
                return;
            };
            let result = (|| -> Result<()> {
                let optional = |entry: &Entry| -> Result<Option<String>> {
                    let value = entry.get_text()?;
                    Ok((!value.trim().is_empty()).then(|| value.trim().to_owned()))
                };
                let profile = DesktopScaleBridgeProfile {
                    enabled: compatibility.is_active(),
                    font_dpi: u32::try_from(dpi.value_as_int()?)?,
                    cursor_size: u32::try_from(size.value_as_int()?)?,
                    font_name: optional(&font)?,
                    monospace_font: optional(&mono)?,
                    cursor_theme: optional(&theme)?,
                };
                hex_toolkit::appearance_policy::validate_profile(
                    &profile,
                    &hex_toolkit::settings::SettingsDirectories::from_environment(),
                )?;
                let original = baseline.borrow().clone();
                app.runtime.context().wait_future(
                    app.display.desktop_scale_policy(
                        hex_toolkit::scale_policy::ScalePolicyCommand::EditAppearance {
                            path: app.config.clone(),
                            original: original.clone(),
                            updated: profile.clone(),
                        },
                    ),
                    NATIVE_TIMEOUT,
                )??;
                *baseline.borrow_mut() = profile.clone();
                let config = app.config.clone();
                let display = app.display.get_name().to_owned();
                let sender = app.job_sender.clone();
                app.pending_jobs.set(app.pending_jobs.get() + 1);
                std::thread::spawn(move || {
                    let result = (|| -> std::io::Result<()> {
                        hex_toolkit::appearance_policy::publish_profile(
                            &display, &original, &profile,
                        )?;
                        if profile.enabled {
                            let extra =
                                hex_toolkit::appearance_policy::AppearanceExtras::load(&config)?;
                            let mut channel =
                                hex_toolkit::xfconf::XfconfChannel::connect_session("xsettings")
                                    .map_err(std::io::Error::other)?;
                            extra.publish(&Default::default(), &mut channel)?;
                        }
                        Ok(())
                    })();
                    let _ = sender.send(result.map_err(|e| e.to_string()));
                });
                app.apply_appearance()?;
                status.set_text(
                    "Appearance applied. Native desktop windows follow each display's exact scale.",
                )?;
                Ok(())
            })();
            if let Err(error) = result {
                let _ = status.set_text(error.to_string());
            }
        })?;
        add(&root, OwnedWidget::new(apply), false)?;
        self.dialog(&format!("Appearance — {DESKTOP_SESSION_NAME}"), &root)?;
        Ok(())
    }

    pub(super) fn apply_appearance(&self) -> Result<()> {
        hex_toolkit::appearance_policy::AppearanceExtras::load(&self.config)?
            .apply_native(&self.display.get_settings()?)?;

        let path = DesktopScaleBridgeProfile::path_for(&self.config);
        if !path.exists() {
            if self.appearance_active.replace(false) {
                let settings = self.display.get_settings()?;
                for name in [
                    "gtk-xft-dpi",
                    "gtk-cursor-theme-size",
                    "gtk-font-name",
                    "gtk-cursor-theme-name",
                ] {
                    settings.clear_source_value_if_origin(
                        name,
                        SettingSource::Application,
                        APPEARANCE_ORIGIN,
                    )?;
                }
            }
            return Ok(());
        }
        let profile = DesktopScaleBridgeProfile::load(&path)?;
        let snapshot = self.runtime.context().wait_future(
            self.display.get_default_screen().read_native_settings(),
            NATIVE_TIMEOUT,
        )??;
        let source_scale = snapshot.window_scale.unwrap_or_default();
        let physical_cursor = source_scale.snap_edge(i64::from(profile.cursor_size))?;
        let settings = self.display.get_settings()?;
        let mut values = vec![
            (
                "gtk-xft-dpi",
                Some(SettingValue::Integer(i64::from(
                    profile.font_dpi * DPI_UNITS,
                ))),
            ),
            (
                "gtk-cursor-theme-size",
                Some(SettingValue::Integer(physical_cursor)),
            ),
        ];
        for (name, value) in [
            ("gtk-font-name", profile.font_name),
            ("gtk-cursor-theme-name", profile.cursor_theme),
        ] {
            values.push((name, value.map(|value| SettingValue::Text(Some(value)))));
        }
        for (name, value) in values {
            match value {
                Some(value) => settings.set_source_value(
                    name,
                    value,
                    SettingSource::Application,
                    Some(APPEARANCE_ORIGIN),
                )?,
                None => {
                    settings.clear_source_value_if_origin(
                        name,
                        SettingSource::Application,
                        APPEARANCE_ORIGIN,
                    )?;
                }
            }
        }
        self.appearance_active.set(true);
        Ok(())
    }

    pub(super) fn logout_dialog(self: &Rc<Self>) -> Result<()> {
        if let Some(window) = self
            .logout_window
            .borrow()
            .as_ref()
            .filter(|w| !w.widget().is_destroyed())
        {
            window.widget().show_all()?;
            return Ok(());
        }
        use hex_toolkit::session_actions::{ActionPolicy, SessionAction, SessionActions};
        let path = ActionPolicy::path_for(&self.config);
        let policy = ActionPolicy::load(&path)?;
        let paths = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
            .unwrap_or_default();
        let service = Rc::new(SessionActions::connect(
            None,
            hex_toolkit::session_actions::find_lock_helper(&paths),
        )?);
        let root = column();
        let status = Label::new("Checking session capabilities…");
        status.widget().set_name(Some("session-action-status"))?;
        status.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(status.clone()), false)?;
        let confirm = CheckButton::new("Confirm session and sleep actions");
        confirm.set_active(policy.confirm)?;
        confirm.widget().set_name(Some("session-confirm-policy"))?;
        let save = CheckButton::new("Allow saving the session");
        save.set_active(policy.allow_save)?;
        let pending = Rc::new(Cell::new(None::<SessionAction>));
        let pending_caption = Rc::new(std::cell::RefCell::new(String::new()));
        let confirmation = Button::new("Confirm selected action");
        confirmation
            .widget()
            .set_name(Some("session-action-confirm"))?;
        confirmation.widget().set_sensitive(false)?;
        add(&root, OwnedWidget::new(confirmation.clone()), false)?;
        let mut controls = Vec::new();
        for action in SessionAction::ALL {
            let button = Button::new(action.caption());
            button
                .widget()
                .set_name(Some(&format!("session-action-{}", action.method())))?;
            button.widget().set_sensitive(false)?;
            let pending_caption = pending_caption.clone();
            let (service, pending, confirmation, status, confirm, save, path) = (
                service.clone(),
                pending.clone(),
                confirmation.clone(),
                status.clone(),
                confirm.clone(),
                save.clone(),
                path.clone(),
            );
            button.connect_clicked(move |_| {
                let policy = ActionPolicy {
                    confirm: confirm.is_active(),
                    allow_save: save.is_active(),
                };
                if let Err(e) = policy.save(&path) {
                    let _ = status.set_text(e.to_string());
                    return;
                }
                if policy.confirm && action.confirmation() {
                    pending.set(Some(action));
                    let caption = service.snapshot().caption(action).to_owned();
                    *pending_caption.borrow_mut() = caption.clone();
                    let _ = confirmation.widget().set_sensitive(true);
                    let _ = status.set_text(format!("Confirm {caption}?"));
                } else {
                    pending.set(None);
                    let _ = confirmation.widget().set_sensitive(false);
                    let result = service.run(action, policy, false);
                    let _ = status.set_text(
                        result
                            .err()
                            .map(|e| e.to_string())
                            .unwrap_or_else(|| "Requesting action…".into()),
                    );
                }
            })?;
            controls.push((action, button.clone()));
            add(&root, OwnedWidget::new(button), false)?;
        }
        add(&root, OwnedWidget::new(confirm.clone()), false)?;
        add(&root, OwnedWidget::new(save.clone()), false)?;
        let (actions, selection, caption, confirmed, allow_save) = (
            service.clone(),
            pending.clone(),
            status.clone(),
            confirm.clone(),
            save.clone(),
        );
        let selected_caption = pending_caption.clone();
        confirmation.connect_clicked(move |_| {
            if let Some(action) = selection.take() {
                if actions.snapshot().caption(action) != selected_caption.borrow().as_str() {
                    let _ = caption.set_text("The action changed. Choose and confirm it again.");
                    return;
                }
                let result = actions.run(
                    action,
                    ActionPolicy {
                        confirm: confirmed.is_active(),
                        allow_save: allow_save.is_active(),
                    },
                    true,
                );
                let _ = caption.set_text(
                    result
                        .err()
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "Requesting action…".into()),
                );
            }
        })?;
        let window = self.dialog(&format!("Session — {DESKTOP_SESSION_NAME}"), &root)?;
        *self.logout_window.borrow_mut() = Some(window.clone());
        let escape = window.downgrade();
        window.widget().connect_specific_event(
            hex_toolkit::widget::WidgetEventKind::KeyPress,
            move |event| {
                if event.event.get_keyval().is_some_and(|k| k == ESCAPE_KEY) {
                    if let Some(w) = escape.upgrade() {
                        w.widget().destroy();
                    }
                    true
                } else {
                    false
                }
            },
        )?;
        let cancel = Button::new("Cancel");
        let weak = window.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.widget().destroy();
            }
        })?;
        add(&root, OwnedWidget::new(cancel), false)?;
        let weak = window.downgrade();
        let delegated = Cell::new(false);
        let handoff_policy = policy.clone();
        self.session_application.main_loop().timeout_add(UPDATE_MS,move||{
            if weak.upgrade().is_none_or(|w|closed_window(&w)){return false;}
            let state=service.snapshot();
            if state.native_manager {
                for (_,button) in &controls{let _=button.widget().set_sensitive(false);}
                let _=confirmation.widget().set_sensitive(false);
                if !delegated.replace(true){
                    if let Err(error)=service.request_dialog(handoff_policy.clone()){let _=status.set_text(error.to_string());}else{let _=status.set_text("Opening the session dialog…");}
                    return true;
                }
                if state.dialog_accepted {if let Some(window)=weak.upgrade(){window.widget().destroy();}return false;}
                if let Some(result)=state.result{let _=status.set_text(result);}
                return true;
            }
            for (action,button) in &controls {if button.label()!=state.caption(*action) {let _=button.set_label(state.caption(*action));}let _=button.widget().set_sensitive(state.permits(*action));let _=button.widget().set_tooltip_text(state.reasons.get(action).map(String::as_str));}
            if let Some(action)=pending.get(){if !state.permits(action)||state.caption(action)!=pending_caption.borrow().as_str(){pending.set(None);let _=status.set_text("The selected action is no longer available.");}}
            let _=confirmation.widget().set_sensitive(pending.get().is_some()&&!state.busy);
            if pending.get().is_none(){if let Some(result)=state.result {let _=status.set_text(result);}else if state.owner.is_none(){let _=status.set_text("Session manager unavailable. Locking requires a lock service or helper.");}else if status.text()=="Checking session capabilities…"{let _=status.set_text("Choose an available action.");}}
            true
        })?;
        window.widget().show_all()?;
        Ok(())
    }

    pub(super) fn finish_jobs(self: &Rc<Self>) {
        loop {
            match self.job_receiver.try_recv() {
                Ok(result) => {
                    self.pending_jobs
                        .set(self.pending_jobs.get().saturating_sub(1));
                    if let Err(error) = result {
                        self.error_dialog(&error);
                    }
                }
                Err(mpsc::TryRecvError::Empty | mpsc::TryRecvError::Disconnected) => break,
            }
        }
    }
}

fn entry_row(root: &WidgetBox, caption: &str, name: &str, value: &str) -> Result<Entry> {
    add(root, OwnedWidget::new(Label::new(caption)), false)?;
    let entry = Entry::new(value)?;
    entry.widget().set_name(Some(name))?;
    add(root, OwnedWidget::new(entry.clone()), false)?;
    Ok(entry)
}

impl App {
    pub(super) fn preferences_dialog(self: &Rc<Self>, panel: bool) -> Result<()> {
        use hex_toolkit::desktop_shell::DesktopComponentPreferences;
        let path = DesktopComponentPreferences::path_for(&self.config);
        let preferences = self.component_preferences()?;
        let root = column();
        if panel {
            let controls = Button::new("Per-panel placement, visibility and appearance");
            controls.widget().set_name(Some("panel-controls-open"))?;
            let weak = Rc::downgrade(self);
            controls.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.report(app.request_panel_preferences());
                }
            })?;
            add(&root, OwnedWidget::new(controls), false)?;
            let manage = Button::new("Manage panel items");
            let weak = Rc::downgrade(self);
            manage.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.report(app.request_panel_items());
                }
            })?;
            add(&root, OwnedWidget::new(manage), false)?;
        }
        let height = SpinButton::with_range(
            f64::from(DesktopComponentPreferences::MIN_PANEL_HEIGHT),
            f64::from(DesktopComponentPreferences::MAX_PANEL_HEIGHT),
            1.0,
        )?;
        height.set_value(f64::from(preferences.panel_height))?;
        height.widget().set_name(Some("panel-height"))?;
        let color = Entry::new(&preferences.desktop_color)?;
        color.widget().set_name(Some("desktop-color"))?;
        let directory = Entry::new(
            &preferences
                .desktop_directory
                .as_ref()
                .unwrap_or(&self.desktop_dir)
                .to_string_lossy(),
        )?;
        directory.widget().set_name(Some("desktop-directory"))?;
        let original_directory = directory.get_text()?;
        if panel {
            add(
                &root,
                OwnedWidget::new(Label::new("Panel height (logical pixels)")),
                false,
            )?;
            add(&root, OwnedWidget::new(height.clone()), false)?;
        } else {
            add(
                &root,
                OwnedWidget::new(Label::new("Background color (#RRGGBB)")),
                false,
            )?;
            add(&root, OwnedWidget::new(color.clone()), false)?;
            add(
                &root,
                OwnedWidget::new(pick::color(
                    &color,
                    "desktop-color-picker",
                    "Choose desktop color",
                    false,
                )?),
                false,
            )?;
            add(
                &root,
                OwnedWidget::new(Label::new("Desktop files directory")),
                false,
            )?;
            add(&root, OwnedWidget::new(directory.clone()), false)?;
            let picker = pick::path_button(
                &self.runtime,
                &directory,
                "desktop-folder-picker",
                "Choose desktop files directory",
                crate::file_chooser::FileChooserAction::SelectFolder,
            )?;
            add(&root, OwnedWidget::new(picker), false)?;
        }
        let status = Label::new("Changes apply to native desktop components.");
        status.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(status.clone()), false)?;
        let apply = Button::new("Apply");
        let weak = Rc::downgrade(self);
        apply.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                let result = (|| -> Result<()> {
                    let mut preferences = app.component_preferences()?;
                    if panel {
                        preferences.panel_height = height.value_as_int()?;
                    } else {
                        preferences.desktop_color = color.get_text()?.trim().into();
                        if directory.get_text()? != original_directory {
                            preferences.desktop_directory = Some(pick::directory(&directory)?);
                        }
                    }
                    preferences.save(&path)?;
                    app.update_preferences()?;
                    status.set_text("Preferences applied.")?;
                    Ok(())
                })();
                if let Err(error) = result {
                    let _ = status.set_text(error.to_string());
                }
            }
        })?;
        add(&root, OwnedWidget::new(apply), false)?;
        self.dialog(
            &format!(
                "{} — {DESKTOP_SESSION_NAME}",
                if panel { "Panel" } else { "Desktop" }
            ),
            &root,
        )?;
        Ok(())
    }

    pub(super) fn component_preferences(
        &self,
    ) -> Result<hex_toolkit::desktop_shell::DesktopComponentPreferences> {
        use hex_toolkit::desktop_shell::DesktopComponentPreferences;
        let path = DesktopComponentPreferences::path_for(&self.config);
        let mut preferences = DesktopComponentPreferences::load(&path)?;
        if !path.try_exists()? {
            preferences.panel_height = PANEL_HEIGHT;
        }
        Ok(preferences)
    }

    pub(super) fn update_preferences(&self) -> Result<()> {
        let preferences = self.component_preferences()?;
        if self.preferences.borrow().as_ref() != Some(&preferences) {
            self.provider.load_from_data(
                &session_style().replace("#253b53", &preferences.desktop_color),
                STYLE_PRIORITY,
            )?;
            self.preferences.replace(Some(preferences));
        }
        Ok(())
    }

    pub(super) fn panel_height(&self) -> i32 {
        self.preferences
            .borrow()
            .as_ref()
            .map(|preferences| preferences.panel_height)
            .unwrap_or(PANEL_HEIGHT)
    }
}

use hex_toolkit::scale_policy::DisplayPolicy;
