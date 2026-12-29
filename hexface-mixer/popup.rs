//! Module: hexface.mixer.popup
//! Purpose: Show the volume of the output beside those of the programs that play sound.
//! Created: 2026-12-22
//! Architecture: A sheet of glass beside the panel, like the one of the notifications. The
//! timer of the speaker brings the state of the sound server. Columns come and go with the
//! programs, and the sheet takes their width as far as the screen allows, then scrolls. With
//! several devices the heading of the output opens a list of them.
use super::{
    strip::{Column, WIDTH},
    *,
};
use crate::session_host::{
    settings_access,
    shell::start_menu::{PanelAnchor, Sheet, back_with_card, beside_panel},
    window_kit::{POPUP_MAX_HEIGHT, align, class, margins, set_shown},
};
use hex_toolkit::{
    ScrolledWindow, Separator,
    scrolled_window::{ScrolledWindowPolicies, ScrolledWindowPolicy},
};
use hex_toolkit::{
    text_layout::TextEllipsizeMode, widget_box::WidgetBoxChildId, widget_layout::WidgetAlignment,
};
use indicator::images::{self, CROSS, INK, outline};

/// More columns in one step ask the display for more windows than it takes at once.
const NEW_COLUMNS: usize = 2;
const PAD: i16 = 16;
const GAP: i16 = 14;
const CARD_PAD: i16 = 12;
const LEAST_WIDTH: i32 = 340;
/// Text can grow a little once the window has the scale of its screen.
const SPARE: i32 = 8;
const CLOSE_SYMBOL: u32 = 16;
const ARROW: u32 = 12;
/// The height of a heading, with or without a button in it.
const HEADING: i32 = 22;
const CHOICE: u32 = 20;
/// The width of the names in the list of devices.
const DEVICE_WIDTH: i32 = LEAST_WIDTH - 2 * (PAD + CARD_PAD) as i32 - CHOICE as i32 - GAP as i32;

pub struct Popup {
    mixer: Weak<Mixer>,
    app: Weak<App>,
    sheet: Sheet,
    place: PanelAnchor,
    root: WidgetBox,
    parts: WidgetBox,
    device: WidgetBox,
    programs: WidgetBox,
    unavailable: Label,
    /// The heading of the output, as a plain word and as a button for the list below.
    headings: (Label, Button),
    choices: WidgetBox,
    choosing: Cell<bool>,
    devices: RefCell<Vec<Device>>,
    columns: RefCell<Vec<(Rc<Column>, WidgetBoxChildId)>>,
    strips: RefCell<Vec<Strip>>,
}

fn heading_label(words: &str) -> Result<Label> {
    let label = Label::new(words);
    label.set_xalign(0.);
    class(&label.widget(), "mixer-heading")?;
    Ok(label)
}

/// A heading with a line below it.
fn heading(label: OwnedWidget) -> Result<WidgetBox> {
    let heading = WidgetBox::new(BoxOrientation::Vertical, 6);
    label.widget_state().set_size_request(-1, HEADING);
    heading.pack_start(label, false, true, 0)?;
    let line = Separator::new(BoxOrientation::Horizontal);
    class(&line.widget(), "notification-border")?;
    heading.pack_start(OwnedWidget::new(line), false, true, 0)?;
    Ok(heading)
}

/// A heading above the columns of its part.
fn part(label: OwnedWidget, columns: OwnedWidget) -> Result<WidgetBox> {
    let part = WidgetBox::new(BoxOrientation::Vertical, 6);
    part.pack_start(OwnedWidget::new(heading(label)?), false, true, 0)?;
    part.pack_start(columns, true, true, 0)?;
    Ok(part)
}

fn columns() -> Result<WidgetBox> {
    let columns = WidgetBox::new(BoxOrientation::Horizontal, 0);
    columns.widget().set_margin_top(CARD_PAD);
    columns.widget().set_margin_bottom(CARD_PAD);
    Ok(columns)
}

/// The word above the output, and a button with the same word and an arrow.
fn device_headings() -> Result<(Label, Button)> {
    let words = text();
    let plain = heading_label(words.device)?;
    plain.widget().set_margin_start(CARD_PAD);
    let content = WidgetBox::new(BoxOrientation::Horizontal, 4);
    let label = heading_label(words.device)?;
    content.pack_start(OwnedWidget::new(label), false, false, 0)?;
    let arrow = outline(images::DOWN, INK, ARROW)?;
    content.pack_start(OwnedWidget::new(arrow), false, false, 0)?;
    let button = Button::new("");
    button.set_child(Some(&OwnedWidget::new(content)))?;
    let widget = button.widget();
    widget.set_name(Some("mixer-devices"))?;
    class(&widget, "mixer-choose")?;
    settings_access::name(&widget, words.choose)?;
    widget.set_tooltip_text(Some(words.choose))?;
    widget.set_focus_on_click(false)?;
    Ok((plain, button))
}

/// Contents that scroll along the row of columns, or from the top to the bottom.
fn scrolled(sheet: &Sheet, contents: &WidgetBox, along: bool) -> Result<ScrolledWindow> {
    let scroll = ScrolledWindow::new()?;
    let [horizontal, vertical] = [along, !along].map(|scrolls| {
        if scrolls {
            ScrolledWindowPolicy::Automatic
        } else {
            ScrolledWindowPolicy::Never
        }
    });
    scroll.set_policies(ScrolledWindowPolicies {
        horizontal,
        vertical,
    })?;
    scroll.set_child(Some(OwnedWidget::new(contents.clone())))?;
    if let Some(viewport) = scroll.viewport() {
        sheet.show_through(&viewport.widget())?;
    }
    Ok(scroll)
}

impl Popup {
    pub fn open(mixer: &Rc<Mixer>, app: &Rc<App>, place: PanelAnchor) -> Result<Rc<Self>> {
        let words = text();
        let sheet = Sheet::new(app, words.title, &place.placement)?;
        sheet.window.widget().set_name(Some("sound-mixer"))?;
        let root = WidgetBox::new(BoxOrientation::Vertical, GAP);
        class(&root.widget(), "start-surface")?;
        class(&root.widget(), "sound-mixer")?;

        let header = WidgetBox::new(BoxOrientation::Horizontal, GAP);
        let title = Label::new(words.title);
        title.set_xalign(0.);
        class(&title.widget(), "notification-title")?;
        header.pack_start(OwnedWidget::new(title), true, true, 0)?;
        let close = Button::new("");
        close.set_child(Some(&OwnedWidget::new(outline(CROSS, INK, CLOSE_SYMBOL)?)))?;
        class(&close.widget(), "notification-symbol")?;
        settings_access::name(&close.widget(), words.close)?;
        header.pack_start(OwnedWidget::new(close.clone()), false, false, 0)?;
        root.pack_start(OwnedWidget::new(header), false, true, 0)?;

        let device = columns()?;
        let card = WidgetBox::new(BoxOrientation::Vertical, 0);
        back_with_card(&card.widget())?;
        card.pack_start(OwnedWidget::new(device.clone()), true, true, 0)?;
        let programs = columns()?;
        let scroll = scrolled(&sheet, &programs, true)?;
        let parts = WidgetBox::new(BoxOrientation::Horizontal, GAP);
        let headings = device_headings()?;
        let either = WidgetBox::new(BoxOrientation::Horizontal, 0);
        either.pack_start(OwnedWidget::new(headings.0.clone()), true, true, 0)?;
        either.pack_start(OwnedWidget::new(headings.1.clone()), true, true, 0)?;
        let device_part = part(OwnedWidget::new(either), OwnedWidget::new(card))?;
        parts.pack_start(OwnedWidget::new(device_part), false, true, 0)?;
        let label = heading_label(words.applications)?;
        label.widget().set_margin_start(CARD_PAD);
        let program_part = part(OwnedWidget::new(label), OwnedWidget::new(scroll))?;
        parts.pack_start(OwnedWidget::new(program_part), true, true, 0)?;
        let choices = WidgetBox::new(BoxOrientation::Vertical, 0);
        back_with_card(&choices.widget())?;
        root.pack_start(OwnedWidget::new(choices.clone()), false, true, 0)?;
        root.pack_start(OwnedWidget::new(parts.clone()), true, true, 0)?;
        let unavailable = Label::new(words.unavailable);
        root.pack_start(OwnedWidget::new(unavailable.clone()), false, true, 0)?;
        let whole = scrolled(&sheet, &root, false)?;
        class(&whole.widget(), "notification-center")?;
        // Its own window must not reach the round corners of the glass.
        whole.widget().set_margins(margins([PAD; 4]));
        sheet
            .window
            .set_child(Some(&OwnedWidget::new(whole.clone())))?;

        let this = Rc::new(Self {
            mixer: Rc::downgrade(mixer),
            app: Rc::downgrade(app),
            sheet,
            place,
            root: root.clone(),
            parts,
            device,
            programs,
            unavailable,
            headings,
            choices,
            choosing: Cell::new(false),
            devices: Default::default(),
            columns: Default::default(),
            strips: Default::default(),
        });
        let weak = Rc::downgrade(&this);
        close.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.close();
            }
        })?;
        let weak = Rc::downgrade(&this);
        this.headings.1.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.choosing.set(!this.choosing.get());
            }
        })?;
        this.watch_window()?;
        whole.widget().show_all()?;
        this.update(app, &mixer.client.state())?;
        this.fit(app)?;
        this.sheet.show(app)?;
        // The first control would look chosen before any key is pressed.
        this.sheet.window.set_focus(None)?;
        Ok(this)
    }

    fn watch_window(self: &Rc<Self>) -> Result<()> {
        let weak = Rc::downgrade(self);
        self.sheet.watch_dismiss(false, move || {
            if let Some(this) = weak.upgrade() {
                this.close();
            }
        })
    }

    /// The timer of the speaker sees that the window is gone.
    pub fn close(&self) {
        if let Some(app) = self.app.upgrade() {
            self.sheet.close(&app);
        }
    }

    pub fn closed(&self) -> bool {
        closed_window(&self.sheet.window)
    }

    /// Whether the popup still is beside its speaker.
    pub fn in_place(&self, place: &PanelAnchor) -> bool {
        self.place.same_panel(place)
    }

    pub fn send(&self, command: Command) {
        if let Some(mixer) = self.mixer.upgrade() {
            mixer.client.send(command);
        }
    }

    pub fn toggle(&self, target: &Target) {
        let strips = self.strips.borrow();
        if let Some(strip) = strips.iter().find(|strip| strip.target == *target) {
            self.send(Command::Mute(target.clone(), !strip.muted));
        }
    }

    pub fn update(self: &Rc<Self>, app: &App, state: &State) -> Result<()> {
        let targets = |strips: &[Strip]| -> Vec<Target> {
            strips.iter().map(|strip| strip.target.clone()).collect()
        };
        let strips = self.next_strips(&state.strips);
        let changed = targets(&self.strips.borrow()) != targets(&strips);
        self.strips.replace(strips.clone());
        if changed {
            self.arrange(&strips)?;
        }
        let columns = self.columns.borrow().clone();
        for ((column, _), strip) in columns.iter().zip(&strips) {
            column.update(app, strip, state.levels.get(&strip.target))?;
        }
        let silent = strips.is_empty();
        set_shown(self.unavailable.widget(), silent)?;
        set_shown(&self.parts.widget(), !silent)?;
        let several = state.devices.len() > 1;
        set_shown(self.headings.0.widget(), !several)?;
        set_shown(&self.headings.1.widget(), several)?;
        self.choosing.set(self.choosing.get() && several);
        let choosing = self.choosing.get();
        let opened = self.choices.widget().is_visible() != choosing;
        let listed = *self.devices.borrow() == state.devices;
        if choosing && (opened || !listed) {
            self.list_devices(&state.devices)?;
        }
        set_shown(&self.choices.widget(), choosing)?;
        if (changed || opened || (choosing && !listed)) && !self.closed() {
            self.fit(app)?;
        }
        Ok(())
    }

    /// One row for each device. Choosing one closes the list.
    fn list_devices(self: &Rc<Self>, devices: &[Device]) -> Result<()> {
        self.devices.replace(devices.to_vec());
        clear(&self.choices)?;
        for device in devices {
            let content = WidgetBox::new(BoxOrientation::Horizontal, GAP);
            let ring = match device.chosen {
                true => images::chosen(images::ROUND),
                false => images::ROUND.to_owned(),
            };
            let ring = outline(&ring, INK, CHOICE)?;
            content.pack_start(OwnedWidget::new(ring), false, false, 0)?;
            let about = WidgetBox::new(BoxOrientation::Vertical, 0);
            align(&about.widget(), WidgetAlignment::Center)?;
            about.widget().set_size_request(DEVICE_WIDTH, -1);
            let mut texts = vec![Label::new(&device.name)];
            if device.detail != device.name {
                let detail = Label::new(&device.detail);
                class(&detail.widget(), "notification-dim")?;
                texts.push(detail);
            }
            for text in texts {
                text.set_xalign(0.);
                text.set_ellipsize(TextEllipsizeMode::End)?;
                text.set_max_width_chars(1);
                about.pack_start(OwnedWidget::new(text), false, true, 0)?;
            }
            content.pack_start(OwnedWidget::new(about), true, true, 0)?;
            let row = Button::new("");
            row.set_child(Some(&OwnedWidget::new(content)))?;
            row.set_xalign(0.);
            let widget = row.widget();
            widget.set_name(Some(&format!("mixer-device-{}", device.id)))?;
            class(&widget, "notification-row")?;
            settings_access::name(&widget, &format!("{} {}", device.name, device.detail))?;
            widget.set_focus_on_click(false)?;
            let (weak, id) = (Rc::downgrade(self), device.id.clone());
            row.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.choosing.set(false);
                    this.send(Command::Use(id.clone()));
                }
            })?;
            self.choices
                .pack_start(OwnedWidget::new(row), false, true, 0)?;
        }
        self.choices.widget().show_all()?;
        Ok(())
    }

    /// The strips to show now. An open popup takes a few new ones in each step.
    fn next_strips(&self, strips: &[Strip]) -> Vec<Strip> {
        let shown = self.strips.borrow();
        let known = |strip: &Strip| shown.iter().any(|old| old.target == strip.target);
        let mut room = if self.sheet.window.widget().get_mapped() {
            NEW_COLUMNS
        } else {
            strips.len()
        };
        let mut take = |strip: &Strip| {
            known(strip) || {
                let free = room > 0;
                room = room.saturating_sub(1);
                free
            }
        };
        strips.iter().filter(|strip| take(strip)).cloned().collect()
    }

    /// Keep one column for each strip, in the same order.
    fn arrange(self: &Rc<Self>, strips: &[Strip]) -> Result<()> {
        let mut old = self.columns.take();
        let mut columns = Vec::new();
        for strip in strips {
            let known = old
                .iter()
                .position(|(column, _)| column.target == strip.target);
            columns.push(match known {
                Some(known) => old.remove(known),
                None => {
                    let column = Column::new(&Rc::downgrade(self), strip.target.clone())?;
                    let parent = match strip.target {
                        Target::Output => &self.device,
                        _ => &self.programs,
                    };
                    let widget = OwnedWidget::new(column.root.clone());
                    let id = parent.pack_start(widget, false, false, 0)?;
                    column.root.widget().show_all()?;
                    (Rc::new(column), id)
                }
            });
        }
        for (column, _) in old {
            column.root.widget().destroy();
        }
        // The sounds of the system stay last when a program joins.
        let programs = columns.iter();
        let programs = programs.filter(|(column, _)| column.target != Target::Output);
        for (place, (_, id)) in programs.enumerate() {
            self.programs.reorder_child(*id, place as i32)?;
        }
        self.columns.replace(columns);
        Ok(())
    }

    /// Size the popup for its columns.
    fn fit(&self, app: &App) -> Result<()> {
        let count = self.columns.borrow().len() as i32;
        let width = count * WIDTH + i32::from(2 * PAD + GAP);
        let width = width.max(LEAST_WIDTH);
        let edges = i32::from(2 * PAD);
        let height = self
            .root
            .widget()
            .get_preferred_height_for_width(width - edges)?;
        let size = (width, (height.natural + edges + SPARE).min(POPUP_MAX_HEIGHT));
        let place = beside_panel(
            &self.place.placement,
            self.place.edge,
            self.place.button,
            size,
        )?;
        self.sheet
            .place(app, place.ok_or("No room for the sound mixer")?)
    }
}
