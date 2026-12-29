//! Module: hexface.switcher_card
//! Purpose: Lay out and paint the window switcher, the same in the X11 and Wayland sessions.
//! Created: 2026-12-22
//! Architecture: A rounded card shows one chip for each application, large previews of the
//! windows of the selected one. Each session supplies
//! names, icons and pictures, puts the painted card on the screen and asks which part is below
//! the pointer. Colours come from the theme of the panel.
use crate::{
    application_icons::ApplicationIcons,
    font_chooser::FontMap,
    geometry::{PixelDimensions, PixelRect},
    image::ImagePixels,
    panel_navigation::{
        artwork::{Symbol, card, distance, mix, symbol},
        verano,
    },
    surface::{CpuSurface, RgbaPixel as Color},
    text_attributes::{TextFontDescription, TextFontDescriptionValue},
    text_layout::{ItemizedTextLine, ItemizedTextLineOptions},
    vector_render::{VectorCoverage, VectorScene},
    xfconf::{Channel, XfconfValue},
};
use std::{ops::Range, sync::Arc};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Logical sizes. The largest preview decides the size of everything else.
const PICTURE: [f64; 2] = [304., 190.];
const TILE_PADDING: f64 = 12.;
const CAPTION: f64 = 56.;
const PADDING: f64 = 28.;
const GAP: f64 = 16.;
const CHIP: [f64; 2] = [88., 54.];
const CHIP_GAP: f64 = 6.;
const CHIP_ICON: f64 = 32.;
const BADGE: f64 = 26.;
const EMPTY_ICON: f64 = 72.;
/// Room around the card for its shadow, and the least room beside it on the screen.
const SHADOW: f64 = 36.;
const MARGIN: f64 = SHADOW;
const SHADOW_DROP: f64 = 8.;
const SHADOW_STRENGTH: f32 = 0.32;
const CARD_RADIUS: f64 = 24.;
const TILE_RADIUS: f64 = 18.;
const PICTURE_RADIUS: f64 = 8.;
const BUTTON_RADIUS: f64 = 13.;
const NAME_SIZE: f64 = 15.;
const TITLE_SIZE: f64 = 14.;
const BOLD: i32 = 700;
/// Few windows still get a card of this many previews.
const LEAST_COLUMNS: usize = 2;
const MOST_COLUMNS: usize = 4;
/// The ink and the buttons of the Start menu.
const INK: Color = Color::new(0x17, 0x24, 0x3c, 255);
const BUTTON: Color = Color::new(0xfc, 0xf9, 0xff, 255);
const BUTTON_EDGE: Color = Color::new(0xbf, 0xc5, 0xdd, 255);
/// How much of the card shows through secondary text and minimized windows.
const FADED: f32 = 0.35;
/// Samples along each side that make one pixel of a reduced picture.
const SAMPLES: u32 = 3;

pub struct Application {
    pub name: String,
    pub icon: Arc<ImagePixels>,
    pub windows: Vec<Window>,
}

pub struct Window {
    pub title: String,
    pub minimized: bool,
    /// Made by `Card::picture`.
    pub picture: Option<Arc<CpuSurface>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    Application(usize),
    Window(usize),
    /// The card itself.
    Card,
}

/// The user's font and icons, followed from one opening of the switcher to the next.
pub struct Assets {
    pub writer: Writer,
    pub icons: ApplicationIcons,
    settings: Option<Channel>,
}

impl Default for Assets {
    fn default() -> Self {
        let fonts = crate::system_fonts::default_font_map();
        Self {
            writer: Writer::new(fonts, TextFontDescription::default()),
            icons: ApplicationIcons::default(),
            settings: Channel::shared("xsettings").ok(),
        }
    }
}

impl Assets {
    pub fn refresh(&mut self) {
        let setting = |name| match self.settings.as_ref()?.get(name) {
            Ok(Some(XfconfValue::String(value))) => Some(value),
            _ => None,
        };
        let font = setting("/Gtk/FontName").unwrap_or_else(|| "Sans".into());
        if let Ok(font) = TextFontDescriptionValue::from_string(&font) {
            self.writer.font = font.description;
        }
        if let Some(theme) = setting("/Net/IconThemeName") {
            self.icons.set_theme(&theme);
        }
    }
}

/// Writes single lines in the user's font.
pub struct Writer {
    fonts: FontMap,
    font: TextFontDescription,
    renderer: crate::Renderer,
}

impl Writer {
    pub fn new(fonts: FontMap, font: TextFontDescription) -> Self {
        Self {
            fonts,
            font,
            renderer: crate::Renderer::software(),
        }
    }

    fn line(&self, text: &str, size: f64, bold: bool) -> Result<ItemizedTextLine> {
        let mut font = self.font.clone();
        if bold {
            font.weight = BOLD;
        }
        let origin = crate::vector_path::PathPoint::new(0., 0.)?;
        let mut options = ItemizedTextLineOptions::new(origin, size);
        options.missing_glyphs = crate::text_run::MissingGlyphPolicy::Notdef;
        let shaping = crate::text_run::TextShapingConfig::new(*b"Latn");
        let line = ItemizedTextLine::from_text(&self.fonts, &font, text, options, &shaping)?;
        Ok(line)
    }

    /// The longest start of the text that fits, with an ellipsis when something is left out.
    fn fitted(&self, text: &str, size: f64, bold: bool, width: f64) -> Result<ItemizedTextLine> {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        let whole = self.line(&text, size, bold)?;
        if whole.width() <= width {
            return Ok(whole);
        }
        let ends: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
        let shortened = |end: usize| {
            let start = text[..ends[end]].trim_end();
            self.line(&format!("{start}…"), size, bold)
        };
        let (mut fits, mut above) = (0, ends.len());
        while above - fits > 1 {
            let middle = (fits + above) / 2;
            if shortened(middle)?.width() <= width {
                fits = middle;
            } else {
                above = middle;
            }
        }
        shortened(fits)
    }

    /// Writes at the left or in the middle of an area, always at half its height.
    fn write(
        &mut self,
        surface: &mut CpuSurface,
        area: PixelRect,
        text: &str,
        (size, bold, centred, color): (f64, bool, bool, Color),
    ) -> Result<()> {
        let line = self.fitted(text, size, bold, f64::from(area.width()))?;
        let fills = line.vector_fills(
            Default::default(),
            crate::ProfiledColor::from_pixel(color, crate::RgbProfile::Srgb),
        )?;
        let height = (line.height().ceil() as u32).max(1);
        let raster = self.renderer.render_vector(&VectorScene::prepare(
            PixelDimensions::new(area.width(), height)?,
            Color::TRANSPARENT,
            crate::RgbProfile::Srgb,
            VectorCoverage::FourSamples,
            &fills,
        )?)?;
        let left = if centred {
            ((f64::from(area.width()) - line.width()) / 2.) as i64
        } else {
            0
        };
        surface.blit(
            &raster.surface,
            raster.surface.dimensions().bounds(),
            area.x() + left,
            area.y() + (i64::from(area.height()) - i64::from(height)) / 2,
        )?;
        Ok(())
    }
}

/// Reduces a part of a picture to fit in `most`. A smaller one keeps its size.
pub fn reduced(source: &CpuSurface, part: PixelRect, most: [u32; 2]) -> Result<CpuSurface> {
    let part = part
        .intersection(source.dimensions().bounds())
        .ok_or("Nothing to reduce")?;
    let [wide, high] = [part.width(), part.height()];
    let ratio = (f64::from(most[0]) / f64::from(wide))
        .min(f64::from(most[1]) / f64::from(high))
        .min(1.);
    let [width, height] = [wide, high].map(|n| ((f64::from(n) * ratio).round() as u32).max(1));
    let stride = source.dimensions().width() as usize;
    let pixels = source.pixels();
    // Where the samples of each target column or row are in the source.
    let places = |start: i64, from: u32, to: u32| -> Vec<[usize; SAMPLES as usize]> {
        let place = |index: u32, sample: u32| {
            let at = u64::from(index * SAMPLES + sample) * 2 + 1;
            start as usize + (at * u64::from(from) / u64::from(to * SAMPLES * 2)) as usize
        };
        (0..to)
            .map(|index| std::array::from_fn(|sample| place(index, sample as u32)))
            .collect()
    };
    let columns = places(part.x(), wide, width);
    let mut result = CpuSurface::new(PixelDimensions::new(width, height)?, Color::TRANSPARENT)?;
    for (y, rows) in (0..).zip(places(part.y(), high, height)) {
        for (x, column) in (0..).zip(&columns) {
            let mut sums = [0u32; 4];
            for row in rows {
                for at in column {
                    let pixel = pixels[row * stride + at];
                    let alpha = u32::from(pixel.alpha);
                    sums[0] += u32::from(pixel.red) * alpha;
                    sums[1] += u32::from(pixel.green) * alpha;
                    sums[2] += u32::from(pixel.blue) * alpha;
                    sums[3] += alpha;
                }
            }
            let [red, green, blue, alpha] = sums;
            if alpha > 0 {
                let channel = |sum: u32| ((sum + alpha / 2) / alpha) as u8;
                let coverage = (alpha / (SAMPLES * SAMPLES)) as u8;
                let color = Color::new(channel(red), channel(green), channel(blue), coverage);
                result.set_pixel(x, y, color)?;
            }
        }
    }
    Ok(result)
}

/// The part of a row that is shown so that the selected element is in it.
fn shown(count: usize, selected: usize, room: usize) -> Range<usize> {
    let start = (selected + 1).saturating_sub(room);
    start..count.min(start + room)
}

/// The largest preview that a card of this scale shows, to keep for a window that will hide.
pub fn preview(source: &CpuSurface, part: PixelRect, scale: f64) -> Result<CpuSurface> {
    let most = PICTURE.map(|side| (side * scale).round().max(1.) as u32);
    reduced(source, part, most)
}

pub struct Card {
    /// Pixels for one logical unit.
    unit: f64,
    /// The card inside the surface, whose rest is its shadow.
    bounds: PixelRect,
    size: PixelDimensions,
    columns: usize,
    chips: usize,
    /// The empty card, which every painting starts with.
    base: CpuSurface,
    hits: Vec<(PixelRect, Target)>,
}

impl Card {
    /// A card for applications with `counts` windows on a screen of `area` pixels. Without
    /// `shadow` the surface is opaque and ends with the card.
    pub fn new(area: [u32; 2], scale: f64, counts: &[usize], shadow: bool) -> Result<Self> {
        let most = counts.iter().copied().max().unwrap_or(1);
        let height = 2. * PADDING + CHIP[1] + tile()[1] + GAP;
        let row =
            |count: usize, one: f64, gap: f64| 2. * PADDING + count as f64 * (one + gap) - gap;
        let free = area.map(|side| (f64::from(side) / scale - 2. * MARGIN).max(1.));
        let fit = |one: f64, gap: f64| ((free[0] - 2. * PADDING + gap) / (one + gap)) as usize;
        let columns = most
            .clamp(LEAST_COLUMNS, MOST_COLUMNS)
            .min(fit(tile()[0], GAP).max(1));
        let chips = counts.len().min(fit(CHIP[0], CHIP_GAP).max(1));
        let width = row(columns, tile()[0], GAP).max(row(chips, CHIP[0], CHIP_GAP));
        let unit = scale * (free[0] / width).min(free[1] / height).min(1.);
        let pixels = |length: f64| (length * unit).round().max(1.);
        let margin = if shadow { pixels(SHADOW) } else { 0. };
        let [width, height] = [width, height].map(|side| pixels(side) as u32);
        let size = PixelDimensions::new(width + 2 * margin as u32, height + 2 * margin as u32)?;
        let bounds = PixelRect::new(margin as i64, margin as i64, width, height)?;
        let mut card = Self {
            unit,
            bounds,
            size,
            columns,
            chips,
            base: CpuSurface::new(size, Color::TRANSPARENT)?,
            hits: Vec::new(),
        };
        card.paint_base(shadow)?;
        Ok(card)
    }

    pub fn size(&self) -> PixelDimensions {
        self.size
    }

    /// The card without its shadow.
    pub fn bounds(&self) -> PixelRect {
        self.bounds
    }

    /// The edge of the icons to look up.
    pub fn icon_edge(&self) -> u32 {
        self.pixels(EMPTY_ICON) as u32
    }

    /// The preview of a window from a part of a larger picture.
    pub fn picture(&self, source: &CpuSurface, part: PixelRect) -> Result<Arc<CpuSurface>> {
        let most = PICTURE.map(|side| self.pixels(side) as u32);
        Ok(Arc::new(reduced(source, part, most)?))
    }

    /// The windows of the selected application that are visible.
    pub fn visible(&self, count: usize, selected: usize) -> Range<usize> {
        shown(count, selected, self.columns)
    }

    pub fn target(&self, x: i64, y: i64) -> Option<Target> {
        let inside = |area: &PixelRect| {
            (area.x()..area.right()).contains(&x) && (area.y()..area.bottom()).contains(&y)
        };
        let hit = self.hits.iter().find(|(area, _)| inside(area));
        hit.map(|(_, target)| *target)
            .or_else(|| inside(&self.bounds).then_some(Target::Card))
    }

    fn pixels(&self, length: f64) -> i64 {
        (length * self.unit).round().max(1.) as i64
    }

    fn round(&self, length: f64) -> f32 {
        (length * self.unit) as f32
    }

    /// An area given in logical units from the corner of the card.
    fn area(&self, [x, y]: [f64; 2], [width, height]: [f64; 2]) -> Result<PixelRect> {
        let edge = |at: f64| (at * self.unit).round() as i64;
        let [left, top] = [edge(x), edge(y)];
        Ok(PixelRect::new(
            self.bounds.x() + left,
            self.bounds.y() + top,
            (edge(x + width) - left).max(1) as u32,
            (edge(y + height) - top).max(1) as u32,
        )?)
    }

    fn paint_base(&mut self, shadow: bool) -> Result<()> {
        let [.., menu, _] = verano::current().tones();
        let radius = self.round(CARD_RADIUS);
        let (bounds, stroke) = (self.bounds, self.round(1.).max(1.));
        if !shadow {
            self.base.fill_rect(bounds, menu);
            return Ok(());
        }
        let [reach, drop] = [SHADOW, SHADOW_DROP].map(|length| self.round(length));
        let [width, height] = [bounds.width(), bounds.height()].map(|side| side as f32);
        let reach = reach - drop;
        // The card hides what is below it, up to its rounded corners.
        let hidden = |at: u32, from: i64, length: u32| {
            let at = i64::from(at) - from;
            (radius as i64..i64::from(length) - radius as i64).contains(&at)
        };
        for y in 0..self.size.height() {
            let row = hidden(y, bounds.y(), bounds.height());
            for x in 0..self.size.width() {
                if row && hidden(x, bounds.x(), bounds.width()) {
                    continue;
                }
                let across = x as f32 + 0.5 - bounds.x() as f32;
                let down = y as f32 + 0.5 - bounds.y() as f32 - drop;
                let far = distance(across, down, width, height, radius).max(0.) / reach;
                if far < 1. {
                    let alpha = (1. - far).powi(3) * SHADOW_STRENGTH * 255.;
                    let shade = Color::new(INK.red, INK.green, INK.blue, alpha as u8);
                    self.base.set_pixel(x, y, shade)?;
                }
            }
        }
        // The rounded edge blends with the shadow below it.
        let mut face = CpuSurface::new(self.size, Color::new(menu.red, menu.green, menu.blue, 0))?;
        card(&mut face, bounds, None, menu, BUTTON_EDGE, stroke, radius)?;
        self.base.blit(&face, self.size.bounds(), 0, 0)?;
        Ok(())
    }

    /// Paints the card for the window at `selected`: its application, then its place in it.
    pub fn paint(
        &mut self,
        writer: &mut Writer,
        applications: &[Application],
        selected: [usize; 2],
    ) -> Result<CpuSurface> {
        let mut surface = self.base.clone();
        self.hits.clear();
        self.paint_chips(&mut surface, writer, applications, selected[0])?;
        let application = applications.get(selected[0]).ok_or("Unknown application")?;
        self.paint_windows(&mut surface, writer, application, selected[1])?;
        Ok(surface)
    }

    fn width(&self) -> f64 {
        f64::from(self.bounds.width()) / self.unit
    }

    fn paint_chips(
        &mut self,
        surface: &mut CpuSurface,
        writer: &mut Writer,
        applications: &[Application],
        selected: usize,
    ) -> Result<()> {
        let [hover, _, menu, _] = verano::current().tones();
        for (place, index) in shown(applications.len(), selected, self.chips).enumerate() {
            let x = PADDING + place as f64 * (CHIP[0] + CHIP_GAP);
            let chip = self.area([x, PADDING], CHIP)?;
            let accent = verano::current().highlight();
            if index == selected {
                let (edge, radius) = (self.round(2.), self.round(BUTTON_RADIUS));
                card(surface, chip, None, hover, accent, edge, radius)?;
            }
            let top = PADDING + (CHIP[1] - CHIP_ICON) / 2.;
            let icon = self.area([x + 12., top], [CHIP_ICON; 2])?;
            picture(surface, icon, applications[index].icon.surface())?;
            let count = self.area([x + 12. + CHIP_ICON, PADDING], [32., CHIP[1]])?;
            let text = applications[index].windows.len().to_string();
            let style = (TITLE_SIZE * self.unit, false, true, mix(INK, menu, FADED));
            writer.write(surface, count, &text, style)?;
            self.hits.push((chip, Target::Application(index)));
        }
        Ok(())
    }

    fn paint_windows(
        &mut self,
        surface: &mut CpuSurface,
        writer: &mut Writer,
        application: &Application,
        selected: usize,
    ) -> Result<()> {
        let tones = verano::current().tones();
        let count = application.windows.len();
        let shown = self.visible(count, selected);
        let top = PADDING + CHIP[1] + GAP;
        for (place, index) in shown.clone().enumerate() {
            let corner = [PADDING + place as f64 * (tile()[0] + GAP), top];
            let window = &application.windows[index];
            let area = self.area(corner, tile())?;
            if index == selected {
                let (edge, radius) = (self.round(3.), self.round(TILE_RADIUS));
                let accent = verano::current().highlight();
                card(surface, area, None, tones[0], accent, edge, radius)?;
            }
            let below = if index == selected {
                tones[0]
            } else {
                tones[2]
            };
            let within = [corner[0] + TILE_PADDING, top + TILE_PADDING];
            self.paint_window(surface, application, window, within, below)?;
            if index == selected {
                self.paint_badge(surface, within)?;
            }
            self.paint_caption(surface, writer, application, window, within, below)?;
            self.hits.push((area, Target::Window(index)));
        }
        // Windows that did not fit wait beyond an arrow at that side.
        let middle = top + TILE_PADDING + (PICTURE[1] - PADDING) / 2.;
        for (more, x, kind) in [
            (shown.start > 0, 0., Symbol::Back),
            (shown.end < count, self.width() - PADDING, Symbol::Forward),
        ] {
            if more {
                let arrow = self.area([x + 4., middle], [PADDING - 8.; 2])?;
                picture(surface, arrow, &symbol(kind, arrow.width())?)?;
            }
        }
        Ok(())
    }

    fn paint_window(
        &self,
        surface: &mut CpuSurface,
        application: &Application,
        window: &Window,
        corner: [f64; 2],
        below: Color,
    ) -> Result<()> {
        let area = self.area(corner, PICTURE)?;
        let (stroke, radius) = (self.round(1.).max(1.), self.round(PICTURE_RADIUS));
        let Some(image) = &window.picture else {
            card(surface, area, None, BUTTON, BUTTON_EDGE, stroke, radius)?;
            let middle: [f64; 2] =
                std::array::from_fn(|axis| corner[axis] + (PICTURE[axis] - EMPTY_ICON) / 2.);
            let icon = self.area(middle, [EMPTY_ICON; 2])?;
            return picture(surface, icon, application.icon.surface());
        };
        let size = image.dimensions();
        let place = centred(area, size)?;
        card(
            surface,
            place,
            Some(image),
            below,
            BUTTON_EDGE,
            stroke,
            radius,
        )?;
        if window.minimized {
            let veil = (FADED * 255.) as u8;
            surface.composite_rect(place, Color::new(below.red, below.green, below.blue, veil));
        }
        Ok(())
    }

    fn paint_badge(&self, surface: &mut CpuSurface, corner: [f64; 2]) -> Result<()> {
        let place = [corner[0] + PICTURE[0] - BADGE - 6., corner[1] + 6.];
        let area = self.area(place, [BADGE; 2])?;
        let accent = verano::current().highlight();
        let radius = self.round(BADGE / 2.);
        card(surface, area, None, accent, accent, 0., radius)?;
        picture(surface, area, &symbol(Symbol::Check, area.width())?)
    }

    fn paint_caption(
        &self,
        surface: &mut CpuSurface,
        writer: &mut Writer,
        application: &Application,
        window: &Window,
        corner: [f64; 2],
        below: Color,
    ) -> Result<()> {
        let top = corner[1] + PICTURE[1] + TILE_PADDING;
        let icon = [corner[0], top + (CAPTION - TILE_PADDING - CHIP_ICON) / 2.];
        let icon = self.area(icon, [CHIP_ICON; 2])?;
        picture(surface, icon, application.icon.surface())?;
        let left = corner[0] + CHIP_ICON + 10.;
        let line = [PICTURE[0] - CHIP_ICON - 10., (CAPTION - TILE_PADDING) / 2.];
        let name = self.area([left, top], line)?;
        let style = (NAME_SIZE * self.unit, true, false, INK);
        writer.write(surface, name, &application.name, style)?;
        let title = self.area([left, top + line[1]], line)?;
        let style = (TITLE_SIZE * self.unit, false, false, mix(INK, below, FADED));
        writer.write(surface, title, &window.title, style)
    }
}

/// The size of a preview with its frame and its caption.
const fn tile() -> [f64; 2] {
    [
        PICTURE[0] + 2. * TILE_PADDING,
        PICTURE[1] + 2. * TILE_PADDING + CAPTION,
    ]
}

fn centred(area: PixelRect, size: PixelDimensions) -> Result<PixelRect> {
    Ok(PixelRect::new(
        area.x() + (i64::from(area.width()) - i64::from(size.width())) / 2,
        area.y() + (i64::from(area.height()) - i64::from(size.height())) / 2,
        size.width(),
        size.height(),
    )?)
}

/// Draws a picture in the middle of an area that it does not exceed.
fn picture(surface: &mut CpuSurface, area: PixelRect, image: &CpuSurface) -> Result<()> {
    let most = [area.width(), area.height()];
    let image = reduced(image, image.dimensions().bounds(), most)?;
    let place = centred(area, image.dimensions())?;
    surface.blit(&image, image.dimensions().bounds(), place.x(), place.y())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn writer() -> Writer {
        let fonts = crate::system_fonts::default_font_map();
        Writer::new(fonts, TextFontDescription::default())
    }

    fn applications(counts: &[usize]) -> Vec<Application> {
        let icon = symbol(Symbol::Tasks, 64).unwrap();
        let icon = Arc::new(ImagePixels::new(icon, crate::RgbProfile::Srgb));
        let window = || Window {
            title: "A window with a title that is much too long for the place it has".into(),
            minimized: false,
            picture: None,
        };
        let application = |count: &usize| Application {
            name: "Application".into(),
            icon: icon.clone(),
            windows: (0..*count).map(|_| window()).collect(),
        };
        counts.iter().map(application).collect()
    }

    #[test]
    fn every_part_answers_to_the_pointer_at_every_size() {
        let mut writer = writer();
        for (area, scale) in [([3840, 2160], 2.), ([1280, 720], 1.5), ([640, 400], 1.)] {
            let counts = [1, 7, 2];
            let mut card = Card::new(area, scale, &counts, true).unwrap();
            let applications = applications(&counts);
            let painted = card.paint(&mut writer, &applications, [1, 6]).unwrap();
            assert_eq!(painted.dimensions(), card.size());
            assert!(card.size().width() <= area[0] + 1 && card.size().height() <= area[1] + 1);
            assert_eq!(painted.pixel(0, 0).unwrap().alpha, 0);
            assert_eq!(card.target(0, 0), None);
            let inside = card.bounds();
            assert_eq!(
                card.target(inside.x() + 1, inside.y() + 1),
                Some(Target::Card)
            );
            let targets: Vec<_> = card.hits.iter().map(|(_, target)| *target).collect();
            for wanted in [
                Target::Application(0),
                Target::Application(2),
                Target::Window(6),
            ] {
                assert!(targets.contains(&wanted), "{wanted:?} at {area:?}");
            }
            assert!(!targets.contains(&Target::Window(0)));
            for (area, target) in card.hits.clone() {
                let [x, y] = [area.width(), area.height()].map(|side| i64::from(side) / 2);
                assert_eq!(card.target(area.x() + x, area.y() + y), Some(target));
                assert_eq!(area.intersection(inside), Some(area));
            }
        }
    }

    #[test]
    fn a_reduced_picture_keeps_its_shape_and_averages_its_pixels() {
        let size = PixelDimensions::new(90, 60).unwrap();
        let mut source = CpuSurface::new(size, Color::BLACK).unwrap();
        for y in 0..60 {
            for x in (0..90).step_by(2) {
                source.set_pixel(x, y, Color::WHITE).unwrap();
            }
        }
        let small = reduced(&source, size.bounds(), [30, 30]).unwrap();
        assert_eq!(small.dimensions(), PixelDimensions::new(30, 20).unwrap());
        assert!((60..200).contains(&small.pixel(10, 10).unwrap().red));
        let part = PixelRect::new(10, 10, 20, 20).unwrap();
        let same = reduced(&source, part, [100, 100]).unwrap();
        assert_eq!(same.dimensions(), PixelDimensions::new(20, 20).unwrap());
        assert_eq!(same.pixel(0, 0), source.pixel(10, 10));
    }

    #[test]
    fn long_titles_end_with_an_ellipsis() {
        let writer = writer();
        let text = "A very long title ".repeat(20);
        let line = writer.fitted(&text, 14., false, 200.).unwrap();
        assert!(line.width() <= 200. && line.width() > 150.);
    }
}
