//! Module: hexface.session_manager.chooser
//! Purpose: Present immutable saved-session observations with bounded previews and keyboard selection.
//! Created: 2026-12-08
//! Architecture: Installed HexTk owns native widgets, accessibility, scale and color rendering.
//! This view returns selection intent only; SessionStore revalidates it before startup admission.
use super::*;
use crate::application::ApplicationRuntime;
use crate::event_controller::{EventControllerKey, PropagationPhase};
use crate::list_box::ListBox;
use crate::widget_box::WidgetBox;
use crate::{BoxOrientation, Button, Label, OwnedWidget, Window};
use std::cell::RefCell;
use std::rc::Rc;

type Failure = Box<dyn std::error::Error>;
const SPACING: i16 = 8;
const PREVIEW_SIZE: u32 = 64;
const WINDOW_WIDTH: i32 = 560;
const WINDOW_HEIGHT: i32 = 420;
const KEY_UP: u32 = 0xff52;
const KEY_DOWN: u32 = 0xff54;
const KEY_HOME: u32 = 0xff50;
const KEY_END: u32 = 0xff57;
const KEY_RETURN: u32 = 0xff0d;
const KEY_KP_ENTER: u32 = 0xff8d;
const KEY_ESCAPE: u32 = 0xff1b;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionChoice {
    Saved(SavedSession),
    Fresh,
    Cancel,
}

#[derive(Clone, Debug)]
pub struct ChooserModel {
    entries: Vec<SavedSession>,
    selected: Option<usize>,
}

impl ChooserModel {
    pub fn new(catalog: &SessionCatalog) -> Self {
        let entries = catalog.ordered();
        let selected = (!entries.is_empty()).then_some(0);
        Self { entries, selected }
    }
    pub fn entries(&self) -> &[SavedSession] {
        &self.entries
    }
    pub fn selected(&self) -> Option<&SavedSession> {
        self.selected.and_then(|i| self.entries.get(i))
    }
    pub fn select(&mut self, index: usize) -> io::Result<()> {
        if index >= self.entries.len() {
            return Err(invalid("Session selection index"));
        }
        self.selected = Some(index);
        Ok(())
    }
    pub fn key(&mut self, key: u32) -> Option<SessionChoice> {
        if self.entries.is_empty() {
            return (key == KEY_ESCAPE).then_some(SessionChoice::Cancel);
        }
        let current = self.selected.unwrap_or(0);
        match key {
            KEY_UP => self.selected = Some(current.saturating_sub(1)),
            KEY_DOWN => self.selected = Some((current + 1).min(self.entries.len() - 1)),
            KEY_HOME => self.selected = Some(0),
            KEY_END => self.selected = Some(self.entries.len() - 1),
            KEY_RETURN | KEY_KP_ENTER => return self.selected().cloned().map(SessionChoice::Saved),
            KEY_ESCAPE => return Some(SessionChoice::Cancel),
            _ => (),
        }
        None
    }
}

struct ChooserState {
    model: RefCell<ChooserModel>,
    choice: RefCell<Option<SessionChoice>>,
}

pub struct SessionChooser {
    pub window: Window,
    pub list: ListBox,
    pub restore: Button,
    pub fresh: Button,
    pub cancel: Button,
    status: Label,
    state: Rc<ChooserState>,
    keys: EventControllerKey,
}

impl SessionChooser {
    pub fn new(runtime: &ApplicationRuntime, catalog: &SessionCatalog) -> Result<Self, Failure> {
        let state = Rc::new(ChooserState {
            model: RefCell::new(ChooserModel::new(catalog)),
            choice: RefCell::new(None),
        });
        let window = Window::with_environment(&runtime.window_environment())?;
        window.set_title(Some("Hexface · Choose a session"))?;
        window.set_default_size(WINDOW_WIDTH, WINDOW_HEIGHT)?;
        window.widget().set_name(Some("hexface-session-chooser"))?;
        let root = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        root.widget()
            .set_margins(crate::widget_layout::WidgetMargins {
                left: 12,
                right: 12,
                top: 12,
                bottom: 12,
            })?;
        let heading = Label::new("Choose a saved session to restore, or start fresh.");
        heading.set_line_wrap(true)?;
        root.pack_start(OwnedWidget::new(heading), false, true, 0)?;
        let list = ListBox::new();
        list.widget().set_name(Some("saved-sessions"))?;
        list.widget().set_can_focus(true)?;
        for session in state.model.borrow().entries() {
            let row = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
            if let Some(image) = session
                .preview
                .as_ref()
                .and_then(|bytes| super::ui::preview(bytes, PREVIEW_SIZE, &session.name).ok())
            {
                row.pack_start(OwnedWidget::new(image), false, true, 0)?;
            } else {
                row.pack_start(OwnedWidget::new(Label::new("No preview")), false, true, 0)?;
            }
            let title = Label::new(format!(
                "{}\nLast used: {} · {} applications",
                session.name,
                session.last_access,
                session.clients.len() + session.legacy.len()
            ));
            title.set_xalign(0.0)?;
            row.pack_start(OwnedWidget::new(title), true, true, 0)?;
            list.insert(OwnedWidget::new(row), -1)?;
        }
        let viewport = crate::ScrolledWindow::new()?;
        viewport.set_child(Some(OwnedWidget::new(list.clone())))?;
        root.pack_start(OwnedWidget::new(viewport), true, true, 0)?;
        let status = Label::new("Use Up/Down to select and Enter to restore. Escape cancels.");
        status.set_line_wrap(true)?;
        status.widget().set_name(Some("session-selection-status"))?;
        root.pack_start(OwnedWidget::new(status.clone()), false, true, 0)?;
        let buttons = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        let restore = Button::new("Restore session");
        let fresh = Button::new("Start fresh");
        let cancel = Button::new("Cancel");
        restore
            .widget()
            .set_sensitive(!catalog.sessions.is_empty())?;
        for button in [&restore, &fresh, &cancel] {
            buttons.pack_start(OwnedWidget::new(button.clone()), true, true, 0)?;
        }
        root.pack_start(OwnedWidget::new(buttons), false, true, 0)?;
        super::ui::attach(runtime, &window, OwnedWidget::new(root))?;
        let weak = Rc::downgrade(&state);
        list.connect_row_selected(move |row| {
            if let (Some(state), Some(row)) = (weak.upgrade(), row) {
                let _ = state.model.borrow_mut().select(row.index() as usize);
            }
        });
        let weak = Rc::downgrade(&state);
        list.connect_row_activated(move |row| {
            if let Some(state) = weak.upgrade() {
                let _ = state.model.borrow_mut().select(row.index() as usize);
                *state.choice.borrow_mut() = state
                    .model
                    .borrow()
                    .selected()
                    .cloned()
                    .map(SessionChoice::Saved);
            }
        });
        let weak = Rc::downgrade(&state);
        restore.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade() {
                let selected = state.model.borrow().selected().cloned();
                *state.choice.borrow_mut() = selected.map(SessionChoice::Saved);
            }
        })?;
        let weak = Rc::downgrade(&state);
        fresh.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade() {
                *state.choice.borrow_mut() = Some(SessionChoice::Fresh);
            }
        })?;
        let weak = Rc::downgrade(&state);
        cancel.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade() {
                *state.choice.borrow_mut() = Some(SessionChoice::Cancel);
            }
        })?;
        let weak = Rc::downgrade(&state);
        window.widget().connect_changed(move |change| {
            if matches!(change, crate::widget::WidgetChange::Destroyed) {
                if let Some(state) = weak.upgrade() {
                    let mut choice = state.choice.borrow_mut();
                    if choice.is_none() {
                        *choice = Some(SessionChoice::Cancel);
                    }
                }
            }
        })?;
        let keys = EventControllerKey::new(&window.widget())?;
        keys.controller()
            .set_propagation_phase(PropagationPhase::Capture)?;
        let weak = Rc::downgrade(&state);
        let weak_list = list.downgrade();
        let button_widgets = [
            restore.widget().clone(),
            fresh.widget().clone(),
            cancel.widget().clone(),
        ];
        keys.connect_key_pressed(move |event| {
            if event.keyval != KEY_ESCAPE && button_widgets.iter().any(|widget| widget.is_focus()) {
                return false;
            }
            if !matches!(
                event.keyval,
                KEY_UP | KEY_DOWN | KEY_HOME | KEY_END | KEY_RETURN | KEY_KP_ENTER | KEY_ESCAPE
            ) {
                return false;
            }
            let Some(state) = weak.upgrade() else {
                return false;
            };
            let choice = state.model.borrow_mut().key(event.keyval);
            if let Some(choice) = choice {
                *state.choice.borrow_mut() = Some(choice);
            }
            let selected_index = state.model.borrow().selected;
            if let Some(list) = weak_list.upgrade() {
                if let Some(index) = selected_index {
                    if let Some(row) = list.row_at_index(index as i32) {
                        let _ = list.select_row(Some(&row));
                        let _ = row.widget().grab_focus();
                    }
                }
            }
            true
        });
        if let Some(row) = list.row_at_index(0) {
            list.select_row(Some(&row))?;
        }
        Ok(Self {
            window,
            list,
            restore,
            fresh,
            cancel,
            status,
            state,
            keys,
        })
    }

    pub fn show(&self) -> Result<(), Failure> {
        self.window.widget().show_all()?;
        if let Some(row) = self.list.selected_row() {
            row.widget().grab_focus()?;
        } else {
            self.fresh.widget().grab_focus()?;
        }
        Ok(())
    }
    pub fn take_choice(&self) -> Option<SessionChoice> {
        self.state.choice.borrow_mut().take()
    }
    pub fn selection_error(&self, error: &str) -> Result<(), Failure> {
        self.status.set_text(&format!(
            "The selected session is unavailable: {error}. Select another session or start fresh."
        ))?;
        Ok(())
    }
    pub fn key_controller(&self) -> &EventControllerKey {
        &self.keys
    }
}

impl Drop for SessionChooser {
    fn drop(&mut self) {
        self.window.widget().destroy();
    }
}
