//! Module: hex_toolkit.apps.xfce_session.launcher
//! Purpose: Supply the selected session's application finder with native, scalable widgets.
//! Created: 2026-11-26
//! Architecture: The desktop-entry registry supplies launches; filtering only changes widget
//! visibility. Shared runtime styling, input, scrolling and output following remain toolkit-owned.

use super::*;
use hex_toolkit::Entry;

impl App {
    pub(super) fn applications(self: &Rc<Self>) -> Result<()> {
        let root = column();
        let query = Entry::new("")?;
        query.widget().set_name(Some("application-search"))?;
        add(
            &root,
            OwnedWidget::new(Label::new("Find an installed application")),
            false,
        )?;
        add(&root, OwnedWidget::new(query.clone()), false)?;
        let command = Entry::new("")?;
        command.widget().set_name(Some("run-command"))?;
        add(
            &root,
            OwnedWidget::new(Label::new("Or run a command (arguments may be quoted)")),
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
        let list = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        let mut applications = self.registry.applications();
        applications.retain(|app| app.should_show);
        applications.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        let mut buttons = Vec::new();
        for application in applications {
            let button = Button::new(&application.name);
            let weak = Rc::downgrade(self);
            let id = application.id;
            button.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.launch(&id);
                }
            })?;
            buttons.push((application.name.to_lowercase(), button.widget().clone()));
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
        self.dialog(&format!("Applications — {DESKTOP_SESSION_NAME}"), &root)?;
        Ok(())
    }
}
