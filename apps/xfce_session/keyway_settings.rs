//! Keyway's settings window: its layouts, shortcuts and Alt codes, built with HexTk.
//! Every change is saved at once. The layout list is Hexface's own, which the X11 session
//! applies and the Wayland session starts with; everything else is Keyway's configuration.
use super::{
    KeywayConfig, Language, Layouts, Message, Result, code_pages, labels::Labels, launch, text,
};
use crate::{
    keyboard_layout::LayoutList,
    keyway_config::{
        Chord, KeyboardTheme, NumLockPolicy, SwitchOrder, SystemKeyboard, apply_sway_layouts,
        apply_sway_shortcuts, config_mtime,
    },
    session_host::window_kit::{
        self, DIM, align, card, class, clear, column, label, margins, note, pack, page, row,
    },
};
use hextk::{
    Button, ComboBoxText, EntryIconPosition, EventControllerKey, Label, OwnedWidget,
    PropagationPhase, ScrolledWindow, Window,
    application::ApplicationRuntime,
    box_layout::BoxOrientation,
    context::MainLoop,
    dialog::{DialogWindow, ResponseId},
    header_bar::HeaderBar,
    icon_set::IconSize,
    icon_theme::IconTheme,
    list_box::ListBox,
    list_selection::ListSelectionMode,
    scrolled_window::ScrolledWindowEdge,
    search_entry::SearchEntry,
    spinner::Spinner,
    stack::Stack,
    stack_switcher::StackSwitcher,
    style_context::StyleEnvironment,
    switch::Switch,
    widget::{ButtonRelief, WidgetChange},
    widget_box::WidgetBox,
    widget_layout::WidgetAlignment,
};
use std::{
    cell::{Cell, RefCell},
    process::Command,
    rc::Rc,
    sync::mpsc,
    time::Instant,
};

const WIDTH: i32 = 640;
const PAGE_HEIGHT: [i32; 2] = [420, 680];
const CLOSE: ResponseId = ResponseId::CANCEL;

const STYLE: &str = r#"
.keyway-title { font-size: 16px; font-weight: bold; }
.keyway-problem { font-size: 13px; color: #a3122f; }
.keyway-chip { background-color: #e9e8eb; border-radius: 5px; padding: 3px 6px; font-size: 13px; font-weight: bold; }
.keyway-chip.keyway-active { background-color: @accent; color: #ffffff; }
.keyway-key { background-color: #f7f6f8; border: 1px solid #cfcdd4; border-radius: 5px; padding: 2px 8px; font-size: 13px; }
.keyway-banner { background-color: #ffe9b8; padding: 10px 16px; }
"#;

/// The shortcut a row sets.
#[derive(Clone)]
enum Slot {
    Next,
    Previous,
    Direct(String),
}

struct Settings {
    display: String,
    language: Language,
    labels: Labels,
    theme: IconTheme,
    main_loop: MainLoop,
    window: Window,
    runtime: ApplicationRuntime,
    layouts: Rc<Layouts>,
    list: RefCell<Option<LayoutList>>,
    ids: RefCell<Vec<String>>,
    active: RefCell<Option<String>>,
    config: RefCell<KeywayConfig>,
    saved: Cell<Option<std::time::SystemTime>>,
    banner: Label,
    pages: Pages,
}

struct Pages {
    layouts: ListBox,
    add: Button,
    switching: ListBox,
    direct: ListBox,
    code_pages: ListBox,
}

pub(super) fn run(
    runtime: &ApplicationRuntime,
    styles: &StyleEnvironment,
    display: String,
    layouts: Rc<Layouts>,
) -> Result<()> {
    // The Wayland session floats this window by its class.
    let window = window_kit::window(runtime, styles, "keyway", "org.hexface.Keyway", STYLE)?;
    let main_loop = runtime.main_loop();

    let config = KeywayConfig::load();
    let language = super::language(&config);
    let list = LayoutList::connect().ok();
    let ids = match list.as_ref().and_then(LayoutList::ids) {
        Some(ids) => ids,
        None => layouts.ids()?,
    };
    let app = Rc::new(Settings {
        labels: Labels::load(language),
        theme: runtime.window_environment().icon_theme(),
        main_loop: main_loop.clone(),
        window: window.clone(),
        runtime: runtime.clone(),
        active: RefCell::default(),
        ids: RefCell::new(ids),
        list: RefCell::new(list),
        saved: Cell::new(config_mtime()),
        config: RefCell::new(config),
        banner: note("")?,
        pages: Pages {
            layouts: card()?,
            add: Button::new(text(language, Message::AddLayoutButton)),
            switching: card()?,
            direct: card()?,
            code_pages: card()?,
        },
        display,
        language,
        layouts,
    });
    app.build()?;
    app.refresh()?;
    let weak = Rc::downgrade(&app);
    main_loop.timeout_add(150, move || {
        let Some(app) = weak.upgrade() else {
            return false;
        };
        if let Some(error) = app.window.take_native_error() {
            eprintln!("Keyway settings window: {error}");
        }
        let result = app.follow();
        app.report(result);
        true
    })?;
    let quit = main_loop.clone();
    window.widget().connect_changed(move |change| {
        if matches!(change, WidgetChange::Destroyed) {
            quit.main_quit();
        }
    })?;
    window.widget().show_all()?;
    if let Some(error) = window.take_native_error() {
        return Err(error.into());
    }
    main_loop.main()?;
    window.widget().destroy();
    Ok(())
}

impl Settings {
    fn text(&self, message: Message) -> &'static str {
        text(self.language, message)
    }

    fn report(&self, result: Result<()>) {
        if let Err(error) = result {
            eprintln!("Keyway settings: {error}");
            let _ = self.banner.set_text(self.text(Message::SaveFailed));
            let _ = self.banner.widget().set_visible(true);
        }
    }

    /// Runs an action after the current event, as many replace the row that was clicked.
    fn later(self: &Rc<Self>, action: impl Fn(&Rc<Self>) -> Result<()> + 'static) {
        let app = self.clone();
        let queued = self.main_loop.timeout_add(1, move || {
            app.report(action(&app));
            false
        });
        self.report(queued.map(drop).map_err(Into::into));
    }

    fn on_click(
        self: &Rc<Self>,
        button: &Button,
        action: impl Fn(&Rc<Self>) -> Result<()> + 'static,
    ) -> Result<()> {
        let weak = Rc::downgrade(self);
        let action = Rc::new(action);
        button.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                let action = action.clone();
                app.later(move |app| action(app));
            }
        })?;
        Ok(())
    }

    fn build(self: &Rc<Self>) -> Result<()> {
        let stack = Stack::new();
        for (name, title, page) in [
            ("layouts", Message::PageLayouts, self.layouts_page()?),
            ("shortcuts", Message::PageShortcuts, self.shortcuts_page()?),
            ("alt_codes", Message::PageAltCodes, self.alt_codes_page()?),
        ] {
            let title = self.text(title).to_owned();
            stack.add_titled(window_kit::scrolled(page, PAGE_HEIGHT)?, name.into(), title)?;
        }
        let switcher = StackSwitcher::new()?;
        switcher.set_stack(Some(&stack))?;
        let header = HeaderBar::new()?;
        header.set_title(Some(self.text(Message::WindowTitle)))?;
        header.set_custom_title(Some(&OwnedWidget::new(switcher)))?;
        header.set_show_close_button(true);
        self.window
            .set_title(Some(self.text(Message::WindowTitle)))?;
        self.window.set_titlebar(Some(&OwnedWidget::new(header)))?;
        class(&self.banner.widget(), "keyway-banner")?;
        self.banner.widget().set_no_show_all(true)?;
        self.banner.widget().set_visible(false)?;
        let content = column(0);
        content.pack_start(OwnedWidget::new(self.banner.clone()), false, true, 0)?;
        content.pack_start(OwnedWidget::new(stack), true, true, 0)?;
        self.window.set_default_size(WIDTH, -1)?;
        self.window.set_child(Some(&OwnedWidget::new(content)))?;
        Ok(())
    }

    fn layouts_page(self: &Rc<Self>) -> Result<WidgetBox> {
        let page = page()?;
        self.section(&page, Message::YourLayouts, Some(Message::YourLayoutsNote))?;
        pack(&page, self.pages.layouts.clone())?;
        class(&self.pages.add.widget(), "suggested-action")?;
        self.on_click(&self.pages.add, |app| app.open_picker())?;
        let line = WidgetBox::new(BoxOrientation::Horizontal, 0);
        line.pack_end(OwnedWidget::new(self.pages.add.clone()), false, false, 0)?;
        pack(&page, line)?;

        self.section(&page, Message::Options, None)?;
        let options = card()?;
        let per_window = self
            .list
            .borrow()
            .as_ref()
            .is_some_and(LayoutList::per_window);
        self.switch_row(
            &options,
            Message::PerWindow,
            Some(Message::PerWindowNote),
            per_window,
            |app, on| match &mut *app.list.borrow_mut() {
                Some(list) => Ok(list.set_per_window(on)?),
                None => Err("The settings service is not available".into()),
            },
        )?;
        let config = self.config.borrow().clone();
        self.switch_row(
            &options,
            Message::ShowFlags,
            Some(Message::ShowFlagsNote),
            config.indicator_flags,
            |app, on| {
                app.change(|config| config.indicator_flags = on)?;
                app.show_layouts()
            },
        )?;
        self.choice_row(
            &options,
            Message::KeyboardColors,
            Some(Message::KeyboardColorsNote),
            [Message::ThemeLight, Message::ThemeDark],
            config.keyboard_theme == KeyboardTheme::Dark,
            |config, dark| {
                config.keyboard_theme = if dark {
                    KeyboardTheme::Dark
                } else {
                    KeyboardTheme::Light
                };
            },
        )?;
        let open = Button::new(self.text(Message::Open));
        self.on_click(&open, |app| {
            launch(&app.display, &["--accessibility-settings"])
        })?;
        options.insert(
            row(
                self.text(Message::SystemKeyboard),
                Some(&note(self.text(Message::SystemKeyboardNote))?),
                None,
                Some(OwnedWidget::new(open)),
            )?,
            -1,
        )?;
        if Command::new("keyway").arg("--help").output().is_ok() {
            self.restart_row(&options)?;
        }
        pack(&page, options)?;
        Ok(page)
    }

    fn shortcuts_page(self: &Rc<Self>) -> Result<WidgetBox> {
        let page = page()?;
        self.section(&page, Message::Switching, Some(Message::SwitchingNote))?;
        pack(&page, self.pages.switching.clone())?;
        let order = card()?;
        self.choice_row(
            &order,
            Message::SwitchingOrder,
            None,
            [Message::OrderList, Message::OrderRecent],
            self.config.borrow().order == SwitchOrder::Recent,
            |config, recent| {
                config.order = if recent {
                    SwitchOrder::Recent
                } else {
                    SwitchOrder::List
                };
            },
        )?;
        pack(&page, order)?;
        self.section(
            &page,
            Message::JumpToLayout,
            Some(Message::JumpToLayoutNote),
        )?;
        pack(&page, self.pages.direct.clone())?;
        Ok(page)
    }

    fn alt_codes_page(self: &Rc<Self>) -> Result<WidgetBox> {
        let page = page()?;
        let config = self.config.borrow().clone();
        self.section(&page, Message::AltCodes, Some(Message::AltCodesNote))?;
        let options = card()?;
        self.switch_row(
            &options,
            Message::TypeByCode,
            None,
            config.alt_codes_enabled,
            |app, on| app.change(|config| config.alt_codes_enabled = on),
        )?;
        self.choice_row(
            &options,
            Message::NumLock,
            Some(Message::NumLockNote),
            [Message::NumLockIgnored, Message::NumLockRequired],
            config.alt_codes_numlock == NumLockPolicy::Required,
            |config, required| {
                config.alt_codes_numlock = if required {
                    NumLockPolicy::Required
                } else {
                    NumLockPolicy::Ignored
                };
            },
        )?;
        self.switch_row(
            &options,
            Message::HexCodes,
            Some(Message::HexCodesNote),
            config.alt_codes_hex_numpad,
            |app, on| app.change(|config| config.alt_codes_hex_numpad = on),
        )?;
        self.switch_row(
            &options,
            Message::UnicodeCodes,
            Some(Message::UnicodeCodesNote),
            config.alt_codes_unicode_above_255,
            |app, on| app.change(|config| config.alt_codes_unicode_above_255 = on),
        )?;
        pack(&page, options)?;
        self.section(&page, Message::CodePages, Some(Message::CodePagesNote))?;
        pack(&page, self.pages.code_pages.clone())?;
        Ok(page)
    }

    fn section(&self, page: &WidgetBox, title: Message, about: Option<Message>) -> Result<()> {
        let section = column(2);
        section.widget().set_margins(margins([0, 6, 0, 0]))?;
        let title = label(self.text(title))?;
        class(&title.widget(), "keyway-title")?;
        pack(&section, title)?;
        if let Some(about) = about {
            pack(&section, note(self.text(about))?)?;
        }
        pack(page, section)
    }

    fn switch_row(
        self: &Rc<Self>,
        card: &ListBox,
        title: Message,
        about: Option<Message>,
        on: bool,
        apply: impl Fn(&Rc<Self>, bool) -> Result<()> + 'static,
    ) -> Result<()> {
        let title = self.text(title);
        let about = about.map(|about| note(self.text(about))).transpose()?;
        let switch = Switch::new();
        switch.set_active(on)?;
        switch.widget().get_accessible()?.set_name(Some(title));
        let weak = Rc::downgrade(self);
        let known = Cell::new(on);
        switch.on_changed(move |change| {
            let on = change.current.active;
            if known.replace(on) != on
                && let Some(app) = weak.upgrade()
            {
                app.report(apply(&app, on));
            }
        });
        let switch = OwnedWidget::new(switch);
        card.insert(row(title, about.as_ref(), None, Some(switch))?, -1)?;
        Ok(())
    }

    /// A row that chooses between two values. The second is chosen while `second` is true.
    fn choice_row(
        self: &Rc<Self>,
        card: &ListBox,
        title: Message,
        about: Option<Message>,
        names: [Message; 2],
        second: bool,
        apply: impl Fn(&mut KeywayConfig, bool) + 'static,
    ) -> Result<()> {
        let title = self.text(title);
        let about = about.map(|about| note(self.text(about))).transpose()?;
        let choice = ComboBoxText::new()?;
        for name in names {
            choice.append_text(self.text(name))?;
        }
        choice.set_active(Some(usize::from(second)))?;
        choice.widget().get_accessible()?.set_name(Some(title));
        let (weak, combo) = (Rc::downgrade(self), choice.clone());
        choice.connect_changed(move |_| {
            if let (Some(app), Some(chosen)) = (weak.upgrade(), combo.active()) {
                app.report(app.change(|config| apply(config, chosen == 1)));
            }
        });
        let choice = OwnedWidget::new(choice);
        card.insert(row(title, about.as_ref(), None, Some(choice))?, -1)?;
        Ok(())
    }

    /// Restarts Keyway's own services away from this thread, as systemctl asks for a password
    /// for as long as the person leaves it open.
    fn restart_row(self: &Rc<Self>, card: &ListBox) -> Result<()> {
        let about = note(self.text(Message::RestartKeywayNote))?;
        let button = Button::new(self.text(Message::Restart));
        let spinner = Spinner::new();
        let done = note(self.text(Message::Restarted))?;
        let holder = WidgetBox::new(BoxOrientation::Horizontal, 10);
        for widget in [&spinner.widget(), done.widget()] {
            widget.set_no_show_all(true)?;
            widget.set_visible(false)?;
        }
        holder.pack_start(OwnedWidget::new(spinner.clone()), false, false, 0)?;
        holder.pack_start(OwnedWidget::new(done.clone()), false, false, 0)?;
        holder.pack_start(OwnedWidget::new(button.clone()), false, false, 0)?;
        let shown = about.clone();
        let clicked = button.clone();
        self.on_click(&button, move |app| {
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = sender.send(restart_services());
            });
            clicked.widget().set_sensitive(false)?;
            done.widget().set_visible(false)?;
            spinner.widget().set_visible(true)?;
            spinner.start()?;
            let (button, spinner, done, about) = (
                clicked.clone(),
                spinner.clone(),
                done.clone(),
                shown.clone(),
            );
            let weak = Rc::downgrade(app);
            app.main_loop.timeout_add(100, move || {
                let (Some(app), Ok(failures)) = (weak.upgrade(), receiver.try_recv()) else {
                    return true;
                };
                app.report((|| {
                    spinner.stop()?;
                    spinner.widget().set_visible(false)?;
                    button.widget().set_sensitive(true)?;
                    done.widget().set_visible(failures.is_empty())?;
                    let style = about.widget().get_style_context()?;
                    if failures.is_empty() {
                        about.set_text(app.text(Message::RestartKeywayNote))?;
                        style.remove_class("keyway-problem");
                        style.add_class(DIM)?;
                    } else {
                        let mut reasons = app.text(Message::RestartIncomplete).to_owned();
                        for (part, reason) in failures {
                            reasons += &format!("\n{}: {reason}", app.text(part));
                        }
                        about.set_text(reasons)?;
                        style.remove_class(DIM);
                        style.add_class("keyway-problem")?;
                    }
                    Ok(())
                })());
                false
            })?;
            Ok(())
        })?;
        let title = self.text(Message::RestartKeyway);
        card.insert(
            row(title, Some(&about), None, Some(OwnedWidget::new(holder)))?,
            -1,
        )?;
        Ok(())
    }

    /// Saves a change at once and gives running shortcuts the new configuration.
    fn change(&self, change: impl FnOnce(&mut KeywayConfig)) -> Result<()> {
        let old = self.config.borrow().clone();
        // The taskbar menu may have saved a language since this window read the file.
        let mut new = KeywayConfig::load();
        change(&mut new);
        if new == old {
            return Ok(());
        }
        new.save()?;
        self.saved.set(config_mtime());
        if self.display.is_empty() {
            apply_sway_shortcuts(&old, &new)?;
        } else if (&old.next, &old.previous) != (&new.next, &new.previous) {
            // Only a Keyway with the desktop interface keeps shortcuts of its own on X11.
            let previous = new.previous.as_deref().unwrap_or_default();
            let _ = super::agent(&self.display, &["shortcuts", &new.next, previous]);
        }
        self.config.replace(new);
        Ok(())
    }

    /// Follows the layout in use, and changes made outside this window.
    fn follow(self: &Rc<Self>) -> Result<()> {
        let mut changed = false;
        if self.layouts.changed()? || self.active.borrow().is_none() {
            let active = self
                .layouts
                .ids()?
                .into_iter()
                .nth(self.layouts.group()?.into());
            changed = self.active.replace(active.clone()) != active;
        }
        let list = match &mut *self.list.borrow_mut() {
            Some(list) => list.update().then(|| list.ids()).flatten(),
            None => None,
        };
        if let Some(ids) = list.filter(|ids| *ids != *self.ids.borrow()) {
            self.ids.replace(ids);
            changed = true;
        }
        let saved = config_mtime();
        if self.saved.replace(saved) != saved {
            self.config.replace(KeywayConfig::load());
            changed = true;
        }
        if changed { self.refresh() } else { Ok(()) }
    }

    fn refresh(self: &Rc<Self>) -> Result<()> {
        self.show_layouts()?;
        self.show_shortcuts()?;
        clear(&self.pages.code_pages)?;
        for id in &*self.ids.borrow() {
            let pages = code_pages::of(id, &self.config.borrow());
            let numbers = note(&format!("OEM {} · ANSI {}", pages.oem, pages.ansi))?;
            let examples = note(&code_pages::examples(pages))?;
            examples.set_line_wrap(false)?;
            let examples = Some(OwnedWidget::new(examples));
            let row = row(&self.labels.name(id), Some(&numbers), None, examples)?;
            self.pages.code_pages.insert(row, -1)?;
        }
        self.pages.code_pages.widget().show_all()?;
        Ok(())
    }

    /// The layout's flag, if shown, and its code. A layout without a flag keeps the space.
    fn badge(&self, id: &str, active: bool) -> Result<OwnedWidget> {
        let badge = WidgetBox::new(BoxOrientation::Horizontal, 8);
        if self.config.borrow().indicator_flags {
            let flag = self.labels.flag(&self.theme, id).unwrap_or_default();
            flag.widget().set_size_request(24, 18)?;
            align(&flag.widget(), WidgetAlignment::Center)?;
            badge.pack_start(OwnedWidget::new(flag), false, false, 0)?;
        }
        let code = Label::new(self.labels.code(id));
        class(&code.widget(), "keyway-chip")?;
        if active {
            class(&code.widget(), "keyway-active")?;
        }
        code.widget().set_size_request(52, -1)?;
        align(&code.widget(), WidgetAlignment::Center)?;
        badge.pack_start(OwnedWidget::new(code), false, false, 0)?;
        Ok(OwnedWidget::new(badge))
    }

    fn show_layouts(self: &Rc<Self>) -> Result<()> {
        clear(&self.pages.layouts)?;
        let ids = self.ids.borrow().clone();
        for (index, id) in ids.iter().enumerate() {
            let in_use = self.active.borrow().as_ref() == Some(id);
            let actions = WidgetBox::new(BoxOrientation::Horizontal, 2);
            if in_use {
                let mark = note(self.text(Message::InUse))?;
                actions.pack_start(OwnedWidget::new(mark), false, false, 8)?;
            }
            type Edit = fn(&mut Vec<String>, usize);
            let buttons: [(&str, Message, bool, Edit); 3] = [
                ("go-up-symbolic", Message::MoveUp, index > 0, |ids, i| {
                    ids.swap(i, i - 1)
                }),
                (
                    "go-down-symbolic",
                    Message::MoveDown,
                    index + 1 < ids.len(),
                    |ids, i| ids.swap(i, i + 1),
                ),
                (
                    "user-trash-symbolic",
                    Message::RemoveLayout,
                    ids.len() > 1,
                    |ids, i| drop(ids.remove(i)),
                ),
            ];
            for (icon, about, enabled, edit) in buttons {
                let button = Button::new_from_icon_name(
                    Some(icon),
                    IconSize::BUTTON,
                    Rc::new(self.theme.clone()),
                )?;
                button.set_relief(ButtonRelief::None)?;
                let about = self.text(about);
                button.widget().set_tooltip_text(Some(about))?;
                button.widget().get_accessible()?.set_name(Some(about));
                button.widget().set_sensitive(enabled)?;
                let before = ids.clone();
                self.on_click(&button, move |app| {
                    // Ignore a click on a row that has just been replaced.
                    if *app.ids.borrow() != before {
                        return Ok(());
                    }
                    let mut ids = before.clone();
                    edit(&mut ids, index);
                    app.set_layouts(ids)
                })?;
                actions.pack_start(OwnedWidget::new(button), false, false, 0)?;
            }
            let row = row(
                &self.labels.name(id),
                Some(&note(id)?),
                Some(self.badge(id, in_use)?),
                Some(OwnedWidget::new(actions)),
            )?;
            self.pages.layouts.insert(row, -1)?;
        }
        self.pages.layouts.widget().show_all()?;
        let full = ids.len() >= LayoutList::LIMIT;
        let add = self.pages.add.widget();
        add.set_sensitive(!full && self.list.borrow().is_some())?;
        add.set_tooltip_text(full.then(|| self.text(Message::LayoutLimitReached)))?;
        Ok(())
    }

    fn set_layouts(self: &Rc<Self>, ids: Vec<String>) -> Result<()> {
        let model = SystemKeyboard::load().model;
        match &mut *self.list.borrow_mut() {
            Some(list) => list.set_ids(&ids, &model)?,
            None => return Err("The settings service is not available".into()),
        }
        if self.display.is_empty() {
            apply_sway_layouts(&ids);
        }
        self.ids.replace(ids);
        self.refresh()
    }

    fn show_shortcuts(self: &Rc<Self>) -> Result<()> {
        clear(&self.pages.switching)?;
        clear(&self.pages.direct)?;
        let config = self.config.borrow().clone();
        let next = Some(config.next.as_str()).filter(|chord| !chord.is_empty());
        let release = note(self.text(Message::ReleaseNote))?;
        let title = self.text(Message::NextLayout);
        self.shortcut_row(
            &self.pages.switching,
            title,
            Some(&release),
            next,
            Slot::Next,
        )?;
        let title = self.text(Message::PreviousLayout);
        let previous = config.previous.as_deref();
        self.shortcut_row(&self.pages.switching, title, None, previous, Slot::Previous)?;
        for id in &*self.ids.borrow() {
            let chord = config.direct.get(id).map(String::as_str);
            let slot = Slot::Direct(id.clone());
            self.shortcut_row(&self.pages.direct, &self.labels.name(id), None, chord, slot)?;
        }
        self.pages.switching.widget().show_all()?;
        self.pages.direct.widget().show_all()?;
        Ok(())
    }

    fn shortcut_row(
        self: &Rc<Self>,
        card: &ListBox,
        title: &str,
        about: Option<&Label>,
        chord: Option<&str>,
        slot: Slot,
    ) -> Result<()> {
        let keys = WidgetBox::new(BoxOrientation::Horizontal, 4);
        match chord {
            Some(chord) => {
                for key in chord.split('+') {
                    let key = Label::new(key.trim());
                    class(&key.widget(), "keyway-key")?;
                    keys.pack_start(OwnedWidget::new(key), false, false, 0)?;
                }
            }
            None => pack(&keys, note(self.text(Message::NotSet))?)?,
        }
        let button = Button::new_empty();
        button.set_child(Some(&OwnedWidget::new(keys)))?;
        button.set_relief(ButtonRelief::None)?;
        let about_button = format!("{title}: {}", chord.unwrap_or(self.text(Message::NotSet)));
        button
            .widget()
            .get_accessible()?
            .set_name(Some(&about_button));
        self.on_click(&button, move |app| app.open_capture(slot.clone()))?;
        card.insert(row(title, about, None, Some(OwnedWidget::new(button)))?, -1)?;
        Ok(())
    }

    fn dialog(&self, title: Message, width: i32) -> Result<DialogWindow> {
        let title = Some(self.text(title));
        let environment = self.runtime.window_environment();
        let dialog = DialogWindow::with_environment(title, true, &environment)?;
        dialog.window().set_transient_for(Some(&self.window))?;
        dialog.window().set_modal(true)?;
        dialog.window().set_default_size(width, -1)?;
        Ok(dialog)
    }

    /// The searchable picker over every layout and variant on the system.
    fn open_picker(self: &Rc<Self>) -> Result<()> {
        let dialog = self.dialog(Message::AddLayoutTitle, 480)?;
        dialog.add_button(self.text(Message::Cancel), CLOSE)?;
        let add = dialog.add_button(self.text(Message::Add), ResponseId::ACCEPT)?;
        class(&add.widget(), "suggested-action")?;
        add.widget().set_sensitive(false)?;

        let start = Instant::now();
        let search = SearchEntry::new(move || start.elapsed().as_nanos() as u64)?;
        search
            .entry()
            .set_placeholder_text(Some(self.text(Message::SearchPlaceholder)))?;
        search.entry().set_icon_from_icon_name(
            EntryIconPosition::Primary,
            Some("edit-find-symbolic"),
            Some(Rc::new(self.theme.clone())),
        )?;
        let closing = dialog.clone();
        search.connect_stop_search(move |_| {
            let _ = closing.response(CLOSE);
        });
        let list = card()?;
        list.set_selection_mode(ListSelectionMode::Single)?;
        list.set_activate_on_single_click(false);
        let picker = Rc::new(Picker {
            list: list.clone(),
            search: search.entry().clone(),
            matches: RefCell::default(),
        });
        picker.search(self)?;
        let (weak, results) = (Rc::downgrade(self), picker.clone());
        search.connect_search_changed(move |_| {
            if let Some(app) = weak.upgrade() {
                app.report(results.search(&app));
            }
        });
        let button = add.clone();
        list.connect_row_selected(move |row| {
            let _ = button.widget().set_sensitive(row.is_some());
        });
        let accepted = dialog.clone();
        list.connect_row_activated(move |_| {
            let _ = accepted.response(ResponseId::ACCEPT);
        });

        let content = column(10);
        content.widget().set_margins(margins([16; 4]))?;
        pack(&content, search.clone())?;
        let scroll = ScrolledWindow::new()?;
        scroll.set_min_content_height(340)?;
        scroll.set_child(Some(OwnedWidget::new(list.clone())))?;
        let (weak, results) = (Rc::downgrade(self), picker.clone());
        scroll.connect_edge_reached(move |edge| {
            if let (ScrolledWindowEdge::Bottom, Some(app)) = (edge, weak.upgrade()) {
                let results = results.clone();
                app.later(move |app| results.show_more(app));
            }
        });
        content.pack_start(OwnedWidget::new(scroll), true, true, 0)?;
        let area = dialog.get_content_area();
        area.pack_start(OwnedWidget::new(content), true, true, 0)?;

        let weak = Rc::downgrade(self);
        dialog.connect_response(move |(dialog, response)| {
            let chosen = list.selected_row().and_then(|row| {
                let index = usize::try_from(row.index()).ok()?;
                picker.matches.borrow().get(index).cloned()
            });
            if let (ResponseId::ACCEPT, Some(id), Some(app)) = (*response, chosen, weak.upgrade()) {
                app.later(move |app| {
                    let mut ids = app.ids.borrow().clone();
                    if ids.contains(&id) || ids.len() >= LayoutList::LIMIT {
                        return Ok(());
                    }
                    ids.push(id.clone());
                    app.set_layouts(ids)
                });
            }
            dialog.window().widget().destroy();
        });
        dialog.window().widget().show_all()?;
        search.widget().grab_focus()?;
        Ok(())
    }

    /// Asks for a shortcut by pressing it.
    fn open_capture(self: &Rc<Self>, slot: Slot) -> Result<()> {
        let dialog = self.dialog(Message::CaptureTitle, 380)?;
        if !matches!(slot, Slot::Next) {
            dialog.add_button(self.text(Message::ClearShortcut), ResponseId::REJECT)?;
        }
        let content = column(8);
        content.widget().set_margins(margins([24; 4]))?;
        let prompt = Label::new(self.text(Message::CapturePrompt));
        pack(&content, prompt)?;
        let hint = note(self.text(Message::CaptureHint))?;
        hint.set_xalign(0.5)?;
        pack(&content, hint.clone())?;
        pack(&dialog.get_content_area(), content)?;

        let capture = Rc::new(RefCell::new(Capture::default()));
        let weak = Rc::downgrade(self);
        let (target, open) = (slot.clone(), dialog.clone());
        let handle: Rc<dyn Fn(u16, bool)> = Rc::new(move |key, pressed| {
            let Some(app) = weak.upgrade() else { return };
            // A key still being released after the choice must not act again.
            if open.window().widget().is_destroyed() {
                return;
            }
            let step = capture.borrow_mut().key(key, pressed);
            let refusal = match step {
                Step::Waiting => return,
                Step::Cancelled => None,
                Step::Refused(why) => Some(why),
                Step::Chosen(chord) if app.is_taken(&target, &chord) => {
                    Some(Message::ShortcutInUse)
                }
                Step::Chosen(chord) => {
                    let slot = target.clone();
                    app.later(move |app| app.set_shortcut(&slot, Some(&chord)));
                    None
                }
            };
            match refusal {
                Some(why) => drop(hint.set_text(app.text(why))),
                None => open.window().widget().destroy(),
            }
        });
        let keys = EventControllerKey::new(&dialog.window().widget())?;
        keys.controller()
            .set_propagation_phase(PropagationPhase::Capture)?;
        let pressed = handle.clone();
        keys.connect_key_pressed(move |event| {
            pressed(event.keycode, true);
            true
        });
        keys.connect_key_released(move |event| handle(event.keycode, false));
        let weak = Rc::downgrade(self);
        dialog.connect_response(move |(dialog, response)| {
            // The dialog owns its key controller.
            let _ = &keys;
            if let (ResponseId::REJECT, Some(app)) = (*response, weak.upgrade()) {
                let slot = slot.clone();
                app.later(move |app| app.set_shortcut(&slot, None));
            }
            dialog.window().widget().destroy();
        });
        dialog.window().widget().show_all()?;
        Ok(())
    }

    fn is_taken(&self, slot: &Slot, chord: &str) -> bool {
        let config = self.config.borrow();
        let same = |other: &str| Chord::parse(other) == Chord::parse(chord);
        (!matches!(slot, Slot::Next) && same(&config.next))
            || (!matches!(slot, Slot::Previous) && config.previous.as_deref().is_some_and(same))
            || config
                .direct
                .iter()
                .any(|(id, other)| same(other) && !matches!(slot, Slot::Direct(own) if own == id))
    }

    fn set_shortcut(self: &Rc<Self>, slot: &Slot, chord: Option<&str>) -> Result<()> {
        self.change(|config| match (slot, chord) {
            (Slot::Next, Some(chord)) => config.next = chord.into(),
            (Slot::Next, None) => (),
            (Slot::Previous, chord) => config.previous = chord.map(Into::into),
            (Slot::Direct(id), Some(chord)) => {
                config.direct.insert(id.clone(), chord.into());
            }
            (Slot::Direct(id), None) => {
                config.direct.remove(id);
            }
        })?;
        self.show_shortcuts()
    }
}

/// The picker's list. It is filled as it scrolls, up to a limit, because HexTk draws nothing
/// taller than 16384 device pixels: 120 rows fit at a scale of 3. The main layouts come first and
/// all fit; searching finds the variants.
struct Picker {
    list: ListBox,
    search: hextk::Entry,
    matches: RefCell<Vec<String>>,
}

impl Picker {
    const PAGE: usize = 40;
    const LIMIT: usize = 3 * Self::PAGE;

    fn search(&self, app: &Settings) -> Result<()> {
        let query = self.search.get_text().unwrap_or_default().to_lowercase();
        let matches = app.labels.all().iter().filter(|(id, name)| {
            let shown = app.labels.translated(name);
            format!("{shown} {name} {id}")
                .to_lowercase()
                .contains(query.trim())
        });
        self.matches
            .replace(matches.map(|(id, _)| id.clone()).collect());
        clear(&self.list)?;
        self.show_more(app)
    }

    fn show_more(&self, app: &Settings) -> Result<()> {
        let matches = self.matches.borrow();
        let shown = self.list.rows().len();
        if shown > Self::LIMIT {
            return Ok(());
        }
        for id in matches.iter().skip(shown).take(Self::PAGE) {
            let added = app.ids.borrow().contains(id);
            let mark = added
                .then(|| note(app.text(Message::Added)).map(OwnedWidget::new))
                .transpose()?;
            let row = row(
                &app.labels.name(id),
                None,
                Some(app.badge(id, false)?),
                mark,
            )?;
            let row = self.list.insert(row, -1)?;
            row.set_selectable(!added)?;
            row.set_activatable(!added)?;
        }
        if shown + Self::PAGE == Self::LIMIT && matches.len() > Self::LIMIT {
            let hint = format!("… {}", app.text(Message::SearchPlaceholder));
            let row = self.list.insert(row(&hint, None, None, None)?, -1)?;
            class(&row.widget(), DIM)?;
            row.set_selectable(false)?;
        }
        self.list.widget().show_all()?;
        Ok(())
    }
}

/// Keyway's agent in this session, only if it runs, and its system service. Returns why a part
/// was not restarted.
fn restart_services() -> Vec<(Message, String)> {
    let run = |arguments: &[&str]| -> std::result::Result<(), String> {
        let output = Command::new("systemctl")
            .args(arguments)
            .output()
            .map_err(|error| error.to_string())?;
        if output.status.success() {
            return Ok(());
        }
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    };
    let agent = run(&["--user", "daemon-reload"])
        .and_then(|()| run(&["--user", "try-restart", "keyway.service"]));
    let router = run(&["restart", "keyway-router.service"]);
    [(Message::PartAgent, agent), (Message::PartRouter, router)]
        .into_iter()
        .filter_map(|(part, result)| Some((part, result.err()?)))
        .collect()
}

#[derive(Debug, PartialEq)]
enum Step {
    Waiting,
    Cancelled,
    Chosen(String),
    Refused(Message),
}

/// Turns pressed keys into the shortcut they mean: one of modifiers alone is chosen when a key
/// is let go, and any other when its last key is pressed.
#[derive(Default)]
struct Capture {
    held: Vec<u16>,
    most: Vec<&'static str>,
    key_pressed: bool,
}

impl Capture {
    fn modifier(key: u16) -> Option<&'static str> {
        Some(match key {
            29 | 97 => "Ctrl",
            56 => "Alt",
            42 | 54 => "Shift",
            125 | 126 => "Super",
            _ => return None,
        })
    }

    /// The held modifiers, in the order shortcuts are written.
    fn modifiers(&self) -> Vec<&'static str> {
        ["Ctrl", "Alt", "Shift", "Super"]
            .into_iter()
            .filter(|name| {
                self.held
                    .iter()
                    .any(|key| Self::modifier(*key) == Some(name))
            })
            .collect()
    }

    /// `hardware` is the X11 key code, which is the kernel's plus eight.
    fn key(&mut self, hardware: u16, pressed: bool) -> Step {
        let key = hardware.saturating_sub(8);
        if Self::modifier(key).is_some() {
            if pressed {
                if !self.held.contains(&key) {
                    self.held.push(key);
                }
                let modifiers = self.modifiers();
                if modifiers.len() > self.most.len() {
                    self.most = modifiers;
                }
                return Step::Waiting;
            }
            self.held.retain(|held| *held != key);
            let left = self.modifiers();
            let most = std::mem::replace(&mut self.most, left);
            // After an ordinary key, letting go of its modifiers is not a shortcut.
            let ended_a_key = self.key_pressed;
            if self.held.is_empty() {
                self.key_pressed = false;
            }
            if ended_a_key || most.len() < 2 {
                return Step::Waiting;
            }
            return Step::Chosen(most.join("+"));
        }
        if !pressed {
            return Step::Waiting;
        }
        let mut parts = self.modifiers();
        self.key_pressed = !parts.is_empty();
        if key == 1 && parts.is_empty() {
            return Step::Cancelled;
        }
        let Some((name, alone)) = key_name(key) else {
            return Step::Refused(Message::UnknownKey);
        };
        if parts.is_empty() && !alone {
            return Step::Refused(Message::NeedsMoreKeys);
        }
        parts.push(name);
        Step::Chosen(parts.join("+"))
    }
}

/// Keyway's name for a key, and whether it types nothing, so that a shortcut can use it alone.
fn key_name(key: u16) -> Option<(&'static str, bool)> {
    const TYPING: [&str; 52] = [
        "1",
        "2",
        "3",
        "4",
        "5",
        "6",
        "7",
        "8",
        "9",
        "0",
        "Minus",
        "Equal",
        "Backspace",
        "Tab",
        "Q",
        "W",
        "E",
        "R",
        "T",
        "Y",
        "U",
        "I",
        "O",
        "P",
        "LeftBracket",
        "RightBracket",
        "Enter",
        "",
        "A",
        "S",
        "D",
        "F",
        "G",
        "H",
        "J",
        "K",
        "L",
        "Semicolon",
        "Apostrophe",
        "Grave",
        "",
        "Backslash",
        "Z",
        "X",
        "C",
        "V",
        "B",
        "N",
        "M",
        "Comma",
        "Dot",
        "Slash",
    ];
    const FUNCTION: [&str; 10] = ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10"];
    Some(match key {
        1 => ("Esc", false),
        2..=53 => match TYPING[usize::from(key - 2)] {
            "" => return None,
            name => (name, false),
        },
        57 => ("Space", false),
        58 => ("CapsLock", true),
        59..=68 => (FUNCTION[usize::from(key - 59)], true),
        69 => ("NumLock", true),
        70 => ("ScrollLock", true),
        87 => ("F11", true),
        88 => ("F12", true),
        102 => ("Home", false),
        103 => ("Up", false),
        104 => ("PageUp", false),
        105 => ("Left", false),
        106 => ("Right", false),
        107 => ("End", false),
        108 => ("Down", false),
        109 => ("PageDown", false),
        110 => ("Insert", true),
        111 => ("Delete", false),
        119 => ("Pause", true),
        127 => ("Menu", true),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kernel key codes, negative for a release.
    fn run(keys: &[i32]) -> Step {
        let mut capture = Capture::default();
        for key in keys {
            let step = capture.key(key.unsigned_abs() as u16 + 8, *key > 0);
            if step != Step::Waiting {
                return step;
            }
        }
        Step::Waiting
    }

    #[test]
    fn captured_shortcuts_follow_keyways_rules() {
        let chosen = |chord: &str| Step::Chosen(chord.into());
        assert_eq!(run(&[56, 54, -54]), chosen("Alt+Shift"));
        assert_eq!(run(&[56, -56]), Step::Waiting);
        assert_eq!(run(&[56, -56, 29, 42, -29]), chosen("Ctrl+Shift"));
        assert_eq!(run(&[29, 42, 45]), chosen("Ctrl+Shift+X"));
        assert_eq!(run(&[58]), chosen("CapsLock"));
        assert_eq!(run(&[45]), Step::Refused(Message::NeedsMoreKeys));
        assert_eq!(run(&[1]), Step::Cancelled);
        assert_eq!(run(&[29, 1]), chosen("Ctrl+Esc"));
        assert_eq!(run(&[240]), Step::Refused(Message::UnknownKey));
        assert_eq!(key_name(53), Some(("Slash", false)));
        assert_eq!(key_name(41), Some(("Grave", false)));
        assert_eq!(key_name(44), Some(("Z", false)));
        // Keys held after a refused one are not a shortcut of their own.
        let mut capture = Capture::default();
        for (key, pressed) in [(29, true), (42, true), (240, true)] {
            capture.key(key + 8, pressed);
        }
        assert_eq!(capture.key(42 + 8, false), Step::Waiting);
        assert_eq!(capture.key(29 + 8, false), Step::Waiting);
    }
}
