//! Finder management commands use the selection captured at menu creation.
use super::*;
use crate::panel_applications::{ApplicationEntry, find_program};
use finder::catalog::{Item, MARKS};
use storage::LauncherFile;

#[derive(Clone, Copy)]
enum Action {
    Bookmark(bool),
    Edit,
    Revert,
    Hide,
}

impl View {
    fn management_result(&self, app: &Rc<App>, result: Result<()>) {
        if let Err(e) = result {
            app.error_for(&e.to_string(), Some(&self.window));
        }
        // Request a fresh shared snapshot, including after a stale edit.
        // Periodic collection also handles writes by an external editor.
        if let Some(worker) = app.finder_catalog.borrow().as_ref() {
            let _ = worker.validate();
        }
    }

    pub(super) fn bind_clear(self: &Rc<Self>, app: &Rc<App>) -> Result<()> {
        let weak = Rc::downgrade(self);
        let owner = Rc::downgrade(app);
        self.clear.widget().set_sensitive(false)?;
        self.clear.connect_clicked(move |_| {
            let (Some(view), Some(app)) = (weak.upgrade(), owner.upgrade()) else {
                return;
            };
            let result = storage::observe_history().and_then(|history| {
                view.confirm(
                    &app,
                    "Clear command history",
                    "Clear history",
                    "Remove all saved commands? Bookmarks and launch counts will stay unchanged.",
                    move |_| storage::clear_history(&history),
                )
            });
            if let Err(e) = result {
                app.error_for(&e.to_string(), Some(&view.window));
            }
        })?;
        Ok(())
    }

    pub(super) fn management_items(
        self: &Rc<Self>,
        app: &Rc<App>,
        menu: &Menu,
        item: &Item,
    ) -> Result<()> {
        let entry = Rc::new(item.entry.clone());
        let observed =
            Rc::new(LauncherFile::observe(&entry, &app.directories).map_err(|e| e.to_string()));
        let marked = item.categories.contains(MARKS);
        for (label, operation) in [
            (
                if marked {
                    "Remove from Bookmarks"
                } else {
                    "Add to Bookmarks"
                },
                Action::Bookmark(!marked),
            ),
            ("Edit…", Action::Edit),
            ("Revert…", Action::Revert),
            ("Hide…", Action::Hide),
        ] {
            let button = MenuItem::new_with_label(label)?;
            if matches!(operation, Action::Revert)
                && !observed
                    .as_ref()
                    .as_ref()
                    .is_ok_and(|file| file.can_revert())
            {
                button.widget().set_sensitive(false)?;
            }
            let weak = Rc::downgrade(self);
            let owner = Rc::downgrade(app);
            let entry = entry.clone();
            let observed = observed.clone();
            button.connect_activate(move |_| {
                if let (Some(view), Some(app)) = (weak.upgrade(), owner.upgrade()) {
                    if closed_window(&view.window) {
                        return;
                    }
                    let result = match observed.as_ref() {
                        Ok(file) => view.manage(&app, operation, entry.clone(), file),
                        Err(e) => Err(e.clone().into()),
                    };
                    view.management_result(&app, result);
                }
            });
            menu.shell().append(&button)?;
        }
        Ok(())
    }

    fn manage(
        self: &Rc<Self>,
        app: &Rc<App>,
        operation: Action,
        entry: Rc<ApplicationEntry>,
        file: &LauncherFile,
    ) -> Result<()> {
        if self.dirty.get() || !self.matches.borrow().contains(&entry.id) {
            return Err("The selection changed. Choose the application again.".into());
        }
        file.check(&entry, &app.directories)?;
        match operation {
            Action::Bookmark(add) => storage::bookmark(&entry.id, add),
            Action::Edit => {
                let editor = find_program("exo-desktop-item-edit")
                    .ok_or("Install exo-desktop-item-edit to edit application launchers.")?;
                let xid = self
                    .window
                    .widget()
                    .get_window()
                    .ok_or("Finder closed")?
                    .native_window()
                    .id();
                let uri = crate::hex_desktop::policy::file_uri(&entry.path)?;
                let mut child = std::process::Command::new(editor)
                    .arg(format!("--xid=0x{xid:x}"))
                    .arg(uri)
                    .env("DISPLAY", app.display.get_name())
                    .env_remove("DESKTOP_STARTUP_ID")
                    .env_remove("XDG_ACTIVATION_TOKEN")
                    .spawn()?;
                if let Err(e) = std::thread::Builder::new()
                    .name("finder-editor".into())
                    .spawn(move || {
                        let _ = child.wait();
                    })
                {
                    eprintln!("Could not monitor desktop editor: {e}");
                }
                Ok(())
            }
            Action::Revert | Action::Hide => {
                let revert = matches!(operation, Action::Revert);
                if revert && !file.can_revert() {
                    return Err("No system launcher to restore".into());
                }
                let (title, verb, message) = if revert {
                    (
                        "Revert launcher",
                        "Revert",
                        format!(
                            "Remove your override for “{}” and restore the system launcher?\n{}",
                            entry.name,
                            file.local.display()
                        ),
                    )
                } else {
                    let undo = if file.local == file.source {
                        "remove the Hidden=true line from"
                    } else {
                        "delete the new override file"
                    };
                    (
                        "Hide application",
                        "Hide",
                        format!(
                            "Hide “{}” from the application menu?\nTo restore it, {undo} {}.",
                            entry.name,
                            file.local.display()
                        ),
                    )
                };
                let file = file.clone();
                self.confirm(app, title, verb, &message, move |app| {
                    if revert {
                        file.revert(&entry, &app.directories)
                    } else {
                        file.hide(&entry, &app.directories)
                    }
                })
            }
        }
    }

    fn confirm(
        self: &Rc<Self>,
        app: &Rc<App>,
        title: &str,
        verb: &str,
        message: &str,
        apply: impl Fn(&App) -> Result<()> + 'static,
    ) -> Result<()> {
        let root = column();
        let label = Label::new(message);
        label.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(label), true)?;
        let bar = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
        let cancel = Button::new("Cancel");
        cancel.widget().set_name(Some("finder-cancel"))?;
        let confirm = Button::new(verb);
        confirm.widget().set_name(Some("finder-confirm"))?;
        for button in [&cancel, &confirm] {
            add(&bar, OwnedWidget::new(button.clone()), false)?;
        }
        add(&root, OwnedWidget::new(bar), false)?;
        let dialog = app.dialog(title, &root)?;
        dialog.set_transient_for(Some(&self.window))?;
        dialog.set_destroy_with_parent(true);
        dialog.set_modal(true)?;
        let weak = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.widget().destroy();
            }
        })?;
        let weak = dialog.downgrade();
        let owner = Rc::downgrade(app);
        let view = Rc::downgrade(self);
        confirm.connect_clicked(move |_| {
            if let (Some(dialog), Some(app), Some(view)) =
                (weak.upgrade(), owner.upgrade(), view.upgrade())
            {
                if closed_window(&dialog) || closed_window(&view.window) {
                    return;
                }
                dialog.widget().destroy();
                view.management_result(&app, apply(&app));
            }
        })?;
        let _ = cancel.widget().grab_focus();
        Ok(())
    }
}
