//! Module: hexface.snappy.notice
//! Purpose: Say that a capture was saved, or why it was not.
//! Created: 2026-12-22
//! Architecture: Good news is a desktop notification. A problem gets a window, because it may
//! need reading and copying, for example to find a recording that could not be finished.
use super::{
    files::Result as Attempt,
    i18n::tr,
    studio::{Studio, close},
};
use crate::{
    desktop_bus::{BusValue, DesktopBusConnection},
    session_host::window_kit::{
        DialogTone, class, column, dialog_message, margins, pack, scrolled,
    },
};
use hextk::{Button, OwnedWidget, box_layout::BoxOrientation, widget_box::WidgetBox};
use std::{rc::Rc, sync::Arc, time::Duration};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const ICON: &str = "io.github.snappy.Capture";
const WAIT: Duration = Duration::from_secs(5);
/// Lets the notification service choose how long to show it.
const USUAL_TIME: i32 = -1;
const WIDTH: i32 = 520;
const HEIGHT: [i32; 2] = [130, 480];
const BORDER: [i16; 4] = [24, 22, 24, 22];

/// Text shown by the notification service. Its markup characters are escaped.
pub fn notify(title: &str, body: &str) -> Attempt<()> {
    let body = body
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let text = |text: &str| BusValue::String(text.into());
    let empty = |kind: &str| BusValue::Array {
        element_signature: kind.into(),
        values: vec![],
    };
    let arguments = vec![
        text("Snappy"),
        BusValue::U32(0),
        text(ICON),
        text(title),
        text(&body),
        empty("s"),
        empty("{sv}"),
        BusValue::I32(USUAL_TIME),
    ];
    let mut bus = DesktopBusConnection::connect_session().map_err(|e| e.to_string())?;
    bus.call_timeout(SERVICE, PATH, SERVICE, "Notify", arguments, WAIT)
        .map(drop)
        .map_err(|e| e.to_string())
}

pub fn problem(studio: &Rc<Studio>, message: &str) -> Result<()> {
    let window = studio.window(tr("Could not complete capture"), "")?;
    class(&window.widget(), "hexface-question")?;
    window.set_resizable(false);
    window.set_default_size(WIDTH, -1);
    let page = column(18);
    page.widget().set_margins(margins(BORDER));
    pack(
        &page,
        dialog_message(
            DialogTone::Danger,
            tr("Could not complete capture"),
            Some(message),
        )?,
    )?;
    let copy = Button::new(tr("Copy message"));
    let done = Button::new(tr("OK"));
    class(&done.widget(), "suggested-action")?;
    let buttons = WidgetBox::new(BoxOrientation::Horizontal, 12);
    buttons.pack_end(OwnedWidget::new(done.clone()), false, false, 0)?;
    buttons.pack_end(OwnedWidget::new(copy.clone()), false, false, 0)?;
    pack(&page, buttons)?;
    window.set_child(Some(&scrolled(page, HEIGHT)?))?;
    window.set_focus(Some(&OwnedWidget::new(done.clone())))?;
    let (owner, shown) = (Rc::downgrade(studio), window.clone());
    done.connect_clicked(move |_| {
        if let Some(studio) = owner.upgrade() {
            close(&studio, &shown);
        }
    })?;
    let bytes = Arc::new(message.as_bytes().to_vec());
    let (owner, shown) = (Rc::downgrade(studio), window.clone());
    let button = copy.downgrade();
    copy.connect_clicked(move |_| {
        if let Some(studio) = owner.upgrade()
            && studio
                .attempt(studio.copy(&shown, &super::studio::TEXT, bytes.clone()))
                .is_some()
        {
            let _ = button
                .upgrade()
                .map(|button| button.set_label(tr("Copied")));
        }
    })?;
    studio.show(&window, Box::new(()))
}
