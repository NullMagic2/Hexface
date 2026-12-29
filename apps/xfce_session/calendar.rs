//! Module: hexface.session_host.calendar
//! Purpose: Show a month beside the panel clock that was clicked.
//! Created: 2026-12-23
//! Architecture: A sheet of glass like those of the bell and the speaker, with a tail at the
//! clock. The weeks and the words come from month_view, the date from the settings of the clock.
//! ClockHost keeps the open calendars; plugins.rs opens and closes them. Every calendar starts
//! with the current month and is gone when it closes.
use super::{
    indicator::images::{BACK, INK, outline},
    start_menu::{PanelAnchor, Sheet},
    *,
};
use crate::session_host::{
    settings_access,
    window_kit::{
        CONTROL_MASK, KEY_DOWN, KEY_ESCAPE, KEY_HOME, KEY_UP, class, margins, set_class, set_shown,
    },
};
use hex_toolkit::{
    Separator,
    gdk_event::{GdkEventMask, GdkScrollDirection},
    local_time::{CivilDate, LocaleTime, unix_now},
    month_view::{MOST_WEEKS, Month, WEEK, Words},
    panel_plugins::PluginSettings,
    widget::{WidgetEventKind, WidgetState},
    widget_layout::{WidgetAlignment, WidgetLayoutAxis},
};
use hexface_core::utils::locale::Languages;

/// The popup looks at the clock at this pace.
const TICK_MS: u64 = 250;

// Logical lengths. The rows add up to the height of the sheet.
const PAD: i32 = 18;
const TOP: i32 = 14;
const DAY: i32 = 42;
const DATE_ROW: i32 = 20;
const TITLE_ROW: i32 = 40;
const LINE_ROW: i32 = 17;
const NAMES_ROW: i32 = 26;
const WEEK_ROW: i32 = 32;
/// The marked part of a day.
const MARK: [i32; 2] = [38, 28];
const TURN: i32 = 28;
const TURN_SYMBOL: u32 = 18;
const TURN_GAP: i16 = 10;
/// Titles and names begin where the figures of the first day do.
const INDENT: i16 = 8;
const WIDTH: i32 = WEEK as i32 * DAY + 2 * PAD;

const MONTHS_OF_YEAR: i64 = 12;
const KEY_LEFT: u32 = 0xff51;
const KEY_RIGHT: u32 = 0xff53;
const KEY_PAGE_UP: u32 = 0xff55;
const KEY_PAGE_DOWN: u32 = 0xff56;

const TODAY: &str = "calendar-today";
const OTHER: &str = "calendar-other";
const REACHED: &str = "calendar-reached";

fn height(weeks: usize) -> i32 {
    2 * TOP + DATE_ROW + TITLE_ROW + LINE_ROW + NAMES_ROW + weeks as i32 * WEEK_ROW
}

pub(in crate::session_host) struct Calendar {
    /// The clock that opened it.
    pub id: u64,
    app: std::rc::Weak<App>,
    sheet: Sheet,
    place: PanelAnchor,
    words: Words,
    root: WidgetBox,
    date: Label,
    title: Label,
    weeks: Vec<(WidgetBox, [Label; WEEK])>,
    today: Cell<CivilDate>,
    month: Cell<Month>,
    /// The day that the keyboard reached.
    reached: Cell<Option<CivilDate>>,
    /// The second in which it last asked for the date.
    seen: Cell<i64>,
}

impl Calendar {
    /// Opens the current month beside a clock.
    pub fn open(app: &Rc<App>, id: u64, place: PanelAnchor) -> Result<Rc<Self>> {
        let now = unix_now();
        let today = app.clock_date(id, now)?.ok_or("Clock disappeared")?;
        let sheet = Sheet::new(
            app,
            &format!("Calendar — {DESKTOP_SESSION_NAME}"),
            &place.placement,
        )?;
        sheet.window.widget().set_name(Some("clock-calendar"))?;
        let words = Words::new(
            &Languages::from_environment(),
            &LocaleTime::from_environment(),
        );
        let root = WidgetBox::new(BoxOrientation::Vertical, 0);
        for name in ["start-surface", "calendar"] {
            class(&root.widget(), name)?;
        }
        let row = |height: i32| -> Result<WidgetBox> {
            let row = WidgetBox::new(BoxOrientation::Horizontal, 0);
            row.widget().set_size_request(-1, height);
            root.pack_start(OwnedWidget::new(row.clone()), false, true, 0)?;
            Ok(row)
        };
        let heading = |name: &str| -> Result<Label> {
            let label = Label::new("");
            label.set_xalign(0.);
            label.widget().set_margin_start(INDENT);
            class(&label.widget(), name)?;
            Ok(label)
        };
        let date = heading("calendar-date")?;
        row(DATE_ROW)?.pack_start(OwnedWidget::new(date.clone()), true, true, 0)?;
        let title = heading("calendar-title")?;
        let titles = row(TITLE_ROW)?;
        titles.pack_start(OwnedWidget::new(title.clone()), true, true, 0)?;
        let turns = [
            (turn(&words, false)?, -1, 0),
            (turn(&words, true)?, 1, TURN_GAP),
        ];
        for (button, _, gap) in &turns {
            button.widget().set_margin_start(*gap);
            titles.pack_start(OwnedWidget::new(button.clone()), false, false, 0)?;
        }
        let line = Separator::new(BoxOrientation::Horizontal);
        class(&line.widget(), "calendar-line")?;
        centre(&line.widget(), WidgetLayoutAxis::Vertical)?;
        row(LINE_ROW)?.pack_start(OwnedWidget::new(line), true, true, 0)?;
        let names = row(NAMES_ROW)?;
        for day in &words.short_days {
            let label = Label::new(day);
            label.widget().set_size_request(DAY, -1);
            class(&label.widget(), "calendar-name")?;
            names.pack_start(OwnedWidget::new(label), false, false, 0)?;
        }
        let mut weeks = Vec::new();
        for _ in 0..MOST_WEEKS {
            let week = row(WEEK_ROW)?;
            let days: [Label; WEEK] = std::array::from_fn(|_| Label::new(""));
            for day in &days {
                let cell = WidgetBox::new(BoxOrientation::Horizontal, 0);
                cell.widget().set_size_request(DAY, -1);
                let widget = day.widget();
                class(widget, "calendar-day")?;
                widget.set_size_request(MARK[0], MARK[1]);
                centre(widget, WidgetLayoutAxis::Horizontal)?;
                centre(widget, WidgetLayoutAxis::Vertical)?;
                cell.pack_start(OwnedWidget::new(day.clone()), true, true, 0)?;
                week.pack_start(OwnedWidget::new(cell), false, false, 0)?;
            }
            weeks.push((week, days));
        }
        sheet
            .window
            .set_child(Some(&OwnedWidget::new(root.clone())))?;
        root.widget().show_all()?;
        let this = Rc::new(Self {
            id,
            app: Rc::downgrade(app),
            sheet,
            place,
            words,
            root,
            date,
            title,
            weeks,
            today: Cell::new(today),
            month: Cell::new(Month::of(today)),
            reached: Cell::new(None),
            seen: Cell::new(now),
        });
        for (button, months, _) in turns {
            let weak = Rc::downgrade(&this);
            button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.turn(months);
                }
            })?;
        }
        this.watch()?;
        this.paint(app)?;
        this.sheet.show(app)?;
        // The first button would look chosen before any key is pressed.
        this.sheet.window.set_focus(None)?;
        let weak = Rc::downgrade(&this);
        app.session_application
            .main_loop()
            .timeout_add(TICK_MS, move || {
                let app = weak
                    .upgrade()
                    .and_then(|this| Some((this.app.upgrade()?, this)));
                app.is_some_and(|(app, this)| this.tick(&app))
            })?;
        Ok(this)
    }

    /// Closes for a press beside it and for Escape. The other keys and the wheel turn the pages.
    fn watch(self: &Rc<Self>) -> Result<()> {
        let widget = self.sheet.window.widget();
        let events = widget.get_events().union(GdkEventMask::SCROLL);
        widget.set_events(events.union(GdkEventMask::SMOOTH_SCROLL))?;
        let weak = Rc::downgrade(self);
        self.sheet.watch_outside_press(true, move || {
            if let Some(this) = weak.upgrade() {
                this.close();
            }
        })?;
        let weak = Rc::downgrade(self);
        widget.connect_specific_event(WidgetEventKind::KeyPress, move |key| {
            let control = key
                .event
                .get_state()
                .is_some_and(|state| state & CONTROL_MASK != 0);
            let key = key.event.get_keyval();
            weak.upgrade()
                .zip(key)
                .is_some_and(|(this, key)| this.key(key, control))
        })?;
        let (weak, rest) = (Rc::downgrade(self), Cell::new(0.));
        widget.connect_specific_event(WidgetEventKind::Scroll, move |scroll| {
            let by = match scroll.event.get_scroll_direction() {
                Some(GdkScrollDirection::Up | GdkScrollDirection::Left) => -1.,
                Some(GdkScrollDirection::Down | GdkScrollDirection::Right) => 1.,
                _ => match scroll.event.get_scroll_deltas() {
                    Some(by) => by.x + by.y,
                    None => return false,
                },
            };
            // A touchpad sends parts of a step.
            let sum: f64 = rest.get() + by;
            rest.set(sum.fract());
            if let Some(this) = weak.upgrade().filter(|_| sum.trunc() != 0.) {
                this.turn(sum.trunc() as i64);
            }
            true
        })?;
        Ok(())
    }

    fn key(&self, key: u32, control: bool) -> bool {
        match (key, control) {
            (KEY_ESCAPE, _) => self.close(),
            (KEY_PAGE_UP, _) | (KEY_LEFT, true) => self.turn(-1),
            (KEY_PAGE_DOWN, _) | (KEY_RIGHT, true) => self.turn(1),
            (KEY_UP, true) => self.turn(-MONTHS_OF_YEAR),
            (KEY_DOWN, true) => self.turn(MONTHS_OF_YEAR),
            (KEY_LEFT, false) => self.step(-1),
            (KEY_RIGHT, false) => self.step(1),
            (KEY_UP, false) => self.step(-(WEEK as i64)),
            (KEY_DOWN, false) => self.step(WEEK as i64),
            (KEY_HOME, _) => {
                self.reached.set(None);
                self.look_at(Month::of(self.today.get()));
            }
            _ => return false,
        }
        true
    }

    fn turn(&self, months: i64) {
        let month = self.month.get().after(months);
        if let Some(day) = self.reached.get() {
            self.reached.set(Some(month.day(day.day)));
        }
        self.look_at(month);
    }

    /// Moves the marked day, which starts at today or at the first day of another month.
    fn step(&self, days: i64) {
        let (month, today) = (self.month.get(), self.today.get());
        let day = match self.reached.get() {
            Some(day) => CivilDate::from_days_since_epoch(day.days_since_epoch() + days),
            None if month.contains(today) => {
                CivilDate::from_days_since_epoch(today.days_since_epoch() + days)
            }
            None => month.day(1),
        };
        let next = Month::of(day);
        // Beyond the last year the page stays, and so does the day.
        if next == month || month.after(days.signum()) == next {
            self.reached.set(Some(day));
            self.look_at(next);
        }
    }

    fn look_at(&self, month: Month) {
        self.month.set(month);
        if let Some(app) = self.app.upgrade().filter(|_| !self.closed()) {
            app.report(self.paint(&app));
        }
    }

    /// Writes the month, and gives the sheet the height for its weeks.
    fn paint(&self, app: &App) -> Result<()> {
        let (month, today, reached) = (self.month.get(), self.today.get(), self.reached.get());
        self.date
            .set_text(self.words.date(reached.unwrap_or(today)))?;
        self.title.set_text(self.words.title(month))?;
        let weeks = month.weeks();
        for (index, (row, labels)) in self.weeks.iter().enumerate() {
            let week = weeks.get(index);
            for (label, day) in labels.iter().zip(week.into_iter().flatten()) {
                label.set_text(day.day.to_string())?;
                for (name, on) in [
                    (OTHER, !month.contains(*day)),
                    (TODAY, *day == today),
                    (REACHED, reached == Some(*day)),
                ] {
                    set_class(label.widget(), name, on)?;
                }
            }
            set_shown(&row.widget(), week.is_some())?;
        }
        let clock = self.place.button.ok_or("Clock bounds unavailable")?;
        let sizes = [weeks.len(), MOST_WEEKS].map(|weeks| (WIDTH, height(weeks)));
        let sheet = self.sheet.point_at(app, self.place.edge, clock, sizes)?;
        let root = self.root.widget();
        root.set_margins(margins([
            (sheet.x + PAD) as i16,
            (sheet.y + TOP) as i16,
            0,
            0,
        ]));
        root.set_size_request((sheet.width - 2 * PAD).max(1), (sheet.height - 2 * TOP).max(1));
        root.set_alignment(WidgetLayoutAxis::Horizontal, WidgetAlignment::Start);
        root.set_alignment(WidgetLayoutAxis::Vertical, WidgetAlignment::Start);
        Ok(())
    }

    /// Follows the date of the clock. Without its clock, or in another place, it closes.
    fn tick(&self, app: &Rc<App>) -> bool {
        let known = app.clock.borrow().calendar(self.id);
        if !known.is_some_and(|known| std::ptr::eq(&*known, self)) {
            return false;
        }
        let place = app.clock_place(self.id);
        let moved = place.is_some_and(|place| !self.place.same_panel(&place));
        let now = unix_now();
        let date = if self.seen.replace(now) == now {
            Ok(Some(self.today.get()))
        } else {
            app.clock_date(self.id, now)
        };
        let date = date.unwrap_or_else(|error| {
            app.report(Err(error));
            Some(self.today.get())
        });
        let Some(date) = date.filter(|_| !moved && !self.closed()) else {
            self.close();
            return false;
        };
        let old = self.today.replace(date);
        if old != date {
            let month = self.month.get();
            let follows = month.contains(old) && self.reached.get().is_none();
            self.look_at(if follows { Month::of(date) } else { month });
        }
        true
    }

    fn closed(&self) -> bool {
        closed_window(&self.sheet.window)
    }

    pub fn close(&self) {
        if let Some(app) = self.app.upgrade() {
            app.clock.borrow_mut().forget_calendar(self.id);
            self.sheet.close(&app);
        }
    }
}

/// The button to the month before or after.
fn turn(words: &Words, later: bool) -> Result<Button> {
    let (shape, text, name) = if later {
        let forward = format!(r#"<g transform="rotate(180 12 12)">{BACK}</g>"#);
        (forward, words.later, "calendar-later")
    } else {
        (BACK.to_owned(), words.earlier, "calendar-earlier")
    };
    let button = Button::new("");
    button.set_child(Some(&OwnedWidget::new(outline(&shape, INK, TURN_SYMBOL)?)))?;
    let widget = button.widget();
    widget.set_name(Some(name))?;
    class(&widget, "calendar-turn")?;
    widget.set_size_request(TURN, TURN);
    centre(&widget, WidgetLayoutAxis::Vertical)?;
    widget.set_focus_on_click(false)?;
    settings_access::name(&widget, text)?;
    widget.set_tooltip_text(Some(text))?;
    Ok(button)
}

fn centre(widget: &WidgetState, axis: WidgetLayoutAxis) -> Result<()> {
    widget.set_alignment(axis, WidgetAlignment::Center);
    Ok(())
}

impl App {
    /// Where a clock is, while its panel shows it.
    fn clock_place(&self, id: u64) -> Option<PanelAnchor> {
        let surfaces = self.surfaces.try_borrow().ok()?;
        let (surface, button) = surfaces
            .values()
            .find_map(|surface| Some((surface, surface.plugin_buttons.get(&id)?)))?;
        Some(PanelAnchor {
            placement: surface.placement.clone()?,
            edge: surface.layout.as_ref()?.edge,
            button: Some(surface.button_bounds(&button.widget())?),
        })
    }

    /// The date on a clock, unless it was removed.
    fn clock_date(&self, id: u64, now: i64) -> Result<Option<CivilDate>> {
        let extensions = self.extensions.borrow();
        let mut clocks = extensions.registry.instances.iter();
        match clocks.find(|item| item.id == id).map(|item| &item.settings) {
            Some(PluginSettings::Clock(clock)) => Ok(Some(clock.date_at(now)?)),
            _ => Ok(None),
        }
    }

    /// Opens the calendar of a clock, or closes it.
    pub(in crate::session_host) fn plugin_calendar(self: &Rc<Self>, id: u64) -> Result<()> {
        let open = self.clock.borrow().calendar(id);
        if let Some(calendar) = open {
            calendar.close();
            return Ok(());
        }
        let Some(place) = self.clock_place(id) else {
            return Ok(());
        };
        let calendar = Calendar::open(self, id, place)?;
        self.clock.borrow_mut().calendars.push(calendar);
        Ok(())
    }
}
