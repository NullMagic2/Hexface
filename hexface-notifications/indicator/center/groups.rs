//! Module: hexface.notifications.indicator.center.groups
//! Purpose: List the notifications of each application and the applications without them.
//! Created: 2026-12-22
//! Architecture: A part of the popup in the center module. A group shows its newest
//! notification until it is opened, and a card with the rules for its application.
use super::*;

const UNDER_HEIGHT: i32 = 7;
const EMPTY_SYMBOL: u32 = 48;
const TITLE_CHARS: usize = 60;
use crate::session_host::window_kit::SECONDARY_BUTTON;
const KEY_MENU: u32 = 0xff67;

impl Center {
    /// The name and the picture of a sender. The newest notification helps with unknown ones.
    fn look(
        &self,
        app: &App,
        sender: &str,
        newest: Option<&Row>,
        size: u32,
    ) -> Result<(String, Image)> {
        let scale = self.place.placement.scale;
        let edge = scale.snap_edge(size.into())?.max(1) as u32;
        let known = app.application_icons.borrow_mut().installed(sender, edge);
        let image = match &known {
            Some(look) => {
                let size = PixelDimensions::new(size, size)?;
                Image::new_from_scaled_pixels(look.icon.clone(), size)?
            }
            None => {
                let saved = newest.map_or("", |row| &row.icon);
                images::history_icon(app, saved, size, scale)?
            }
        };
        let name = known.and_then(|look| look.name);
        let name = name.unwrap_or_else(|| newest.map_or(sender, |row| &row.app).to_owned());
        let name = if name.trim().is_empty() {
            text().unknown.to_owned()
        } else {
            recent::plain(&name, TITLE_CHARS)
        };
        Ok((name, image))
    }

    fn build_empty(&self, message: &str) -> Result<()> {
        let list = &self.contents[1];
        let empty = column(GAP);
        align(&empty.widget(), WidgetAlignment::Center)?;
        empty
            .widget()
            .set_margins(margins([0, 2 * PAD, 0, 2 * PAD]));
        class(&empty.widget(), "notification-empty")?;
        pack(&empty, outline(images::BELL, INK, EMPTY_SYMBOL)?)?;
        let label = Label::new(message);
        label.set_line_wrap(true)?;
        class(&label.widget(), "notification-dim")?;
        pack(&empty, label)?;
        fill(list, empty)
    }

    pub(super) fn build_muted(self: &Rc<Self>, app: &App, state: &State) -> Result<()> {
        let words = text();
        let rules = &state.options.rules;
        for sender in rules.restricted() {
            let content = row();
            let (name, image) = self.look(app, sender, None, state.options.size)?;
            pack(&content, image)?;
            let about = column(0);
            align(&about.widget(), WidgetAlignment::Center)?;
            pack(&about, line(&name, "notification-name", 1)?)?;
            let how = match rules.treatment(sender) {
                Treatment::Ignore => words.ignored,
                _ => words.silenced,
            };
            pack(&about, line(how, "notification-dim", 1)?)?;
            fill(&content, about)?;
            let title = format!("{} · {name}", words.show_again);
            let (id, label) = (sender.to_owned(), Label::new(words.show_again));
            let name = format!("notification-show-{sender}");
            let show = self.button(&name, &title, label, move |this| {
                this.send(Command::Treat(id.clone(), Treatment::Show, true));
            })?;
            class(&show.widget(), "notification-action")?;
            pack(&content, show)?;
            pack(&self.contents[1], card(content)?)?;
        }
        if rules.restricted().next().is_none() {
            self.build_empty(words.none_muted)?;
        }
        Ok(())
    }

    pub(super) fn build_list(self: &Rc<Self>, app: &App, state: &State, now: i64) -> Result<()> {
        let words = text();
        let page = self.page.borrow();
        let Some(page) = page.as_ref() else {
            return self.build_empty(words.unavailable);
        };
        for group in recent::groups(&page.rows) {
            if self.brief {
                self.build_news(app, state, &group, now)?;
            } else {
                self.build_group(app, state, &group, now)?;
            }
        }
        if page.rows.is_empty() {
            self.build_empty(if page.options.unread_only {
                words.none_unread
            } else {
                words.empty
            })?;
        }
        Ok(())
    }

    fn build_group(
        self: &Rc<Self>,
        app: &App,
        state: &State,
        group: &Group,
        now: i64,
    ) -> Result<()> {
        let list = &self.contents[1];
        let several = group.rows.len() > 1;
        let (expanded, options) = {
            let view = self.view.borrow();
            let options = view.options.as_deref() == Some(group.sender);
            (several && view.expanded.contains(group.sender), options)
        };
        let block = column(GAP);
        pack(&block, self.group_header(app, state, group, now, expanded)?)?;
        if options {
            pack(&block, self.options_card(state, group.sender)?)?;
        }
        let shown = if expanded { group.rows.len() } else { 1 };
        let cards = column(if expanded { GAP } else { 0 });
        for row in &group.rows[..shown] {
            let time = (expanded).then(|| self.time(state, row, now));
            pack(&cards, self.notice(row, time)?)?;
        }
        if several && !expanded {
            let under = shape("notification-under", 0, UNDER_HEIGHT)?;
            under.widget().set_margins(margins([PAD, 0, PAD, 0]));
            pack(&cards, under)?;
        }
        pack(&block, cards)?;
        pack(list, block)
    }

    /// The notifications of a sender that have just arrived.
    fn build_news(
        self: &Rc<Self>,
        app: &App,
        state: &State,
        group: &Group,
        now: i64,
    ) -> Result<()> {
        let block = column(GAP);
        let (_, header) = self.sender_row(app, state, group, now, INNER)?;
        pack(&block, header)?;
        for row in &group.rows {
            pack(&block, self.notice(row, None)?)?;
        }
        pack(&self.contents[1], block)
    }

    fn time(&self, state: &State, row: &Row, now: i64) -> String {
        let words = text();
        match state.options.format.as_str() {
            mode @ ("iso8601" | "custom") => {
                recent::stamp(row.seconds, now, mode, &state.options.custom)
            }
            _ => recent::short_time(row.seconds, now, [words.now, words.yesterday]),
        }
    }

    /// The name of a sender, and a line with its picture and the time of its newest one.
    fn sender_row(
        &self,
        app: &App,
        state: &State,
        group: &Group,
        now: i64,
        width: i32,
    ) -> Result<(String, WidgetBox)> {
        let (sender, newest) = (group.sender, group.rows[0]);
        let (name, image) = self.look(app, sender, Some(newest), state.options.size)?;
        let content = row();
        pack(&content, image)?;
        let label = line(&name, "notification-name", 1)?;
        pack(&content, label.clone())?;
        if group.rows.len() > 1 {
            let count = Label::new(group.rows.len().to_string());
            class(&count.widget(), "notification-count")?;
            align(&count.widget(), WidgetAlignment::Center)?;
            pack(&content, count)?;
        }
        if state.options.rules.treatment(sender) != Treatment::Show {
            pack(&content, outline(images::QUIET_BELL, INK, SMALL_SYMBOL)?)?;
        }
        let time = line(&self.time(state, newest, now), "notification-dim", 1)?;
        content.pack_end(OwnedWidget::new(time), false, true, 0)?;
        content.widget().set_size_request(width, -1);
        self.names
            .borrow_mut()
            .push((content.clone(), label, width));
        Ok((name, content))
    }

    /// Open or close the group, or its options where there is nothing to open.
    fn group_header(
        self: &Rc<Self>,
        app: &App,
        state: &State,
        group: &Group,
        now: i64,
        expanded: bool,
    ) -> Result<WidgetBox> {
        let words = text();
        let sender = group.sender;
        let several = group.rows.len() > 1;
        let toggle_options = |sender: &str| {
            let sender = sender.to_owned();
            move |this: &Rc<Self>| {
                this.change(|view| {
                    let open = view.options.as_ref() == Some(&sender);
                    view.options = (!open).then(|| sender.clone());
                })
            }
        };
        let toggle_group = {
            let sender = sender.to_owned();
            move |this: &Rc<Self>| {
                this.change(|view| {
                    if !view.expanded.remove(&sender) {
                        view.expanded.insert(sender.clone());
                    }
                })
            }
        };
        let buttons = if several { 2 } else { 1 };
        let width = INNER - 2 * ROW_PAD - buttons * SYMBOL_BUTTON;
        let (name, content) = self.sender_row(app, state, group, now, width)?;
        let head = format!("notification-group-{sender}");
        let header = if several {
            let title = format!("{name} · {}", group.rows.len());
            self.button(&head, &title, content, toggle_group.clone())?
        } else {
            self.button(&head, &name, content, toggle_options(sender))?
        };
        class(&header.widget(), "notification-head")?;
        let bar = WidgetBox::new(BoxOrientation::Horizontal, 0);
        fill(&bar, header.clone())?;
        let title = format!("{} {name}", words.options);
        let more = format!("notification-options-{sender}");
        let more = self.symbol_button(&more, &title, images::MORE, toggle_options(sender))?;
        for button in [&header, &more] {
            let (weak, toggle) = (Rc::downgrade(self), toggle_options(sender));
            let open = Rc::new(move || {
                if let Some(this) = weak.upgrade() {
                    toggle(&this);
                }
            });
            let press = open.clone();
            let widget = button.widget();
            widget.connect_specific_event(WidgetEventKind::ButtonPress, move |event| {
                let secondary = event.event.get_button() == Some(SECONDARY_BUTTON);
                if secondary {
                    press();
                }
                secondary
            })?;
            widget.connect_specific_event(WidgetEventKind::KeyPress, move |event| {
                let menu = event.event.get_keyval() == Some(KEY_MENU);
                if menu {
                    open();
                }
                menu
            })?;
        }
        pack(&bar, more)?;
        if several {
            let (title, shape) = if expanded {
                (words.collapse, images::UP)
            } else {
                (words.expand, images::DOWN)
            };
            let title = format!("{title} · {name}");
            let unfold = format!("notification-unfold-{sender}");
            pack(
                &bar,
                self.symbol_button(&unfold, &title, shape, toggle_group)?,
            )?;
        }
        Ok(bar)
    }

    /// What this application may do, below its header.
    fn options_card(self: &Rc<Self>, state: &State, sender: &str) -> Result<WidgetBox> {
        let words = text();
        let rules = &state.options.rules;
        let (current, urgent) = (rules.treatment(sender), rules.urgent(sender));
        let options = column(2);
        let option = |name: &str, title: &str, shape: &str, on: bool, command: Command| {
            let content = row();
            let chosen = on.then(|| images::chosen(shape));
            pack(
                &content,
                outline(chosen.as_deref().unwrap_or(shape), INK, SYMBOL)?,
            )?;
            fill(&content, line(title, "notification-option", 1)?)?;
            let state = if on { words.chosen } else { words.not_chosen };
            let command = RefCell::new(Some(command));
            content.widget().set_size_request(CARD_INNER, -1);
            let button =
                self.button(name, &format!("{title} · {state}"), content, move |this| {
                    if let Some(command) = command.take() {
                        this.send(command);
                    }
                })?;
            class(&button.widget(), "notification-row")?;
            pack(&options, button)
        };
        for (name, title, treatment) in [
            ("notification-rule-show", words.show, Treatment::Show),
            (
                "notification-rule-silence",
                words.silence,
                Treatment::Silence,
            ),
            ("notification-rule-ignore", words.ignore, Treatment::Ignore),
        ] {
            // Ignoring also stops the urgent ones until they are allowed again.
            let urgent = treatment != Treatment::Ignore;
            let command = Command::Treat(sender.to_owned(), treatment, urgent);
            option(name, title, images::ROUND, current == treatment, command)?;
        }
        if current != Treatment::Show {
            let command = Command::Treat(sender.to_owned(), current, !urgent);
            option(
                "notification-rule-urgent",
                words.urgent,
                images::SQUARE,
                urgent,
                command,
            )?;
        }
        if let Some(owner) = self.owner() {
            let content = row();
            pack(&content, outline(images::TRASH, INK, SYMBOL)?)?;
            fill(&content, line(words.forget, "notification-option", 1)?)?;
            content.widget().set_size_request(CARD_INNER, -1);
            let sender = sender.to_owned();
            let forget =
                self.button("notification-forget", words.forget, content, move |this| {
                    this.change(|view| view.options = None);
                    this.send(Command::Forget(owner.clone(), sender.clone()));
                })?;
            class(&forget.widget(), "notification-row")?;
            pack(&options, forget)?;
        }
        card(options)
    }
}
