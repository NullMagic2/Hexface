//! Module: hexface.snappy.packs_window
//! Purpose: Install and remove the languages that text recognition can read.
//! Created: 2026-12-22
//! Architecture: Only rows that match the search exist, so the long catalogue opens at once.
//! One operation runs at a time; closing the window cancels it.
use super::{
    files::Result as Attempt,
    i18n::tr,
    ocr_catalog::PACKS,
    ocr_packs::{self, Pack},
    preset,
    studio::{Studio, on_closed},
};
use crate::session_host::window_kit::{card, class, clear, note, pack, page, row, scrolled};
use hextk::{Button, Label, OwnedWidget, list_box::ListBox, search_entry::SearchEntry};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const WIDTH: i32 = 560;
const HEIGHT: [i32; 2] = [420, 620];

struct Packs {
    studio: Rc<Studio>,
    search: SearchEntry,
    status: Label,
    list: ListBox,
    /// The code of the pack that is being installed or removed.
    busy: Cell<Option<&'static str>>,
    cancelled: Arc<AtomicBool>,
}

pub fn open(studio: &Rc<Studio>) -> Result<()> {
    let window = studio.window(tr("OCR language packs"), "")?;
    window.set_default_size(WIDTH, -1)?;
    let start = Instant::now();
    let packs = Rc::new(Packs {
        studio: studio.clone(),
        search: SearchEntry::new(move || start.elapsed().as_nanos() as u64)?,
        status: note(tr("Language packs are stored separately for Snappy"))?,
        list: card()?,
        busy: Cell::new(None),
        cancelled: Arc::default(),
    });
    let entry = packs.search.entry();
    entry.set_placeholder_text(Some(tr("Search languages…")))?;
    entry
        .widget()
        .get_accessible()?
        .set_name(Some(tr("Search languages")));
    let weak = Rc::downgrade(&packs);
    entry.editable().connect_text_changed(move |_| {
        if let Some(packs) = weak.upgrade() {
            packs.studio.attempt(packs.fill());
        }
    });
    let content = page()?;
    pack(&content, packs.search.clone())?;
    pack(&content, packs.status.clone())?;
    pack(&content, packs.list.clone())?;
    window.set_child(Some(&scrolled(content, HEIGHT)?))?;
    packs.fill()?;
    let cancelled = packs.cancelled.clone();
    on_closed(&window, move || cancelled.store(true, Ordering::Relaxed))?;
    studio.show(&window, Box::new(packs))
}

impl Packs {
    /// Installed packs come first; both groups keep the order of the catalogue.
    fn fill(self: &Rc<Self>) -> Result<()> {
        let search = self.search.entry().get_text()?.trim().to_lowercase();
        let mut found: Vec<Pack> = PACKS
            .iter()
            .copied()
            .filter(|p| p.matches(&search))
            .collect();
        found.sort_by_key(|pack| ocr_packs::folder_of(pack.code).is_none());
        clear(&self.list)?;
        for pack in &found {
            self.list.insert(self.line(*pack)?, -1)?;
        }
        if found.is_empty() {
            self.list
                .insert(row(tr("No languages found"), None, None, None)?, -1)?;
        }
        self.list.widget().show_all()?;
        Ok(())
    }

    fn line(self: &Rc<Self>, pack: Pack) -> Result<OwnedWidget> {
        let own = pack.installed();
        let state = if own || ocr_packs::folder_of(pack.code).is_some() {
            tr("Installed").to_owned()
        } else {
            preset::size(pack.size as f64)
        };
        let button = Button::new(tr(if own { "Remove" } else { "Install" }));
        if !own {
            class(&button.widget(), "suggested-action")?;
        }
        button.widget().set_sensitive(self.busy.get().is_none())?;
        let name = format!(
            "{}: {}",
            tr(if own { "Remove" } else { "Install" }),
            pack.name()
        );
        button.widget().get_accessible()?.set_name(Some(&name));
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            if let Some(packs) = weak.upgrade() {
                packs.change(pack, own);
            }
        })?;
        let about = note(&state)?;
        row(
            pack.name(),
            Some(&about),
            None,
            Some(OwnedWidget::new(button)),
        )
    }

    fn change(self: &Rc<Self>, pack: Pack, remove: bool) {
        if self.busy.replace(Some(pack.code)).is_some() {
            return;
        }
        let doing = if remove {
            "Removing language pack…"
        } else {
            "Downloading language pack…"
        };
        let _ = self
            .status
            .set_text(&format!("{} {}", tr(doing), pack.name()));
        let cancelled = self.cancelled.clone();
        let work = move || {
            if remove {
                ocr_packs::remove(pack)
            } else {
                ocr_packs::install(pack, || cancelled.load(Ordering::Relaxed))
            }
        };
        let weak = Rc::downgrade(self);
        self.studio
            .background(work, move |studio, changed: Attempt<()>| {
                let Some(packs) = weak.upgrade() else {
                    return;
                };
                packs.busy.set(None);
                if packs.cancelled.load(Ordering::Relaxed) {
                    return;
                }
                let done = match changed {
                    Ok(()) if remove => tr("Language pack removed"),
                    Ok(()) => tr("Language pack installed"),
                    Err(error) => {
                        studio.problem(&error);
                        ""
                    }
                };
                let _ = packs.status.set_text(done);
                packs.refresh();
            });
        self.refresh();
    }

    /// Rebuilds the rows after the click that changed them has returned.
    fn refresh(self: &Rc<Self>) {
        let packs = self.clone();
        self.studio.later(0, move |studio| {
            studio.attempt(packs.fill());
        });
    }
}
