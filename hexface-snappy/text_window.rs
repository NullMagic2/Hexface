//! Module: hexface.snappy.text_window
//! Purpose: Show the text that was read in a screenshot, to correct and copy it.
//! Created: 2026-12-22
//! Architecture: Reading runs on a thread. Choosing another language or closing the window
//! cancels the reading in progress; its late answer is dropped.
use super::{
    files::Result as Attempt,
    i18n::tr,
    ocr::{self, Model},
    ocr_packs,
    studio::{Studio, TEXT, on_closed},
};
use crate::{
    capture::Picture,
    session_host::window_kit::{class, column, margins, note, pack},
};
use hextk::{
    Button, ComboBoxText, Label, OwnedWidget, ScrolledWindow, TextBuffer, TextView, Window,
    box_layout::BoxOrientation, text_attributes::TextAttributeWrap, widget_box::WidgetBox,
};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const SIZE: [i32; 2] = [560, 420];
const BORDER: [i16; 4] = [22, 18, 22, 20];
const TEXT_MARGIN: i32 = 10;
const STYLE: &str = r#"
scrolledwindow { background-color: #ffffff; border: 1px solid #dcdbe0; border-radius: 9px; }
textview, textview text { background-color: #ffffff; color: #202020; font-size: 15px; }
"#;

struct Reader {
    studio: Rc<Studio>,
    window: Window,
    picture: Arc<Picture>,
    models: RefCell<Vec<Model>>,
    language: ComboBoxText,
    status: Label,
    text: TextBuffer,
    copy: Button,
    /// Stops the reading in progress. Each reading has its own flag.
    cancel: RefCell<Arc<AtomicBool>>,
}

pub fn open(studio: &Rc<Studio>, picture: Arc<Picture>) -> Result<()> {
    let window = studio.window(tr("Recognized text"), STYLE)?;
    window.set_default_size(SIZE[0], SIZE[1])?;
    let reader = Rc::new(Reader {
        studio: studio.clone(),
        window: window.clone(),
        picture,
        models: RefCell::default(),
        language: ComboBoxText::new()?,
        status: note(tr("Reading OCR languages…"))?,
        text: TextBuffer::new(),
        copy: Button::new(tr("Copy text")),
        cancel: RefCell::default(),
    });
    window.set_child(Some(&reader.content()?))?;
    let weak = Rc::downgrade(&reader);
    on_closed(&window, move || {
        if let Some(reader) = weak.upgrade() {
            reader.cancel.borrow().store(true, Ordering::Relaxed);
        }
    })?;
    reader.find_languages();
    studio.show(&window, Box::new(reader))
}

impl Reader {
    fn content(self: &Rc<Self>) -> Result<OwnedWidget> {
        let page = column(12);
        page.widget().set_margins(margins(BORDER))?;
        let title = tr("Language");
        self.language.append_text(tr("Automatic"))?;
        self.language.set_active(Some(0))?;
        self.language.widget().set_sensitive(false)?;
        self.language
            .widget()
            .get_accessible()?
            .set_name(Some(title));
        let weak = Rc::downgrade(self);
        self.language.connect_changed(move |_| {
            if let Some(reader) = weak.upgrade() {
                reader.read();
            }
        });
        pack(&page, self.language.clone())?;
        let view = TextView::new_with_buffer(self.text.clone())?;
        view.set_wrap_mode(TextAttributeWrap::WordCharacter)?;
        view.set_left_margin(TEXT_MARGIN)?;
        view.set_right_margin(TEXT_MARGIN)?;
        view.set_top_margin(TEXT_MARGIN)?;
        view.set_bottom_margin(TEXT_MARGIN)?;
        view.widget()
            .get_accessible()?
            .set_name(Some(tr("Recognized text")));
        let scroll = ScrolledWindow::new()?;
        scroll.set_child(Some(OwnedWidget::new(view)))?;
        page.pack_start(OwnedWidget::new(scroll), true, true, 0)?;
        let line = WidgetBox::new(BoxOrientation::Horizontal, 8);
        line.pack_start(OwnedWidget::new(self.status.clone()), true, true, 0)?;
        class(&self.copy.widget(), "suggested-action")?;
        self.copy.widget().set_sensitive(false)?;
        let weak = Rc::downgrade(self);
        self.copy.connect_clicked(move |_| {
            if let Some(reader) = weak.upgrade() {
                let text = Arc::new(reader.text.text().into_bytes());
                let copied = reader.studio.copy(&reader.window, &TEXT, text);
                if reader.studio.attempt(copied).is_some() {
                    let _ = reader.copy.set_label(tr("Copied"));
                }
            }
        })?;
        line.pack_end(OwnedWidget::new(self.copy.clone()), false, false, 0)?;
        pack(&page, line)?;
        Ok(OwnedWidget::new(page))
    }

    fn find_languages(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.studio.background(
            || ocr::models(|| false),
            move |studio, models: Attempt<Vec<Model>>| {
                let Some(reader) = weak.upgrade() else {
                    return;
                };
                match models {
                    Ok(models) => {
                        for model in &models {
                            let pack = ocr_packs::find(&model.code);
                            let name = pack.map_or(model.code.as_str(), |pack| pack.name());
                            let _ = reader.language.append_text(name);
                        }
                        reader.models.replace(models);
                        let _ = reader.language.widget().set_sensitive(true);
                        reader.read();
                    }
                    Err(error) => {
                        let _ = reader.status.set_text("");
                        studio.problem(&error);
                    }
                }
            },
        );
    }

    fn read(self: &Rc<Self>) {
        // Entry zero reads all languages together.
        let models = match self.language.active() {
            Some(at) if at > 0 => self
                .models
                .borrow()
                .get(at - 1)
                .cloned()
                .into_iter()
                .collect(),
            _ => self.models.borrow().clone(),
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let previous = self.cancel.replace(cancelled.clone());
        previous.store(true, Ordering::Relaxed);
        let _ = self.status.set_text(tr("Recognizing text…"));
        let _ = self.copy.set_label(tr("Copy text"));
        let _ = self.copy.widget().set_sensitive(false);
        let picture = self.picture.clone();
        let stop = cancelled.clone();
        let weak = Rc::downgrade(self);
        self.studio.background(
            move || ocr::read(&picture, &models, || stop.load(Ordering::Relaxed)),
            move |studio, text: Attempt<String>| {
                let Some(reader) = weak.upgrade() else {
                    return;
                };
                if cancelled.load(Ordering::Relaxed) {
                    return;
                }
                let mut status = "";
                match text {
                    Ok(text) => {
                        if text.is_empty() {
                            status = tr("No text found");
                        }
                        let _ = reader.text.set_text(&text);
                        let _ = reader.copy.widget().set_sensitive(!text.is_empty());
                    }
                    Err(error) => studio.problem(&error),
                }
                let _ = reader.status.set_text(status);
            },
        );
    }
}
