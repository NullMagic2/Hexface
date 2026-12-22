//! Module: hexface.snappy.folder_row
//! Purpose: Show a folder in a settings row and let the user type or choose another.
//! Created: 2026-12-22
//! Architecture: The export and settings windows share this row. Only an existing folder is
//! reported, so a half-typed path never reaches the preferences.
use super::{i18n::tr, studio::Studio};
use crate::{
    session_host::window_kit::{align, row},
    settings_choosers,
};
use hextk::{
    Button, Entry, OwnedWidget, box_layout::BoxOrientation, file_chooser::FileChooserAction,
    widget_box::WidgetBox, widget_layout::WidgetAlignment,
};
use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const LETTERS: i32 = 26;

/// With a usual folder the row also has a button that goes back to it.
pub fn new(
    studio: &Rc<Studio>,
    title: &str,
    folder: PathBuf,
    usual: Option<PathBuf>,
    changed: impl Fn(PathBuf) + 'static,
) -> Result<OwnedWidget> {
    let line = WidgetBox::new(BoxOrientation::Horizontal, 6);
    let entry = Entry::new(&folder.to_string_lossy())?;
    entry.set_width_chars(LETTERS);
    entry.widget().get_accessible()?.set_name(Some(title));
    let choose = settings_choosers::path_button(
        &studio.host.runtime,
        &entry,
        "snappy-folder",
        title,
        FileChooserAction::SelectFolder,
    )?;
    choose.button().set_label(tr("Choose…"))?;
    if let Some(usual) = usual.clone() {
        let reset = Button::new(tr("Default"));
        let target = entry.clone();
        reset.connect_clicked(move |_| {
            let _ = target.set_text(&usual.to_string_lossy());
        })?;
        line.pack_end(OwnedWidget::new(reset), false, false, 0)?;
    }
    let problem = entry.clone();
    entry.editable().connect_text_changed(move |draft| {
        let path = Path::new(&draft.text);
        // The usual folders are created with the first capture.
        let known = usual.as_deref() == Some(path) || path == folder;
        let good = path.is_absolute() && (known || path.is_dir());
        let _ = problem
            .widget()
            .set_tooltip_text((!good).then(|| tr("The folder does not exist.")));
        if let Ok(style) = problem.widget().get_style_context() {
            if good {
                style.remove_class("kit-wrong");
            } else {
                let _ = style.add_class("kit-wrong");
            }
        }
        if good {
            changed(path.to_owned());
        }
    });
    line.pack_start(OwnedWidget::new(entry.clone()), true, true, 0)?;
    line.pack_start(OwnedWidget::new(choose.clone()), false, false, 0)?;
    align(&choose.widget(), WidgetAlignment::Center)?;
    row(title, None, None, Some(OwnedWidget::new(line)))
}
