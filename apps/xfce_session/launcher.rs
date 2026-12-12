//! Module: hex_toolkit.apps.xfce_session.launcher
//! Purpose: Supply the selected session's application finder with native, scalable widgets.
//! Created: 2026-11-26
//! Architecture: The desktop-entry registry supplies launches; filtering only changes widget
//! visibility. Shared runtime styling, input, scrolling and output following remain toolkit-owned.

use super::*;
use hex_toolkit::Entry;

impl App {
    pub(super) fn applications(self: &Rc<Self>) -> Result<()> {
        self.finder_window(true, "").map(|_| ())
    }

    pub(super) fn finder_catalog(&self) -> &[(String, String)] {
        self.finder_catalog.get_or_init(|| {
            let mut entries: Vec<_> = self
                .registry
                .applications()
                .into_iter()
                .filter(|app| app.should_show)
                .map(|app| (app.name, app.id))
                .collect();
            entries.sort_by_cached_key(|(name, _)| name.to_lowercase());
            entries
        })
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
        let weak = Rc::downgrade(self);
        let command_entry = command.clone();
        let execute = Rc::new(move || {
            if let Some(app) = weak.upgrade() {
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
        run.connect_clicked(move |_| execute())?;
        add(&root, OwnedWidget::new(run), false)?;
        if !expanded {
            let window = self.dialog_with_options(
                &format!("Run Program — {DESKTOP_SESSION_NAME}"),
                &root,
                startup_id,
                true,
            )?;
            let _ = command.widget().grab_focus();
            return Ok(window);
        }
        let list = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        let mut buttons = Vec::new();
        for (name, id) in self.finder_catalog() {
            let button = Button::new(name);
            let weak = Rc::downgrade(self);
            let id = id.clone();
            button.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.launch(&id);
                }
            })?;
            buttons.push((name.to_lowercase(), button.widget().clone()));
            add(&list, OwnedWidget::new(button), false)?;
        }
        query.editable().connect_text_changed(move |snapshot| {
            let query = snapshot.text.to_lowercase();
            for (name, widget) in &buttons {
                let _ = widget.set_visible(name.contains(&query));
            }
        });
        let viewport = hex_toolkit::ScrolledWindow::new()?;
        viewport.set_child(Some(OwnedWidget::new(list)))?;
        add(&root, OwnedWidget::new(viewport), true)?;
        let window = self.dialog_with_options(
            &format!("Applications — {DESKTOP_SESSION_NAME}"),
            &root,
            startup_id,
            false,
        )?;
        let _ = query.widget().grab_focus();
        Ok(window)
    }
}
