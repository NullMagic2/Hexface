//! Module: hexface_thunar.ui.creation
//! Purpose: Ask for the name of a new desktop item and create it.
//! Created: 2026-12-23
//! Architecture: The Wayland desktop has no window to ask with, so it starts the session
//! executable, which shows the same prompt as the X11 desktop. The item is created before the
//! prompt closes; a failure is shown in its place.
use super::*;
use crate::hex_desktop::creation::{
    Destination, Fault, Prompt, Request, arguments, create, suggested_name,
};

pub(in super::super) fn prompt(app: &Rc<App>, directory: &str, kind: &str) -> Result<()> {
    let (directory, kind) = arguments(directory, kind)?;
    let name = suggested_name(&directory, &kind.default_name()?)?;
    let destination = Destination::capture(directory)?;
    let weak = Rc::downgrade(app);
    let wanted = kind.clone();
    let prompt = Prompt::new(&app.runtime, None, &kind, &name, move |name| {
        let request = Request {
            id: 0,
            destination: destination.clone(),
            kind: wanted.clone(),
            name: name.into(),
        };
        if let Err(error) = create(&request, || true, Fault::None)
            && let Some(app) = weak.upgrade()
        {
            let purpose = removal::Purpose::Tell("The item was not created");
            let lang = locale::Locale::current();
            let text = error.to_string();
            app.report(removal::ask(&app, None, &lang, (&text, purpose), |_| ()));
        }
    })?;
    let window = prompt.window();
    // The prompt closes when it is dropped, so its window keeps it.
    let held = RefCell::new(Some(prompt));
    window.widget().connect_changed(move |change| {
        if matches!(change, crate::widget::WidgetChange::Destroyed) {
            held.take();
        }
    })?;
    app.dialogs.borrow_mut().push(window);
    Ok(())
}
