//! Module: hexface.apps.profiles
//! Purpose: Expose reviewed panel profile import and non-overwriting native exports.
//! Created: 2026-12-06
//! Architecture: The existing preferences dialog opens this installed-SDK native form.
//! Library plans own bounded parsing, unsupported-setting diagnostics, backup and publication.

use super::*;
use hex_toolkit::Entry;
use hex_toolkit::panel_profiles::{ProfilePlan, export_profile};

pub(super) struct ProfileEditor(std::process::Child, Vec<Window>);

impl ProfileEditor {
    pub(super) fn pid(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for ProfileEditor {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl App {
    pub(super) fn profile_controls(self: &Rc<Self>, root: &WidgetBox) -> Result<()> {
        let open = Button::new("Import or export panel profile");
        open.widget().set_name(Some("panel-profile-open"))?;
        let weak = Rc::downgrade(self);
        open.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report(app.launch_profile_editor());
            }
        })?;
        add(root, OwnedWidget::new(open), false)
    }

    fn launch_profile_editor(&self) -> Result<()> {
        self.reap_profile_editor()?;
        let previous: Vec<_> = self
            .dialogs
            .borrow()
            .iter()
            .filter(|w| {
                w.widget().is_visible()
                    && w.title()
                        .is_some_and(|t| t.starts_with("Panel Preferences"))
            })
            .cloned()
            .collect();
        for window in &previous {
            window.widget().hide()?;
        }
        if let Some(editor) = self.profile_editor.borrow_mut().as_mut() {
            editor.1.extend(previous);
            return Ok(());
        }
        let mut command = std::process::Command::new(std::env::current_exe()?);
        command
            .arg("--panel-profile")
            .arg("--config")
            .arg(&self.config)
            .arg("--display")
            .arg(self.display.get_name())
            .arg("--desktop-dir")
            .arg(&self.desktop_dir)
            .env_remove("DESKTOP_AUTOSTART_ID");
        if let Some(path) = &self.status_file {
            command
                .arg("--status-file")
                .arg(path.with_extension("profile-editor-status.json"));
        }
        let child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                for window in &previous {
                    let _ = window.widget().show_all();
                }
                return Err(error.into());
            }
        };
        self.profile_editor
            .replace(Some(ProfileEditor(child, previous)));
        Ok(())
    }

    pub(super) fn reap_profile_editor(&self) -> Result<()> {
        let done = self
            .profile_editor
            .borrow_mut()
            .as_mut()
            .map(|p| p.0.try_wait())
            .transpose()?
            .flatten()
            .is_some();
        if done {
            let editor = self.profile_editor.borrow_mut().take();
            if let Some(editor) = editor {
                for window in &editor.1 {
                    if !closed_window(window) {
                        window.widget().show_all()?;
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn write_profile_status(&self) -> Result<()> {
        if let Some(path) = &self.status_file {
            let data = serde_json::to_vec(
                &serde_json::json!({"version":1,"pid":std::process::id(),"role":self.role,"color_policy":self.color.snapshot().summary(),
                "dialogs":self.dialogs.borrow().iter().filter(|w|!closed_window(w)).map(|w| {
                    let mut info = shell::dialog_status(w);
                    if self.role == "applications" {
                        info["finder"] = serde_json::json!({
                            "working_space":"sRGB", "output_conversion":"compositor",
                            "icon_theme":self.runtime.window_environment().icon_theme().current_theme(),
                            "external_accessibility_bridge":false
                        });
                    }
                    info
                }).chain(self.scale_dialogs.borrow().iter().filter(|d|!closed_window(&d.window)).map(|d|shell::dialog_status(&d.window))).collect::<Vec<_>>()}),
            )?;
            // A snapshot can contain several complete widget trees. Keep the
            // smaller configuration limit separate from this diagnostic limit.
            if data.len() > 8 * 1024 * 1024 {
                return Err("Dialog status exceeds 8 MiB".into());
            }
            hex_toolkit::display_scaling::replace_file(path, false, |file| {
                std::io::Write::write_all(file, &data)?;
                Ok(())
            })?;
        }
        Ok(())
    }

    pub(super) fn profile_dialog(self: &Rc<Self>) -> Result<()> {
        let root = column();
        add(
            &root,
            OwnedWidget::new(Label::new(
                "Import replaces all panel records after preview and backup.\nExport includes native records and retained XML.\nLauncher files and PNG assets remain external.",
            )),
            false,
        )?;
        let path = Entry::new("")?;
        path.widget().set_name(Some("panel-profile-path"))?;
        add(
            &root,
            OwnedWidget::new(Label::new("Absolute XML profile or native export path:")),
            false,
        )?;
        add(&root, OwnedWidget::new(path.clone()), false)?;
        let status = Label::new("Choose a profile and preview it before applying.");
        status.widget().set_name(Some("panel-profile-status"))?;
        let plan = Rc::new(RefCell::new(None::<ProfilePlan>));
        let preview = Button::new("Preview import");
        preview.widget().set_name(Some("panel-profile-preview"))?;
        let apply = Button::new("Back up and replace panel profile");
        apply.widget().set_name(Some("panel-profile-apply"))?;
        apply.widget().set_sensitive(false)?;
        let pending = plan.clone();
        let approval = apply.clone();
        let note = status.clone();
        path.editable().connect_text_changed(move |_| {
            if pending.borrow_mut().take().is_some() {
                let _ = approval.widget().set_sensitive(false);
                let _ =
                    set_profile_note(&note, "Path changed. Preview the selected profile again.");
            }
        });
        let weak = Rc::downgrade(self);
        let input = path.clone();
        let result = status.clone();
        let draft = plan.clone();
        let action = apply.clone();
        preview.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                draft.take();
                let _ = action.widget().set_sensitive(false);
                let attempt = (|| -> Result<()> {
                    let source = PathBuf::from(input.get_text()?);
                    if !source.is_absolute() {
                        return Err("Choose an absolute profile path.".into());
                    }
                    let mut outputs = (0..app.display.get_n_monitors())
                        .filter_map(|i| app.display.get_monitor(i).map(|m| m.snapshot().plug_name))
                        .collect::<Vec<_>>();
                    if let Some(primary) = app
                        .display
                        .get_primary_monitor()
                        .map(|m| m.snapshot().plug_name)
                    {
                        outputs.retain(|name| *name != primary);
                        outputs.insert(0, primary);
                    }
                    let next = ProfilePlan::preview(&app.config, &source, &outputs)?;
                    set_profile_note(
                        &result,
                        format!(
                            "{} panels.\n{}",
                            next.panel_count,
                            next.diagnostics.join("\n")
                        ),
                    )?;
                    draft.replace(Some(next));
                    action.widget().set_sensitive(true)?;
                    Ok(())
                })();
                if let Err(e) = attempt {
                    let _ = set_profile_note(&result, e.to_string());
                }
            }
        })?;
        let weak = Rc::downgrade(self);
        let result = status.clone();
        let draft = plan;
        let action = apply.clone();
        apply.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                let _ = action.widget().set_sensitive(false);
                let attempt = (|| -> Result<()> {
                    let plan = draft.take().ok_or("Preview the profile again.")?;
                    let backup = plan.apply()?;
                    app.panel_items
                        .replace(hex_toolkit::desktop_panel::PanelItems::load(
                            &hex_toolkit::desktop_panel::PanelItems::path_for(&app.config),
                        )?);
                    if app.role == "panel" {
                        app.refresh()?;
                    }
                    set_profile_note(
                        &result,
                        format!("Profile applied. Backup: {}", backup.display()),
                    )?;
                    Ok(())
                })();
                if let Err(e) = attempt {
                    let _ = set_profile_note(&result, e.to_string());
                }
            }
        })?;
        let export = Button::new("Export to a new file");
        export.widget().set_name(Some("panel-profile-export"))?;
        let weak = Rc::downgrade(self);
        let result = status.clone();
        export.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                let attempt = (|| -> Result<()> {
                    let destination = PathBuf::from(path.get_text()?);
                    if !destination.is_absolute() {
                        return Err("Choose an absolute export path.".into());
                    }
                    export_profile(&app.config, &destination)?;
                    set_profile_note(
                        &result,
                        "Profile exported. Existing files are never overwritten.",
                    )?;
                    Ok(())
                })();
                if let Err(e) = attempt {
                    let _ = set_profile_note(&result, e.to_string());
                }
            }
        })?;
        for button in [preview, apply, export] {
            add(&root, OwnedWidget::new(button), false)?;
        }
        add(&root, OwnedWidget::new(status), false)?;
        self.dialog("Panel profile migration — Hexface", &root)?;
        Ok(())
    }
}

const PROFILE_NOTE_COLUMNS: usize = 60;

fn set_profile_note(label: &Label, text: impl AsRef<str>) -> Result<()> {
    let mut wrapped = String::new();
    let mut columns = 0;
    for character in text.as_ref().chars() {
        if character == '\n' {
            columns = 0;
        } else if columns == PROFILE_NOTE_COLUMNS {
            wrapped.push('\n');
            columns = 0;
        }
        wrapped.push(character);
        columns += usize::from(character != '\n');
    }
    label.set_text(wrapped)?;
    Ok(())
}
