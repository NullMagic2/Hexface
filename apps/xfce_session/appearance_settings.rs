//! Module: hexface.apps.appearance_settings
//! Purpose: Select installed themes/icons and typed font-rendering overrides with reset controls.
//! Created: 2026-12-07
//! Architecture: Native controls show validated asset choices; one worker performs file/Xfconf
//! edits and reports partial publication failures while native settings follow saved intent.

use super::*;
use hex_toolkit::ComboBoxText;
use hex_toolkit::appearance_policy::{AppearanceExtras, asset_catalog};
use hex_toolkit::desktop_scale_bridge::DesktopScaleBridgeProfile;
use hex_toolkit::settings::SettingsDirectories;
use std::sync::mpsc;
const DEFAULT: &str = "desktop-default";

fn choice(
    root: &WidgetBox,
    title: &str,
    name: &str,
    items: &[(String, String)],
    active: Option<&str>,
) -> Result<ComboBoxText> {
    add(root, OwnedWidget::new(Label::new(title)), false)?;
    let combo = ComboBoxText::new()?;
    combo.widget().set_name(Some(name))?;
    combo.append(Some(DEFAULT), "Desktop default")?;
    for (id, title) in items {
        combo.append(Some(id), title)?;
    }
    combo.set_active_id(Some(active.unwrap_or(DEFAULT)))?;
    add(root, OwnedWidget::new(combo.clone()), false)?;
    Ok(combo)
}

impl App {
    pub(super) fn theme_settings(self: &Rc<Self>) -> Result<()> {
        let root = column();
        let original = AppearanceExtras::load(&self.config)?;
        let status =
            Label::new("Defaults follow the desktop.\nSharing follows the Appearance preference.");
        status.widget().set_name(Some("appearance-theme-status"))?;
        status.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(status.clone()), false)?;
        let apply = Button::new("Apply themes and rendering");
        apply.widget().set_name(Some("appearance-theme-apply"))?;
        let reset = Button::new("Reset themes and rendering");
        reset.widget().set_name(Some("appearance-theme-reset"))?;
        add(&root, OwnedWidget::new(apply.clone()), false)?;
        add(&root, OwnedWidget::new(reset.clone()), false)?;
        let (themes, icons) = asset_catalog(&SettingsDirectories::from_environment());
        let entries = |v: Vec<String>| v.into_iter().map(|s| (s.clone(), s)).collect::<Vec<_>>();
        let theme = choice(
            &root,
            "Widget theme",
            "appearance-widget-theme",
            &entries(themes),
            original.theme.as_deref(),
        )?;
        let icons = choice(
            &root,
            "Icon theme",
            "appearance-icon-theme",
            &entries(icons),
            original.icons.as_deref(),
        )?;
        let numeric = [
            ("-1".into(), "Use backend default".into()),
            ("0".into(), "Disabled".into()),
            ("1".into(), "Enabled".into()),
        ];
        let aa = choice(
            &root,
            "Font antialiasing",
            "appearance-antialias",
            &numeric,
            original.antialias.map(|n| n.to_string()).as_deref(),
        )?;
        let hint = choice(
            &root,
            "Font hinting",
            "appearance-hinting",
            &numeric,
            original.hinting.map(|n| n.to_string()).as_deref(),
        )?;
        let styles = entries(
            ["hintnone", "hintslight", "hintmedium", "hintfull"]
                .map(str::to_owned)
                .into(),
        );
        let hint_style = choice(
            &root,
            "Hint style",
            "appearance-hint-style",
            &styles,
            original.hint_style.as_deref(),
        )?;
        let orders = entries(
            ["none", "rgb", "bgr", "vrgb", "vbgr"]
                .map(str::to_owned)
                .into(),
        );
        let rgba = choice(
            &root,
            "Subpixel order",
            "appearance-subpixel-order",
            &orders,
            original.rgba.as_deref(),
        )?;
        add(&root, OwnedWidget::new(Label::new("Desktop theme")), false)?;
        let desktop_theme = ComboBoxText::new()?;
        desktop_theme
            .widget()
            .set_name(Some("appearance-desktop-theme"))?;
        for (variant, title) in hex_toolkit::appearance_policy::BUILTIN_THEMES {
            desktop_theme.append(Some(variant.slug()), title)?;
        }
        desktop_theme.set_active_id(Some(
            hex_toolkit::appearance_policy::load_theme_variant(&self.config).slug(),
        ))?;
        let live_combo = desktop_theme.clone();
        desktop_theme.connect_changed(move |_| {
            if let Some(id) = live_combo.get_active_id()
                && let Some(variant) = hex_toolkit::ThemeVariant::parse(&id)
            {
                let _ = hex_toolkit::appearance_policy::apply_theme_variant(variant);
            }
        });
        add(&root, OwnedWidget::new(desktop_theme.clone()), false)?;
        let (sender, receiver) = mpsc::channel::<std::result::Result<(), String>>();
        let baseline = Rc::new(RefCell::new(original));
        let busy = Rc::new(Cell::new(false));
        for (button, defaults) in [(&apply, false), (&reset, true)] {
            let (theme, icons, aa, hint, hint_style, rgba, desktop_theme) = (
                theme.clone(),
                icons.clone(),
                aa.clone(),
                hint.clone(),
                hint_style.clone(),
                rgba.clone(),
                desktop_theme.clone(),
            );
            let (baseline, busy, config, sender, status) = (
                baseline.clone(),
                busy.clone(),
                self.config.clone(),
                sender.clone(),
                status.clone(),
            );
            let weak_app = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if busy.replace(true) {
                    return;
                }
                let selected =
                    |combo: &ComboBoxText| combo.get_active_id().filter(|s| s != DEFAULT);
                let chosen_variant = if defaults {
                    hex_toolkit::ThemeVariant::Light
                } else {
                    desktop_theme
                        .get_active_id()
                        .and_then(|id| hex_toolkit::ThemeVariant::parse(&id))
                        .unwrap_or(hex_toolkit::ThemeVariant::Light)
                };
                let parsed = (|| -> Result<AppearanceExtras> {
                    Ok(if defaults {
                        AppearanceExtras::default()
                    } else {
                        AppearanceExtras {
                            theme: selected(&theme),
                            icons: selected(&icons),
                            antialias: selected(&aa).map(|s| s.parse()).transpose()?,
                            hinting: selected(&hint).map(|s| s.parse()).transpose()?,
                            hint_style: selected(&hint_style),
                            rgba: selected(&rgba),
                        }
                    })
                })();
                let updated = match parsed {
                    Ok(v) => v,
                    Err(e) => {
                        busy.set(false);
                        let _ = status.set_text(e.to_string());
                        return;
                    }
                };
                for control in [
                    &theme,
                    &icons,
                    &aa,
                    &hint,
                    &hint_style,
                    &rgba,
                    &desktop_theme,
                ] {
                    let _ = control.widget().set_sensitive(false);
                }
                let original = baseline.borrow().clone();
                let (config, sender) = (config.clone(), sender.clone());
                let _ = status.set_text("Saving appearance…");
                let Some(app) = weak_app.upgrade() else {
                    busy.set(false);
                    return;
                };
                app.pending_jobs.set(app.pending_jobs.get() + 1);
                let lifecycle = app.job_sender.clone();
                std::thread::spawn(move || {
                    let result = (|| -> std::io::Result<()> {
                        updated.validate_assets(&SettingsDirectories::from_environment())?;
                        updated.save(&config, &original)?;
                        hex_toolkit::appearance_policy::save_theme_variant(
                            &config,
                            chosen_variant,
                        )?;
                        if DesktopScaleBridgeProfile::load(&DesktopScaleBridgeProfile::path_for(
                            &config,
                        ))
                        .map_err(std::io::Error::other)?
                        .enabled
                        {
                            let mut channel =
                                hex_toolkit::xfconf::XfconfChannel::connect_session("xsettings")
                                    .map_err(std::io::Error::other)?;
                            updated.publish(&original, &mut channel).map_err(|e| {
                                std::io::Error::other(format!(
                                    "Native appearance saved; external publication failed: {e}"
                                ))
                            })?;
                        }
                        Ok(())
                    })();
                    let result = result.map_err(|e| e.to_string());
                    let observed = sender.send(result.clone()).is_ok();
                    let _ = lifecycle.send(if observed { Ok(()) } else { result });
                });
            })?;
        }
        let window = self.dialog(
            &format!("Themes and rendering — {DESKTOP_SESSION_NAME}"),
            &root,
        )?;
        let weak_window = window.downgrade();
        let weak = Rc::downgrade(self);
        self.session_application
            .main_loop()
            .timeout_add(UPDATE_MS, move || {
                if weak_window.upgrade().is_none_or(|w| closed_window(&w)) {
                    return false;
                }
                if let Ok(result) = receiver.try_recv() {
                    busy.set(false);
                    if let Some(app) = weak.upgrade() {
                        if let Ok(current) = AppearanceExtras::load(&app.config) {
                            *baseline.borrow_mut() = current.clone();
                            let _ = theme
                                .set_active_id(Some(current.theme.as_deref().unwrap_or(DEFAULT)));
                            let _ = icons
                                .set_active_id(Some(current.icons.as_deref().unwrap_or(DEFAULT)));
                            let _ = aa.set_active_id(Some(
                                current
                                    .antialias
                                    .map(|n| n.to_string())
                                    .as_deref()
                                    .unwrap_or(DEFAULT),
                            ));
                            let _ = hint.set_active_id(Some(
                                current
                                    .hinting
                                    .map(|n| n.to_string())
                                    .as_deref()
                                    .unwrap_or(DEFAULT),
                            ));
                            let _ = hint_style.set_active_id(Some(
                                current.hint_style.as_deref().unwrap_or(DEFAULT),
                            ));
                            let _ = rgba
                                .set_active_id(Some(current.rgba.as_deref().unwrap_or(DEFAULT)));
                            let _ = desktop_theme.set_active_id(Some(
                                hex_toolkit::appearance_policy::load_theme_variant(&app.config)
                                    .slug(),
                            ));
                        }
                        app.report(app.apply_appearance());
                    }
                    let _ = status.set_text(result.err().unwrap_or_else(|| {
                        "Appearance saved. Defaults release native overrides.".into()
                    }));
                }
                for control in [
                    &theme,
                    &icons,
                    &aa,
                    &hint,
                    &hint_style,
                    &rgba,
                    &desktop_theme,
                ] {
                    let _ = control.widget().set_sensitive(!busy.get());
                }
                let _ = apply.widget().set_sensitive(!busy.get());
                let _ = reset.widget().set_sensitive(!busy.get());
                true
            })?;
        Ok(())
    }
}
