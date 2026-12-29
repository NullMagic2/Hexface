//! Module: hexface.mixer.strip
//! Purpose: Show one volume as a column of icon, name, slider, level meter and percentage.
//! Created: 2026-12-22
//! Architecture: A column stays while its program plays, so that a drag survives every change.
//! It takes values from the state of the client, but leaves a slider alone that the user just
//! moved. The meter falls slowly from a peak and is drawn on the glass of the popup.
use super::{popup::Popup, *};
use crate::session_host::{
    settings_access,
    window_kit::{class, set_class, set_tooltip},
};
use hex_toolkit::{
    Fixed, Scale,
    color::{ProfiledColor, RgbProfile},
    drawing_area::{
        DrawingArea, DrawingAreaCanvas, DrawingAreaDrawControl, DrawingAreaWindowPolicy,
    },
    geometry::PixelDimensions,
    panel_navigation::{artwork, verano},
    text_layout::TextEllipsizeMode,
    vector_path::PathFillRule,
    widget_layout::{WidgetAlignment, WidgetLayoutAxis},
};
use indicator::images::{INK, outline};
use std::time::{Duration, Instant};

pub const WIDTH: i32 = 100;
const SLIDER_HEIGHT: i32 = 180;
const ICON: u32 = 32;
const ICON_BUTTON: i32 = 50;
const BADGE: u32 = 22;
const FADED: f64 = 0.45;

/// A slider that the user moved ignores the server for this long.
const SETTLE: Duration = Duration::from_millis(600);
/// A program that was silent for longer is idle.
const SILENT_AFTER: Duration = Duration::from_secs(2);
/// Peaks older than this no longer count.
const LEVEL_AGE: Duration = Duration::from_millis(250);
const AUDIBLE: f32 = 0.0005;
/// The quietest level that the meter shows, in decibels.
const METER_FLOOR: f64 = 60.;
/// How far the meter falls in one step of the popup.
const METER_FALL: f32 = 0.035;

const METER_WIDTH: i32 = 9;
const METER_BAR: f64 = 3.;
const METER_PLACES: [f64; 2] = [0., 6.];
const METER_TRACK: f64 = 0.14;

const CONE: &str = r#"<rect x="5.500" y="2.500" width="13" height="19" rx="3"/><circle cx="12" cy="14.500" r="3.400"/><path stroke-width="2.600" d="M12 7h.01"/>"#;
const HEADPHONES: &str = r#"<path d="M4 15.500V12a8 8 0 0 1 16 0v3.500"/><rect x="3.500" y="13.500" width="4" height="6.500" rx="1.800"/><rect x="16.500" y="13.500" width="4" height="6.500" rx="1.800"/>"#;
const NOTE: &str = r#"<path d="M9 17.500V5.500l10-2v12"/><circle cx="6.500" cy="17.500" r="2.500"/><circle cx="16.500" cy="15.500" r="2.500"/>"#;

pub struct Column {
    pub target: Target,
    pub root: WidgetBox,
    pub button: Button,
    pub slider: Scale,
    name: Label,
    state: Label,
    percent: Label,
    meter: DrawingArea,
    level: Rc<Cell<[f32; 2]>>,
    heard: Cell<Option<Instant>>,
    /// When the user last moved the slider.
    moved: Rc<Cell<Option<Instant>>>,
    /// The slider follows the server, not the user.
    following: Rc<Cell<bool>>,
    shown: RefCell<Option<Strip>>,
}

fn caption(style: &str) -> Result<Label> {
    let label = Label::new("");
    label.set_ellipsize(TextEllipsizeMode::End)?;
    // The width of the column decides, not the text.
    label.set_max_width_chars(1);
    class(&label.widget(), style)?;
    Ok(label)
}

/// How far a peak fills the meter. Loudness follows decibels. The logarithm for 32 bits would
/// need a newer system library than the package supports.
fn filled(peak: f32) -> f32 {
    let peak = f64::from(peak.max(f32::MIN_POSITIVE));
    ((20. * peak.log10() + METER_FLOOR) / METER_FLOOR).clamp(0., 1.) as f32
}

fn draw_meter(canvas: &mut DrawingAreaCanvas, height: f64, level: [f32; 2]) -> Result<()> {
    let accent = verano::current().highlight();
    let accent = [accent.red, accent.green, accent.blue].map(|part| f64::from(part) / 255.);
    let ink = [23., 36., 60.].map(|part| part / 255.);
    let mut bar = |left: f64, top: f64, color, alpha| -> Result<()> {
        let bounds = [left, top, left + METER_BAR, height];
        let path = window_kit::rounded(bounds, METER_BAR / 2.)?;
        let color = ProfiledColor::new(color, alpha, RgbProfile::Srgb)?;
        canvas.fill_path(path, color, PathFillRule::NonZero)?;
        Ok(())
    };
    for (left, level) in METER_PLACES.into_iter().zip(level) {
        bar(left, 0., ink, METER_TRACK)?;
        let length = f64::from(level) * height;
        if length >= METER_BAR {
            bar(left, height - length, accent, 1.)?;
        }
    }
    Ok(())
}

impl Column {
    pub fn new(popup: &Weak<Popup>, target: Target) -> Result<Self> {
        let root = WidgetBox::new(BoxOrientation::Vertical, 0);
        let widget = root.widget();
        widget.set_size_request(WIDTH, -1);

        let button = Button::new("");
        let face = button.widget();
        class(&face, "mixer-icon")?;
        face.set_focus_on_click(false)?;
        face.set_alignment(WidgetLayoutAxis::Horizontal, WidgetAlignment::Center);
        root.pack_start(OwnedWidget::new(button.clone()), false, false, 0)?;
        let [name, state] = [caption("mixer-name")?, caption("mixer-state")?];
        name.widget().set_margin_top(8);
        root.pack_start(OwnedWidget::new(name.clone()), false, true, 0)?;
        root.pack_start(OwnedWidget::new(state.clone()), false, true, 0)?;

        let sound = WidgetBox::new(BoxOrientation::Horizontal, 8);
        let slider = Scale::vertical_with_range(0., f64::from(FULL), 1.)?;
        slider.set_increments(1., WHEEL_STEP)?;
        slider.set_inverted(true);
        slider.set_draw_value(false)?;
        slider.widget().set_size_request(-1, SLIDER_HEIGHT);
        let meter = DrawingArea::new();
        meter.set_window_policy(DrawingAreaWindowPolicy::ParentWindow)?;
        meter
            .widget()
            .set_size_request(METER_WIDTH, SLIDER_HEIGHT);
        let level: Rc<Cell<[f32; 2]>> = Default::default();
        let drawn = level.clone();
        meter.connect_draw(move |context, canvas| {
            let height = f64::from(context.local_bounds.height());
            if let Err(error) = draw_meter(canvas, height, drawn.get()) {
                eprintln!("Sound meter: {error}");
            }
            Ok(DrawingAreaDrawControl::Handled)
        });
        sound.pack_start(OwnedWidget::new(slider.clone()), false, false, 0)?;
        sound.pack_start(OwnedWidget::new(meter.clone()), false, false, 0)?;
        let side = sound.widget();
        side.set_alignment(WidgetLayoutAxis::Horizontal, WidgetAlignment::Center);
        side.set_margin_top(18);
        side.set_margin_bottom(12);
        root.pack_start(OwnedWidget::new(sound), false, false, 0)?;
        let percent = caption("mixer-percent")?;
        root.pack_start(OwnedWidget::new(percent.clone()), false, true, 0)?;

        let this = Self {
            target,
            root,
            button,
            slider,
            name,
            state,
            percent,
            meter,
            level,
            heard: Cell::new(None),
            moved: Default::default(),
            following: Default::default(),
            shown: Default::default(),
        };
        this.connect(popup)?;
        Ok(this)
    }

    fn connect(&self, popup: &Weak<Popup>) -> Result<()> {
        let (weak, target) = (popup.clone(), self.target.clone());
        self.button.connect_clicked(move |_| {
            if let Some(popup) = weak.upgrade() {
                popup.toggle(&target);
            }
        })?;
        let (weak, target) = (popup.clone(), self.target.clone());
        let (moved, following) = (self.moved.clone(), self.following.clone());
        let percent = self.percent.clone();
        self.slider.connect_value_changed(move |value| {
            if following.get() {
                return;
            }
            moved.set(Some(Instant::now()));
            let value = value.round() as u32;
            let _ = percent.set_text(format!("{value}%"));
            if let Some(popup) = weak.upgrade() {
                popup.send(Command::Volume(target.clone(), value));
            }
        });
        Ok(())
    }

    /// The name and picture of the program, from its desktop entry if there is one.
    fn look(&self, app: &App, strip: &Strip) -> Result<(String, Image)> {
        let words = text();
        let symbol = |shape| outline(shape, INK, ICON);
        let mut icons = app.application_icons.borrow_mut();
        match strip.target {
            Target::Output => {
                let shape = if strip.headphones { HEADPHONES } else { CONE };
                Ok((strip.name.clone(), symbol(shape)?))
            }
            Target::System => {
                let start = artwork::Symbol::Start(verano::StartState::Idle);
                let density = ICON * window_kit::ICON_DENSITY;
                let pixels = ImagePixels::new(artwork::symbol(start, density)?, RgbProfile::Srgb);
                let size = PixelDimensions::new(ICON, ICON)?;
                let image = Image::new_from_scaled_pixels(Arc::new(pixels), size)?;
                Ok((words.system.to_owned(), image))
            }
            Target::Application(_) => {
                let edge = ICON * window_kit::ICON_DENSITY;
                let mut classes = strip.classes.iter();
                let found = classes.find_map(|class| icons.installed(class, edge));
                let Some(found) = found else {
                    return Ok((strip.name.clone(), symbol(NOTE)?));
                };
                let size = PixelDimensions::new(ICON, ICON)?;
                let image = Image::new_from_scaled_pixels(found.icon, size)?;
                Ok((found.name.unwrap_or(strip.name.clone()), image))
            }
        }
    }

    pub fn update(
        &self,
        app: &App,
        strip: &Strip,
        level: Option<&([f32; 2], Instant)>,
    ) -> Result<()> {
        let fresh = level.filter(|(_, at)| at.elapsed() < LEVEL_AGE);
        let peaks = fresh.map(|(level, _)| *level).unwrap_or_default();
        if peaks.iter().any(|peak| *peak > AUDIBLE) {
            self.heard.set(Some(Instant::now()));
        }
        let heights = peaks.map(|peak| if strip.muted { 0. } else { filled(peak) });
        let old = self.level.get();
        let level = [0, 1].map(|side| heights[side].max(old[side] - METER_FALL));
        if self.level.replace(level) != level {
            self.meter.widget().queue_draw()?;
        }

        let words = text();
        let playing = self
            .heard
            .get()
            .is_some_and(|at| at.elapsed() < SILENT_AFTER);
        let state = match strip.target {
            _ if strip.muted => words.muted,
            Target::Output => words.output,
            _ if playing => words.playing,
            _ => words.idle,
        };
        if &*self.state.text() != state {
            self.state.set_text(state)?;
        }
        let moving = self.moved.get().is_some_and(|at| at.elapsed() < SETTLE);
        if moving || self.shown.borrow().as_ref() == Some(strip) {
            return Ok(());
        }
        self.show(app, strip)?;
        self.shown.replace(Some(strip.clone()));
        Ok(())
    }

    fn show(&self, app: &App, strip: &Strip) -> Result<()> {
        let shown = self.shown.borrow();
        if shown.as_ref().is_none_or(|old| old.percent != strip.percent) {
            self.following.set(true);
            let result = self.slider.set_value(f64::from(strip.percent.min(FULL)));
            self.following.set(false);
            result?;
            self.percent.set_text(format!("{}%", strip.percent))?;
        }
        let same = |old: &Strip| {
            old.muted == strip.muted && old.name == strip.name && old.classes == strip.classes
        };
        if shown.as_ref().is_some_and(same) {
            return Ok(());
        }

        let (name, image) = self.look(app, strip)?;
        self.name.set_text(&name)?;
        let full = if strip.detail.is_empty() {
            &name
        } else {
            &strip.detail
        };
        set_tooltip(self.name.widget(), Some(full))?;
        let words = text();
        settings_access::name(&self.slider.widget(), &format!("{} · {name}", words.volume))?;
        let action = if strip.muted {
            words.unmute
        } else {
            words.mute
        };
        let action = format!("{action} · {name}");
        let button = self.button.widget();
        settings_access::name(&button, &action)?;
        set_tooltip(&button, Some(&action))?;
        for widget in [&button, &self.root.widget()] {
            set_class(widget, "mixer-muted", strip.muted)?;
        }
        self.paint(strip.muted, &image)
    }

    fn paint(&self, muted: bool, image: &Image) -> Result<()> {
        // Both pictures share the window of the popup, whose glass shows through them.
        let icon = Fixed::new();
        icon.widget().set_size_request(ICON_BUTTON, ICON_BUTTON);
        let place = (ICON_BUTTON - ICON as i32) / 2;
        icon.put(&OwnedWidget::new(image.clone()), place, place)?;
        image.widget().set_opacity(if muted { FADED } else { 1. });
        if muted {
            let mark = format!(
                r##"<circle cx="12" cy="12" r="11" fill="#ffffff" stroke="#c9cede" stroke-width="1"/><g transform="translate(3.800 3.600) scale(0.700)">{SPEAKER}{SILENCE}</g>"##
            );
            let badge = outline(&mark, INK, BADGE)?;
            let place = ICON_BUTTON - BADGE as i32;
            icon.put(&OwnedWidget::new(badge), place, place)?;
        }
        icon.widget().show_all()?;
        if let Some(old) = self.button.set_child(Some(&OwnedWidget::new(icon)))? {
            old.widget_state().destroy();
        }
        Ok(())
    }
}
