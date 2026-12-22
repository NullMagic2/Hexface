//! Module: hexface.snappy.export_window
//! Purpose: Show a screenshot and save it, copy it or read its text.
//! Created: 2026-12-22
//! Architecture: Every format is encoded on a thread as soon as it is chosen, so the size on
//! screen is that of the very bytes that Save writes. The window stays open after a copy.
use super::{
    files::{self, Result as Attempt},
    folder_row,
    i18n::tr,
    image_export::{Format, encode},
    ocr, overlay, preset,
    studio::{Studio, close},
    text_window,
};
use crate::{
    capture::Picture,
    session_host::window_kit::{card, class, column, margins, note, pack, row, scrolled},
};
use hextk::{
    Button, ComboBoxText, EventControllerKey, Label, OwnedWidget, Window,
    box_layout::BoxOrientation, list_box::ListBox, widget_box::WidgetBox,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const WIDTH: i32 = 620;
const HEIGHT: [i32; 2] = [200, 700];
const BORDER: [i16; 4] = [22, 18, 22, 20];
/// The largest preview; smaller pictures keep their size.
const PREVIEW: [f64; 2] = [552., 324.];
/// Space around the preview.
const FRAME: i16 = 12;
const ESCAPE: u32 = 0xff1b;
const STYLE: &str = r#"
.snappy-name { font-weight: bold; }
"#;

fn label(format: Format) -> &'static str {
    match format {
        Format::Png => "Full quality · PNG · lossless",
        Format::Jpeg => "Balanced · JPEG · quality 90",
        Format::SmallJpeg => "Small file · JPEG · quality 70",
        Format::Bmp => "Bitmap · BMP · uncompressed",
        Format::Gif => "Still image · GIF · up to 256 colors",
    }
}

struct Export {
    studio: Rc<Studio>,
    window: Window,
    picture: Arc<Picture>,
    /// The time of the capture, not of the click on Save.
    stamp: String,
    format: ComboBoxText,
    name: Label,
    size: Label,
    save: Button,
    copy: Button,
    /// The encoded picture, once the thread for the chosen format is done.
    bytes: RefCell<Option<Arc<Vec<u8>>>>,
    revision: Cell<u64>,
}

pub fn open(studio: &Rc<Studio>, picture: Arc<Picture>) -> Result<()> {
    let window = studio.window(tr("Save screenshot"), STYLE)?;
    let export = Rc::new(Export {
        studio: studio.clone(),
        window: window.clone(),
        stamp: files::stamp(),
        format: ComboBoxText::new()?,
        name: Label::new(""),
        size: note("")?,
        save: Button::new(tr("Save")),
        copy: Button::new(tr("Copy")),
        bytes: RefCell::default(),
        revision: Cell::new(0),
        picture,
    });
    window.set_resizable(false);
    window.set_default_size(WIDTH, -1)?;
    let page = column(12);
    page.widget().set_margins(margins(BORDER))?;
    pack(&page, export.preview()?)?;
    pack(&page, export.details()?)?;
    pack(&page, export.choices()?)?;
    pack(&page, export.buttons()?)?;
    window.set_child(Some(&scrolled(page, HEIGHT)?))?;
    let keys = EventControllerKey::new(&window.widget())?;
    let weak = Rc::downgrade(&export);
    keys.connect_key_pressed(move |key| {
        let escape = key.keyval == ESCAPE;
        if escape && let Some(export) = weak.upgrade() {
            close(&export.studio, &export.window);
        }
        escape
    });
    export.encode();
    studio.show(&window, Box::new((keys, export)))
}

impl Export {
    fn preview(&self) -> Result<ListBox> {
        let [width, height] = [self.picture.width, self.picture.height].map(f64::from);
        let scale = (PREVIEW[0] / width).min(PREVIEW[1] / height).min(1.);
        let size = [width * scale, height * scale].map(|side| side.round() as i32);
        let image = overlay::image(&self.picture, size)?;
        image
            .widget()
            .get_accessible()?
            .set_name(Some(tr("Screenshot preview")));
        image.widget().set_margins(margins([FRAME; 4]))?;
        let frame = card()?;
        frame.insert(OwnedWidget::new(image), -1)?;
        Ok(frame)
    }

    /// The name Save will use, the size in pixels and the size of the file.
    fn details(&self) -> Result<WidgetBox> {
        let line = WidgetBox::new(BoxOrientation::Horizontal, 12);
        class(&self.name.widget(), "snappy-name")?;
        self.name.set_xalign(0.)?;
        line.pack_start(OwnedWidget::new(self.name.clone()), true, true, 0)?;
        line.pack_end(OwnedWidget::new(self.size.clone()), false, false, 0)?;
        Ok(line)
    }

    fn choices(self: &Rc<Self>) -> Result<ListBox> {
        let list = card()?;
        for format in Format::ALL {
            self.format.append_text(tr(label(format)))?;
        }
        self.format.set_active(Some(0))?;
        let title = tr("Format");
        self.format.widget().get_accessible()?.set_name(Some(title));
        let weak = Rc::downgrade(self);
        self.format.connect_changed(move |_| {
            if let Some(export) = weak.upgrade() {
                export.encode();
            }
        });
        let format = OwnedWidget::new(self.format.clone());
        list.insert(row(title, None, None, Some(format))?, -1)?;
        let folder = self.studio.preferences.borrow().images.clone();
        let weak = Rc::downgrade(&self.studio);
        let changed = move |folder| {
            if let Some(studio) = weak.upgrade() {
                studio.preferences.borrow_mut().images = folder;
                studio.save_preferences();
            }
        };
        let folder = folder_row::new(&self.studio, tr("Folder"), folder, None, changed)?;
        list.insert(folder, -1)?;
        Ok(list)
    }

    fn buttons(self: &Rc<Self>) -> Result<WidgetBox> {
        let line = WidgetBox::new(BoxOrientation::Horizontal, 8);
        let on = |button: &Button, act: fn(&Rc<Self>)| -> Result<()> {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(export) = weak.upgrade() {
                    act(&export);
                }
            })?;
            Ok(())
        };
        class(&self.save.widget(), "suggested-action")?;
        on(&self.save, Self::save)?;
        on(&self.copy, Self::copy)?;
        let cancel = Button::new(tr("Cancel"));
        on(&cancel, |export| close(&export.studio, &export.window))?;
        let text = Button::new(tr("Extract text"));
        on(&text, |export| {
            let opened = text_window::open(&export.studio, export.picture.clone());
            export.studio.attempt(opened);
        })?;
        if !ocr::available() {
            text.widget().set_sensitive(false)?;
            text.widget()
                .set_tooltip_text(Some(tr("Tesseract is not installed")))?;
        }
        line.pack_start(OwnedWidget::new(text), false, false, 0)?;
        line.pack_end(OwnedWidget::new(self.save.clone()), false, false, 0)?;
        line.pack_end(OwnedWidget::new(self.copy.clone()), false, false, 0)?;
        line.pack_end(OwnedWidget::new(cancel), false, false, 0)?;
        Ok(line)
    }

    fn chosen(&self) -> Format {
        Format::ALL[self.format.active().unwrap_or(0).min(Format::ALL.len() - 1)]
    }

    /// Encodes the chosen format. An answer for a format that is no longer chosen is dropped.
    fn encode(self: &Rc<Self>) {
        let format = self.chosen();
        let revision = self.revision.get() + 1;
        self.revision.set(revision);
        self.bytes.replace(None);
        let _ = self.save.widget().set_sensitive(false);
        let _ = self
            .name
            .set_text(&files::name(&self.stamp, 0, format.extension()));
        self.show_size(tr("Calculating size preview…"));
        let picture = self.picture.clone();
        let weak = Rc::downgrade(self);
        self.studio.background(
            move || encode(&picture, format),
            move |studio, encoded: Attempt<Vec<u8>>| {
                let Some(export) = weak.upgrade().filter(|e| e.revision.get() == revision) else {
                    return;
                };
                match encoded {
                    Ok(bytes) => {
                        export.show_size(&preset::size(bytes.len() as f64));
                        export.bytes.replace(Some(Arc::new(bytes)));
                        let _ = export.save.widget().set_sensitive(true);
                    }
                    Err(error) => {
                        export.show_size(tr("Could not calculate size"));
                        studio.problem(&error);
                    }
                }
            },
        );
    }

    fn show_size(&self, size: &str) {
        let [width, height] = [self.picture.width, self.picture.height];
        let _ = self.size.set_text(&format!("{width} × {height} · {size}"));
    }

    fn save(self: &Rc<Self>) {
        let Some(bytes) = self.bytes.borrow().clone() else {
            return;
        };
        let folder = self.studio.preferences.borrow().images.clone();
        let write = || {
            let path = files::reserve(&folder, &self.stamp, self.chosen().extension())?;
            std::fs::write(&path, bytes.as_slice()).map_err(|e| {
                let _ = std::fs::remove_file(&path);
                format!("Cannot save screenshot: {e}")
            })?;
            Ok(path)
        };
        let written: Attempt<_> = write();
        match written {
            Ok(path) => {
                let size = preset::size(bytes.len() as f64);
                self.studio.saved(tr("Screenshot saved"), &path, &size);
                close(&self.studio, &self.window);
            }
            Err(error) => self.studio.problem(&error),
        }
    }

    /// Programs expect PNG on the clipboard, whatever format is chosen for the file.
    fn copy(self: &Rc<Self>) {
        let picture = self.picture.clone();
        let ready = self
            .bytes
            .borrow()
            .clone()
            .filter(|_| self.chosen() == Format::Png);
        let export = self.clone();
        self.studio.background(
            move || match ready {
                Some(bytes) => Ok(bytes),
                None => encode(&picture, Format::Png).map(Arc::new),
            },
            move |studio, encoded: Attempt<Arc<Vec<u8>>>| {
                let copied = encoded
                    .map_err(Into::into)
                    .and_then(|bytes| studio.copy(&export.window, &["image/png"], bytes));
                if studio.attempt(copied).is_some() {
                    let _ = export.copy.set_label(tr("Copied"));
                }
            },
        );
    }
}
