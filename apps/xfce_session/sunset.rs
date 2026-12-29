//! Module: hexface.session_host.sunset
//! Purpose: Show the time and the date of a panel clock over a sunset.
//! Created: 2026-12-23
//! Architecture: The clock button holds a face that draws the current time when it is asked to.
//! The landscape is wider than the button: the grid of the panel draws it first, under the
//! neighbours of the clock, which keep their own looks and clicks. Drawings come from
//! sunset_clock; each panel keeps its last landscape and each face its last time.

use super::*;
use hex_toolkit::{
    Image,
    geometry::{GdkRectangle, PixelDimensions},
    image::ImagePixels,
    local_time::{LocaleTime, unix_now},
    panel_plugins::ClockSettings,
    scaling::ScaleFactor,
    sunset_clock,
    svg::SvgError,
    widget::{WidgetDraw, WidgetState},
};
use hexface_core::utils::locale::Languages;
use std::sync::Arc;

/// Marks a clock button with such a face.
const CLASS: &str = "sunset-clock";
/// In lower rows nobody could read the date.
const LOWEST_ROW: i32 = 40;

/// The clocks of one panel that stand on a landscape.
pub(super) struct Sunsets {
    grid: WidgetState,
    buttons: Rc<RefCell<Vec<WidgetState>>>,
}

impl Sunsets {
    pub fn new(grid: &WidgetState) -> Result<Self> {
        let buttons = Rc::new(RefCell::new(Vec::<WidgetState>::new()));
        let clocks = buttons.clone();
        let landscape = Picture::default();
        grid.connect_draw(move |draw| {
            let Ok(clocks) = clocks.try_borrow() else {
                return false;
            };
            for clock in clocks
                .iter()
                .filter(|clock| !clock.is_destroyed() && clock.is_visible())
            {
                let mut area = clock.allocation();
                if area.width <= 0 || area.height <= 0 {
                    continue;
                }
                let width = sunset_clock::landscape_width(area.height);
                area.x += area.width - width;
                area.width = width;
                report(landscape.draw(draw, area, (), sunset_clock::landscape));
            }
            false
        })?;
        let grid = grid.clone();
        Ok(Self { grid, buttons })
    }

    pub fn clear(&self) {
        self.buttons.borrow_mut().clear();
    }

    /// Give a clock its face, for a row of the panel of this height.
    pub fn add(&self, button: &Button, clock: &ClockSettings, height: i32) -> Result<()> {
        let widget = button.widget();
        widget.set_focus_on_click(false)?;
        widget.get_style_context()?.add_class(CLASS)?;
        button.set_child(Some(&OwnedWidget::new(face(clock, height)?)))?;
        // The landscape reaches beyond the button, so it moves only if the grid draws again.
        let grid = self.grid.downgrade();
        let place = Cell::new(None);
        widget.connect_size_allocate(move |area| {
            if place.replace(Some(*area)) != Some(*area)
                && let Some(grid) = grid.upgrade()
            {
                let _ = grid.queue_draw();
            }
        })?;
        self.buttons.borrow_mut().push(widget.clone());
        Ok(())
    }
}

/// Whether a row of this height can show this clock over a sunset.
pub(super) fn suits(clock: &ClockSettings, height: i32) -> bool {
    clock.shows_plain_time() && height >= LOWEST_ROW
}

pub(super) fn shown(button: &Button) -> bool {
    let style = button.widget().get_style_context();
    style.is_ok_and(|style| style.has_class(CLASS))
}

/// The time and the date at the moment of drawing.
fn face(clock: &ClockSettings, height: i32) -> Result<Image> {
    let face = Image::new();
    let widget = face.widget();
    widget.set_size_request(sunset_clock::clock_width(height), height);
    widget.show()?;
    let languages = Languages::from_environment();
    let system = LocaleTime::from_environment();
    let clock = clock.clone();
    let words = Picture::default();
    let cached_minute: RefCell<Option<(i64, [u32; 2], String)>> = RefCell::new(None);
    widget.connect_draw(move |draw| {
        let paint = || -> Result<()> {
            let area = draw.widget.allocation();
            if area.width <= 0 || area.height <= 0 {
                return Ok(());
            }
            let now = unix_now();
            let minute_bucket = now.div_euclid(60);
            let (time, date) = {
                let mut slot = cached_minute.borrow_mut();
                if let Some((bucket, time, date)) = slot.as_ref()
                    && *bucket == minute_bucket
                {
                    (*time, date.clone())
                } else {
                    let date = sunset_clock::date_label(clock.date_at(now)?, &languages, &system);
                    let formatted = clock.label_at(now, &system)?;
                    let (hour, minute) = formatted.split_once(':').ok_or("Clock time expected")?;
                    let time = [hour.parse()?, minute.parse()?];
                    *slot = Some((minute_bucket, time, date.clone()));
                    (time, date)
                }
            };
            words.draw(draw, area, (time, date.clone()), |size, scale| {
                sunset_clock::words(time, &date, size, scale)
            })
        };
        report(paint());
        false
    })?;
    Ok(face)
}

fn report(result: Result<()>) {
    if let Err(error) = result {
        eprintln!("Panel clock: {error}");
    }
}

/// The last raster of a drawing, with the size, the scale and the content it was made for.
struct Picture<Key>(RefCell<Option<(PixelDimensions, ScaleFactor, Key, Image)>>);

impl<Key> Default for Picture<Key> {
    fn default() -> Self {
        Self(RefCell::new(None))
    }
}

impl<Key: PartialEq> Picture<Key> {
    fn draw(
        &self,
        draw: &WidgetDraw,
        area: GdkRectangle,
        key: Key,
        render: impl FnOnce(PixelDimensions, ScaleFactor) -> std::result::Result<ImagePixels, SvgError>,
    ) -> Result<()> {
        let size = PixelDimensions::new(area.width.max(1) as u32, area.height.max(1) as u32)?;
        let scale = draw.context.device_scale();
        let image = {
            let mut last = self.0.try_borrow_mut()?;
            let kept = last
                .take()
                .filter(|(old_size, old_scale, old, _)| {
                    (old_size, old_scale, old) == (&size, &scale, &key)
                })
                .map(|(.., image)| image);
            let image = match kept {
                Some(image) => image,
                None => {
                    let image =
                        Image::new_from_scaled_pixels(Arc::new(render(size, scale)?), size)?;
                    image.widget().show()?;
                    image
                }
            };
            *last = Some((size, scale, key, image.clone()));
            image
        };
        if image.widget().allocation() != area {
            image.widget().size_allocate(area)?;
        }
        image.widget().draw(&draw.context)?;
        Ok(())
    }
}
