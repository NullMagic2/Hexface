//! Module: hexface.apps.color_settings
//! Purpose: Offer accessible native color import, assignment, details and publication controls.
//! Created: 2026-12-08
//! Architecture: Installed SDK widgets stay on the UI thread; one bounded worker observes and
//! edits the private color catalog. Drafts retain their baseline until an explicit reload/save.
use super::*;
use crate::settings_choosers as pick;
use hex_toolkit::color_policy::{
    CalibrationMode, ColorEdit, ColorEditor, ColorObservation, FinalBackend,
};
use hex_toolkit::{CheckButton, ComboBoxText, Entry};
use std::sync::mpsc;
const POLL_MS: u64 = 100;
const REFRESH_MS: u64 = 1000;
const QUEUE: usize = 8;
const IMPORT_BUTTON: usize = 0;
const ASSIGN_BUTTON: usize = 1;
const DEFAULT_BUTTON: usize = 2;
const REMOVE_BUTTON: usize = 3;
const DELETE_BUTTON: usize = 4;
const APPLY_BUTTON: usize = 5;
const RESET_BUTTON: usize = 6;
const RELOAD_BUTTON: usize = 7;
struct Request {
    before: Option<ColorObservation>,
    action: Option<ColorEdit>,
    rebase: bool,
    lifecycle: Option<mpsc::Sender<std::result::Result<(), String>>>,
}
struct Response {
    result: std::result::Result<(ColorObservation, Option<u32>), String>,
    rebase: bool,
    edited: bool,
}
struct ColorControls {
    output: ComboBoxText,
    profile: ComboBoxText,
    file: Entry,
    browse: Button,
    enabled: CheckButton,
    calibration: ComboBoxText,
    renderer: ComboBoxText,
    publication: CheckButton,
    status: Label,
    details: Label,
    buttons: Vec<Button>,
    baseline: RefCell<Option<ColorObservation>>,
    latest: RefCell<Option<ColorObservation>>,
    busy: Cell<bool>,
    poll_pending: Cell<bool>,
    updating: Cell<bool>,
    confirm_delete: Cell<Option<u32>>,
    saved_revision: Cell<Option<u64>>,
    send: mpsc::SyncSender<Request>,
    app: std::rc::Weak<App>,
}
fn named(widget: &hex_toolkit::widget::WidgetState, name: &str, label: &str) -> Result<()> {
    widget.set_name(Some(name))?;
    settings_access::name(widget, label)
}
impl ColorControls {
    fn output_name(&self) -> Result<String> {
        self.output
            .get_active_id()
            .ok_or_else(|| "Choose a connected output".into())
    }
    fn profile_id(&self) -> Result<u32> {
        self.profile
            .get_active_id()
            .ok_or("Choose an imported profile")?
            .parse()
            .map_err(Into::into)
    }
    fn sensitivity(&self) {
        let loaded = self.baseline.borrow().is_some();
        let writable = self.latest.borrow().as_ref().is_some_and(|v| v.writable);
        for widget in [
            self.output.widget(),
            self.profile.widget(),
            self.file.widget(),
            self.browse.widget().clone(),
        ] {
            let _ = widget.set_sensitive(!self.busy.get() && loaded);
        }
        for widget in [
            self.enabled.widget(),
            self.calibration.widget(),
            self.renderer.widget(),
            self.publication.widget(),
        ] {
            let _ = widget.set_sensitive(!self.busy.get() && loaded && writable);
        }
        for (index, button) in self.buttons.iter().enumerate() {
            let profile_ok = !(ASSIGN_BUTTON..=DELETE_BUTTON).contains(&index)
                || self.profile.get_active_id().is_some();
            let output_ok = ![
                ASSIGN_BUTTON,
                DEFAULT_BUTTON,
                REMOVE_BUTTON,
                APPLY_BUTTON,
                RESET_BUTTON,
            ]
            .contains(&index)
                || self.output.get_active_id().is_some();
            let allowed = index == RELOAD_BUTTON || (loaded && writable && profile_ok && output_ok);
            let _ = button.widget().set_sensitive(!self.busy.get() && allowed);
        }
    }
    fn request(&self, action: Option<ColorEdit>, rebase: bool) {
        let foreground = action.is_some() || rebase;
        if foreground {
            if self.busy.replace(true) {
                return;
            }
        } else if self.busy.get() || self.poll_pending.replace(true) {
            return;
        }
        let outcome = (|| -> Result<()> {
            let before = if action.is_some() {
                Some(
                    self.baseline
                        .borrow()
                        .clone()
                        .ok_or("Reload color settings before editing")?,
                )
            } else {
                None
            };
            let app = self.app.upgrade().ok_or("Color settings closed")?;
            let edited = action.is_some();
            self.send.try_send(Request {
                before,
                action,
                rebase,
                lifecycle: edited.then(|| app.job_sender.clone()),
            })?;
            if edited {
                app.pending_jobs.set(app.pending_jobs.get() + 1);
                self.status.set_text("Validating and saving…")?;
            }
            self.sensitivity();
            Ok(())
        })();
        if let Err(e) = outcome {
            if foreground {
                self.busy.set(false);
            } else {
                self.poll_pending.set(false);
            }
            let _ = self.status.set_text(e.to_string());
            self.sensitivity();
        }
    }
    fn load_device(&self) -> Result<()> {
        let borrowed = self.baseline.borrow();
        let Some(view) = borrowed.as_ref() else {
            return Ok(());
        };
        let output = self.output.get_active_id();
        let device = output
            .as_ref()
            .and_then(|name| view.outputs.iter().find(|o| o.name == *name))
            .and_then(|o| view.catalog.resolve_device(&view.outputs, o).ok().flatten())
            .and_then(|id| view.catalog.devices.iter().find(|d| d.id == id));
        self.enabled.set_active(device.is_none_or(|d| d.enabled))?;
        self.calibration
            .set_active_id(Some(device.map_or("external", |d| d.calibration.name())))?;
        self.renderer
            .set_active_id(Some(view.catalog.renderer.name()))?;
        self.publication
            .set_active(view.catalog.external_metadata)?;
        Ok(())
    }
    fn summary(&self) {
        let borrowed = self.latest.borrow();
        let Some(view) = borrowed.as_ref() else {
            return;
        };
        let output = self.output.get_active_id();
        let profile = self
            .profile
            .get_active_id()
            .and_then(|id| id.parse::<u32>().ok());
        let details = view.details(output.as_deref(), profile);
        let selected = details["selected_profile"].clone();
        let active = view.active["policy"]["outputs"]
            .as_array()
            .and_then(|a| {
                a.iter()
                    .find(|o| Some(o["name"].as_str().unwrap_or_default()) == output.as_deref())
            })
            .cloned()
            .unwrap_or_default();
        let string = |value: &serde_json::Value, fallback: &str| {
            value.as_str().unwrap_or(fallback).to_owned()
        };
        let saved = &details["saved_device"];
        let capabilities = &selected["capabilities"];
        let profile_details = if let Some(error) = selected["error"].as_str() {
            error.to_owned()
        } else if selected.is_null() {
            "No imported profile selected".into()
        } else {
            format!(
                "ICC v{} · {} · {} · calibration curve {}",
                capabilities["icc_major"],
                string(&capabilities["class"], "unknown format"),
                string(&capabilities["intent_name"], "unavailable intent"),
                if capabilities["calibration_present"] == true {
                    "present"
                } else {
                    "absent"
                }
            )
        };
        let presentation = &view.presentation;
        let execution = presentation["execution"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let calibration = &view.active["policy"]["calibration"];
        let calibration_state = calibration["crtcs"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|c| c["state"].as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| string(&calibration["state"], "No native calibration adjustment"));
        let publication = &view.active["policy"]["external_publication"];
        let conflicts = publication["conflicts"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v["state"].as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let observers = view.participants["observers"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|o| o["current_policy"] == true)
                    .filter_map(|o| o["role"].as_str())
                    .map(|s| s.replace('-', " "))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let text = format!(
            "Display profiles: {} · default: {}\nSelected profile: {}\n{}\nActive output: {}\nFinal rendering: {} {} {}\nSession calibration: {}\nExternal publication: {} {}\nNative components reporting current policy: {}\nExternal application color awareness is unknown. Metadata is not acknowledgement.\nCalibration measurements and external calibration tools are not provided here.",
            if saved.is_null() {
                "No saved assignment"
            } else if saved["enabled"] == true {
                "Enabled"
            } else {
                "Disabled"
            },
            saved["default"]
                .as_u64()
                .map(|id| id.to_string())
                .unwrap_or_else(|| "None".into()),
            string(&selected["label"], "None"),
            profile_details,
            string(&active["state"], "No active policy"),
            string(&presentation["state"], "Unavailable"),
            execution,
            presentation["error"]
                .as_str()
                .or(presentation["reason"].as_str())
                .unwrap_or(""),
            calibration_state,
            string(&publication["state"], "No policy owner"),
            conflicts,
            observers
        );
        let _ = self.details.set_text(text);
    }
    fn accept(&self, response: Response) -> Result<()> {
        if response.rebase || response.edited {
            self.busy.set(false);
        } else {
            self.poll_pending.set(false);
        }
        match response.result {
            Err(error) => {
                self.saved_revision.set(None);
                self.status
                    .set_text(format!("Color settings: {error}. Reload to retry."))?;
            }
            Ok((view, imported)) => {
                if response.rebase || self.baseline.borrow().is_none() {
                    self.updating.set(true);
                    let old_output = self.output.get_active_id();
                    let old_profile = imported
                        .map(|id| id.to_string())
                        .or_else(|| self.profile.get_active_id());
                    self.output.remove_all();
                    for output in &view.outputs {
                        self.output.append(Some(&output.name), &output.name)?;
                    }
                    let output = old_output
                        .filter(|name| view.outputs.iter().any(|o| o.name == *name))
                        .or_else(|| view.outputs.first().map(|o| o.name.clone()));
                    self.output.set_active_id(output.as_deref())?;
                    self.profile.remove_all();
                    for profile in &view.catalog.profiles {
                        let unavailable = view
                            .profiles
                            .iter()
                            .find(|p| p["id"] == profile.id)
                            .is_some_and(|p| p.get("error").is_some());
                        self.profile.append(
                            Some(&profile.id.to_string()),
                            &format!(
                                "{} · {}{}",
                                profile.id,
                                profile.label,
                                if unavailable { " · unavailable" } else { "" }
                            ),
                        )?;
                    }
                    let profile = old_profile
                        .filter(|id| {
                            view.catalog
                                .profiles
                                .iter()
                                .any(|p| p.id.to_string() == *id)
                        })
                        .or_else(|| view.catalog.profiles.first().map(|p| p.id.to_string()));
                    self.profile.set_active_id(profile.as_deref())?;
                    *self.baseline.borrow_mut() = Some(view.clone());
                    self.load_device()?;
                    self.confirm_delete.set(None);
                    self.buttons[DELETE_BUTTON].set_label("Delete imported profile")?;
                    self.updating.set(false);
                    if response.edited {
                        self.saved_revision.set(Some(view.catalog.revision));
                        self.status.set_text(format!("Saved revision {}. The session owner activates saved intent; see current capabilities below.",view.catalog.revision))?;
                    } else {
                        self.status.set_text("Loaded. Choose a profile and a connected output. Import copies the file; assignment and activation are separate.")?;
                    }
                }
                if !view.writable {
                    self.status.set_text(
                        "Read only: another configuration owns the native color policy.",
                    )?;
                } else if self
                    .baseline
                    .borrow()
                    .as_ref()
                    .is_some_and(|base| base.catalog != view.catalog)
                {
                    self.status.set_text(
                        "Settings changed externally. Drafts are retained; Reload before applying.",
                    )?;
                } else if self
                    .latest
                    .borrow()
                    .as_ref()
                    .is_some_and(|old| !old.writable)
                {
                    self.status.set_text(
                        "Editing access restored. The session owner activates saved intent.",
                    )?;
                } else if self.saved_revision.get().is_some_and(|revision| {
                    view.active["policy"]["catalog_revision"]
                        .as_u64()
                        .is_some_and(|active| active >= revision)
                }) {
                    self.status.set_text("Saved revision observed by the policy owner. See rendering and publication capabilities below.")?;
                }
                *self.latest.borrow_mut() = Some(view);
                self.summary();
            }
        }
        self.sensitivity();
        Ok(())
    }
}
impl App {
    pub(super) fn color_settings(self: &Rc<Self>) -> Result<()> {
        let root = column();
        let output = ComboBoxText::new()?;
        let profile = ComboBoxText::new()?;
        let file = Entry::new("")?;
        for (widget, name, title) in [
            (output.widget(), "color-output", "Connected display"),
            (profile.widget(), "color-profile", "Imported profile"),
            (file.widget(), "color-file", "ICC profile file to import"),
        ] {
            named(&widget, name, title)?;
            add(&root, OwnedWidget::new(Label::new(title)), false)?;
            if name == "color-output" {
                add(&root, OwnedWidget::new(output.clone()), false)?;
            } else if name == "color-profile" {
                add(&root, OwnedWidget::new(profile.clone()), false)?;
            } else {
                add(&root, OwnedWidget::new(file.clone()), false)?;
            }
        }
        let browse = Button::new("Browse profiles…");
        named(
            &browse.widget(),
            "color-browse",
            "Choose an ICC or ICM file",
        )?;
        add(&root, OwnedWidget::new(browse.clone()), false)?;
        let mut buttons = Vec::new();
        for (name, title) in [
            ("color-import", "Import profile"),
            ("color-assign", "Assign candidate"),
            ("color-default", "Make default"),
            ("color-remove", "Remove assignment"),
            ("color-delete", "Delete imported profile"),
        ] {
            let button = Button::new(title);
            named(&button.widget(), name, title)?;
            add(&root, OwnedWidget::new(button.clone()), false)?;
            buttons.push(button);
        }
        let enabled = CheckButton::new("Enable profile for this display");
        named(
            &enabled.widget(),
            "color-enabled",
            "Enable profile for this display",
        )?;
        add(&root, OwnedWidget::new(enabled.clone()), false)?;
        let calibration = ComboBoxText::new()?;
        calibration.append(Some("external"), "External calibration owner")?;
        calibration.append(Some("native"), "Native profile calibration")?;
        let renderer = ComboBoxText::new()?;
        for (id, title) in [
            ("cpu", "CPU final color"),
            ("auto", "GPU when available, CPU fallback"),
            ("gpu", "Require GPU final color"),
        ] {
            renderer.append(Some(id), title)?;
        }
        for (combo, name, title) in [
            (&calibration, "color-calibration", "Calibration ownership"),
            (&renderer, "color-renderer", "Final color renderer"),
        ] {
            named(&combo.widget(), name, title)?;
            add(&root, OwnedWidget::new(Label::new(title)), false)?;
            add(&root, OwnedWidget::new(combo.clone()), false)?;
        }
        let publication =
            CheckButton::new("Publish working sRGB metadata for external applications");
        named(
            &publication.widget(),
            "color-publication",
            "Publish external working-profile metadata",
        )?;
        add(&root, OwnedWidget::new(publication.clone()), false)?;
        for (name, title) in [
            ("color-apply", "Apply device and publication"),
            ("color-reset", "Reset display profiles"),
            ("color-reload", "Reload"),
        ] {
            let button = Button::new(title);
            named(&button.widget(), name, title)?;
            add(&root, OwnedWidget::new(button.clone()), false)?;
            buttons.push(button);
        }
        let status = Label::new("Loading color policy…");
        let details = Label::new("");
        for (label, name) in [(&status, "color-status"), (&details, "color-details")] {
            label.set_line_wrap(true)?;
            named(
                &label.widget(),
                name,
                "Color policy status and capabilities",
            )?;
            add(&root, OwnedWidget::new(label.clone()), false)?;
        }
        let window = self.dialog(&format!("Color Profiles — {DESKTOP_SESSION_NAME}"), &root)?;
        let chooser = pick::profile(self.runtime.context(), &window, &file)?;
        let notice = status.clone();
        let draft = file.downgrade();
        browse.connect_clicked(move |_| {
            if let Some(entry) = draft.upgrade()
                && let Ok(value) = entry.get_text()
            {
                let path = std::path::Path::new(&value);
                let _ = chooser.set_current_folder(&pick::starting_folder(path.parent()));
            }
            if let Err(error) = chooser.show() {
                let _ = notice.set_text(error.to_string());
            }
        })?;
        let (send, receive) = mpsc::sync_channel::<Request>(QUEUE);
        let (update, results) = mpsc::channel();
        let config = self.config.clone();
        let display = self.display.get_name().to_string();
        std::thread::spawn(move || {
            while let Ok(request) = receive.recv() {
                let edited = request.action.is_some();
                let result = (|| {
                    let editor = ColorEditor::new(&display, &config).map_err(|e| e.to_string())?;
                    let imported = if let Some(action) = request.action {
                        editor
                            .apply(
                                request
                                    .before
                                    .as_ref()
                                    .ok_or("Missing color settings baseline")?,
                                &action,
                            )
                            .map_err(|e| e.to_string())?
                    } else {
                        None
                    };
                    editor.observe().map(|view| (view, imported)).map_err(|e| {
                        if edited {
                            format!("Operation completed but refresh failed: {e}")
                        } else {
                            e.to_string()
                        }
                    })
                })();
                let failure = result.as_ref().err().cloned();
                let observed = update
                    .send(Response {
                        result,
                        rebase: request.rebase,
                        edited,
                    })
                    .is_ok();
                if let Some(lifecycle) = request.lifecycle {
                    let _ = lifecycle.send(if observed {
                        Ok(())
                    } else {
                        failure.map_or(Ok(()), Err)
                    });
                }
                if !observed {
                    break;
                }
            }
        });
        let ui = Rc::new(ColorControls {
            output,
            profile,
            file,
            browse,
            enabled,
            calibration,
            renderer,
            publication,
            status,
            details,
            buttons,
            baseline: RefCell::new(None),
            latest: RefCell::new(None),
            busy: Cell::new(false),
            poll_pending: Cell::new(false),
            updating: Cell::new(false),
            confirm_delete: Cell::new(None),
            saved_revision: Cell::new(None),
            send,
            app: Rc::downgrade(self),
        });
        for (index, button) in ui.buttons.iter().enumerate() {
            let weak = Rc::downgrade(&ui);
            button.connect_clicked(move |_| {
                let Some(ui) = weak.upgrade() else { return; };
                let action = (|| -> Result<Option<ColorEdit>> {
                    let command = match index {
                        IMPORT_BUTTON => ColorEdit::Import(PathBuf::from(ui.file.get_text()?)),
                        ASSIGN_BUTTON | DEFAULT_BUTTON => ColorEdit::Assign {
                            output: ui.output_name()?, profile: ui.profile_id()?, default: index == DEFAULT_BUTTON,
                        },
                        REMOVE_BUTTON => ColorEdit::Remove { output: ui.output_name()?, profile: ui.profile_id()? },
                        DELETE_BUTTON => {
                            let id = ui.profile_id()?;
                            if ui.confirm_delete.get() != Some(id) {
                                ui.confirm_delete.set(Some(id));
                                ui.buttons[DELETE_BUTTON].set_label("Confirm deletion of imported profile")?;
                                ui.status.set_text("Delete only an unassigned imported copy. Activate Confirm deletion to continue.")?;
                                return Ok(None);
                            }
                            ColorEdit::DeleteProfile(id)
                        }
                        APPLY_BUTTON => ColorEdit::Apply {
                            output: ui.output_name()?, enabled: ui.enabled.is_active(),
                            calibration: CalibrationMode::parse(&ui.calibration.get_active_id().ok_or("Choose calibration ownership")?)?,
                            renderer: FinalBackend::parse(&ui.renderer.get_active_id().ok_or("Choose final renderer")?)?,
                            external_metadata: ui.publication.is_active(),
                        },
                        RESET_BUTTON => ColorEdit::Reset(ui.output_name()?),
                        _ => { ui.request(None,true); return Ok(None); }
                    };
                    Ok(Some(command))
                })();
                match action {
                    Ok(Some(action)) => ui.request(Some(action),true),
                    Ok(None) => (),
                    Err(error) => { let _ = ui.status.set_text(error.to_string()); }
                }
            })?;
        }
        let weak = Rc::downgrade(&ui);
        ui.output.connect_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                if !ui.updating.get() {
                    if let Some(latest) = ui.latest.borrow().clone() {
                        *ui.baseline.borrow_mut() = Some(latest);
                    }
                    if let Err(e) = ui.load_device() {
                        let _ = ui.status.set_text(e.to_string());
                    }
                    ui.summary();
                    ui.sensitivity();
                }
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.profile.connect_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                if !ui.updating.get() {
                    ui.confirm_delete.set(None);
                    let _ = ui.buttons[DELETE_BUTTON].set_label("Delete imported profile");
                    ui.summary();
                    ui.sensitivity();
                }
            }
        });
        ui.sensitivity();
        ui.request(None, true);
        let weak_window = window.downgrade();
        let last_refresh = Cell::new(std::time::Instant::now());
        let last_error = ui.status.clone();
        self.session_application
            .main_loop()
            .timeout_add(POLL_MS, move || {
                if weak_window.upgrade().is_none_or(|w| closed_window(&w)) {
                    return false;
                }
                while let Ok(response) = results.try_recv() {
                    if let Err(e) = ui.accept(response) {
                        let _ = last_error.set_text(e.to_string());
                    }
                }
                if !ui.busy.get()
                    && last_refresh.get().elapsed() >= Duration::from_millis(REFRESH_MS)
                {
                    last_refresh.set(std::time::Instant::now());
                    ui.request(None, false);
                }
                true
            })?;
        Ok(())
    }
}
