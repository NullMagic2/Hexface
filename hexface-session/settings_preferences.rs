//! Module: hexface.session_manager.settings_preferences
//! Purpose: Edit saved sessions and general preferences through the native session authority.
//! Created: 2026-12-09
//! Architecture: Views retain immutable observations, cancel removal intent on selection changes,
//! and display checkpoint completion only after the manager reports durable persistence.
use hexface_core::ui::accessibility::WidgetAccessibility as _;
use super::preferences::{button, field, frame, pack};
use super::*;
use crate::application::ApplicationRuntime;
use crate::widget_box::WidgetBox;
use crate::{Button, CheckButton, ComboBoxText, Entry, Label, OwnedWidget, Window};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

type Failure = Box<dyn std::error::Error>;
const REFRESH_MS: u64 = 500;
const PREVIEW_SIZE: u32 = 96;

struct SavedState {
    editor: RefCell<SessionSettingsEditor>,
    observation: RefCell<Option<SavedObservation>>,
    pending: RefCell<Vec<String>>,
    saving: Cell<Option<u64>>,
    updating: Cell<bool>,
    choices: ComboBoxText,
    preview: WidgetBox,
    details: Label,
    status: Label,
    confirmation: CheckButton,
}
impl SavedState {
    fn cancel_removal(&self) {
        self.pending.borrow_mut().clear();
        let _ = self.confirmation.set_active(false);
    }
    fn render_selection(&self) -> Result<(), Failure> {
        self.cancel_removal();
        for child in self.preview.snapshot().children {
            self.preview.remove(child.id)?;
        }
        let selected = self.choices.get_active_id();
        if let Some(session) = self.observation.borrow().as_ref().and_then(|o| {
            o.catalog
                .sessions
                .iter()
                .find(|s| Some(s.name.as_str()) == selected.as_deref())
        }) {
            self.details.set_text(format!(
                "{} · {} applications · last used {}",
                session.name,
                session.clients.len() + session.legacy.len(),
                session.last_access
            ))?;
            if let Some(image) = session
                .preview
                .as_ref()
                .and_then(|p| super::ui::preview(p, PREVIEW_SIZE, &session.name).ok())
            {
                self.preview
                    .pack_start(OwnedWidget::new(image), false, true, 0)?;
            } else {
                self.preview.pack_start(
                    OwnedWidget::new(Label::new("No preview available")),
                    false,
                    true,
                    0,
                )?;
            }
            self.preview.widget().show_all()?;
        } else {
            self.details.set_text("No saved session selected")?;
        }
        Ok(())
    }
    fn publish(&self, observation: SavedObservation) -> Result<(), Failure> {
        self.updating.set(true);
        let selected = self.choices.get_active_id();
        self.choices.remove_all();
        for session in observation.catalog.ordered() {
            self.choices.append(Some(&session.name), &session.name)?;
        }
        let selected =
            selected.filter(|name| observation.catalog.sessions.iter().any(|s| &s.name == name));
        *self.observation.borrow_mut() = Some(observation);
        if let Some(name) = selected {
            self.choices.set_active_id(Some(&name))?;
        } else {
            self.choices.set_active(Some(0))?;
        }
        self.updating.set(false);
        self.render_selection()
    }
    fn refresh(&self) -> Result<(), Failure> {
        let observed = self.editor.borrow_mut().saved()?;
        let current = observed.current.clone();
        self.publish(observed)?;
        self.status.set_text(format!(
            "Next login session: {current}. Saved-session restore must be enabled at login. Imported files and unrelated cache data are preserved."
        ))?;
        Ok(())
    }
    fn arm(&self, all: bool) -> Result<(), Failure> {
        self.cancel_removal();
        let observed = self.observation.borrow();
        let observed = observed.as_ref().ok_or("Reload saved sessions first")?;
        if !observed.save_allowed {
            return Err("Session policy denies saved-session removal".into());
        }
        let names = if all {
            observed
                .catalog
                .sessions
                .iter()
                .map(|s| s.name.clone())
                .collect::<Vec<_>>()
        } else {
            self.choices.get_active_id().into_iter().collect()
        };
        if names.is_empty() {
            return Err("Choose a saved session first".into());
        }
        self.status.set_text(format!("Remove these saved records: {}? Check confirmation and press Confirm removal. Current applications keep running.",names.join(", ")))?;
        *self.pending.borrow_mut() = names;
        Ok(())
    }
    fn remove(&self) -> Result<(), Failure> {
        let observed = self
            .observation
            .borrow()
            .clone()
            .ok_or("Reload saved sessions first")?;
        let result = self.editor.borrow_mut().remove(
            &observed,
            &self.pending.borrow(),
            self.confirmation.is_active(),
        );
        self.cancel_removal();
        self.publish(result?)?;
        self.status.set_text(
            "Selected saved records removed. Imported and unrelated files are unchanged.",
        )?;
        Ok(())
    }
    fn choose(&self) -> Result<(), Failure> {
        let name = self
            .choices
            .get_active_id()
            .ok_or("Choose a saved session first")?;
        let observed = self
            .observation
            .borrow()
            .clone()
            .ok_or("Reload saved sessions first")?;
        let next = self.editor.borrow_mut().choose(&observed, &name)?;
        self.publish(next)?;
        self.status.set_text(format!(
            "{name} selected for the next login; saved-session restore must be enabled there. Running applications are unchanged."
        ))?;
        Ok(())
    }
    fn progress(&self) -> Result<(), Failure> {
        let Some(generation) = self.saving.get() else {
            return Ok(());
        };
        let value = self.editor.borrow_mut().status()?;
        if value["last_checkpoint"]["generation"] == generation {
            self.saving.set(None);
            self.refresh()?;
            self.status.set_text(
                if value["last_checkpoint"]["success"] == true
                    && value["last_checkpoint"]["persisted"] == true
                {
                    "Current session saved durably."
                } else {
                    "Session save failed or was not persisted. Reload before retrying."
                },
            )?;
        } else if value["checkpoint"]["generation"] != generation {
            self.saving.set(None);
            self.status.set_text("Save completion is unavailable or superseded. Reload the saved records before retrying.")?;
        } else {
            self.status.set_text(
                "Saving current session: waiting for applications and durable storage…",
            )?;
        }
        Ok(())
    }
    fn report(&self, result: Result<(), Failure>) {
        if let Err(error) = result {
            let _ = self.status.set_text(format!(
                "{error}. Reload before retrying; a submitted write may have applied."
            ));
        }
    }
}

pub struct SavedPreferences {
    pub window: Window,
    pub choices: ComboBoxText,
    pub name: Entry,
    pub save: Button,
    pub choose: Button,
    pub remove: Button,
    pub clear: Button,
    pub confirm: Button,
    pub cancel: Button,
    pub confirmation: CheckButton,
    pub refresh: Button,
    pub status: Label,
    state: Rc<SavedState>,
}
impl SavedPreferences {
    pub fn new(
        runtime: &ApplicationRuntime,
        editor: SessionSettingsEditor,
    ) -> Result<Self, Failure> {
        let (window, root) = frame(
            runtime,
            "Hexface · Saved sessions",
            "hexface-saved-sessions",
        )?;
        let choices = ComboBoxText::new()?;
        choices.widget().set_name(Some("saved-session-choice"))?;
        choices
            .widget()
            .desktop_accessible()?
            .set_name(Some("Saved session"));
        pack(&root, OwnedWidget::new(choices.clone()))?;
        let details = Label::new("");
        details.set_line_wrap(true)?;
        pack(&root, OwnedWidget::new(details.clone()))?;
        let preview = WidgetBox::new(crate::BoxOrientation::Vertical, 8);
        pack(&root, OwnedWidget::new(preview.clone()))?;
        let choose = button(&root, "Use at next login", "saved-session-use")?;
        let name = field(
            &root,
            "Save current session as (blank uses current name)",
            "saved-session-name",
        )?;
        let save = button(&root, "Save current session", "saved-session-save")?;
        let remove = button(
            &root,
            "Remove selected saved session…",
            "saved-session-remove",
        )?;
        let clear = button(
            &root,
            "Clear all displayed saved records…",
            "saved-session-clear",
        )?;
        let confirmation = CheckButton::new("Confirm removal of the records named below");
        pack(&root, OwnedWidget::new(confirmation.clone()))?;
        let confirm = button(&root, "Confirm removal", "saved-session-confirm")?;
        let cancel = button(&root, "Cancel removal", "saved-session-cancel")?;
        let refresh = button(&root, "Reload saved sessions", "saved-session-refresh")?;
        let status = Label::new("");
        status.set_line_wrap(true)?;
        pack(&root, OwnedWidget::new(status.clone()))?;
        let close = button(&root, "Close", "saved-session-close")?;
        let weak = window.downgrade();
        close.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.widget().destroy();
            }
        })?;
        let state = Rc::new(SavedState {
            editor: RefCell::new(editor),
            observation: RefCell::new(None),
            pending: RefCell::new(Vec::new()),
            saving: Cell::new(None),
            updating: Cell::new(false),
            choices: choices.clone(),
            preview,
            details,
            status: status.clone(),
            confirmation: confirmation.clone(),
        });
        let weak = Rc::downgrade(&state);
        choices.connect_changed(move |_| {
            if let Some(s) = weak.upgrade().filter(|s| !s.updating.get()) {
                s.report(s.render_selection());
            }
        });
        for (control, operation) in [
            (&remove, 0),
            (&clear, 1),
            (&confirm, 2),
            (&cancel, 3),
            (&choose, 4),
            (&refresh, 5),
        ] {
            let weak = Rc::downgrade(&state);
            control.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    let result = match operation {
                        0 => s.arm(false),
                        1 => s.arm(true),
                        2 => s.remove(),
                        3 => {
                            s.cancel_removal();
                            s.status.set_text("Removal cancelled.").map_err(Into::into)
                        }
                        4 => s.choose(),
                        _ => s.refresh(),
                    };
                    s.report(result);
                }
            })?;
        }
        let weak = Rc::downgrade(&state);
        let entry = name.clone();
        save.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                let result = (|| {
                    if s.saving.get().is_some() {
                        return Err("A save is already pending".into());
                    }
                    let generation = s.editor.borrow_mut().save_current(&entry.get_text()?)?;
                    s.saving.set(Some(generation));
                    s.cancel_removal();
                    s.progress()
                })();
                s.report(result);
            }
        })?;
        let weak = Rc::downgrade(&state);
        let window_weak = window.downgrade();
        runtime.main_loop().timeout_add(REFRESH_MS, move || {
            if window_weak
                .upgrade()
                .is_none_or(|w| w.widget().is_destroyed())
            {
                return false;
            }
            if let Some(s) = weak.upgrade() {
                s.report(s.progress());
                true
            } else {
                false
            }
        })?;
        state.report(state.refresh());
        Ok(Self {
            window,
            choices,
            name,
            save,
            choose,
            remove,
            clear,
            confirm,
            cancel,
            confirmation,
            refresh,
            status,
            state,
        })
    }
    pub fn show(&self) -> Result<(), Failure> {
        self.window.widget().show_all()?;
        self.choices.widget().grab_focus()?;
        Ok(())
    }
    pub fn reload(&self) -> Result<(), Failure> {
        self.state.refresh()
    }
}
impl Drop for SavedPreferences {
    fn drop(&mut self) {
        self.window.widget().destroy();
    }
}

struct GeneralState {
    editor: RefCell<SessionSettingsEditor>,
    observation: RefCell<Option<GeneralObservation>>,
    choices: ComboBoxText,
    value: CheckButton,
    detail: Label,
    status: Label,
    apply: Button,
    reset: Button,
    updating: Cell<bool>,
    stale: Cell<bool>,
}
impl GeneralState {
    fn render(&self) -> Result<(), Failure> {
        let selected = self.choices.get_active_id();
        let observation = self.observation.borrow();
        let row = observation.as_ref().and_then(|o| {
            o.rows
                .iter()
                .find(|r| Some(r.path.as_str()) == selected.as_deref())
        });
        if let Some(row) = row {
            self.value.set_label(&row.label)?;
            self.value.set_active(row.value)?;
            let enabled = row.supported && !row.locked && !self.stale.get();
            self.value.widget().set_sensitive(enabled)?;
            self.apply.widget().set_sensitive(enabled)?;
            self.reset.widget().set_sensitive(enabled)?;
            self.detail.set_text(format!(
                "{}{}",
                row.scope,
                if !row.supported {
                    " Unavailable in this version."
                } else if row.locked {
                    " Locked by policy."
                } else {
                    ""
                }
            ))?;
        }
        Ok(())
    }
    fn refresh(&self) -> Result<(), Failure> {
        let observation = self.editor.borrow_mut().general()?;
        let selected = self.choices.get_active_id();
        self.updating.set(true);
        self.choices.remove_all();
        for row in &observation.rows {
            self.choices.append(Some(&row.path), &row.label)?;
        }
        *self.observation.borrow_mut() = Some(observation);
        self.stale.set(false);
        if let Some(path) = selected {
            self.choices.set_active_id(Some(&path))?;
        } else {
            self.choices.set_active(Some(0))?;
        }
        self.updating.set(false);
        self.render()?;
        let observation = self.observation.borrow();
        self.status.set_text(
            observation
                .as_ref()
                .ok_or("No settings observation")?
                .capabilities
                .summary(),
        )?;
        Ok(())
    }
    fn apply(&self, reset: bool) -> Result<(), Failure> {
        let path = self.choices.get_active_id().ok_or("Choose a preference")?;
        let observed = self
            .observation
            .borrow()
            .clone()
            .ok_or("Reload settings first")?;
        let value = (!reset).then(|| self.value.is_active());
        let next = self.editor.borrow_mut().apply(&observed, &path, value)?;
        *self.observation.borrow_mut() = Some(next);
        self.stale.set(false);
        self.render()?;
        self.status.set_text(if reset {
            "Selected preference reset and read back. Other settings are unchanged."
        } else {
            "Preference saved and read back. Startup changes take effect at the next login."
        })?;
        Ok(())
    }
    fn poll(&self) -> Result<(), Failure> {
        let current = self.editor.borrow_mut().general()?;
        if self.observation.borrow().as_ref() != Some(&current) {
            self.stale.set(true);
            self.apply.widget().set_sensitive(false)?;
            self.reset.widget().set_sensitive(false)?;
            self.status.set_text("Session settings or policy changed elsewhere. Reload to review the current values before applying.")?;
        }
        Ok(())
    }
    fn report(&self, result: Result<(), Failure>) {
        if let Err(e) = result {
            self.stale.set(true);
            let _ = self.apply.widget().set_sensitive(false);
            let _ = self.reset.widget().set_sensitive(false);
            let _ = self.status.set_text(format!(
                "{e}. Reload before retrying; a submitted write may have applied."
            ));
        }
    }
}
pub struct GeneralPreferences {
    pub window: Window,
    pub choices: ComboBoxText,
    pub value: CheckButton,
    pub apply: Button,
    pub reset: Button,
    pub refresh: Button,
    pub detail: Label,
    pub status: Label,
    state: Rc<GeneralState>,
}
impl GeneralPreferences {
    pub fn new(
        runtime: &ApplicationRuntime,
        editor: SessionSettingsEditor,
    ) -> Result<Self, Failure> {
        let (window, root) = frame(
            runtime,
            "Hexface · Session and Startup",
            "hexface-session-general",
        )?;
        let choices = ComboBoxText::new()?;
        choices
            .widget()
            .desktop_accessible()?
            .set_name(Some("Session preference"));
        choices.widget().set_name(Some("session-general-choice"))?;
        pack(&root, OwnedWidget::new(choices.clone()))?;
        let value = CheckButton::new("Preference");
        pack(&root, OwnedWidget::new(value.clone()))?;
        let detail = Label::new("");
        detail.set_line_wrap(true)?;
        pack(&root, OwnedWidget::new(detail.clone()))?;
        let apply = button(&root, "Apply selected preference", "session-general-apply")?;
        let reset = button(&root, "Reset selected preference", "session-general-reset")?;
        let refresh = button(
            &root,
            "Reload settings and policy",
            "session-general-refresh",
        )?;
        let status = Label::new("");
        status.set_line_wrap(true)?;
        pack(&root, OwnedWidget::new(status.clone()))?;
        let close = button(&root, "Close", "session-general-close")?;
        let weak = window.downgrade();
        close.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.widget().destroy();
            }
        })?;
        let state = Rc::new(GeneralState {
            editor: RefCell::new(editor),
            observation: RefCell::new(None),
            choices: choices.clone(),
            value: value.clone(),
            detail: detail.clone(),
            status: status.clone(),
            apply: apply.clone(),
            reset: reset.clone(),
            updating: Cell::new(false),
            stale: Cell::new(false),
        });
        let weak = Rc::downgrade(&state);
        choices.connect_changed(move |_| {
            if let Some(s) = weak.upgrade().filter(|s| !s.updating.get()) {
                s.report(s.render());
            }
        });
        for (control, operation) in [(&apply, 0), (&reset, 1), (&refresh, 2)] {
            let weak = Rc::downgrade(&state);
            control.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    let result = match operation {
                        0 => s.apply(false),
                        1 => s.apply(true),
                        _ => s.refresh(),
                    };
                    s.report(result);
                }
            })?;
        }
        let weak = Rc::downgrade(&state);
        let window_weak = window.downgrade();
        runtime.main_loop().timeout_add(REFRESH_MS, move || {
            if window_weak
                .upgrade()
                .is_none_or(|w| w.widget().is_destroyed())
            {
                return false;
            }
            if let Some(s) = weak.upgrade() {
                s.report(s.poll());
                true
            } else {
                false
            }
        })?;
        state.report(state.refresh());
        Ok(Self {
            window,
            choices,
            value,
            apply,
            reset,
            refresh,
            detail,
            status,
            state,
        })
    }
    pub fn show(&self) -> Result<(), Failure> {
        self.window.widget().show_all()?;
        self.choices.widget().grab_focus()?;
        Ok(())
    }
    pub fn reload(&self) -> Result<(), Failure> {
        self.state.refresh()
    }
}
impl Drop for GeneralPreferences {
    fn drop(&mut self) {
        self.window.widget().destroy();
    }
}
