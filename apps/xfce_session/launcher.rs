//! Module: hex_toolkit.apps.xfce_session.launcher
//! Purpose: Supply the selected session's application finder with native, scalable widgets.
//! Created: 2026-11-26
//! Architecture: Each window filters a shared worker snapshot. Only the native event loop
//! touches widgets. Clicks are validated against a fresh menu before activation.

use super::*;
use crate::panel_applications::{execute_plan, launch_plan};
use finder::catalog::{Catalog, Worker};
use finder::search;
#[path = "../../hex-appfinder/completion.rs"]
mod completion;
pub(super) use completion::Compact;
use hex_toolkit::{Entry, ScrolledWindow, widget_box::WidgetBoxChildId};
use std::sync::{Arc, mpsc};

impl App {
    pub(super) fn applications(self: &Rc<Self>) -> Result<()> {
        self.finder_window(true, "").map(|_| ())
    }

    pub(super) fn start_catalog(&self) -> Result<()> {
        if self.finder_catalog.borrow().is_none() {
            *self.finder_catalog.borrow_mut() = Some(Worker::start(self.directories.clone())?);
        }
        Ok(())
    }
    pub(super) fn poll_finders(self: &Rc<Self>) -> Result<()> {
        let views = {
            let mut live = self.finder_views.borrow_mut();
            live.retain(|v| !closed_window(&v.window));
            live.clone()
        };
        let runs = {
            let mut live = self.finder_runs.borrow_mut();
            live.retain(|v| !closed_window(&v.window));
            live.clone()
        };
        if views.is_empty() && runs.is_empty() {
            if self.role != "applications" {
                self.finder_catalog.borrow_mut().take();
            }
            return Ok(());
        }
        let Some(snapshot) = self
            .finder_catalog
            .borrow()
            .as_ref()
            .and_then(Worker::snapshot)
        else {
            return Ok(());
        };
        for run in runs.iter() {
            run.update(self, &snapshot)?;
        }
        for view in views.iter() {
            view.update(self, &snapshot)?;
        }
        Ok(())
    }
    pub(super) fn finder_window(
        self: &Rc<Self>,
        expanded: bool,
        startup_id: &str,
    ) -> Result<Window> {
        let root = column();
        let query = Entry::new("")?;
        query.widget().set_name(Some("application-search"))?;
        if expanded {
            add(
                &root,
                OwnedWidget::new(Label::new("Find an installed application")),
                false,
            )?;
            add(&root, OwnedWidget::new(query.clone()), false)?;
        }
        let command = Entry::new("")?;
        command.widget().set_name(Some("run-command"))?;
        add(
            &root,
            OwnedWidget::new(Label::new(if expanded {
                "Or run a command (arguments may be quoted)"
            } else {
                "Run a command (arguments may be quoted)"
            })),
            false,
        )?;
        add(&root, OwnedWidget::new(command.clone()), false)?;
        let run = Button::new("Run");
        run.widget().set_name(Some("finder-run"))?;
        run.widget().set_sensitive(false)?;
        let run_button = run.clone();
        command.editable().connect_text_changed(move |s| {
            let _ = run_button.widget().set_sensitive(!s.text.trim().is_empty());
        });
        let weak = Rc::downgrade(self);
        let command_entry = command.downgrade();
        let execute = Rc::new(move || {
            if let (Some(app), Some(command_entry)) = (weak.upgrade(), command_entry.upgrade()) {
                let result = command_entry
                    .get_text()
                    .map_err(|error| error.to_string())
                    .and_then(|command| {
                        hex_toolkit::uri_launcher::launch_command_line(
                            &command,
                            &UriLaunchEnvironment {
                                display: Some(app.display.get_name().into()),
                                parent: None,
                            },
                        )
                        .map_err(|error| error.to_string())
                    });
                if let Err(error) = result {
                    app.error_dialog(&error);
                }
            }
        });
        let activate = execute.clone();
        command.connect_activate(move |_| activate());
        let click = execute.clone();
        run.connect_clicked(move |_| click())?;
        add(&root, OwnedWidget::new(run), false)?;
        self.start_catalog()?;
        if !expanded {
            let window = self.dialog_with_options(
                &format!("Run Program — {DESKTOP_SESSION_NAME}"),
                &root,
                startup_id,
                true,
            )?;
            let run = Compact::new(self, window.clone(), command.clone(), execute)?;
            self.finder_runs.borrow_mut().push(run);
            let _ = command.widget().grab_focus();
            return Ok(window);
        }
        // A daemon can reopen immediately after another window wrote /last/category.
        // Wait for a fresh sample without delaying creation of the search entry.
        let opening = self
            .finder_catalog
            .borrow()
            .as_ref()
            .filter(|worker| worker.snapshot().is_some())
            .map(Worker::validate)
            .transpose()?;
        let body = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        let groups = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        let pane = ScrolledWindow::new()?;
        pane.set_min_content_width(166)?;
        pane.set_child(Some(OwnedWidget::new(groups.clone())))?;
        add(&body, OwnedWidget::new(pane.clone()), false)?;
        let list = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        let status = Label::new("Loading applications…");
        status.widget().set_name(Some("finder-status"))?;
        add(&list, OwnedWidget::new(status.clone()), false)?;
        let viewport = hex_toolkit::ScrolledWindow::new()?;
        viewport.set_child(Some(OwnedWidget::new(list.clone())))?;
        add(&body, OwnedWidget::new(viewport), true)?;
        add(&root, OwnedWidget::new(body), true)?;
        let footer = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        let preview = Label::new("");
        preview.widget().set_name(Some("finder-preview"))?;
        let launch = Button::new("Launch");
        launch.widget().set_name(Some("finder-launch"))?;
        launch.widget().set_sensitive(false)?;
        add(&footer, OwnedWidget::new(preview.clone()), true)?;
        add(&footer, OwnedWidget::new(launch.clone()), false)?;
        add(&root, OwnedWidget::new(footer), false)?;
        let window = self.dialog_with_options(
            &format!("Applications — {DESKTOP_SESSION_NAME}"),
            &root,
            startup_id,
            false,
        )?;
        pane.widget().set_visible(false)?;
        let view = Rc::new(View {
            window: window.clone(),
            query: query.clone(),
            command,
            pane,
            groups,
            list,
            status,
            preview,
            launch: launch.clone(),
            matches: Default::default(),
            choice: Default::default(),
            dirty: Cell::new(true),
            submit: Cell::new(false),
            execute,
            snapshot: Default::default(),
            selected: Default::default(),
            categories: Default::default(),
            rows: Default::default(),
            cursor: Cell::new(0),
            pending: Default::default(),
            opening: RefCell::new(opening),
        });
        let weak = Rc::downgrade(&view);
        query.editable().connect_text_changed(move |_| {
            if let Some(view) = weak.upgrade() {
                view.filter();
            }
        });
        let weak = Rc::downgrade(&view);
        query.connect_activate(move |_| {
            if let Some(view) = weak.upgrade() {
                view.submit.set(true);
            }
        });
        let weak = Rc::downgrade(&view);
        launch.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.submit.set(true);
            }
        })?;
        self.finder_views.borrow_mut().push(view);
        let _ = query.widget().grab_focus();
        Ok(window)
    }
}

struct Row {
    slot: WidgetBoxChildId,
    button: Button,
}
struct Pending {
    id: String,
    original: Arc<Catalog>,
    reply: mpsc::Receiver<Arc<Catalog>>,
}
pub(super) struct View {
    window: Window,
    query: Entry,
    command: Entry,
    pane: ScrolledWindow,
    groups: WidgetBox,
    list: WidgetBox,
    status: Label,
    snapshot: RefCell<Option<Arc<Catalog>>>,
    selected: RefCell<String>,
    preview: Label,
    launch: Button,
    execute: Rc<dyn Fn()>,
    matches: RefCell<Vec<String>>,
    choice: RefCell<Option<String>>,
    dirty: Cell<bool>,
    submit: Cell<bool>,
    categories: RefCell<Vec<(WidgetBoxChildId, Option<Button>)>>,
    rows: RefCell<BTreeMap<String, Row>>,
    cursor: Cell<usize>,
    pending: RefCell<Option<Pending>>,
    opening: RefCell<Option<mpsc::Receiver<Arc<Catalog>>>>,
}

fn pack(parent: &WidgetBox, child: OwnedWidget) -> Result<WidgetBoxChildId> {
    child.widget_state().show()?;
    Ok(parent.pack_start(child, false, true, 0)?)
}
impl View {
    // Coalesce edits from typing, IM commits and category changes. The next
    // native pass updates selection, preview, launchability and order together.
    fn filter(&self) {
        self.dirty.set(true);
        self.submit.set(false);
        self.pending.take();
        let _ = self.launch.widget().set_sensitive(false);
    }
    fn select(&self, app: &App, model: &Catalog, id: Option<String>) -> Result<()> {
        let old = self.choice.replace(id.clone());
        let rows = self.rows.borrow();
        if let Some(row) = old.as_ref().and_then(|id| rows.get(id)) {
            row.button
                .widget()
                .get_style_context()?
                .remove_class("finder-selected");
        }
        let mut icon = None;
        let mut title = "";
        if let Some(key) = id.as_ref() {
            if let Some(row) = rows.get(key) {
                row.button
                    .widget()
                    .get_style_context()?
                    .add_class("finder-selected")?;
            }
            if let Some(item) = model.items.get(key) {
                title = &item.entry.name;
                icon = item.entry.icon.as_deref();
            } else {
                title = key.strip_prefix("/cmd:").unwrap_or_default();
            }
        }
        self.preview
            .set_text(title.chars().take(36).collect::<String>())?;
        let _ = self.query.set_icon_from_icon_name(
            crate::entry::EntryIconPosition::Primary,
            icon.filter(|s| !s.starts_with('/')),
            Some(Rc::new(app.runtime.window_environment().icon_theme())),
        );
        self.launch.widget().set_sensitive(id.is_some())?;
        Ok(())
    }
    fn mark_category(&self, model: &Catalog) -> Result<()> {
        let buttons = self.categories.borrow();
        for ((name, count), button) in model
            .categories
            .iter()
            .zip(buttons.iter().filter_map(|(_, b)| b.as_ref()))
        {
            let mark = if *self.selected.borrow() == *name {
                "✓ "
            } else {
                ""
            };
            button.set_label(format!("{mark}{name} ({count})"))?;
        }
        Ok(())
    }
    fn categories(self: &Rc<Self>, model: &Catalog) -> Result<()> {
        let current = self.selected.borrow().clone();
        *self.selected.borrow_mut() =
            model.restore((!current.is_empty()).then_some(current.as_str()));
        let mut buttons = self.categories.borrow_mut();
        if buttons
            .iter()
            .any(|(_, button)| button.as_ref().is_some_and(|b| b.widget().is_focus()))
        {
            let _ = self.query.widget().grab_focus();
        }
        for (slot, _) in buttons.drain(..) {
            self.groups.remove(slot)?;
        }
        self.pane.widget().set_visible(!model.prefs.hidden)?;
        if model.prefs.hidden {
            return Ok(());
        }
        for (index, (name, _)) in model.categories.iter().enumerate() {
            if index == 3 {
                let line = Label::new("────────────");
                line.widget().set_name(Some("finder-divider"))?;
                buttons.push((pack(&self.groups, OwnedWidget::new(line))?, None));
            }
            let button = Button::new(name);
            button
                .widget()
                .set_name(Some(&format!("finder-category-{index}")))?;
            let weak = Rc::downgrade(self);
            let name = name.clone();
            button.connect_clicked(move |_| {
                let Some(view) = weak.upgrade() else { return };
                let snapshot = view.snapshot.borrow();
                let Some(model) = snapshot.as_ref() else {
                    return;
                };
                if model.prefs.hidden || !model.categories.iter().any(|(n, _)| n == &name) {
                    return;
                }
                *view.selected.borrow_mut() = name.clone();
                view.filter();
                if let Err(e) = view
                    .mark_category(model)
                    .and_then(|_| model.prefs.store(&name))
                {
                    eprintln!("Finder category: {e}");
                }
            })?;
            buttons.push((
                pack(&self.groups, OwnedWidget::new(button.clone()))?,
                Some(button),
            ));
        }
        drop(buttons);
        self.mark_category(model)
    }
    fn activate(&self, app: &Rc<App>, key: &str) -> Result<()> {
        if self.dirty.get() || !self.matches.borrow().iter().any(|id| id == key) {
            return Ok(());
        }
        if let Some(model) = self.snapshot.borrow().as_ref() {
            self.select(app, model, Some(key.to_owned()))?;
        }
        if let Some(command) = key.strip_prefix("/cmd:") {
            self.command.set_text(command)?;
            let _ = self.command.widget().grab_focus();
        } else if self.pending.borrow().is_none() {
            if let Some(original) = self.snapshot.borrow().clone() {
                let worker = app.finder_catalog.borrow();
                let reply = worker
                    .as_ref()
                    .ok_or("Finder catalog unavailable")?
                    .validate()?;
                self.pending.replace(Some(Pending {
                    id: key.into(),
                    original,
                    reply,
                }));
            }
        }
        Ok(())
    }
    fn finish_activation(&self, app: &Rc<App>, model: &Arc<Catalog>) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        match pending.reply.try_recv() {
            Ok(checked) => {
                let id = &pending.id;

                if !Arc::ptr_eq(&checked, model)
                    || self.dirty.get()
                    || !self.matches.borrow().contains(id)
                {
                    return;
                }
                let Some(item) = model.items.get(id) else {
                    return;
                };
                if pending
                    .original
                    .items
                    .get(id)
                    .is_none_or(|old| old.entry != item.entry)
                {
                    return;
                }
                if let Err(e) = launch_plan(&item.entry, &[], None)
                    .and_then(|plan| execute_plan(plan, app.display.get_name()))
                {
                    app.error_dialog(&e.to_string());
                } else if let Err(e) = search::record(id, search::now()) {
                    eprintln!("Finder usage: {e}");
                }
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.pending.replace(Some(pending));
            }
            Err(_) => (),
        }
    }

    fn update(self: &Rc<Self>, app: &Rc<App>, model: &Arc<Catalog>) -> Result<()> {
        if let Some(opening) = self.opening.take() {
            if matches!(opening.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                self.opening.replace(Some(opening));
                return Ok(());
            }
        }
        let changed = self
            .snapshot
            .borrow()
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, model));
        if changed {
            let previous = self.snapshot.replace(Some(model.clone()));
            if previous.as_ref().is_none_or(|old| {
                old.categories != model.categories || old.prefs.hidden != model.prefs.hidden
            }) {
                self.categories(model)?;
            }
            let mut rows = self.rows.borrow_mut();
            let removed: Vec<_> = rows
                .keys()
                .filter(|id| match id.strip_prefix("/cmd:") {
                    Some(cmd) => !model.commands.iter().any(|s| s == cmd),
                    None => !model.items.contains_key(*id),
                })
                .cloned()
                .collect();
            for id in removed {
                if let Some(row) = rows.remove(&id) {
                    if row.button.widget().is_focus() {
                        let _ = self.query.widget().grab_focus();
                    }
                    self.list.remove(row.slot)?;
                }
            }

            self.status.widget().set_visible(model.error.is_some())?;
            if model.error.is_some() {
                self.status
                    .set_text("Applications unavailable. Retrying…")?;
            }
        }
        let edited = self.dirty.replace(false);
        let query = self.query.get_text()?;
        if changed || edited {
            let visible = model.results(&self.selected.borrow(), &query);
            let ids: std::collections::BTreeSet<_> = visible.iter().collect();
            for (id, row) in self.rows.borrow().iter() {
                if !ids.contains(id) {
                    if row.button.widget().is_focus() {
                        let _ = self.query.widget().grab_focus();
                    }
                    row.button.widget().set_visible(false)?;
                }
            }
            self.matches.replace(visible);
            self.cursor.set(0);
            if model.error.is_none() {
                self.status.set_text("No matching applications")?;
                self.status
                    .widget()
                    .set_visible(!query.is_empty() && self.matches.borrow().is_empty())?;
            }
        }
        let matches = self.matches.borrow();
        let start = self.cursor.get();
        let end = (start + 32).min(matches.len());
        for (index, id) in matches.iter().enumerate().take(end).skip(start) {
            let key = id.clone();
            let label = if let Some(command) = id.strip_prefix("/cmd:") {
                command
            } else {
                &model.items[id].entry.name
            };
            let mut rows = self.rows.borrow_mut();
            let slot = if let Some(row) = rows.get(&key) {
                row.button
                    .widget()
                    .set_name(Some(&format!("finder-result-{index}")))?;
                row.button.widget().set_visible(true)?;
                if row.button.label() != label {
                    row.button.set_label(label)?;
                }
                row.slot
            } else {
                let button = Button::new(label);
                button
                    .widget()
                    .set_name(Some(&format!("finder-result-{index}")))?;
                let weak = Rc::downgrade(self);
                let parent = Rc::downgrade(app);
                let target = key.clone();
                button.connect_clicked(move |_| {
                    if let (Some(view), Some(app)) = (weak.upgrade(), parent.upgrade()) {
                        app.report(view.activate(&app, &target));
                    }
                })?;
                let slot = pack(&self.list, OwnedWidget::new(button.clone()))?;
                rows.insert(key, Row { slot, button });
                slot
            };
            self.list.reorder_child(slot, index as i32 + 1)?;
            self.cursor.set(index + 1);
        }
        if changed || edited || end > start {
            let current =
                self.choice.borrow().clone().filter(|key| {
                    !edited && !self.query.widget().is_focus() && matches.contains(key)
                });
            let chosen = current.or_else(|| matches.first().filter(|_| !query.is_empty()).cloned());
            self.select(app, model, chosen)?;
        }
        drop(matches);
        if self.submit.replace(false) {
            let key = self.choice.borrow().clone();
            if let Some(key) = key {
                self.activate(app, &key)?;
                if key.starts_with("/cmd:") {
                    (self.execute)();
                }
            }
        }
        self.finish_activation(app, model);
        Ok(())
    }
}
