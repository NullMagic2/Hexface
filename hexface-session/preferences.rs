//! Module: hexface.session_manager.preferences
//! Purpose: Present native autostart and running-client editors without executing launch metadata.
//! Created: 2026-12-09
//! Architecture: Installed HexTk owns controls/accessibility and scrolling; editor observations
//! stay immutable until explicit saves or confirmed termination, then their authorities revalidate.
use hexface_core::ui::accessibility::WidgetAccessibility as _;
use super::*;
use crate::application::ApplicationRuntime;
use crate::desktop_bus::DesktopBusConnection;
use crate::event_controller::{EventControllerKey, PropagationPhase};
use crate::list_box::ListBox;
use crate::widget_box::WidgetBox;
use crate::{
    BoxOrientation, Button, CheckButton, ComboBoxText, Entry, Label, OwnedWidget, SpinButton,
    Window,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

type Failure = Box<dyn std::error::Error>;
const SPACING: i16 = 8;
const MARGIN: i16 = 12;
const WINDOW_WIDTH: i32 = 680;
const WINDOW_HEIGHT: i32 = 640;
const KEY_ESCAPE: u32 = 0xff1b;
const KEY_DELETE: u32 = 0xffff;
const KEY_UP: u32 = 0xff52;
const KEY_DOWN: u32 = 0xff54;
const KEY_HOME: u32 = 0xff50;
const KEY_END: u32 = 0xff57;
const KEY_F5: u32 = 0xffc2;
const KEY_SPACE: u32 = 0x20;
const CONTROL: u32 = 1 << 2;
const CLIENT_REFRESH_MS: u64 = 500;
const KEY_NEW: u32 = b'n' as u32;
const KEY_NEW_UPPER: u32 = b'N' as u32;
const KEY_SAVE: u32 = b's' as u32;
const KEY_SAVE_UPPER: u32 = b'S' as u32;

#[derive(Clone, Copy)]
enum AutostartOperation {
    New,
    Save,
    Toggle,
    Remove,
    Refresh,
}

#[derive(Clone, Copy)]
enum RunningOperation {
    Save,
    Stop,
    Force,
    Refresh,
}
const HOOK_CAPTIONS: &[&str] = &[
    "At login",
    "At logout",
    "At shutdown",
    "At restart",
    "Before suspend",
    "Before hibernate",
    "Before hybrid sleep",
    "Before switching user",
];
const RESTART_CAPTIONS: &[&str] = &[
    "Restore if running",
    "Restore next session",
    "Restart immediately",
    "Never restart",
];

pub(super) fn frame(
    runtime: &ApplicationRuntime,
    title: &str,
    name: &str,
) -> Result<(Window, WidgetBox), Failure> {
    let window = Window::with_environment(&runtime.window_environment())?;
    window.set_title(Some(title))?;
    window.widget().set_name(Some(name))?;
    window.set_default_size(WINDOW_WIDTH, WINDOW_HEIGHT)?;
    if let Some(display) = runtime.display_manager().get_default_display() {
        crate::desktop_ui::fit_initial(&window, &display)?;
    }
    let root = WidgetBox::new(BoxOrientation::Vertical, SPACING);
    root.widget()
        .set_margins(crate::widget_layout::WidgetMargins {
            left: MARGIN,
            right: MARGIN,
            top: MARGIN,
            bottom: MARGIN,
        })?;
    super::ui::attach(runtime, &window, OwnedWidget::new(root.clone()))?;
    Ok((window, root))
}

pub(super) fn pack(root: &WidgetBox, widget: OwnedWidget) -> Result<(), Failure> {
    root.pack_start(widget, false, true, 0)?;
    Ok(())
}
pub(super) fn field(root: &WidgetBox, label: &str, name: &str) -> Result<Entry, Failure> {
    pack(root, OwnedWidget::new(Label::new(label)))?;
    let entry = Entry::new("")?;
    entry.widget().set_name(Some(name))?;
    entry.widget().desktop_accessible()?.set_name(Some(label));
    pack(root, OwnedWidget::new(entry.clone()))?;
    Ok(entry)
}
pub(super) fn button(root: &WidgetBox, label: &str, name: &str) -> Result<Button, Failure> {
    let b = Button::new(label);
    b.widget().set_name(Some(name))?;
    pack(root, OwnedWidget::new(b.clone()))?;
    Ok(b)
}
pub(super) fn choice(
    root: &WidgetBox,
    label: &str,
    name: &str,
    values: &[&str],
) -> Result<ComboBoxText, Failure> {
    pack(root, OwnedWidget::new(Label::new(label)))?;
    let combo = ComboBoxText::new()?;
    combo.widget().set_name(Some(name))?;
    combo.widget().desktop_accessible()?.set_name(Some(label));
    for (i, text) in values.iter().enumerate() {
        combo.append(Some(&i.to_string()), text)?;
    }
    combo.set_active(Some(0))?;
    pack(root, OwnedWidget::new(combo.clone()))?;
    Ok(combo)
}
fn list_has_focus(list: &ListBox) -> bool {
    if list.widget().is_focus() {
        return true;
    }
    let mut index = 0;
    while let Some(row) = list.row_at_index(index) {
        if row.widget().is_focus() {
            return true;
        }
        index += 1;
    }
    false
}

pub(super) fn list_key(list: &ListBox, key: u32, count: usize) -> bool {
    if count == 0 {
        return false;
    }
    let current = list.selected_row().map_or(0, |r| r.index().max(0) as usize);
    let index = match key {
        KEY_HOME => 0,
        KEY_END => count - 1,
        KEY_UP => current.saturating_sub(1),
        KEY_DOWN => (current + 1).min(count - 1),
        _ => return false,
    };
    let _ = list.select_row(list.row_at_index(index as i32).as_ref());
    true
}

struct AutostartState {
    editor: AutostartEditor,
    rows: RefCell<Vec<AutostartObservation>>,
    selected: RefCell<Option<AutostartObservation>>,
    list: ListBox,
    filename: Entry,
    name: Entry,
    comment: Entry,
    command: Entry,
    hook: ComboBoxText,
    status: Label,
    confirm_remove: CheckButton,
}

impl AutostartState {
    fn select(&self, index: Option<usize>) -> Result<(), Failure> {
        let selected = index.and_then(|i| self.rows.borrow().get(i).cloned());
        self.confirm_remove.set_active(false)?;
        if let Some(row) = &selected {
            self.filename.set_text(&row.basename)?;
            self.filename.widget().set_sensitive(false)?;
            self.name.set_text(&row.fields.name)?;
            self.comment.set_text(&row.fields.comment)?;
            self.command.set_text(&row.fields.command)?;
            self.hook
                .set_active_id(Some(&row.fields.hook.to_string()))?;
            self.status.set_text(format!(
                "{} · {} · {}",
                if row.enabled { "Enabled" } else { "Disabled" },
                row.path.display(),
                row.reason
            ))?;
        }
        *self.selected.borrow_mut() = selected;
        Ok(())
    }
    fn refresh(&self) -> Result<(), Failure> {
        let rows = self.editor.catalog()?;
        *self.selected.borrow_mut() = None;
        *self.rows.borrow_mut() = rows;
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row)?;
        }
        for row in self.rows.borrow().iter() {
            self.list.insert(
                OwnedWidget::new(Label::new(format!(
                    "{} · {} · {}",
                    row.fields.name,
                    if row.enabled { "Enabled" } else { "Disabled" },
                    HOOK_CAPTIONS[usize::from(row.fields.hook)]
                ))),
                -1,
            )?;
        }
        self.list.widget().show_all()?;
        self.list.select_row(None)?;
        self.confirm_remove.set_active(false)?;
        self.status
            .set_text("Select an entry, or create a new one. Editing does not run it.")?;
        Ok(())
    }
    fn fresh(&self) -> Result<(), Failure> {
        self.list.widget().show_all()?;
        self.list.select_row(None)?;
        *self.selected.borrow_mut() = None;
        self.filename.widget().set_sensitive(true)?;
        self.filename.set_text("hexface-new.desktop")?;
        self.name.set_text("")?;
        self.comment.set_text("")?;
        self.command.set_text("")?;
        self.hook.set_active(Some(0))?;
        self.confirm_remove.set_active(false)?;
        self.name.widget().grab_focus()?;
        self.status.set_text("Create a user autostart entry.")?;
        Ok(())
    }
    fn save(&self) -> Result<(), Failure> {
        let fields = AutostartFields {
            name: self.name.get_text()?,
            comment: self.comment.get_text()?,
            command: self.command.get_text()?,
            hook: self
                .hook
                .get_active_id()
                .ok_or("Select an event")?
                .parse()?,
        };
        let observed = self.selected.borrow().clone();
        let result = if let Some(observed) = observed {
            self.editor.edit(&observed, &fields)?
        } else {
            self.editor.add(&self.filename.get_text()?, &fields)?
        };
        self.refresh()?;
        self.status.set_text(format!("Saved {}", result.basename))?;
        Ok(())
    }
    fn toggle(&self) -> Result<(), Failure> {
        let row = self
            .selected
            .borrow()
            .clone()
            .ok_or("Select an autostart entry")?;
        self.editor.set_enabled(&row, !row.enabled)?;
        self.refresh()?;
        self.status
            .set_text("Enabled state saved to the user override.")?;
        Ok(())
    }
    fn remove(&self) -> Result<(), Failure> {
        if !self.confirm_remove.is_active() {
            return Err("Confirm removal before removing this entry.".into());
        }
        let row = self
            .selected
            .borrow()
            .clone()
            .ok_or("Select an autostart entry")?;
        self.editor.remove(&row)?;
        self.refresh()?;
        self.status
            .set_text("Entry removed or masked; system files are preserved.")?;
        Ok(())
    }
    fn report(&self, result: Result<(), Failure>) {
        if let Err(error) = result {
            let _ = self.status.set_text(error.to_string());
        }
    }
}

pub struct AutostartPreferences {
    pub window: Window,
    pub list: ListBox,
    pub filename: Entry,
    pub name: Entry,
    pub comment: Entry,
    pub command: Entry,
    pub hook: ComboBoxText,
    pub new_entry: Button,
    pub save: Button,
    pub toggle: Button,
    pub remove: Button,
    pub refresh: Button,
    pub close: Button,
    pub confirm_remove: CheckButton,
    state: Rc<AutostartState>,
    keys: EventControllerKey,
}

impl AutostartPreferences {
    pub fn new(runtime: &ApplicationRuntime, editor: AutostartEditor) -> Result<Self, Failure> {
        let (window, root) = frame(
            runtime,
            "Hexface · Application autostart",
            "hexface-autostart-preferences",
        )?;
        pack(&root, OwnedWidget::new(Label::new("Application autostart")))?;
        let list = ListBox::new();
        list.widget().set_can_focus(true)?;
        list.widget().set_name(Some("autostart-entries"))?;
        list.widget()
            .desktop_accessible()?
            .set_name(Some("Autostart entries"));
        pack(&root, OwnedWidget::new(list.clone()))?;
        let filename = field(&root, "User filename", "autostart-filename")?;
        let name = field(&root, "Name", "autostart-name")?;
        let comment = field(&root, "Description", "autostart-comment")?;
        let command = field(&root, "Command", "autostart-command")?;
        let hook = choice(&root, "Run when", "autostart-event", HOOK_CAPTIONS)?;
        let status = Label::new("");
        status.set_line_wrap(true)?;
        pack(&root, OwnedWidget::new(status.clone()))?;
        let new_entry = button(&root, "New", "autostart-new")?;
        let save = button(&root, "Save user entry", "autostart-save")?;
        let toggle = button(&root, "Enable / disable", "autostart-toggle")?;
        let confirm_remove = CheckButton::new("Confirm removing the selected entry");
        pack(&root, OwnedWidget::new(confirm_remove.clone()))?;
        let remove = button(&root, "Remove", "autostart-remove")?;
        let refresh = button(&root, "Refresh", "autostart-refresh")?;
        let close = button(&root, "Close", "autostart-close")?;
        pack(
            &root,
            OwnedWidget::new(Label::new(
                "Tab moves between controls. Ctrl+N creates, Ctrl+S saves, F5 refreshes. On the list: arrows select, Space toggles, Delete removes after confirmation. Esc closes.",
            )),
        )?;
        let state = Rc::new(AutostartState {
            editor,
            rows: RefCell::new(vec![]),
            selected: RefCell::new(None),
            list: list.clone(),
            filename: filename.clone(),
            name: name.clone(),
            comment: comment.clone(),
            command: command.clone(),
            hook: hook.clone(),
            status,
            confirm_remove: confirm_remove.clone(),
        });
        let weak = Rc::downgrade(&state);
        list.connect_row_selected(move |row| {
            if let Some(s) = weak.upgrade() {
                s.report(s.select(row.as_ref().map(|r| r.index().max(0) as usize)));
            }
        });
        for (b, operation) in [
            (&new_entry, AutostartOperation::New),
            (&save, AutostartOperation::Save),
            (&toggle, AutostartOperation::Toggle),
            (&remove, AutostartOperation::Remove),
            (&refresh, AutostartOperation::Refresh),
        ] {
            let weak = Rc::downgrade(&state);
            b.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    let result = match operation {
                        AutostartOperation::New => s.fresh(),
                        AutostartOperation::Save => s.save(),
                        AutostartOperation::Toggle => s.toggle(),
                        AutostartOperation::Remove => s.remove(),
                        AutostartOperation::Refresh => s.refresh(),
                    };
                    s.report(result);
                }
            })?;
        }
        let weak = window.downgrade();
        close.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.widget().destroy();
            }
        })?;
        let keys = EventControllerKey::new(&window.widget())?;
        keys.controller()
            .set_propagation_phase(PropagationPhase::Capture)?;
        let weak = Rc::downgrade(&state);
        let weak_window = window.downgrade();
        keys.connect_key_pressed(move |event| {
            let Some(s) = weak.upgrade() else {
                return false;
            };
            let result = match event.keyval {
                KEY_ESCAPE => {
                    if let Some(w) = weak_window.upgrade() {
                        w.widget().destroy();
                    }
                    return true;
                }
                KEY_F5 => s.refresh(),
                n if event.state & CONTROL != 0 && matches!(n, KEY_NEW | KEY_NEW_UPPER) => {
                    s.fresh()
                }
                n if event.state & CONTROL != 0 && matches!(n, KEY_SAVE | KEY_SAVE_UPPER) => {
                    s.save()
                }
                KEY_DELETE if list_has_focus(&s.list) => s.remove(),
                KEY_SPACE if list_has_focus(&s.list) => s.toggle(),
                key if list_has_focus(&s.list) => {
                    return list_key(&s.list, key, s.rows.borrow().len());
                }
                _ => return false,
            };
            s.report(result);
            true
        });
        state.refresh()?;
        Ok(Self {
            window,
            list,
            filename,
            name,
            comment,
            command,
            hook,
            new_entry,
            save,
            toggle,
            remove,
            refresh,
            close,
            confirm_remove,
            state,
            keys,
        })
    }
    pub fn show(&self) -> Result<(), Failure> {
        self.window.widget().show_all()?;
        self.list.widget().grab_focus()?;
        Ok(())
    }
    pub fn status(&self) -> String {
        self.state.status.text()
    }
    pub fn key_controller(&self) -> &EventControllerKey {
        &self.keys
    }
}
impl Drop for AutostartPreferences {
    fn drop(&mut self) {
        self.window.widget().destroy();
    }
}

struct RunningState {
    updating: Cell<bool>,
    editor: RefCell<RunningClientEditor>,
    rows: RefCell<Vec<RunningObservation>>,
    selected: RefCell<Option<RunningObservation>>,
    list: ListBox,
    priority: SpinButton,
    restart: ComboBoxText,
    properties: Label,
    status: Label,
    confirm: CheckButton,
    force: Button,
}

impl RunningState {
    fn select(&self, index: Option<usize>) -> Result<(), Failure> {
        let row = index.and_then(|i| self.rows.borrow().get(i).cloned());
        self.confirm.set_active(false)?;
        if let Some(row) = &row {
            self.priority.set_value(f64::from(row.priority))?;
            self.restart
                .set_active_id(Some(&row.restart_style.to_string()))?;
            self.properties.set_text(format!(
                "{}\n{}",
                row.name,
                serde_json::to_string_pretty(&row.properties)?
            ))?;
            self.force.widget().set_sensitive(row.force_supported)?;
        } else {
            self.force.widget().set_sensitive(false)?;
        }
        *self.selected.borrow_mut() = row;
        Ok(())
    }
    fn poll(&self) -> Result<(), Failure> {
        let rows = self.editor.borrow_mut().refresh()?;
        if rows == *self.rows.borrow() {
            return Ok(());
        }
        let selected = self.selected.borrow().clone();
        let retained = rows.iter().position(|row| selected.as_ref() == Some(row));
        self.updating.set(true);
        let result = (|| -> Result<(), Failure> {
            *self.rows.borrow_mut() = rows;
            while let Some(row) = self.list.row_at_index(0) {
                self.list.remove(&row)?;
            }
            for row in self.rows.borrow().iter() {
                self.list.insert(
                    OwnedWidget::new(Label::new(format!(
                        "{} · priority {} · {}{}",
                        row.name,
                        row.priority,
                        RESTART_CAPTIONS[usize::from(row.restart_style)],
                        if row.terminating { " · stopping" } else { "" }
                    ))),
                    -1,
                )?;
            }
            self.list.widget().show_all()?;
            if let Some(index) = retained {
                self.list
                    .select_row(self.list.row_at_index(index as i32).as_ref())?;
            } else {
                self.list.select_row(None)?;
                *self.selected.borrow_mut() = None;
                self.confirm.set_active(false)?;
                self.force.widget().set_sensitive(false)?;
                if selected.is_some() {
                    self.status.set_text(
                        "The selected application changed. Select its current row again.",
                    )?;
                }
            }
            Ok(())
        })();
        self.updating.set(false);
        result
    }

    fn refresh(&self) -> Result<(), Failure> {
        let rows = self.editor.borrow_mut().refresh()?;
        *self.selected.borrow_mut() = None;
        *self.rows.borrow_mut() = rows;
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row)?;
        }
        for row in self.rows.borrow().iter() {
            self.list.insert(
                OwnedWidget::new(Label::new(format!(
                    "{} · priority {} · {}{}",
                    row.name,
                    row.priority,
                    RESTART_CAPTIONS[usize::from(row.restart_style)],
                    if row.terminating { " · stopping" } else { "" }
                ))),
                -1,
            )?;
        }
        self.list.widget().show_all()?;
        self.list.select_row(None)?;
        self.confirm.set_active(false)?;
        self.status
            .set_text("Select a current application. Refresh discards the selection.")?;
        Ok(())
    }
    fn save(&self) -> Result<(), Failure> {
        let row = self
            .selected
            .borrow()
            .clone()
            .ok_or("Select an application")?;
        let priority = self.priority.value().round().clamp(0.0, f64::from(u8::MAX)) as u8;
        let restart = self
            .restart
            .get_active_id()
            .ok_or("Select a restart policy")?
            .parse()?;
        self.editor.borrow_mut().edit(&row, priority, restart)?;
        self.refresh()?;
        self.status.set_text("Application preferences saved.")?;
        Ok(())
    }
    fn terminate(&self, force: bool) -> Result<(), Failure> {
        let row = self
            .selected
            .borrow()
            .clone()
            .ok_or("Select an application")?;
        self.editor
            .borrow_mut()
            .terminate(&row, force, self.confirm.is_active())?;
        self.refresh()?;
        self.status.set_text(if force {
            "Owned application stopped."
        } else {
            "Friendly stop requested. Unsaved work may be lost."
        })?;
        Ok(())
    }
    fn report(&self, result: Result<(), Failure>) {
        if let Err(e) = result {
            let _ = self.status.set_text(e.to_string());
        }
    }
}

pub struct RunningPreferences {
    pub window: Window,
    pub list: ListBox,
    pub priority: SpinButton,
    pub restart: ComboBoxText,
    pub save: Button,
    pub stop: Button,
    pub force: Button,
    pub refresh: Button,
    pub close: Button,
    pub confirm: CheckButton,
    state: Rc<RunningState>,
    keys: EventControllerKey,
}

impl RunningPreferences {
    pub fn new(runtime: &ApplicationRuntime, editor: RunningClientEditor) -> Result<Self, Failure> {
        let (window, root) = frame(
            runtime,
            "Hexface · Running applications",
            "hexface-running-preferences",
        )?;
        let list = ListBox::new();
        list.widget().set_can_focus(true)?;
        list.widget().set_name(Some("running-clients"))?;
        list.widget()
            .desktop_accessible()?
            .set_name(Some("Running applications"));
        pack(&root, OwnedWidget::new(list.clone()))?;
        pack(&root, OwnedWidget::new(Label::new("Startup priority")))?;
        let priority = SpinButton::with_range(0.0, f64::from(u8::MAX), 1.0)?;
        priority.widget().set_name(Some("running-priority"))?;
        priority
            .widget()
            .desktop_accessible()?
            .set_name(Some("Startup priority"));
        pack(&root, OwnedWidget::new(priority.clone()))?;
        let restart = choice(&root, "Restart policy", "running-restart", RESTART_CAPTIONS)?;
        let properties = Label::new("Select an application to inspect its properties.");
        properties.set_line_wrap(true)?;
        pack(&root, OwnedWidget::new(properties.clone()))?;
        let status = Label::new("");
        status.set_line_wrap(true)?;
        pack(&root, OwnedWidget::new(status.clone()))?;
        let save = button(&root, "Save preferences", "running-save")?;
        let confirm =
            CheckButton::new("Confirm stopping the selected application; unsaved work may be lost");
        pack(&root, OwnedWidget::new(confirm.clone()))?;
        let stop = button(&root, "Request friendly stop", "running-stop")?;
        let force = button(&root, "Force owned application to stop", "running-force")?;
        force.widget().set_sensitive(false)?;
        let refresh = button(&root, "Refresh", "running-refresh")?;
        let close = button(&root, "Close", "running-close")?;
        pack(
            &root,
            OwnedWidget::new(Label::new(
                "Tab moves between controls. Arrows select an application. Ctrl+S saves, F5 refreshes, Delete requests a confirmed friendly stop. Esc closes.",
            )),
        )?;
        let state = Rc::new(RunningState {
            updating: Cell::new(false),
            editor: RefCell::new(editor),
            rows: RefCell::new(vec![]),
            selected: RefCell::new(None),
            list: list.clone(),
            priority: priority.clone(),
            restart: restart.clone(),
            properties,
            status,
            confirm: confirm.clone(),
            force: force.clone(),
        });
        let weak = Rc::downgrade(&state);
        list.connect_row_selected(move |row| {
            if let Some(s) = weak.upgrade() {
                if !s.updating.get() {
                    s.report(s.select(row.as_ref().map(|r| r.index().max(0) as usize)));
                }
            }
        });
        for (b, operation) in [
            (&save, RunningOperation::Save),
            (&stop, RunningOperation::Stop),
            (&force, RunningOperation::Force),
            (&refresh, RunningOperation::Refresh),
        ] {
            let weak = Rc::downgrade(&state);
            b.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.report(match operation {
                        RunningOperation::Save => s.save(),
                        RunningOperation::Stop => s.terminate(false),
                        RunningOperation::Force => s.terminate(true),
                        RunningOperation::Refresh => s.refresh(),
                    });
                }
            })?;
        }
        let weak = window.downgrade();
        close.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.widget().destroy();
            }
        })?;
        let keys = EventControllerKey::new(&window.widget())?;
        keys.controller()
            .set_propagation_phase(PropagationPhase::Capture)?;
        let weak = Rc::downgrade(&state);
        let weak_window = window.downgrade();
        keys.connect_key_pressed(move |event| {
            let Some(s) = weak.upgrade() else {
                return false;
            };
            let result = match event.keyval {
                KEY_ESCAPE => {
                    if let Some(w) = weak_window.upgrade() {
                        w.widget().destroy();
                    }
                    return true;
                }
                KEY_F5 => s.refresh(),
                n if event.state & CONTROL != 0 && matches!(n, KEY_SAVE | KEY_SAVE_UPPER) => {
                    s.save()
                }
                KEY_DELETE if list_has_focus(&s.list) => s.terminate(false),
                key if list_has_focus(&s.list) => {
                    return list_key(&s.list, key, s.rows.borrow().len());
                }
                _ => return false,
            };
            s.report(result);
            true
        });
        state.refresh()?;
        let weak_state = Rc::downgrade(&state);
        let weak_window = window.downgrade();
        runtime
            .main_loop()
            .timeout_add(CLIENT_REFRESH_MS, move || {
                if weak_window
                    .upgrade()
                    .is_none_or(|w| w.widget().is_destroyed())
                {
                    return false;
                }
                let Some(state) = weak_state.upgrade() else {
                    return false;
                };
                if let Err(error) = state.poll() {
                    state.report(Err(error));
                    return false;
                }
                true
            })?;
        Ok(Self {
            window,
            list,
            priority,
            restart,
            save,
            stop,
            force,
            refresh,
            close,
            confirm,
            state,
            keys,
        })
    }
    pub fn show(&self) -> Result<(), Failure> {
        self.window.widget().show_all()?;
        self.list.widget().grab_focus()?;
        Ok(())
    }
    pub fn status(&self) -> String {
        self.state.status.text()
    }
    pub fn key_controller(&self) -> &EventControllerKey {
        &self.keys
    }
}
impl Drop for RunningPreferences {
    fn drop(&mut self) {
        self.window.widget().destroy();
    }
}

pub enum SessionPreferences {
    Autostart(AutostartPreferences),
    Running(RunningPreferences),
    Saved(SavedPreferences),
    General(GeneralPreferences),
}
impl SessionPreferences {
    pub fn window(&self) -> &Window {
        match self {
            Self::Autostart(v) => &v.window,
            Self::Running(v) => &v.window,
            Self::Saved(v) => &v.window,
            Self::General(v) => &v.window,
        }
    }
}

pub fn preferences_command(arguments: impl IntoIterator<Item = String>) -> Result<(), Failure> {
    use crate::toolkit_init::GtkInitialization;
    let args = arguments.into_iter().collect::<Vec<_>>();
    if args.as_slice() == ["--help"] {
        println!(
            "Hexface session preferences: --autostart (default), --clients, --saved or --general"
        );
        return Ok(());
    }
    let mode = match args.as_slice() {
        [] => "--autostart",
        [mode]
            if matches!(
                mode.as_str(),
                "--autostart" | "--clients" | "--saved" | "--general"
            ) =>
        {
            mode
        }
        _ => return Err(invalid("Choose --autostart, --clients, --saved or --general").into()),
    };
    let display = std::env::var("DISPLAY")?;
    let runtime = ApplicationRuntime::default();
    let initialization = GtkInitialization::new(&runtime);
    let mut gui = vec![
        "hexface-session-settings".into(),
        "--display".into(),
        display.clone(),
    ];
    if !runtime
        .context()
        .wait_future(initialization.init_check(&mut gui), Duration::from_secs(5))?
    {
        return Err("Session preferences display unavailable".into());
    }
    let view = if mode == "--saved" {
        let view = SavedPreferences::new(
            &runtime,
            SessionSettingsEditor::new(DesktopBusConnection::connect_session().map_err(other)?)?,
        )?;
        view.show()?;
        SessionPreferences::Saved(view)
    } else if mode == "--general" {
        let view = GeneralPreferences::new(
            &runtime,
            SessionSettingsEditor::new(DesktopBusConnection::connect_session().map_err(other)?)?,
        )?;
        view.show()?;
        SessionPreferences::General(view)
    } else if mode == "--clients" {
        let view = RunningPreferences::new(
            &runtime,
            RunningClientEditor::new(DesktopBusConnection::connect_session().map_err(other)?)?,
        )?;
        view.show()?;
        SessionPreferences::Running(view)
    } else {
        let view = AutostartPreferences::new(
            &runtime,
            AutostartEditor::new(SessionEnvironment::capture(&display)?)?,
        )?;
        view.show()?;
        SessionPreferences::Autostart(view)
    };
    loop {
        let window = view.window();
        if window.widget().is_destroyed() {
            break;
        }
        runtime.main_loop().main_iteration_do(false)?;
        if let Some(error) = window.take_native_error() {
            return Err(error.into());
        }
    }
    Ok(())
}
