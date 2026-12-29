//! Module: hexface.snappy.overlay
//! Purpose: Show the frozen screen and let the user choose what to capture, and how.
//! Created: 2026-12-22
//! Architecture: One fullscreen window for X11 and Wayland, painted in one layer: the picture,
//! a drawing area that dims it and shows the selection, and the bar. The window only reports a
//! choice; the studio acts on it.
use super::{
    i18n::tr,
    monitor::Shot,
    preferences::{Preferences, Remembered},
    selection::{Drag, View, around, handles},
    studio::{BUS_NAME, NAME, Studio},
};
use crate::{
    capture::{Area, Picture},
    session_host::window_kit::{class, column, icon, margins, note, pack, rounded},
};
use hextk::{
    Button, EventControllerKey, Fixed, Image, Label, OwnedWidget, RadioButton, ToggleButton,
    Window,
    box_layout::BoxOrientation,
    color::{ProfiledColor, RgbProfile},
    drawing_area::{
        DrawingArea, DrawingAreaCanvas, DrawingAreaDrawControl, DrawingAreaWindowPolicy,
    },
    fixed::FixedChildId,
    geometry::PixelDimensions,
    gesture::GestureDrag,
    image::ImagePixels,
    surface::{CpuSurface, RgbaPixel},
    vector_path::PathFillRule,
    vector_render::VectorClipRect,
    widget_box::WidgetBox,
};
use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
    sync::Arc,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const SHADE: f64 = 0.45;
const LINE: f64 = 2.;
const HANDLE: f64 = 5.;
const BAR_RADIUS: f64 = 14.;
const BAR_COLOR: [f64; 3] = [0.98, 0.98, 0.984];
const BAR_EDGE: [f64; 3] = [0.79, 0.784, 0.804];
/// Distance from an edge that still takes hold of it, on the window.
const NEAR: f64 = 10.;
const BAR_MARGIN: i32 = 36;
const BAR_PADDING: i16 = 10;
const ICON: u32 = 18;
const ESCAPE: u32 = 0xff1b;
const ENTER: [u32; 2] = [0xff0d, 0xff8d];

pub const STYLE: &str = r#"
.snappy-cover { background-color: transparent; }
.snappy-group button { border-radius: 0; padding: 6px 16px; }
.snappy-group button:first-child { border-radius: 7px 0 0 7px; }
.snappy-group button:last-child { border-radius: 0 7px 7px 0; border-left-width: 0; }
.snappy-group button:checked { background-color: @accent; border-color: @accent; }
.snappy-group button:checked label { color: #ffffff; }
.snappy-tool { padding: 7px; }
.snappy-tool:checked { background-color: @active; border-color: @accent; }
.snappy-size { font-weight: bold; }
"#;

const SOUND: &str = r##"<svg viewBox="0 0 18 18" fill="none" stroke="#2b2932" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 6.7v4.6h2.7L9 14.5v-11L5.200 6.700zM11.700 6.300a4 4 0 0 1 0 5.400M13.900 4.200a7 7 0 0 1 0 9.600"/></svg>"##;
const SILENT: &str = r##"<svg viewBox="0 0 18 18" fill="none" stroke="#8b8892" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.500 6.700v4.600h2.700L9 14.500v-11L5.200 6.700zM12 7l4 4M16 7l-4 4"/></svg>"##;
const POINTER: &str = r##"<svg viewBox="0 0 18 18" fill="none" stroke="#2b2932" stroke-width="1.500" stroke-linejoin="round"><path d="M4 2v12l3.200-2.700 2 4.200 2.200-1-2-4.200h4.100z"/></svg>"##;
const GEAR: &str = r##"<svg viewBox="0 0 18 18" fill="none" stroke="#2b2932" stroke-width="1.500" stroke-linecap="round"><circle cx="9" cy="9" r="2.400"/><circle cx="9" cy="9" r="5.200"/><path d="M9 1.500v2.300M9 14.200v2.300M1.500 9h2.300M14.200 9h2.300M3.700 3.700l1.600 1.600M12.700 12.700l1.600 1.600M14.300 3.700l-1.600 1.600M5.300 12.700l-1.600 1.600"/></svg>"##;
const CROSS: &str = r##"<svg viewBox="0 0 18 18" fill="none" stroke="#2b2932" stroke-width="1.600" stroke-linecap="round"><path d="M4.500 4.500l9 9M13.500 4.500l-9 9"/></svg>"##;

/// What the user asked for.
pub enum Choice {
    Cancel,
    Settings,
    Picture(Area),
    Video(Area),
}

fn pixels(picture: &Picture) -> Result<Arc<ImagePixels>> {
    let size = PixelDimensions::new(picture.width, picture.height)?;
    let mut surface = CpuSurface::new(size, RgbaPixel::default())?;
    let row = picture.width as usize * 4;
    for (y, line) in picture.rgba.chunks_exact(row).enumerate() {
        for (x, p) in line.chunks_exact(4).enumerate() {
            let [red, green, blue, alpha] = [p[0], p[1], p[2], p[3]];
            let pixel = RgbaPixel {
                red,
                green,
                blue,
                alpha,
            };
            surface.set_pixel(x as u32, y as u32, pixel)?;
        }
    }
    Ok(Arc::new(ImagePixels::new(surface, RgbProfile::Srgb)))
}

pub(super) fn image(picture: &Picture, [width, height]: [i32; 2]) -> Result<Image> {
    let size = PixelDimensions::new(width.max(1) as u32, height.max(1) as u32)?;
    Ok(Image::new_from_scaled_pixels(pixels(picture)?, size)?)
}

struct Bar {
    root: WidgetBox,
    video: RadioButton,
    part: RadioButton,
    whole: RadioButton,
    size: Label,
    sound: ToggleButton,
    pointer: ToggleButton,
    settings: Button,
    cancel: Button,
    accept: Button,
    hint: Label,
}

/// Two joined buttons of which one is always on.
fn pair(names: [&str; 2], second: bool) -> Result<(WidgetBox, [RadioButton; 2])> {
    let group = WidgetBox::new(BoxOrientation::Horizontal, 0);
    class(&group.widget(), "snappy-group")?;
    let first = RadioButton::new(tr(names[0]));
    let other = RadioButton::new_from(tr(names[1]), &first)?;
    for button in [&first, &other] {
        button.set_draw_indicator(false)?;
        group.pack_start(OwnedWidget::new(button.clone()), false, false, 0)?;
    }
    if second {
        other.set_active(true)?;
    }
    Ok((group, [first, other]))
}

impl Bar {
    fn new(preferences: &Preferences, video: bool, only_picture: bool) -> Result<Self> {
        let line = WidgetBox::new(BoxOrientation::Horizontal, 10);
        let add = |widget: OwnedWidget| line.pack_start(widget, false, false, 0);
        let (kinds, [_, movie]) = pair(["Screenshot", "Video"], video)?;
        let (parts, [part, whole]) = pair(["Selection", "Screen"], !preferences.select)?;
        let tool = |drawing: &str, name: &str| -> Result<Button> {
            let button = Button::new("");
            button.set_image(Some(&icon(drawing, ICON)?))?;
            button.set_always_show_image(true)?;
            name_tool(&button.widget(), name, name)?;
            Ok(button)
        };
        let toggle = |on: bool| -> Result<ToggleButton> {
            let button = ToggleButton::new("");
            button.set_active(on)?;
            button.button().set_always_show_image(true)?;
            class(&button.widget(), "snappy-tool")?;
            Ok(button)
        };
        let bar = Self {
            root: column(0),
            video: movie,
            part,
            whole,
            size: Label::new(""),
            sound: toggle(preferences.sound)?,
            pointer: toggle(preferences.pointer)?,
            settings: tool(GEAR, tr("Settings"))?,
            cancel: tool(CROSS, tr("Cancel"))?,
            accept: Button::new(""),
            hint: note(tr("Print Screen stops the recording."))?,
        };
        bar.pointer
            .button()
            .set_image(Some(&icon(POINTER, ICON)?))?;
        class(&bar.size.widget(), "snappy-size")?;
        class(&bar.accept.widget(), "suggested-action")?;
        add(OwnedWidget::new(bar.cancel.clone()))?;
        add(OwnedWidget::new(kinds.clone()))?;
        add(OwnedWidget::new(parts))?;
        add(OwnedWidget::new(bar.size.clone()))?;
        add(OwnedWidget::new(bar.sound.clone()))?;
        add(OwnedWidget::new(bar.pointer.clone()))?;
        add(OwnedWidget::new(bar.settings.clone()))?;
        add(OwnedWidget::new(bar.accept.clone()))?;
        for widget in [&bar.size.widget(), bar.sound.widget(), &bar.hint.widget()] {
            widget.set_no_show_all(true)?;
        }
        if only_picture {
            for widget in [&kinds.widget(), &bar.settings.widget()] {
                widget.set_no_show_all(true)?;
                widget.set_visible(false)?;
            }
        }
        bar.hint.set_xalign(0.5);
        let content = column(6);
        content.widget().set_margins(margins([BAR_PADDING; 4]));
        pack(&content, line)?;
        pack(&content, bar.hint.clone())?;
        bar.root
            .pack_start(OwnedWidget::new(content), true, true, 0)?;
        Ok(bar)
    }

    /// Shows what fits the current choice; the sound only matters for a video.
    fn refresh(&self, area: Option<Area>) -> Result<()> {
        let video = self.video.is_active();
        let part = self.part.is_active();
        self.accept
            .set_label(tr(if video { "Record" } else { "Capture" }))?;
        self.accept
            .widget()
            .set_sensitive(!part || area.is_some())?;
        let text = match area.filter(|_| part) {
            Some(area) => format!("{} × {}", area.width, area.height),
            None => String::new(),
        };
        self.size.set_text(&text)?;
        self.size.widget().set_visible(!text.is_empty())?;
        self.hint.widget().set_visible(video)?;
        self.sound.widget().set_visible(video)?;
        let on = self.sound.is_active();
        let drawing = if on { SOUND } else { SILENT };
        self.sound.button().set_image(Some(&icon(drawing, ICON)?))?;
        let about = if on {
            "Desktop sound: On (video)"
        } else {
            "Desktop sound: Off (video)"
        };
        name_tool(&self.sound.widget(), tr("Desktop sound"), tr(about))?;
        let about = if self.pointer.is_active() {
            "Include pointer in captures: On"
        } else {
            "Include pointer in captures: Off"
        };
        name_tool(&self.pointer.widget(), tr("Mouse pointer"), tr(about))
    }
}

fn name_tool(widget: &hextk::widget::WidgetState, name: &str, about: &str) -> Result<()> {
    class(widget, "snappy-tool")?;
    widget.get_accessible()?.set_name(Some(name));
    Ok(widget.set_tooltip_text(Some(about))?)
}

/// What a pointer movement moves, from the position where it began.
#[derive(Clone, Copy)]
enum Held {
    Area(Drag),
    /// The bar, with its position when the movement began.
    Bar([i32; 2]),
}

pub struct Selector {
    pub window: Window,
    shot: Rc<Shot>,
    layers: Fixed,
    /// The lowest layer, which holds the pictures.
    back: Fixed,
    bar: Bar,
    bar_id: Cell<Option<FixedChildId>>,
    /// Where the user dragged the bar.
    bar_place: Cell<Option<[i32; 2]>>,
    canvas: DrawingArea,
    /// The size of the monitor as widgets measure it.
    logical: [i32; 2],
    /// Without and with the pointer. Each one is made when it is first shown.
    pictures: [OnceCell<Image>; 2],
    area: Cell<Option<Area>>,
    remembered: Option<Area>,
    drag: Cell<Option<(Held, [f64; 2])>>,
    done: RefCell<Option<Box<dyn FnOnce(&Selector, Choice)>>>,
}

impl Selector {
    /// Opens over the monitor of the shot. The callback runs once, after the window is hidden.
    pub fn open(
        studio: &Rc<Studio>,
        shot: Rc<Shot>,
        logical: [i32; 2],
        video: bool,
        done: impl FnOnce(&Self, Choice) + 'static,
    ) -> Result<Rc<Self>> {
        let window = studio.host.window(NAME, BUS_NAME, STYLE)?;
        window.set_title(Some("Snappy"))?;
        window.request_decorated(false)?;
        class(&window.widget(), "snappy-cover")?;
        let preferences = studio.preferences.borrow().clone();
        let size = shot.size();
        let remembered = preferences.selection.and_then(|saved| saved.restore(size));
        let selector = Rc::new(Self {
            bar: Bar::new(&preferences, video, studio.only_picture())?,
            layers: Fixed::new(),
            back: Fixed::new(),
            bar_id: Cell::new(None),
            bar_place: Cell::new(None),
            canvas: DrawingArea::new(),
            pictures: Default::default(),
            area: Cell::new(remembered.filter(|_| preferences.select)),
            remembered,
            drag: Cell::new(None),
            done: RefCell::new(Some(Box::new(done))),
            window: window.clone(),
            logical,
            shot,
        });
        let back = OwnedWidget::new(selector.back.clone());
        selector.layers.put(&back, 0, 0)?;
        let canvas = &selector.canvas;
        canvas.set_window_policy(DrawingAreaWindowPolicy::ParentWindow)?;
        canvas.widget().set_size_request(logical[0], logical[1]);
        selector
            .layers
            .put(&OwnedWidget::new(canvas.clone()), 0, 0)?;
        let bar = OwnedWidget::new(selector.bar.root.clone());
        selector.bar_id.set(Some(selector.layers.put(&bar, 0, 0)?));
        for widget in [canvas.widget(), selector.bar.root.widget()] {
            widget.set_no_show_all(true)?;
        }
        selector.show_picture()?;
        window.set_child(Some(&OwnedWidget::new(selector.layers.clone())))?;
        // Shown before the window is laid out, so that its first picture already holds them.
        selector.layers.widget().show_all()?;
        window.set_default_size(logical[0], logical[1]);
        selector.connect(studio)?;
        // The bar has its real size only once the window gives it its style. It cannot move
        // while that layout is still running.
        let (weak, owner) = (Rc::downgrade(&selector), Rc::downgrade(studio));
        let last = Cell::new([0; 2]);
        selector
            .bar
            .root
            .widget()
            .connect_size_allocate(move |space| {
                let size = [space.width, space.height];
                if last.replace(size) == size {
                    return;
                }
                let weak = weak.clone();
                if let Some(studio) = owner.upgrade() {
                    studio.later(0, move |_| {
                        if let Some(selector) = weak.upgrade() {
                            selector.report(selector.place_bar());
                        }
                    });
                }
            })?;
        Ok(selector)
    }

    /// Adds the selection and the bar once the window covers the monitor. Until then it only
    /// has the picture, since a window is drawn several times while it opens, and the selection
    /// takes the longest.
    pub fn fill(&self) -> Result<()> {
        for widget in [self.canvas.widget(), self.bar.root.widget()] {
            widget.set_no_show_all(false)?;
            widget.show_all()?;
        }
        self.refresh()
    }

    fn connect(self: &Rc<Self>, studio: &Rc<Studio>) -> Result<()> {
        // Weak references: the widgets must not keep the window's own state alive.
        let on = |act: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(self);
            move || {
                if let Some(selector) = weak.upgrade() {
                    act(&selector);
                }
            }
        };
        let act = on(|s| s.finish(Choice::Cancel));
        self.bar.cancel.connect_clicked(move |_| act())?;
        let act = on(|s| s.finish(Choice::Settings));
        self.bar.settings.connect_clicked(move |_| act())?;
        let act = on(Self::accept);
        self.bar.accept.connect_clicked(move |_| act())?;
        let refresh = |s: &Rc<Self>| s.report(s.refresh());
        for button in [&self.bar.video, &self.bar.whole] {
            let act = on(refresh);
            button.connect_toggled(move |_| act())?;
        }
        for button in [&self.bar.sound, &self.bar.pointer] {
            let act = on(refresh);
            button.connect_toggled(move |_| act())?;
        }
        let act = on(|s| {
            // Only a click recalls the last area; a new drag starts without it.
            if s.area.get().is_none() && s.drag.get().is_none() {
                s.area.set(s.remembered);
            }
            s.report(s.refresh());
        });
        self.bar.part.button().connect_clicked(move |_| act())?;
        let keys = EventControllerKey::new(&self.window.widget())?;
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |key| {
            let Some(selector) = weak.upgrade() else {
                return false;
            };
            match key.keyval {
                ESCAPE => selector.finish(Choice::Cancel),
                code if ENTER.contains(&code) => selector.accept(),
                _ => return false,
            }
            true
        });
        self.connect_drag()?;
        let weak = Rc::downgrade(self);
        self.canvas.connect_draw(move |_, canvas| {
            if let Some(selector) = weak.upgrade() {
                selector.report(selector.draw(canvas));
            }
            Ok(DrawingAreaDrawControl::Handled)
        });
        studio.keep(OwnedWidget::new(self.window.clone()), Box::new(keys));
        Ok(())
    }

    fn connect_drag(self: &Rc<Self>) -> Result<()> {
        let gesture = GestureDrag::new(&self.window.widget())?;
        let weak = Rc::downgrade(self);
        gesture.connect_drag_begin(move |at| {
            let Some(selector) = weak.upgrade() else {
                return;
            };
            let view = selector.view();
            let start = [at.x, at.y];
            let bar = selector.bar.root.widget().allocation();
            let inside =
                |at: f64, start: i32, size: i32| (start..start + size).contains(&(at as i32));
            if inside(at.x, bar.x, bar.width) && inside(at.y, bar.y, bar.height) {
                return selector.drag.set(Some((Held::Bar([bar.x, bar.y]), start)));
            }
            let shown = selector
                .area
                .get()
                .filter(|_| selector.bar.part.is_active());
            let (drag, resizing) = Drag::start(shown, view.point(start), NEAR / view.scale);
            selector.drag.set(Some((Held::Area(drag), start)));
            if !resizing {
                selector.area.set(None);
            }
            selector.report(selector.bar.part.set_active(true).map_err(Into::into));
            // The whole screen stays reachable while an area is drawn.
            selector.report(selector.bar.root.widget().hide().map_err(Into::into));
            selector.report(selector.refresh());
        });
        let weak = Rc::downgrade(self);
        gesture.connect_drag_update(move |by| {
            if let Some(selector) = weak.upgrade() {
                selector.drag_to([by.x, by.y]);
            }
        });
        let weak = Rc::downgrade(self);
        gesture.connect_drag_end(move |by| {
            let Some(selector) = weak.upgrade() else {
                return;
            };
            selector.drag_to([by.x, by.y]);
            if let Some((Held::Bar(_), _)) = selector.drag.take() {
                return;
            }
            selector.report(selector.bar.root.widget().show().map_err(Into::into));
            selector.report(selector.refresh());
        });
        Ok(())
    }

    fn report(&self, result: Result<()>) {
        if let Err(error) = result {
            eprintln!("Snappy selection: {error}");
        }
    }

    fn view(&self) -> View {
        View::new(self.logical, self.shot.size())
    }

    /// The area that would be captured now.
    fn target(&self) -> Option<Area> {
        if self.bar.part.is_active() {
            return self.area.get();
        }
        let [width, height] = self.shot.size();
        Some(Area {
            x: 0,
            y: 0,
            width,
            height,
        })
    }

    fn drag_to(&self, by: [f64; 2]) {
        let drag = match self.drag.get() {
            Some((Held::Area(drag), start)) => (drag, start),
            Some((Held::Bar(from), _)) => {
                let place = [0, 1].map(|side| from[side] + by[side].round() as i32);
                self.bar_place.set(Some(place));
                return self.report(self.place_bar());
            }
            None => return,
        };
        let (drag, start) = drag;
        let at = self.view().point([start[0] + by[0], start[1] + by[1]]);
        let before = self.area.replace(drag.area(at, self.shot.size()));
        if before != self.area.get() {
            self.redraw([before, self.area.get()]);
        }
    }

    /// Repaints only what the old and the new area cover, with their lines and handles.
    fn redraw(&self, areas: [Option<Area>; 2]) {
        let view = self.view();
        let edge = HANDLE + LINE;
        let bounds = areas.into_iter().flatten().map(|area| view.bounds(area));
        let joined = bounds.reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        });
        if let Some([left, top, right, bottom]) = joined {
            let [x, y] = [left - edge, top - edge].map(|v| v.floor() as i32);
            let [right, bottom] = [right + edge, bottom + edge].map(|v| v.ceil() as i32);
            let space = self.canvas.widget();
            self.report(
                space
                    .queue_draw_area(x, y, right - x, bottom - y)
                    .map_err(Into::into),
            );
        }
    }

    fn refresh(&self) -> Result<()> {
        self.bar.refresh(self.area.get())?;
        self.show_picture()?;
        self.place_bar()?;
        self.canvas.queue_draw();
        Ok(())
    }

    /// Shows the picture that would be captured, below everything else.
    fn show_picture(&self) -> Result<()> {
        let pointer = self.bar.pointer.is_active();
        let [plain, pointed] = &self.pictures;
        let (shown, other, source) = if pointer {
            (pointed, plain, &self.shot.with_pointer)
        } else {
            (plain, pointed, &self.shot.picture)
        };
        if shown.get().is_none() {
            let picture = image(source, self.logical)?;
            picture.widget().set_no_show_all(true)?;
            self.back.put(&OwnedWidget::new(picture.clone()), 0, 0)?;
            let _ = shown.set(picture);
        }
        for (picture, on) in [(shown, true), (other, false)] {
            if let Some(picture) = picture.get() {
                picture.widget().set_visible(on)?;
            }
        }
        Ok(())
    }

    /// The bar sits at the bottom and moves to the top when it would cover the selection,
    /// unless the user put it somewhere else.
    fn place_bar(&self) -> Result<()> {
        let space = self.logical;
        let (_, own) = self.bar.root.widget().get_preferred_size()?;
        let own = [own.width, own.height];
        let middle = (space[0] - own[0]) / 2;
        let bottom = space[1] - own[1] - BAR_MARGIN;
        let area = self.area.get().filter(|_| self.bar.part.is_active());
        let covered = area.is_some_and(|area| {
            let [left, top, right, low] = self.view().bounds(area);
            left < f64::from(middle + own[0])
                && right > f64::from(middle)
                && top < f64::from(bottom + own[1])
                && low > f64::from(bottom)
        });
        let usual = [middle, if covered { BAR_MARGIN } else { bottom }];
        let place = self.bar_place.get().unwrap_or(usual);
        let [x, y] = [0, 1].map(|side| place[side].clamp(0, (space[side] - own[side]).max(0)));
        if let Some(id) = self.bar_id.get()
            && self.layers.child_position(id)? != (x, y)
        {
            self.layers.move_child(id, x, y)?;
            self.canvas.queue_draw();
        }
        Ok(())
    }

    fn draw(&self, canvas: &mut DrawingAreaCanvas) -> Result<()> {
        let space = self.canvas.widget().allocation();
        let window = [f64::from(space.width), f64::from(space.height)];
        let color = |rgb, alpha| {
            ProfiledColor::new(rgb, alpha, RgbProfile::Srgb).expect("constant selection colour")
        };
        let shade = color([0., 0., 0.], SHADE);
        let mut fill = |[left, top, right, bottom]: [f64; 4], color| -> Result<()> {
            if right <= left || bottom <= top {
                return Ok(());
            }
            canvas.fill_rectangle(VectorClipRect::new(left, top, right, bottom)?, color)?;
            Ok(())
        };
        let Some(area) = self.target() else {
            fill([0., 0., window[0], window[1]], shade)?;
            return self.draw_panel(canvas);
        };
        let bounds = self.view().bounds(area);
        for part in around(bounds, window) {
            fill(part, shade)?;
        }
        let accent = color(super::studio::accent(), 1.);
        let [left, top, right, bottom] = bounds;
        let whole = !self.bar.part.is_active();
        // Around the whole monitor the line lies inside, since nothing shows outside.
        let [out, inside] = if whole { [0., LINE * 2.] } else { [LINE, 0.] };
        for line in [
            [left - out, top - out, right + out, top + inside],
            [left - out, bottom - inside, right + out, bottom + out],
            [left - out, top, left + inside, bottom],
            [right - inside, top, right + out, bottom],
        ] {
            fill(line, accent)?;
        }
        if !whole {
            let white = color([1., 1., 1.], 1.);
            for [x, y] in handles(bounds) {
                let square = |half: f64| [x - half, y - half, x + half, y + half];
                fill(square(HANDLE), accent)?;
                fill(square(HANDLE - LINE), white)?;
            }
        }
        self.draw_panel(canvas)
    }

    /// The panel behind the bar's buttons, which is part of this picture so its corners show
    /// the screen below.
    fn draw_panel(&self, canvas: &mut DrawingAreaCanvas) -> Result<()> {
        let bar = self.bar.root.widget();
        if !bar.is_visible() {
            return Ok(());
        }
        let place = bar.allocation();
        let bounds = [
            place.x,
            place.y,
            place.x + place.width,
            place.y + place.height,
        ];
        for (inset, color) in [(0., BAR_EDGE), (1., BAR_COLOR)] {
            let [left, top, right, bottom] = bounds.map(f64::from);
            let bounds = [left + inset, top + inset, right - inset, bottom - inset];
            let path = rounded(bounds, BAR_RADIUS - inset)?;
            let color =
                ProfiledColor::new(color, 1., RgbProfile::Srgb).expect("constant bar colour");
            canvas.fill_path(path, color, PathFillRule::NonZero)?;
        }
        Ok(())
    }

    fn accept(self: &Rc<Self>) {
        if let Some(area) = self.target() {
            let video = self.bar.video.is_active();
            self.finish(if video {
                Choice::Video(area)
            } else {
                Choice::Picture(area)
            });
        }
    }

    pub fn finish(self: &Rc<Self>, choice: Choice) {
        if let Some(done) = self.done.take() {
            self.report(self.window.widget().hide().map_err(Into::into));
            done(self, choice);
        }
    }

    /// Writes the bar's choices, which hold for the next capture too, into the preferences.
    pub fn remember(&self, preferences: &mut Preferences) {
        preferences.pointer = self.bar.pointer.is_active();
        preferences.sound = self.bar.sound.is_active();
        preferences.select = self.bar.part.is_active();
        if let Some(area) = self.area.get() {
            preferences.selection = Remembered::new(area, self.shot.size());
        }
    }

    pub fn shot(&self) -> &Rc<Shot> {
        &self.shot
    }
}
