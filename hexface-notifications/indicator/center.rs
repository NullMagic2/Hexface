//! Module: hexface.notifications.indicator.center
//! Purpose: Show the saved notifications of each application in a popup beside the panel.
//! Created: 2026-12-22
//! Architecture: A view of the page and the rules that the indicator reads from the service. A
//! brief one shows only what has just arrived, and takes neither the keyboard nor the pointer.
//! Controls send commands or change the view, then mark it stale. The timer of the indicator
//! builds the contents again when they are stale, so no control is destroyed in its callback.
use super::{
    images::{self, INK, outline},
    recent::{Group, Row},
    rules::Treatment,
    text::text,
    *,
};
use crate::session_host::{
    settings_access,
    shell::{
        dialog_status,
        start_menu::{PanelAnchor, Sheet, back_with_card, beside_panel},
    },
    window_kit::{POPUP_MAX_HEIGHT, align, class, column, margins, pack},
};
use hex_toolkit::{
    LabelWrapMode, ScrolledWindow, Separator, WeakLabel, WidgetObject,
    gdk_event::{GdkEventPayload, GdkNotifyType},
    geometry::PixelDimensions,
    scrolled_window::{ScrolledWindowPolicies, ScrolledWindowPolicy},
    text_layout::TextEllipsizeMode,
    widget::{LabelLayout, WidgetState},
    widget_layout::WidgetAlignment,
};
use std::collections::BTreeSet;

mod cards;
mod groups;

const WIDTH: i32 = 400;
const LEAST_HEIGHT: i32 = 240;
const PAD: i16 = 16;
const GAP: i16 = 8;
const SYMBOL: u32 = 20;
const DOT: i32 = 8;
/// The width inside the margins, and inside a card.
const INNER: i32 = WIDTH - 2 * PAD as i32;
const CARD_INNER: i32 = INNER - 2 * CARD_PAD - 2 * ROW_PAD;
/// The paddings of the style sheet.
const CARD_PAD: i32 = 11;
const ROW_PAD: i32 = 6;
const SYMBOL_BUTTON: i32 = 32;
const SMALL_SYMBOL: u32 = 16;

#[derive(Default)]
struct View {
    expanded: BTreeSet<String>,
    /// The sender whose options are open.
    options: Option<String>,
    /// The list of muted applications instead of the notifications.
    muted: bool,
    /// Clear all was pressed once.
    confirm: bool,
}

pub(super) struct Center {
    indicator: Weak<Indicator>,
    app: Weak<App>,
    brief: bool,
    sheet: Sheet,
    place: PanelAnchor,
    root: WidgetBox,
    contents: [WidgetBox; 3],
    scroll: ScrolledWindow,
    page: RefCell<Option<Page>>,
    view: RefCell<View>,
    stale: Cell<bool>,
    hovered: Cell<bool>,
    minute: Cell<i64>,
    /// The place and name of the control that had the focus before a change.
    focus: RefCell<Option<(usize, String)>>,
    /// The controls in the order of the keyboard.
    stops: RefCell<Vec<WidgetState>>,
    /// Cards that still lie above the buttons in them.
    behind: RefCell<Vec<Button>>,
    /// Names that give way when the contents of their header are wider than it.
    names: RefCell<Vec<(WidgetBox, Label, i32)>>,
}

fn row() -> WidgetBox {
    WidgetBox::new(BoxOrientation::Horizontal, GAP)
}

fn fill(parent: &WidgetBox, child: impl WidgetObject) -> Result<()> {
    parent.pack_start(OwnedWidget::new(child), true, true, 0)?;
    Ok(())
}

/// Text at the left that ends in an ellipsis instead of widening the popup.
fn line(text: &str, style: &str, lines: i32) -> Result<Label> {
    let label = Label::new(text);
    label.set_xalign(0.);
    label.set_ellipsize(TextEllipsizeMode::End)?;
    if lines > 1 {
        label.set_line_wrap(true)?;
        label.set_line_wrap_mode(LabelWrapMode::WordCharacter)?;
        label.set_lines(lines);
    }
    class(&label.widget(), style)?;
    Ok(label)
}

/// A coloured shape. Boxes do not draw their style, labels do.
fn shape(style: &str, width: i32, height: i32) -> Result<Label> {
    let shape = Label::new("");
    shape.widget().set_size_request(width, height);
    class(&shape.widget(), style)?;
    Ok(shape)
}

/// The content inside a rounded sheet of glass.
fn card(content: WidgetBox) -> Result<WidgetBox> {
    content
        .widget()
        .set_margins(margins([CARD_PAD as i16; 4]));
    on_card(content)
}

/// A rounded sheet of glass that the content fills.
fn on_card(content: impl WidgetObject) -> Result<WidgetBox> {
    let card = column(0);
    back_with_card(&card.widget())?;
    pack(&card, content)?;
    Ok(card)
}

impl Center {
    pub fn open(
        indicator: &Rc<Indicator>,
        app: &Rc<App>,
        place: PanelAnchor,
        page: Option<Page>,
        brief: bool,
    ) -> Result<Rc<Self>> {
        let sheet = Sheet::new(app, text().title, &place.placement)?;
        let widget = sheet.window.widget();
        widget.set_name(Some("notification-center"))?;
        let root = column(0);
        class(&root.widget(), "start-surface")?;
        class(&root.widget(), "notification-center")?;
        let contents = [row(), column(GAP), column(GAP)];
        let [header, list, footer] = &contents;
        let scroll = ScrolledWindow::new()?;
        scroll.set_policies(ScrolledWindowPolicies {
            horizontal: ScrolledWindowPolicy::Never,
            // Without a bar, which leaves a black strip on Wayland when it fades.
            vertical: ScrolledWindowPolicy::External,
        })?;
        scroll.set_child(Some(OwnedWidget::new(list.clone())))?;
        if let Some(viewport) = scroll.viewport() {
            let viewport = viewport.widget();
            sheet.show_through(&viewport)?;
            // Scrolling on X11 would only move what is painted, together with the glass.
            let viewport = viewport.downgrade();
            scroll.vadjustment().connect_value_changed(move |_| {
                if let Some(viewport) = viewport.upgrade() {
                    let _ = viewport.queue_draw();
                }
            });
        }
        if brief {
            // The window of the list must not reach the round corners of the glass.
            scroll.widget().set_margins(margins([PAD; 4]));
            fill(&root, scroll.clone())?;
        } else {
            header.widget().set_margins(margins([PAD, PAD, PAD, GAP]));
            list.widget().set_margins(margins([PAD, 0, PAD, GAP]));
            footer.widget().set_margins(margins([PAD, 0, PAD, GAP]));
            pack(&root, header.clone())?;
            fill(&root, scroll.clone())?;
            pack(&root, footer.clone())?;
        }
        sheet
            .window
            .set_child(Some(&OwnedWidget::new(root.clone())))?;
        let this = Rc::new(Self {
            indicator: Rc::downgrade(indicator),
            app: Rc::downgrade(app),
            brief,
            sheet,
            place,
            root,
            contents,
            scroll,
            page: RefCell::new(page),
            view: Default::default(),
            stale: Cell::new(true),
            hovered: Cell::new(false),
            minute: Cell::new(0),
            focus: Default::default(),
            stops: Default::default(),
            behind: Default::default(),
            names: Default::default(),
        });
        this.watch_window()?;
        this.root.widget().show_all()?;
        this.update(app)?;
        if brief {
            this.sheet.show_aside(app)?;
        } else {
            this.sheet.show(app)?;
        }
        // The first control would look chosen before any key is pressed.
        this.sheet.window.set_focus(None)?;
        Ok(this)
    }

    fn watch_window(self: &Rc<Self>) -> Result<()> {
        let weak = Rc::downgrade(self);
        self.sheet.watch_dismiss(true, move || {
            if let Some(this) = weak.upgrade() {
                this.close();
            }
        })?;
        let widget = self.sheet.window.widget();
        for (kind, inside) in [
            (WidgetEventKind::Enter, true),
            (WidgetEventKind::Leave, false),
        ] {
            let weak = Rc::downgrade(self);
            widget.connect_specific_event(kind, move |crossing| {
                // Going to a control leaves the window, but not the popup.
                let inferior = GdkNotifyType::Inferior as u32;
                let within = matches!(crossing.event.payload(),
                    GdkEventPayload::Crossing { detail, .. } if *detail == inferior);
                if let Some(this) = weak.upgrade().filter(|_| !within) {
                    this.hovered.set(inside);
                }
                false
            })?;
        }
        Ok(())
    }

    pub fn close(&self) {
        if self.brief {
            self.sheet.close_aside();
        } else if let Some(app) = self.app.upgrade() {
            self.sheet.close(&app);
        }
    }

    pub fn closed(&self) -> bool {
        closed_window(&self.sheet.window)
    }

    /// Whether the popup still is beside its button.
    pub fn in_place(&self, place: &PanelAnchor) -> bool {
        self.place.same_panel(place)
    }

    pub fn load(&self, page: Option<Page>) {
        self.page.replace(page);
        self.stale.set(true);
    }

    pub fn touch(&self) {
        self.stale.set(true);
    }

    /// Whether a notification was dismissed. A brief popup is made again for the others, because
    /// one on Wayland keeps its size.
    pub fn changed(&self) -> bool {
        self.stale.get()
    }

    /// The notifications of a popup that is about to close.
    pub fn take(&self) -> Option<Page> {
        self.page.take()
    }

    /// Whether the pointer is over the popup.
    pub fn hovered(&self) -> bool {
        self.hovered.get()
    }

    /// The window and its controls, for the status file.
    pub fn status(&self) -> serde_json::Value {
        dialog_status(&self.sheet.window)
    }

    /// The groups and the notifications that are in the list.
    pub fn counts(&self) -> [usize; 2] {
        self.page.borrow().as_ref().map_or([0; 2], |page| {
            [recent::groups(&page.rows).len(), page.rows.len()]
        })
    }

    /// What tells the service that these notifications were seen.
    pub fn seen(&self) -> Option<Command> {
        let page = self.page.borrow();
        let page = page.as_ref()?;
        let unread = page.rows.iter().filter(|row| row.unread);
        match page.options.read.as_str() {
            "mark-all-read" => Some(Command::All(page.owner.clone())),
            "mark-shown-read" => {
                let ids: Vec<_> = unread.map(|row| row.id.clone()).collect();
                (!ids.is_empty()).then(|| Command::Mark(page.owner.clone(), ids))
            }
            _ => None,
        }
    }

    /// Build the contents again if they or their relative times are out of date.
    pub fn update(self: &Rc<Self>, app: &Rc<App>) -> Result<()> {
        let now = recent::now();
        let minute = now.div_euclid(60);
        if self.minute.replace(minute) == minute && !self.stale.get() {
            self.lower_cards(app)?;
            return self.restore();
        }
        self.stale.set(false);
        let Some(indicator) = self.indicator.upgrade() else {
            return Ok(());
        };
        let state = indicator.state.borrow().clone();
        if let Some(focus) = self.focused() {
            self.focus.replace(Some(focus));
        }
        self.stops.borrow_mut().clear();
        self.behind.borrow_mut().clear();
        for part in &self.contents {
            clear(part)?;
        }
        if !self.brief {
            self.build_header(&state)?;
        }
        if self.view.borrow().muted {
            self.build_muted(app, &state)?;
        } else {
            self.build_list(app, &state, now)?;
        }
        if !self.brief {
            self.build_footer(&state)?;
        }
        for part in &self.contents {
            part.widget().show_all()?;
        }
        for (header, name, width) in self.names.take() {
            let extra = header.widget().get_preferred_width()?.natural - width;
            if extra > 0 {
                let name_width = name.widget().get_preferred_width()?.natural - extra;
                name.set_max_width_chars(1);
                name.widget().set_size_request(name_width.max(0), -1);
            }
        }
        self.fit(app)
    }

    /// Size the popup for its contents.
    fn fit(&self, app: &App) -> Result<()> {
        let (parts, width, mut height) = if self.brief {
            (1..2, INNER, 2 * i32::from(PAD))
        } else {
            (0..3, WIDTH, 0)
        };
        for part in &self.contents[parts] {
            height += part.widget().get_preferred_height_for_width(width)?.natural;
        }
        let least = if self.brief { 0 } else { LEAST_HEIGHT };
        let size = (WIDTH, height.clamp(least, POPUP_MAX_HEIGHT));
        let beside = |size| -> Result<_> {
            let place = beside_panel(
                &self.place.placement,
                self.place.edge,
                self.place.button,
                size,
            )?;
            Ok(place.ok_or("No room beside the panel")?)
        };
        // The rest of a larger window would take clicks from the one below.
        let most = if self.brief {
            size
        } else {
            (WIDTH, POPUP_MAX_HEIGHT)
        };
        self.sheet.place_within(app, beside(size)?, beside(most)?)?;
        let glass = self.sheet.area();
        let root = self.root.widget();
        root.set_margins(margins([glass.x as i16, glass.y as i16, 0, 0]));
        root.set_size_request(glass.width, glass.height);
        root.set_alignment(WidgetLayoutAxis::Vertical, WidgetAlignment::Start);
        Ok(())
    }

    fn focused(&self) -> Option<(usize, String)> {
        let stops = self.stops.borrow();
        let index = stops.iter().position(|stop| stop.is_focus())?;
        Some((index, stops[index].get_name().to_string()))
    }

    /// Put cards that are buttons below the buttons in them, which get no clicks otherwise. A card
    /// can be lowered only once it is shown.
    pub fn lower_cards(&self, app: &App) -> Result<()> {
        let cards = self.behind.take();
        let (shown, waiting): (Vec<_>, _) = cards
            .into_iter()
            .partition(|card| card.widget().get_mapped());
        self.behind.replace(waiting);
        for window in shown.iter().filter_map(Button::get_event_window) {
            let context = app.runtime.context();
            context.wait_future(window.lower(), NATIVE_TIMEOUT)??;
        }
        Ok(())
    }

    /// Focus the control that replaced the focused one, or the one now in its place. This is a
    /// step later than the change, when the new controls have their places.
    fn restore(&self) -> Result<()> {
        let Some((index, name)) = self.focus.take() else {
            return Ok(());
        };
        let stops = self.stops.borrow();
        let same = stops.iter().find(|stop| *stop.get_name() == *name);
        if let Some(stop) = same.or_else(|| stops.get(index)).or_else(|| stops.last()) {
            stop.grab_focus()?;
        }
        Ok(())
    }

    fn button(
        self: &Rc<Self>,
        name: &str,
        title: &str,
        child: impl WidgetObject,
        action: impl Fn(&Rc<Self>) + 'static,
    ) -> Result<Button> {
        let button = Button::new("");
        button.set_child(Some(&OwnedWidget::new(child)))?;
        let widget = button.widget();
        widget.set_name(Some(name))?;
        settings_access::name(&widget, title)?;
        widget.set_focus_on_click(false)?;
        align(&widget, WidgetAlignment::Center)?;
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                action(&this);
            }
        })?;
        self.stops.borrow_mut().push(widget.clone());
        Ok(button)
    }

    fn symbol_button(
        self: &Rc<Self>,
        name: &str,
        title: &str,
        shape: &str,
        action: impl Fn(&Rc<Self>) + 'static,
    ) -> Result<Button> {
        let button = self.button(name, title, outline(shape, INK, SMALL_SYMBOL)?, action)?;
        class(&button.widget(), "notification-symbol")?;
        button.widget().set_tooltip_text(Some(title))?;
        Ok(button)
    }

    fn send(&self, command: Command) {
        if let (Some(indicator), Some(app)) = (self.indicator.upgrade(), self.app.upgrade()) {
            app.report(indicator.send(&app, command));
        }
    }

    fn change(&self, change: impl FnOnce(&mut View)) {
        change(&mut self.view.borrow_mut());
        self.stale.set(true);
    }

    /// Go to the notifications or to the muted applications.
    fn turn(&self, muted: bool) {
        self.change(|view| {
            *view = View {
                muted,
                expanded: std::mem::take(&mut view.expanded),
                ..Default::default()
            }
        });
        if let Some(app) = self.app.upgrade() {
            app.report(self.scroll.vadjustment().set_value(0.).map_err(Into::into));
        }
    }

    fn owner(&self) -> Option<String> {
        Some(self.page.borrow().as_ref()?.owner.clone())
    }

    fn dismiss(&self, id: &str) {
        let Some(owner) = self.owner() else { return };
        if let Some(page) = self.page.borrow_mut().as_mut() {
            page.rows.retain(|row| row.id != id);
        }
        self.stale.set(true);
        self.send(Command::Delete(owner, vec![id.to_owned()]));
    }

    /// Run an action. The popup closes, because the application may open a window.
    fn answer(&self, id: &str, action: &str) {
        if let Some(owner) = self.owner() {
            self.send(Command::Invoke(owner, id.to_owned(), action.to_owned()));
            self.close();
        }
    }

    fn mark_read(&self, id: &str) {
        let Some(owner) = self.owner() else { return };
        if self.brief {
            self.send(Command::Mark(owner, vec![id.to_owned()]));
            return self.close();
        }
        let mut changed = false;
        if let Some(page) = self.page.borrow_mut().as_mut() {
            for row in page.rows.iter_mut().filter(|row| row.id == id) {
                changed = std::mem::take(&mut row.unread);
            }
        }
        if changed {
            self.stale.set(true);
            self.send(Command::Mark(owner, vec![id.to_owned()]));
        }
    }

    fn build_header(self: &Rc<Self>, state: &State) -> Result<()> {
        let words = text();
        let header = &self.contents[0];
        let muted = self.view.borrow().muted;
        if muted {
            let back =
                self.symbol_button("notification-back", words.back, images::BACK, |this| {
                    this.turn(false)
                })?;
            pack(header, back)?;
        }
        let title = if muted { words.muted } else { words.title };
        fill(header, line(title, "notification-title", 1)?)?;
        let quiet = state.options.rules.quiet();
        let name = if quiet { words.quiet_on } else { words.quiet };
        let moon = self.symbol_button("notification-quiet", name, images::MOON, |this| {
            this.send(Command::Toggle)
        })?;
        if quiet {
            moon.set_child(Some(&OwnedWidget::new(outline(
                images::MOON,
                "#ffffff",
                SMALL_SYMBOL,
            )?)))?;
            class(&moon.widget(), "notification-chosen")?;
        }
        pack(header, moon)?;
        let close =
            self.symbol_button("notification-close", words.close, images::CROSS, |this| {
                this.close()
            })?;
        pack(header, close)
    }

    fn build_footer(self: &Rc<Self>, state: &State) -> Result<()> {
        let words = text();
        let footer = &self.contents[2];
        let border = Separator::new(BoxOrientation::Horizontal);
        class(&border.widget(), "notification-border")?;
        pack(footer, border)?;
        let bar = row();
        let settings = self.symbol_button(
            "notification-settings",
            words.settings,
            images::SLIDERS,
            |this| {
                if let Some(app) = this.app.upgrade() {
                    app.report(launch_notification_settings());
                }
                this.close();
            },
        )?;
        pack(&bar, settings)?;
        let view = self.view.borrow();
        let muted = state.options.rules.restricted().count();
        if muted > 0 && !view.muted && !view.confirm {
            let title = format!("{} · {muted}", words.muted);
            let label = line(&title, "notification-dim", 1)?;
            let show = self.button("notification-muted", &title, label, |this| this.turn(true))?;
            class(&show.widget(), "notification-action")?;
            pack(&bar, show)?;
        }
        fill(&bar, row())?;
        let any = self
            .page
            .borrow()
            .as_ref()
            .is_some_and(|page| !page.rows.is_empty());
        if view.confirm {
            pack(&bar, line(words.confirm, "notification-dim", 1)?)?;
            let label = Label::new(words.cancel);
            let cancel = self.button("notification-cancel", words.cancel, label, |this| {
                this.change(|view| view.confirm = false)
            })?;
            class(&cancel.widget(), "notification-action")?;
            pack(&bar, cancel)?;
        }
        if any && !view.muted {
            let content = row();
            pack(&content, outline(images::TRASH, INK, SYMBOL)?)?;
            pack(&content, Label::new(words.clear))?;
            let skip = state.options.skip_prompt;
            let clear = self.button("notification-clear", words.clear, content, move |this| {
                let confirmed = this.view.borrow().confirm;
                if skip || confirmed {
                    if let Some(owner) = this.owner() {
                        this.send(Command::Clear(owner));
                    }
                }
                this.change(|view| view.confirm = !skip && !confirmed);
            })?;
            class(&clear.widget(), "notification-action")?;
            pack(&bar, clear)?;
        }
        pack(footer, bar)
    }
}
