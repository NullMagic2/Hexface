//! Module: hexface.snappy.settings_window
//! Purpose: Let the user set folders, video quality, sound, text recognition and the language.
//! Created: 2026-12-22
//! Architecture: Every change is saved at once. A new language rebuilds the window, because the
//! words of a widget are chosen when it is made.
use super::{
    folder_row,
    i18n::{self, Language, tr},
    monitor, ocr, packs_window,
    preferences::Preferences,
    preset::Preset,
    studio::{Studio, close},
};
use crate::{
    capture::Screen,
    session_host::window_kit::{card, label, note, pack, page, row, scrolled},
};
use hextk::{
    Button, ComboBox, ComboBoxText, Label, OwnedWidget, Window, list_box::ListBox, switch::Switch,
};
use std::rc::Rc;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const WIDTH: i32 = 620;
const HEIGHT: [i32; 2] = [320, 720];
/// The size and rate used for the estimate when no monitor can be asked.
const USUAL_SCREEN: ([i32; 2], u32) = ([1920, 1080], 60);

pub fn open(studio: &Rc<Studio>) -> Result<Window> {
    let window = studio.window(tr("Snappy settings"), "")?;
    window.set_default_size(WIDTH, -1)?;
    let content = page()?;
    let section = |name: &str, list: ListBox| -> Result<()> {
        pack(&content, label(tr(name))?)?;
        pack(&content, list)
    };
    section("Folders", folders(studio)?)?;
    section("Recording", recording(studio)?)?;
    section("Text recognition", recognition(studio)?)?;
    section("Language", language(studio, &window)?)?;
    window.set_child(Some(&scrolled(content, HEIGHT)?))?;
    studio.show(&window, Box::new(()))?;
    Ok(window)
}

/// Changes the preferences and writes them.
fn save(studio: &std::rc::Weak<Studio>, change: impl FnOnce(&mut Preferences)) {
    if let Some(studio) = studio.upgrade() {
        change(&mut studio.preferences.borrow_mut());
        studio.save_preferences();
    }
}

fn active(combo: &ComboBox) -> Option<usize> {
    combo.get_active().ok().flatten()
}

fn folders(studio: &Rc<Studio>) -> Result<ListBox> {
    let list = card()?;
    let preferences = studio.preferences.borrow().clone();
    let owner = Rc::downgrade(studio);
    let images = folder_row::new(
        studio,
        tr("Images"),
        preferences.images,
        Some(Preferences::default_images()),
        move |folder| save(&owner, |preferences| preferences.images = folder),
    )?;
    let owner = Rc::downgrade(studio);
    let videos = folder_row::new(
        studio,
        tr("Videos"),
        preferences.videos,
        Some(Preferences::default_videos()),
        move |folder| save(&owner, |preferences| preferences.videos = folder),
    )?;
    list.insert(images, -1)?;
    list.insert(videos, -1)?;
    Ok(list)
}

fn recording(studio: &Rc<Studio>) -> Result<ListBox> {
    let list = card()?;
    let (size, rate) = Screen::connect()
        .and_then(|mut screen| screen.outputs())
        .ok()
        .and_then(|outputs| outputs.into_iter().next())
        .map_or(USUAL_SCREEN, |output| {
            (
                output.pixels.map(|side| side as i32),
                monitor::rate(&output),
            )
        });
    let estimate = note("")?;
    let show = {
        let (studio, estimate) = (Rc::downgrade(studio), estimate.clone());
        move || {
            if let Some(studio) = studio.upgrade() {
                let preferences = studio.preferences.borrow();
                let text = preferences
                    .quality
                    .per_minute(preferences.sound, size, rate);
                let _ = estimate.set_text(&text);
            }
        }
    };
    show();
    let quality = ComboBoxText::new()?;
    for preset in Preset::ALL {
        quality.append_text(tr(preset.label()))?;
    }
    let (chosen, sound) = {
        let preferences = studio.preferences.borrow();
        (preferences.quality, preferences.sound)
    };
    quality.set_active(Preset::ALL.iter().position(|preset| *preset == chosen))?;
    let title = tr("Video quality");
    quality.widget().get_accessible()?.set_name(Some(title));
    let (owner, refresh) = (Rc::downgrade(studio), show.clone());
    quality.connect_changed(move |combo| {
        if let Some(preset) = active(combo).and_then(|at| Preset::ALL.get(at)) {
            save(&owner, |preferences| preferences.quality = *preset);
            refresh();
        }
    });
    list.insert(
        row(
            title,
            Some(&estimate),
            None,
            Some(OwnedWidget::new(quality)),
        )?,
        -1,
    )?;
    let title = tr("Desktop sound");
    let about = note(tr(
        "Record what the computer plays. The microphone is never recorded.",
    ))?;
    let switch = Switch::new();
    switch.set_active(sound)?;
    switch.widget().get_accessible()?.set_name(Some(title));
    let owner = Rc::downgrade(studio);
    switch.on_changed(move |change| {
        let on = change.current.active;
        save(&owner, |preferences| preferences.sound = on);
        show();
    });
    list.insert(
        row(title, Some(&about), None, Some(OwnedWidget::new(switch)))?,
        -1,
    )?;
    Ok(list)
}

fn recognition(studio: &Rc<Studio>) -> Result<ListBox> {
    let list = card()?;
    let ready = ocr::available();
    let about: Label = note(tr(if ready {
        "Languages Snappy can read in a picture."
    } else {
        "Tesseract is not installed"
    }))?;
    let manage = Button::new(tr("Manage…"));
    manage.widget().set_sensitive(ready)?;
    let owner = Rc::downgrade(studio);
    manage.connect_clicked(move |_| {
        if let Some(studio) = owner.upgrade() {
            studio.attempt(packs_window::open(&studio));
        }
    })?;
    let title = tr("OCR language packs");
    list.insert(
        row(title, Some(&about), None, Some(OwnedWidget::new(manage)))?,
        -1,
    )?;
    Ok(list)
}

fn language(studio: &Rc<Studio>, window: &Window) -> Result<ListBox> {
    let list = card()?;
    let combo = ComboBoxText::new()?;
    for language in Language::ALL {
        combo.append_text(language.name())?;
    }
    let chosen = i18n::language();
    combo.set_active(
        Language::ALL
            .iter()
            .position(|language| *language == chosen),
    )?;
    let title = tr("Language");
    combo.widget().get_accessible()?.set_name(Some(title));
    let (owner, window) = (Rc::downgrade(studio), window.downgrade());
    combo.connect_changed(move |combo| {
        let chosen = active(combo).and_then(|at| Language::ALL.get(at));
        let Some((language, studio)) = chosen.zip(owner.upgrade()) else {
            return;
        };
        save(&owner, |preferences| preferences.language = *language);
        i18n::set_language(*language);
        let window = window.upgrade();
        studio.later(0, move |studio| {
            if studio.attempt(open(studio)).is_some()
                && let Some(window) = window
            {
                close(studio, &window);
            }
        });
    });
    list.insert(row(title, None, None, Some(OwnedWidget::new(combo)))?, -1)?;
    Ok(list)
}
