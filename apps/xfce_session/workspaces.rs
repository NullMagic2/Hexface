//! Module: hexface.apps.workspace_editor
//! Purpose: Edit workspace count and names through the WM's shared typed policy.
//! Created: 2026-12-06
//! Architecture: All D-Bus work runs off the UI thread. Explicit reload and revision checking
//! preserve unsaved edits when another client changes settings; the WM acknowledges Apply.

use super::*;
use hex_toolkit::workspaces::{
    ACTIVE_WORKSPACE_LIMIT, WorkspaceClient, WorkspaceSettings, WorkspaceState,
};
use hex_toolkit::{Entry, SpinButton};
use std::sync::mpsc;

const EDITOR_POLL_MS: u64 = 50;

enum WorkspaceEditorRequest {
    Reload,
    Apply(u64, WorkspaceSettings),
    Insert(u64, u32, String),
    Delete(u64, u32),
}

impl App {
    pub(super) fn workspace_preferences(self: &Rc<Self>) -> Result<()> {
        let root = column();
        let count = SpinButton::with_range(1.0, f64::from(ACTIVE_WORKSPACE_LIMIT), 1.0)?;
        count.widget().set_name(Some("workspace-count"))?;
        add(
            &root,
            OwnedWidget::new(Label::new("Number of workspaces")),
            false,
        )?;
        add(&root, OwnedWidget::new(count.clone()), false)?;
        let mut rows = Vec::new();
        let mut entries = Vec::new();
        for index in 0..ACTIVE_WORKSPACE_LIMIT {
            let row = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
            add(
                &row,
                OwnedWidget::new(Label::new(format!("{}", index + 1))),
                false,
            )?;
            let entry = Entry::new(&format!("Workspace {}", index + 1))?;
            entry
                .widget()
                .set_name(Some(&format!("workspace-name-{}", index + 1)))?;
            add(&row, OwnedWidget::new(entry.clone()), true)?;
            add(&root, OwnedWidget::new(row.clone()), false)?;
            rows.push(row.widget());
            entries.push(entry);
        }
        let status = Label::new("Loading workspace settings…");
        status.widget().set_name(Some("workspace-status"))?;
        status.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(status.clone()), false)?;
        let controls = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        let reload = Button::new("Reload");
        reload.widget().set_name(Some("workspace-reload"))?;
        let apply = Button::new("Apply");
        apply.widget().set_name(Some("workspace-apply"))?;
        add(&controls, OwnedWidget::new(reload.clone()), false)?;
        add(&controls, OwnedWidget::new(apply.clone()), false)?;
        add(&root, OwnedWidget::new(controls), false)?;
        let edit_row = column();
        let index = SpinButton::with_range(1.0, f64::from(ACTIVE_WORKSPACE_LIMIT), 1.0)?;
        index.widget().set_name(Some("workspace-position"))?;
        let name = Entry::new("New workspace")?;
        name.widget().set_name(Some("workspace-new-name"))?;
        let insert = Button::new("Insert before");
        insert.widget().set_name(Some("workspace-insert"))?;
        let delete = Button::new("Delete workspace");
        delete.widget().set_name(Some("workspace-delete"))?;
        add(
            &edit_row,
            OwnedWidget::new(Label::new("Workspace position")),
            false,
        )?;
        add(&edit_row, OwnedWidget::new(index.clone()), false)?;
        add(&edit_row, OwnedWidget::new(Label::new("New name")), false)?;
        add(&edit_row, OwnedWidget::new(name.clone()), true)?;
        add(&edit_row, OwnedWidget::new(insert.clone()), false)?;
        add(&edit_row, OwnedWidget::new(delete.clone()), false)?;
        add(&root, OwnedWidget::new(edit_row), false)?;
        let window = self.dialog(&format!("Workspaces — {DESKTOP_SESSION_NAME}"), &root)?;
        let visible_rows = rows.clone();
        count.connect_value_changed(move |snapshot| {
            let active = snapshot.adjustment.value.max(1.0) as usize;
            for (index, row) in visible_rows.iter().enumerate() {
                let _ = if index < active {
                    row.show()
                } else {
                    row.hide()
                };
            }
        });
        for row in rows.iter().skip(1) {
            row.hide()?;
        }
        let baseline = Rc::new(RefCell::new(None::<WorkspaceState>));
        let busy = Rc::new(Cell::new(false));
        let (sender, receiver) = mpsc::channel::<std::result::Result<WorkspaceState, String>>();
        let begin: Rc<dyn Fn(WorkspaceEditorRequest)> = {
            let sender = sender.clone();
            let display = self.display.get_name().to_owned();
            let weak = Rc::downgrade(self);
            let busy = busy.clone();
            Rc::new(move |request| {
                let Some(app) = weak.upgrade() else {
                    return;
                };
                if busy.replace(true) {
                    return;
                }
                app.pending_jobs.set(app.pending_jobs.get() + 1);
                let completed = app.job_sender.clone();
                let sender = sender.clone();
                let display = display.clone();
                std::thread::spawn(move || {
                    let result = (|| -> Result<WorkspaceState> {
                        let mut client = WorkspaceClient::connect_session(&display)?;
                        match request {
                            WorkspaceEditorRequest::Apply(revision, settings) => {
                                client.apply(revision, settings)
                            }
                            WorkspaceEditorRequest::Insert(revision, index, name) => {
                                client.insert(revision, index, &name)
                            }
                            WorkspaceEditorRequest::Delete(revision, index) => {
                                client.delete(revision, index)
                            }
                            WorkspaceEditorRequest::Reload => client.get(),
                        }
                    })()
                    .map_err(|error| error.to_string());
                    let _ = sender.send(result);
                    let _ = completed.send(Ok(()));
                });
            })
        };
        let fetch = begin.clone();
        reload.connect_clicked(move |_| fetch(WorkspaceEditorRequest::Reload))?;
        let save = begin.clone();
        let previous = baseline.clone();
        let fields = entries.clone();
        let selected_count = count.clone();
        let error_status = status.clone();
        apply.connect_clicked(move |_| {
            let result = (|| -> Result<()> {
                let revision = previous
                    .borrow()
                    .as_ref()
                    .ok_or("Reload workspace settings before applying")?
                    .revision;
                let count = u32::try_from(selected_count.value_as_int()?)?;
                let names = fields
                    .iter()
                    .take(count as usize)
                    .map(|entry| entry.get_text().map_err(Into::into))
                    .collect::<Result<Vec<_>>>()?;
                save(WorkspaceEditorRequest::Apply(
                    revision,
                    WorkspaceSettings::new(count, names)?,
                ));
                Ok(())
            })();
            if let Err(error) = result {
                let _ = error_status.set_text(error.to_string());
            }
        })?;
        for (button, inserting) in [(insert.clone(), true), (delete.clone(), false)] {
            let begin = begin.clone();
            let baseline = baseline.clone();
            let index = index.clone();
            let name = name.clone();
            let status = status.clone();
            let fields = entries.clone();
            let selected_count = count.clone();
            button.connect_clicked(move |_| {
                let result = (|| -> Result<()> {
                    let previous = baseline.borrow();
                    let previous = previous
                        .as_ref()
                        .ok_or("Reload workspace settings before editing")?;
                    let names = fields
                        .iter()
                        .take(previous.settings.count as usize)
                        .map(|entry| entry.get_text())
                        .collect::<std::result::Result<Vec<_>, _>>()?;
                    if u32::try_from(selected_count.value_as_int()?)? != previous.settings.count
                        || names != previous.settings.names[..previous.settings.count as usize]
                    {
                        return Err(
                            "Apply or reload current workspace edits before inserting or deleting"
                                .into(),
                        );
                    }
                    let revision = previous.revision;
                    let position = u32::try_from(index.value_as_int()?)?.saturating_sub(1);
                    begin(if inserting {
                        WorkspaceEditorRequest::Insert(revision, position, name.get_text()?)
                    } else {
                        WorkspaceEditorRequest::Delete(revision, position)
                    });
                    Ok(())
                })();
                if let Err(error) = result {
                    let _ = status.set_text(error.to_string());
                }
            })?;
        }
        let weak = window.downgrade();
        self.session_application
            .main_loop()
            .timeout_add(EDITOR_POLL_MS, move || {
                let Some(window) = weak
                    .upgrade()
                    .filter(|window| !window.widget().is_destroyed())
                else {
                    return false;
                };
                let _ = window;
                let _ = apply
                    .widget()
                    .set_sensitive(!busy.get() && baseline.borrow().is_some());
                let _ = reload.widget().set_sensitive(!busy.get());
                let ready = !busy.get() && baseline.borrow().is_some();
                let _ = insert.widget().set_sensitive(
                    ready
                        && baseline
                            .borrow()
                            .as_ref()
                            .is_some_and(|s| s.settings.count < ACTIVE_WORKSPACE_LIMIT),
                );
                let _ = delete.widget().set_sensitive(
                    ready
                        && baseline
                            .borrow()
                            .as_ref()
                            .is_some_and(|s| s.settings.count > 1),
                );
                if let Ok(result) = receiver.try_recv() {
                    busy.set(false);
                    match result {
                        Ok(state) => {
                            let _ = count.set_value(f64::from(state.settings.count));
                            for (index, (entry, row)) in entries.iter().zip(rows.iter()).enumerate()
                            {
                                let _ = entry.set_text(
                                    &state
                                        .settings
                                        .names
                                        .get(index)
                                        .cloned()
                                        .unwrap_or_else(|| format!("Workspace {}", index + 1)),
                                );
                                let _ = if index < state.settings.count as usize {
                                    row.show()
                                } else {
                                    row.hide()
                                };
                            }
                            let _ = status.set_text("Workspace settings synchronized.");
                            *baseline.borrow_mut() = Some(state);
                        }
                        Err(error) => {
                            let _ = status.set_text(format!("{error}\nReload before retrying."));
                        }
                    }
                    let _ = reload.widget().set_sensitive(true);
                    let _ = apply.widget().set_sensitive(baseline.borrow().is_some());
                }
                true
            })?;
        begin(WorkspaceEditorRequest::Reload);
        Ok(())
    }
}
