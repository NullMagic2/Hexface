//! Module: hexface.snappy.pill
//! Purpose: Show how long a recording runs and stop it, without appearing in the video.
//! Created: 2026-12-22
//! Architecture: The window is a dock, which both displays place exactly and never give the
//! keyboard. It lies outside the recorded area; when no such place is left there is no window
//! and Print Screen stops the recording.
use super::{
    i18n::tr,
    selection::beside,
    studio::{BUS_NAME, NAME, Studio, close},
};
use crate::{
    capture::Area,
    session_host::window_kit::{card, class, margins},
};
use hextk::{
    Button, Label, OwnedWidget, Window, box_layout::BoxOrientation, gdk_window::GdkWindowTypeHint,
    geometry::PixelRect, widget_box::WidgetBox,
};
use std::{rc::Rc, time::Duration};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const SIZE: [i32; 2] = [208, 52];
const GAP: i32 = 14;
const BORDER: [i16; 4] = [16, 7, 9, 7];
const WAIT: Duration = Duration::from_secs(2);
const STYLE: &str = r#"
.snappy-dot { color: #d2202f; font-size: 18px; }
.snappy-time { font-weight: bold; }
"#;

pub struct Pill {
    studio: Rc<Studio>,
    window: Window,
    time: Label,
    stop: Button,
}

/// The recorded area in desktop coordinates, from pixels of the monitor's picture.
fn on_desktop(area: Area, size: [i32; 2], screen: Area) -> Area {
    let x = |value: i32| screen.x + value * screen.width / size[0].max(1);
    let y = |value: i32| screen.y + value * screen.height / size[1].max(1);
    Area {
        x: x(area.x),
        y: y(area.y),
        width: x(area.x + area.width) - x(area.x),
        height: y(area.y + area.height) - y(area.y),
    }
}

impl Pill {
    /// None when every place on the desktop is being recorded.
    pub fn open(
        studio: &Rc<Studio>,
        area: Area,
        size: [i32; 2],
        screens: &[Area],
    ) -> Result<Option<Self>> {
        let window = studio.host.window(NAME, BUS_NAME, STYLE)?;
        window.set_title(Some(tr("Recording")))?;
        window.request_decorated(false)?;
        window.set_accept_focus(false);
        let line = WidgetBox::new(BoxOrientation::Horizontal, 8);
        line.widget().set_margins(margins(BORDER))?;
        let dot = Label::new("●");
        class(&dot.widget(), "snappy-dot")?;
        let time = Label::new("00:00");
        class(&time.widget(), "snappy-time")?;
        let stop = Button::new(tr("Stop"));
        class(&stop.widget(), "suggested-action")?;
        line.pack_start(OwnedWidget::new(dot), false, false, 0)?;
        line.pack_start(OwnedWidget::new(time.clone()), true, true, 0)?;
        line.pack_end(OwnedWidget::new(stop.clone()), false, false, 0)?;
        let body = card()?;
        body.insert(OwnedWidget::new(line), -1)?;
        window.set_child(Some(&OwnedWidget::new(body)))?;
        window.widget().realize()?;
        let native = window.native_adapter().ok_or("No window")?;
        let scale = native.native_window().get_scale_factor();
        let scale = f64::from(scale.numerator()) / f64::from(scale.denominator());
        let scaled = |value: i32| (f64::from(value) * scale).round() as i32;
        let own = SIZE.map(scaled);
        let recorded = screens
            .first()
            .map(|screen| on_desktop(area, size, *screen));
        let place = recorded.and_then(|area| beside(area, screens, own, scaled(GAP)));
        let Some([x, y]) = place else {
            window.widget().destroy();
            return Ok(None);
        };
        let bounds = PixelRect::new(x.into(), y.into(), own[0] as u32, own[1] as u32)?;
        let context = studio.host.runtime.context();
        context.wait_future(native.set_type_hint(GdkWindowTypeHint::Dock), WAIT)??;
        context.wait_future(native.set_physical_bounds(Some(bounds)), WAIT)??;
        let owner = Rc::downgrade(studio);
        stop.connect_clicked(move |_| {
            if let Some(studio) = owner.upgrade() {
                studio.stop();
            }
        })?;
        studio.show(&window, Box::new(()))?;
        Ok(Some(Self {
            studio: studio.clone(),
            window,
            time,
            stop,
        }))
    }

    pub fn show_time(&self, elapsed: Duration) {
        let seconds = elapsed.as_secs();
        let text = format!("{:02}:{:02}", seconds / 60, seconds % 60);
        if self.time.text() != text {
            let _ = self.time.set_text(&text);
        }
    }

    pub fn saving(&self) {
        let _ = self.time.set_text(tr("Saving…"));
        let _ = self.stop.widget().set_sensitive(false);
    }

    pub fn close(self) {
        close(&self.studio, &self.window);
    }
}
