//! Module: hex_toolkit.apps.xfce_session.launcher
//! Purpose: Supply the selected session's application finder with native, scalable widgets.
//! Created: 2026-11-26
//! Architecture: Each window filters a shared worker snapshot. Only the native event loop
//! touches widgets. Clicks are validated against a fresh menu before activation.

use super::*;
#[path = "../../hex-appfinder/launch.rs"]
pub(super) mod launch;
use finder::catalog::{Catalog, Worker};
use finder::{search, storage};
#[path = "../../hex-appfinder/management.rs"]
mod management;
#[path = "../../hex-appfinder/preferences.rs"]
mod preferences;
use launch::Pending;
#[path = "../../hex-appfinder/completion.rs"]
pub(super) mod completion;
use completion::Compact;
#[path = "../../hex-appfinder/icons.rs"]
mod icons;
pub(super) fn application_icons(app: &App) -> Rc<dyn crate::image::ImageIconProvider> {
    icons::provider(app)
}
#[path = "../../hex-appfinder/input.rs"]
mod input;
#[path = "../../hex-appfinder/window.rs"]
mod window;
use crate::accessibility::AccessibleRole as Role;
use crate::paned::Paned;
use crate::widget::WidgetEventKind as Event;
use crate::widget::{WidgetState, WidgetStateFlags};
use crate::xfconf::{XfconfChannel, XfconfValue};
use finder::catalog::Preferences;
// Standard ATK role numbers not yet named by the installed SDK.
const LIST: Role = Role(30);
const LIST_ITEM: Role = Role(31);
const ENTRY: Role = Role(77);
const COMBO: Role = Role(11);
fn describe(w: &WidgetState, role: Role, name: &str, help: &str) -> Result<()> {
    let a = w.get_accessible()?;
    a.set_role(role);
    a.set_name(Some(name));
    a.set_description(Some(help));
    Ok(())
}
fn selected(w: &WidgetState, on: bool) -> Result<()> {
    if on {
        w.set_state_flags(WidgetStateFlags::SELECTED, false)?;
    } else {
        w.unset_state_flags(WidgetStateFlags::SELECTED)?;
    }
    Ok(())
}

use hex_toolkit::{
    ColumnListStore, ColumnType, ColumnValue, Entry, IconView, ListBox, ScrolledWindow, TreePath,
};
use std::sync::{Arc, mpsc};
use std::time::Instant;
pub(super) use window::Geometry;
use window::Layout;

impl App {
    // Re-enter the same installed image in finder mode. The service negotiates
    // ownership, including a running standalone client on this display.
    pub(super) fn applications(self: &Rc<Self>, collapsed: bool) -> Result<()> {
        let mut cmd = finder::x11_command(collapsed)?;
        if !self.display.is_wayland() {
            cmd.arg("--display").arg(self.display.get_name());
        }
        let mut child = cmd
            .arg("--config")
            .arg(&self.config)
            .stdin(std::process::Stdio::null())
            .spawn()?;
        std::thread::Builder::new()
            .name("finder-client".into())
            .spawn(move || {
                let _ = child.wait();
            })?;
        Ok(())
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
        if views.is_empty() {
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
        let prefs = Preferences::read();
        let geometry = Geometry::read(expanded, &prefs);
        let root = column();
        root.widget()
            .get_style_context()?
            .add_class("finder-surface")?;

        let bar = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        let start = Instant::now();
        let search = crate::SearchEntry::new(move || start.elapsed().as_nanos() as u64)?;
        let query = search.entry().clone();
        let toggle = Button::new(if expanded { "Run" } else { "Find" });
        toggle.widget().set_name(Some("finder-toggle"))?;
        add(&bar, OwnedWidget::new(search.clone()), true)?;
        add(&bar, OwnedWidget::new(toggle.clone()), false)?;
        add(&root, OwnedWidget::new(bar), false)?;
        self.start_catalog()?;
        // A daemon can reopen immediately after another window wrote /last/category.
        // Wait for a fresh sample without delaying creation of the search entry.
        let opening = self
            .finder_catalog
            .borrow()
            .as_ref()
            .filter(|worker| worker.snapshot().is_some())
            .map(Worker::validate)
            .transpose()?;
        let body = Paned::new(crate::WidgetLayoutAxis::Horizontal);
        body.widget().set_name(Some("finder-panes"))?;
        let groups = crate::ListBox::new();
        groups.set_activate_on_single_click(true);
        let divider = crate::Separator::new(BoxOrientation::Horizontal);
        divider.widget().set_name(Some("finder-divider"))?;
        divider.widget().show()?;
        groups.set_header_func(Some(Rc::new(move |row, _| {
            if row.index() == 3 && row.header().is_none() {
                let _ = row.set_header(Some(OwnedWidget::new(divider.clone())));
            }
        })))?;
        let pane = ScrolledWindow::new()?;
        pane.set_min_content_width(70)?;
        pane.set_child(Some(OwnedWidget::new(groups.clone())))?;
        body.add_first(OwnedWidget::new(pane.clone()))?;
        let results = WidgetBox::new(BoxOrientation::Vertical, 0);
        let status = Label::new("Loading applications…");
        status.widget().set_name(Some("finder-status"))?;
        add(&results, OwnedWidget::new(status.clone()), false)?;
        let list = ListBox::new();
        list.widget().set_name(Some("finder-list"))?;
        let grid = IconView::new()?;
        grid.widget().set_name(Some("finder-grid"))?;
        let store = ColumnListStore::new(&[
            ColumnType::String,
            ColumnType::Boxed(std::any::TypeId::of::<Arc<crate::image::ImagePixels>>()),
            ColumnType::String,
        ])?;
        grid.set_model(Some(store.model()))?;
        grid.set_text_column(0)?;
        grid.set_pixbuf_column(1)?;
        grid.set_tooltip_column(2)?;
        grid.set_selection_mode(crate::ListSelectionMode::Single)?;
        grid.set_margin(2)?;
        grid.set_column_spacing(4)?;
        grid.set_row_spacing(4)?;
        grid.set_item_padding(3)?;
        let list_scroll = ScrolledWindow::new()?;
        list_scroll.set_child(Some(OwnedWidget::new(list.clone())))?;
        let grid_scroll = ScrolledWindow::new()?;
        grid_scroll.set_child(Some(OwnedWidget::new(grid.clone())))?;
        add(&results, OwnedWidget::new(list_scroll.clone()), true)?;
        add(&results, OwnedWidget::new(grid_scroll.clone()), true)?;
        body.add_second(OwnedWidget::new(results.clone()))?;
        body.set_position(geometry.pane)?;
        add(&root, OwnedWidget::new(body.clone()), true)?;
        let footer = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        let preview = Label::new("");
        preview.widget().set_name(Some("finder-preview"))?;
        let launch = Button::new("Launch");
        launch.widget().set_name(Some("finder-launch"))?;
        launch.widget().set_sensitive(false)?;
        add(&footer, OwnedWidget::new(preview.clone()), true)?;
        let prefs = Button::new("Preferences…");
        prefs.widget().set_name(Some("finder-preferences"))?;
        add(&footer, OwnedWidget::new(prefs.clone()), false)?;
        let clear = Button::new("Clear history…");
        clear.widget().set_name(Some("finder-clear-history"))?;
        add(&footer, OwnedWidget::new(clear.clone()), false)?;
        add(&footer, OwnedWidget::new(launch.clone()), false)?;
        let close = Button::new("Close");
        close.widget().set_name(Some("settings-dialog-close"))?;
        add(&footer, OwnedWidget::new(close.clone()), false)?;
        add(&root, OwnedWidget::new(footer), false)?;
        for b in [&prefs, &clear, &launch, &close, &toggle] {
            describe(
                &b.widget(),
                Role::PUSH_BUTTON,
                &b.label(),
                "Activate with Enter or Space",
            )?;
        }
        describe(
            &status.widget(),
            Role::STATUSBAR,
            "Search status",
            "No matches or catalog errors",
        )?;
        describe(
            &preview.widget(),
            Role::STATUSBAR,
            "Selection",
            "Current application or command",
        )?;
        describe(
            &groups.widget(),
            LIST,
            "Categories",
            "Use Up and Down to change categories",
        )?;
        describe(
            &list.widget(),
            LIST,
            "Search results",
            "Use arrows to move and Enter to launch",
        )?;

        settings_access::name(&grid.widget(), "Application grid")?;
        let window =
            self.dialog_with_options(&window::title(expanded), &root, startup_id, Some(&geometry))?;
        let weak = window.downgrade();
        close.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.widget().destroy();
            }
        })?;
        let submit = Rc::new(Cell::new(false));
        let compact = Compact::new(self, window.clone(), query.clone(), submit.clone())?;
        let view = Rc::new(View {
            window: window.clone(),
            query: query.clone(),
            body,
            toggle: toggle.clone(),
            results,
            list_scroll,
            grid_scroll,
            grid,
            store,
            compact,
            geometry: Cell::new(geometry),
            expanded: Cell::new(expanded),
            switch: Cell::new(false),
            layout: Default::default(),

            blur: Default::default(),
            theme_check: Cell::new(None),
            graphics: Cell::new(None),
            preferences: Default::default(),
            drag: Default::default(),
            drag_filter: Default::default(),
            drop_pending: Default::default(),
            focused: Default::default(),
            restore_focus: Default::default(),
            menu: Default::default(),
            pane,
            groups,
            list,
            status,
            preview,
            launch: launch.clone(),
            clear: clear.clone(),
            matches: Default::default(),
            choice: Default::default(),
            dirty: Cell::new(true),
            submit,
            startup: RefCell::new(startup_id.to_owned()),
            error: Default::default(),
            snapshot: Default::default(),
            selected: Default::default(),
            categories: Default::default(),

            cursor: Cell::new(0),
            pending: Default::default(),
            opening: RefCell::new(opening),
        });
        let weak = Rc::downgrade(&view);
        search.connect_stop_search(move |_| {
            if let Some(view) = weak.upgrade() {
                if view.compact.active() {
                    view.compact.dismiss();
                } else if view.drag.borrow().is_none() {
                    view.window.widget().destroy();
                }
            }
        });
        view.mode(self, expanded)?;
        view.bind_input(self)?;
        view.bind_results(self)?;
        view.bind_clear(self)?;
        let weak = Rc::downgrade(&view);
        let owner = Rc::downgrade(self);
        prefs.connect_clicked(move |_| {
            if let (Some(view), Some(app)) = (weak.upgrade(), owner.upgrade()) {
                if let Err(e) = view.open_preferences(&app) {
                    app.error_for(&e.to_string(), Some(&view.window));
                }
            }
        })?;
        for button in [&toggle, &launch, &close, &clear, &prefs] {
            view.bind_keys(self, &button.widget(), None)?;
        }
        let weak = Rc::downgrade(&view);
        toggle.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.switch.set(true);
            }
        })?;
        // The secondary icon belongs to SearchEntry (clear). The adjacent
        // Run/Find button switches modes without throwing away the query.
        let weak = Rc::downgrade(&view);
        view.groups.connect_row_activated(move |row| {
            let Some(view) = weak.upgrade() else { return };
            let snapshot = view.snapshot.borrow();
            let Some(model) = snapshot.as_ref().filter(|m| !m.prefs.hidden) else {
                return;
            };
            let index = row.index() as usize;
            if !view
                .categories
                .borrow()
                .get(index)
                .is_some_and(|c| c.row.same_row(row))
            {
                return;
            }
            let Some((name, _)) = model.categories.get(index) else {
                return;
            };
            *view.selected.borrow_mut() = name.clone();
            view.filter();
            if let Err(e) = view
                .mark_category(model)
                .and_then(|_| model.prefs.store(name))
            {
                eprintln!("Finder category: {e}");
            }
        });
        let weak = Rc::downgrade(&view);
        query.editable().connect_text_changed(move |_| {
            if let Some(view) = weak.upgrade() {
                view.filter();
                if !view.expanded.get() {
                    let _ = view
                        .launch
                        .widget()
                        .set_sensitive(!view.query.editable().text().trim().is_empty());
                }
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

struct Category {
    row: crate::ListBoxRow,
    label: Label,
    icon: crate::Image,
}

pub(super) struct View {
    window: Window,
    query: Entry,
    compact: Rc<Compact>,
    expanded: Cell<bool>,
    switch: Cell<bool>,
    toggle: Button,
    body: Paned,
    results: WidgetBox,
    list_scroll: ScrolledWindow,
    grid_scroll: ScrolledWindow,
    grid: IconView,
    store: ColumnListStore,
    geometry: Cell<Geometry>,
    blur: Cell<Option<Instant>>,
    theme_check: Cell<Option<Instant>>,
    graphics: Cell<Option<(u32, u32, u64)>>,
    preferences: RefCell<Option<Rc<preferences::Dialog>>>,
    drag: RefCell<Option<crate::widget::WidgetDragContext>>,
    drag_filter: RefCell<Option<input::DragFilter>>,
    drop_pending: Cell<Option<Instant>>,
    focused: Cell<bool>,
    restore_focus: RefCell<Option<String>>,
    layout: RefCell<Option<Layout>>,

    menu: RefCell<Option<Menu>>,
    pane: ScrolledWindow,
    groups: crate::ListBox,
    list: ListBox,
    status: Label,
    snapshot: RefCell<Option<Arc<Catalog>>>,
    selected: RefCell<String>,
    preview: Label,
    launch: Button,
    clear: Button,
    startup: RefCell<String>,
    error: Cell<bool>,
    matches: RefCell<Vec<String>>,
    choice: RefCell<Option<String>>,
    dirty: Cell<bool>,
    submit: Rc<Cell<bool>>,
    categories: RefCell<Vec<Category>>,

    cursor: Cell<usize>,
    pending: RefCell<Option<Pending>>,
    opening: RefCell<Option<mpsc::Receiver<Arc<Catalog>>>>,
}

impl View {
    // Coalesce edits from typing, IM commits and category changes. The next
    // native pass updates selection, preview, launchability and order together.
    fn filter(&self) {
        self.clear_error();
        self.dirty.set(true);
        self.submit.set(false);
        self.pending.take();
        let _ = self.launch.widget().set_sensitive(false);
    }
    fn select(&self, app: &App, model: &Catalog, id: Option<String>) -> Result<()> {
        self.choice.replace(id.clone());
        let index = id
            .as_ref()
            .and_then(|key| self.matches.borrow().iter().position(|v| v == key))
            .filter(|i| *i < self.cursor.get());
        if model.prefs.grid {
            if let Some(i) = index {
                let path = TreePath::from_indices(&[i as i32])?;
                if !self.grid.path_is_selected(&path)? {
                    self.grid.select_path(&path)?;
                }
            } else {
                self.grid.unselect_all()?;
            }
        } else {
            let row = index.and_then(|i| self.list.row_at_index(i as i32));
            self.list.select_row(row.as_ref())?;
        }
        let mut icon = None;
        let mut title = "";
        if let Some(key) = id.as_ref() {
            if let Some(item) = model.items.get(key) {
                title = &item.entry.name;
                icon = item.entry.icon.as_deref();
            } else {
                title = key.strip_prefix("/cmd:").unwrap_or_default();
            }
        }
        if !self.error.get() {
            self.preview
                .set_text(title.chars().take(36).collect::<String>())?;
        }
        let _ = self.query.set_icon_from_icon_name(
            crate::entry::EntryIconPosition::Primary,
            Some(icon.filter(|s| !s.is_empty()).unwrap_or(if id.is_some() {
                "application-x-executable"
            } else {
                "edit-find"
            })),
            Some(icons::provider(app)),
        );
        self.launch.widget().set_sensitive(
            id.is_some()
                || matches!(
                    model.prefs.actions.resolve(&self.query.get_text()?),
                    Ok(Some(_))
                ),
        )?;
        Ok(())
    }
    fn mark_category(&self, model: &Catalog) -> Result<()> {
        let selected = self.selected.borrow();
        for ((name, count), cat) in model.categories.iter().zip(self.categories.borrow().iter()) {
            cat.label.set_text(format!("{name} ({count})"))?;
            describe(
                &cat.row.widget(),
                LIST_ITEM,
                name,
                &format!("{count} results"),
            )?;
            if *selected == *name {
                self.groups.select_row(Some(&cat.row))?;
            }
        }
        Ok(())
    }

    fn categories(self: &Rc<Self>, app: &Rc<App>, model: &Catalog) -> Result<()> {
        let current = self.selected.borrow().clone();
        *self.selected.borrow_mut() =
            model.restore((!current.is_empty()).then_some(current.as_str()));
        let mut cats = self.categories.borrow_mut();
        let stable = !model.prefs.hidden
            && self.snapshot.borrow().as_ref().is_some_and(|old| {
                !old.prefs.hidden
                    && old
                        .categories
                        .iter()
                        .map(|(name, _)| name)
                        .eq(model.categories.iter().map(|(name, _)| name))
            });
        if stable {
            for cat in cats.iter() {
                cat.icon
                    .set_pixel_size(window::SIZES[model.prefs.category_size])?;
            }
        } else {
            if cats.iter().any(|c| c.row.widget().is_focus()) {
                self.query.widget().grab_focus()?;
            }
            for cat in cats.drain(..) {
                self.groups.remove(&cat.row)?;
            }
            self.pane
                .widget()
                .set_visible(!model.prefs.hidden && self.expanded.get())?;
            if model.prefs.hidden {
                return Ok(());
            }
            for (index, (name, _)) in model.categories.iter().enumerate() {
                let content = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
                let icon = self.category_icon(app, index, model)?;
                let label = Label::new(name);
                label.set_xalign(0.0)?;
                label.set_ellipsize(crate::text_layout::TextEllipsizeMode::End)?;
                add(&content, OwnedWidget::new(icon.clone()), false)?;
                add(&content, OwnedWidget::new(label.clone()), true)?;
                let row = self.groups.insert(OwnedWidget::new(content), -1)?;
                row.widget()
                    .set_name(Some(&format!("finder-category-{index}")))?;
                row.widget().get_style_context()?.add_class("finder-item")?;
                self.bind_keys(app, &row.widget(), None)?;
                row.widget().show_all()?;
                cats.push(Category { row, label, icon });
            }
        }
        drop(cats);
        self.mark_category(model)
    }
    fn update(self: &Rc<Self>, app: &Rc<App>, model: &Arc<Catalog>) -> Result<()> {
        self.poll_preferences(app)?;
        let theme = app.runtime.window_environment().icon_theme();
        if self
            .theme_check
            .get()
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            self.theme_check.set(Some(Instant::now()));
            let _ = theme.rescan_if_needed();
        }
        if let Some(native) = self.window.widget().get_window() {
            let s = native.get_scale_factor();
            let stamp = (
                s.numerator() as u32,
                s.denominator() as u32,
                theme.revision(),
            );
            if self
                .graphics
                .replace(Some(stamp))
                .is_some_and(|old| old != stamp)
            {
                self.compact.refresh_graphics();
                self.refresh_entry_icons(app)?;
                self.window.widget().queue_draw()?;
                if let Some(d) = self.preferences.borrow().as_ref() {
                    d.redraw()?;
                }
            }
        }
        self.clear.widget().set_sensitive(model.has_history)?;
        if self.switch.replace(false) {
            self.mode(app, !self.expanded.get())?;
        }
        let drag = self.drag.borrow().clone();
        if let Some(drag) = drag {
            self.track_drag(app, &drag)?;
            return Ok(());
        }
        self.observe_window(app, model)?;
        if closed_window(&self.window) {
            return Ok(());
        }
        if !self.expanded.get() {
            self.compact.update(app, model)?;
            self.dispatch_submit(app, model)?;
            return Ok(());
        }
        if let Some(opening) = self.opening.take() {
            if matches!(opening.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                self.opening.replace(Some(opening));
                return Ok(());
            }
        }
        let layout = Layout::current(self, app, model);
        let reflow = self.layout.borrow().as_ref() != Some(&layout);
        let changed = self
            .snapshot
            .borrow()
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, model));
        let reordered = self
            .snapshot
            .borrow()
            .as_ref()
            .is_some_and(|old| old.prefs.rank != model.prefs.rank);
        let edited = self.dirty.replace(false);
        if reflow || changed {
            self.layout.replace(Some(layout));

            self.categories(app, model)?;
            self.snapshot.replace(Some(model.clone()));
            self.status.widget().set_visible(model.error.is_some())?;
            if model.error.is_some() {
                self.status
                    .set_text("Applications unavailable. Retrying…")?;
            }
        }
        let query = self.query.get_text()?;
        let initial_results = self.matches.borrow().is_empty();
        if changed || edited || reflow {
            let visible = model.results(&self.selected.borrow(), &query);
            // An edit can keep the same ordered IDs. Retain the native rows
            // in that case, including their focus and any in-flight layout.
            if changed || reflow || *self.matches.borrow() != visible {
                if self.grid.widget().is_focus()
                    || self.list.rows().iter().any(|r| r.widget().is_focus())
                {
                    self.restore_focus.replace(self.choice.borrow().clone());
                    self.query.widget().grab_focus()?;
                }
                self.clear_rows()?;
                self.configure_results(layout, model)?;
                self.matches.replace(visible);
            }
            if model.error.is_none() {
                self.status.set_text("No matching applications")?;
                self.status
                    .widget()
                    .set_visible(!query.is_empty() && self.matches.borrow().is_empty())?;
            }
        }
        if self.status.widget().is_visible() {
            self.status
                .widget()
                .get_accessible()?
                .set_description(Some(&self.status.text()));
        }
        let matches = self.matches.borrow();
        let start = self.cursor.get();
        let end = (start + 32).min(matches.len());
        for (index, id) in matches.iter().enumerate().take(end).skip(start) {
            self.append_result(app, model, id, index, layout)?;
            if self.restore_focus.borrow().as_ref() == Some(id) {
                self.restore_focus.take();
                self.focus_result(index)?;
            }
            self.cursor.set(index + 1);
        }
        if changed || edited || reflow || end > start {
            let current = self
                .choice
                .borrow()
                .clone()
                .filter(|key| !edited && !reordered && matches.contains(key));
            // A refresh can remove the selected ID while leaving a namesake.
            // Auto-select only for a new query, initial results or explicit reranking.
            let choose_first = !query.is_empty() && (edited || initial_results || reordered);
            let chosen = current.or_else(|| matches.first().filter(|_| choose_first).cloned());
            self.select(app, model, chosen)?;
        }
        if end == matches.len() {
            self.restore_focus.take();
        }
        drop(matches);
        self.dispatch_submit(app, model)?;
        self.finish_activation(app, model);
        Ok(())
    }
}
