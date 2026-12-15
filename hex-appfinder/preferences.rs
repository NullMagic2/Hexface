//! One transient preferences window per finder process. Keep drafts separate
//! from the Xfconf snapshot until the user saves a complete action.
use hexface_core::ui::accessibility::WidgetAccessibility as _;
use super::*;
use XfconfValue as V;
use finder::{
    actions::{Edit, Rule, Rules},
    settings,
};
use hex_toolkit::ComboBoxText;

pub(super) struct Dialog {
    window: Window,
    channel: RefCell<XfconfChannel>,
    general: WidgetBox,
    editor: WidgetBox,
    help: Label,
    status: Label,
    options: Vec<Button>,
    list: ComboBoxText,
    rules: RefCell<Rules>,
    selected: Cell<Option<i32>>,
    pattern: Entry,
    command: Entry,
    regex: Cell<bool>,
    history: Cell<bool>,
    controls: BTreeMap<&'static str, Button>,
    updating: Cell<bool>,
    confirm: Cell<Option<&'static str>>,
    tick: Cell<Instant>,
    last_refresh: Cell<Instant>,
}

fn present(app: &App, w: &Window) -> Result<()> {
    let native = w.native_adapter().ok_or("Window closed")?;
    app.runtime
        .context()
        .wait_future(native.present(), NATIVE_TIMEOUT)??;
    Ok(())
}
impl View {
    pub(super) fn open_preferences(&self, app: &Rc<App>) -> Result<()> {
        for v in app.finder_views.borrow().iter() {
            let dialog = v.preferences.borrow().clone();
            if let Some(d) = dialog.filter(|d| !closed_window(&d.window)) {
                return present(app, &d.window);
            }
        }
        let d = Dialog::new(app, &self.window)?;
        self.blur.set(None);
        self.preferences.replace(Some(d));
        Ok(())
    }
    pub(super) fn poll_preferences(&self, app: &App) -> Result<()> {
        let Some(d) = self.preferences.borrow().clone() else {
            return Ok(());
        };
        if closed_window(&d.window) {
            self.preferences.take();
            self.blur.set(None);
            if !closed_window(&self.window) {
                present(app, &self.window)?;
                self.query.widget().grab_focus()?;
            }
        } else if d.tick.get().elapsed() >= Duration::from_millis(200) {
            d.tick.set(Instant::now());
            if let Err(e) = d.poll() {
                let _ = d.status.set_text(format!("Settings unavailable. {e}"));
            }
        }
        Ok(())
    }
}

fn row(parent: &WidgetBox) -> Result<WidgetBox> {
    let group = WidgetBox::new(BoxOrientation::Horizontal, SPACING);
    add(parent, OwnedWidget::new(group.clone()), false)?;
    Ok(group)
}
fn button(parent: &WidgetBox, name: &str, label: &str) -> Result<Button> {
    let b = Button::new(label);
    b.widget().set_name(Some(&format!("finder-pref-{name}")))?;
    add(parent, OwnedWidget::new(b.clone()), true)?;
    Ok(b)
}
fn entry(parent: &WidgetBox, name: &str, label: &str) -> Result<Entry> {
    add(parent, OwnedWidget::new(Label::new(label)), false)?;
    let e = Entry::new("")?;
    e.widget().set_name(Some(name))?;
    describe(
        &e.widget(),
        ENTRY,
        label,
        "Edit text. Save applies this action.",
    )?;
    add(parent, OwnedWidget::new(e.clone()), false)?;
    Ok(e)
}

impl Dialog {
    pub(super) fn redraw(&self) -> Result<()> {
        self.window.widget().queue_draw()?;
        Ok(())
    }
    fn new(app: &Rc<App>, parent: &Window) -> Result<Rc<Self>> {
        let mut c = XfconfChannel::connect_session("xfce4-appfinder")?;
        c.refresh()?;
        let root = column();
        let tabs = row(&root)?;
        let mut controls = BTreeMap::new();
        for (key, title) in [
            ("general", "General"),
            ("actions", "Custom actions"),
            ("help", "Help"),
        ] {
            controls.insert(key, button(&tabs, key, title)?);
        }
        let general = column();
        add(&root, OwnedWidget::new(general.clone()), false)?;
        let mut options = Vec::new();
        for pair in settings::OPTIONS.chunks(2) {
            let line = row(&general)?;
            for &(key, title) in pair {
                options.push(button(&line, &key[1..], title)?);
            }
        }
        let editor = column();
        add(&root, OwnedWidget::new(editor.clone()), false)?;
        let top = row(&editor)?;
        let list = ComboBoxText::new()?;
        list.widget().set_name(Some("finder-pref-list"))?;
        describe(
            &list.widget(),
            COMBO,
            "Select action",
            "Choose a rule to edit",
        )?;
        add(&top, OwnedWidget::new(list.clone()), true)?;
        controls.insert("new", button(&top, "new", "New")?);
        let pattern = entry(&editor, "finder-pref-pattern", "Pattern")?;
        let command = entry(&editor, "finder-pref-command", "Command")?;
        for group in [
            &[("type", "Prefix"), ("history", "Save history")][..],
            &[
                ("save", "Save"),
                ("remove", "Remove"),
                ("reload", "Reload"),
                ("reset", "Restore defaults"),
            ][..],
        ] {
            let line = row(&editor)?;
            for &(key, title) in group {
                controls.insert(key, button(&line, key, title)?);
            }
        }
        let help = Label::new(
            "General settings apply immediately. Use Ctrl+, to reopen preferences. Use Ctrl+N for a new action and Ctrl+S to save. F1 opens help. Prefix commands use %s for the suffix, %S for all input and %% for a percent sign. Regular expressions use \\0 for the match and \\1 for the first group. Quote arguments containing spaces. Save applies the rule. Reload discards drafts. Escape closes preferences.",
        );
        help.set_line_wrap(true)?;
        help.widget().set_name(Some("finder-pref-guide"))?;
        add(&root, OwnedWidget::new(help.clone()), false)?;
        let status = Label::new("");
        status.widget().set_name(Some("finder-pref-status"))?;
        status.set_line_wrap(true)?;
        add(&root, OwnedWidget::new(status.clone()), false)?;
        let window = app.dialog("Application Finder Preferences", &root)?;
        let d = Rc::new(Self {
            window,
            channel: RefCell::new(c),
            general,
            editor,
            help,
            status,
            options,
            list,
            rules: Default::default(),
            selected: Cell::new(None),
            pattern,
            command,
            regex: Cell::new(false),
            history: Cell::new(false),
            controls,
            updating: Cell::new(false),
            confirm: Cell::new(None),
            tick: Cell::new(Instant::now()),
            last_refresh: Cell::new(Instant::now()),
        });
        if let Err(e) = d.init(app, parent) {
            d.window.widget().destroy();
            return Err(e);
        }
        Ok(d)
    }
    fn init(self: &Rc<Self>, app: &Rc<App>, parent: &Window) -> Result<()> {
        self.window.set_transient_for(Some(parent))?;
        self.window.set_destroy_with_parent(true);
        describe(
            &self.status.widget(),
            Role::STATUSBAR,
            "Preferences status",
            "Action changes and errors",
        )?;
        for (&key, b) in &self.controls {
            let role = match key {
                "type" | "history" => Role::TOGGLE_BUTTON,
                "general" | "actions" | "help" => Role::PAGE_TAB,
                _ => Role::PUSH_BUTTON,
            };
            describe(
                &b.widget(),
                role,
                &b.label(),
                "Activate with Enter or Space",
            )?;
        }
        self.page("general")?;
        self.sync(true)?;
        let weak = Rc::downgrade(self);
        self.list.connect_changed(move |_| {
            if let Some(d) = weak.upgrade().filter(|d| !d.updating.get()) {
                if let Err(e) = d.populate() {
                    let _ = d.status.set_text(e.to_string());
                }
            }
        });
        for (key, b) in self.controls.iter().map(|(&k, b)| (k, b)).chain(
            settings::OPTIONS
                .iter()
                .zip(&self.options)
                .map(|(&(key, _), b)| (key, b)),
        ) {
            let weak = Rc::downgrade(self);
            let owner = Rc::downgrade(app);
            b.connect_clicked(move |_| {
                if let (Some(d), Some(app)) = (weak.upgrade(), owner.upgrade()) {
                    if closed_window(&d.window) {
                        return;
                    }
                    if let Err(e) = d.clicked(key) {
                        let _ = d.status.set_text(e.to_string());
                    }
                    if let Some(w) = app.finder_catalog.borrow().as_ref() {
                        let _ = w.validate();
                    }
                }
            })?;
        }
        let fields = [
            self.window.widget(),
            self.list.widget(),
            self.pattern.widget(),
            self.command.widget(),
        ];
        for widget in fields.into_iter().chain(
            self.controls
                .values()
                .chain(&self.options)
                .map(|b| b.widget().clone()),
        ) {
            let weak = Rc::downgrade(self);
            widget.connect_specific_event(Event::KeyPress, move |e| {
                let Some(d) = weak.upgrade() else {
                    return false;
                };
                let ctrl = e.event.get_state().unwrap_or_default() & 4 != 0;
                let key = match (ctrl, e.event.get_keyval()) {
                    (true, Some(0x6e | 0x4e)) => "new",
                    (true, Some(0x73 | 0x53)) if d.editor.widget().is_visible() => "save",
                    (false, Some(0xffbe)) => "help",
                    _ => return false,
                };
                if d.controls[key].widget().is_sensitive() {
                    let page = if key == "new" {
                        d.page("actions")
                    } else {
                        Ok(())
                    };
                    if let Err(e) = page.and_then(|_| d.clicked(key)) {
                        let _ = d.status.set_text(e.to_string());
                    }
                }
                true
            })?;
        }
        present(app, &self.window)?;
        self.controls["general"].widget().grab_focus()?;
        Ok(())
    }
    fn page(&self, key: &str) -> Result<()> {
        for tab in ["general", "actions", "help"] {
            selected(&self.controls[tab].widget(), tab == key)?;
        }
        self.general.widget().set_visible(key == "general")?;
        self.editor.widget().set_visible(key == "actions")?;
        self.help.widget().set_visible(key == "help")?;
        Ok(())
    }
    fn poll(&self) -> Result<()> {
        if self.last_refresh.get().elapsed() < Duration::from_secs(2)
            && self.channel.borrow_mut().poll(Duration::ZERO)?.is_none()
        {
            return Ok(());
        }
        self.channel.borrow_mut().refresh()?;
        self.sync(false)
    }
    fn sync(&self, reload: bool) -> Result<()> {
        self.last_refresh.set(Instant::now());
        let mut c = self.channel.borrow_mut();
        for (&(key, label), button) in settings::OPTIONS.iter().zip(&self.options) {
            let locked = c.is_locked(key)?;
            let v = settings::value(key, c.cached(key));
            let text = match v {
                Some(V::Bool(true)) => "On".into(),
                Some(V::Bool(false)) => "Off".into(),
                Some(V::U32(n)) => format!("{n}"),
                _ => "Invalid".into(),
            };
            let title = format!("{label} · {text}{}", if locked { " (locked)" } else { "" });
            describe(
                &button.widget(),
                if matches!(v, Some(V::U32(_))) {
                    Role::PUSH_BUTTON
                } else {
                    Role::TOGGLE_BUTTON
                },
                &title,
                "Changes apply immediately",
            )?;
            selected(&button.widget(), matches!(v, Some(V::Bool(true))))?;
            if title != button.label() {
                button.set_label(&title)?;
            }
            button
                .widget()
                .set_sensitive(!locked && v.is_some() && settings::enabled(&c, key))?;
        }
        let rules = Rules::read(c.cached_properties());
        let stale = !reload && *self.rules.borrow() != rules;
        let locked = c.is_locked("/actions")?;
        let editable = !locked && !rules.invalid && !stale;
        for key in ["new", "type", "history", "save", "remove"] {
            self.controls[key].widget().set_sensitive(editable)?;
        }
        self.controls["reset"]
            .widget()
            .set_sensitive(!locked && !stale)?;
        for entry in [&self.pattern, &self.command] {
            entry.widget().set_sensitive(editable)?;
        }
        if stale {
            self.confirm.set(None);
            self.status
                .set_text("Actions changed elsewhere. Reload to continue.")?;
        } else if rules.invalid {
            self.status
                .set_text("Invalid actions. Repair in Xfconf or restore defaults.")?;
        } else if locked {
            self.status.set_text("Custom actions locked by policy.")?;
        }
        if reload {
            self.updating.set(true);
            let result = self.rebuild(rules);
            self.updating.set(false);
            result?;
        }
        Ok(())
    }
    fn rebuild(&self, rules: Rules) -> Result<()> {
        self.list.remove_all();
        for r in &rules.list {
            self.list.append_text(&format!(
                "#{}  {}",
                r.id,
                r.pattern.chars().take(36).collect::<String>()
            ))?;
        }
        let index = rules
            .list
            .iter()
            .position(|r| Some(r.id) == self.selected.get())
            .or_else(|| (!rules.list.is_empty()).then_some(0));
        self.rules.replace(rules);
        self.list.set_active(index)?;
        self.populate()
    }
    fn populate(&self) -> Result<()> {
        let rules = self.rules.borrow();
        let selected = self.list.active().and_then(|n| rules.list.get(n));
        self.selected.set(selected.map(|r| r.id));
        let r = selected.cloned().unwrap_or_default();
        self.confirm.set(None);
        self.pattern.set_text(&r.pattern)?;
        self.command.set_text(&r.command)?;
        self.regex.set(r.regex);
        self.history.set(r.save);
        self.labels()
    }
    fn labels(&self) -> Result<()> {
        for (key, on) in [("type", self.regex.get()), ("history", self.history.get())] {
            selected(&self.controls[key].widget(), on)?;
        }
        self.controls["type"].set_label(if self.regex.get() {
            "Regular expression"
        } else {
            "Prefix"
        })?;
        self.controls["history"].set_label(if self.history.get() {
            "Save history · On"
        } else {
            "Save history · Off"
        })?;
        for key in ["type", "history"] {
            let b = &self.controls[key];
            b.widget().desktop_accessible()?.set_name(Some(&b.label()));
        }
        Ok(())
    }
    fn clicked(&self, key: &'static str) -> Result<()> {
        let confirmed = self.confirm.take() == Some(key);
        self.status.set_text("")?;
        match key {
            "general" | "actions" | "help" => self.page(key),
            "new" => {
                self.list.set_active(None)?;
                self.populate()?;
                self.pattern.widget().grab_focus()?;
                Ok(())
            }
            "type" => {
                self.regex.set(!self.regex.get());
                self.labels()
            }
            "history" => {
                self.history.set(!self.history.get());
                self.labels()
            }
            "reload" => {
                self.channel.borrow_mut().refresh()?;
                self.sync(true)
            }
            "save" | "remove" | "reset" => {
                let id = self.selected.get();
                let edit = match key {
                    "remove" => Edit::Remove(id.ok_or("Select an action to remove")?),
                    "reset" => Edit::Reset,
                    _ => Edit::Save(
                        id,
                        Rule {
                            pattern: self.pattern.get_text()?,
                            command: self.command.get_text()?,
                            regex: self.regex.get(),
                            save: self.history.get(),
                            ..Default::default()
                        },
                    ),
                };
                if key != "save" && !confirmed {
                    self.confirm.set(Some(key));
                    self.status.set_text(if key == "remove" {
                        "Press Remove again to delete this action."
                    } else {
                        "Press Restore defaults again to replace all custom actions."
                    })?;
                    return Ok(());
                }
                let selected = self
                    .rules
                    .borrow()
                    .write(&mut self.channel.borrow_mut(), edit)?;
                self.selected.set(selected);
                self.channel.borrow_mut().refresh()?;
                self.sync(true)?;
                self.status.set_text(match selected {
                    Some(id) => format!("Saved action #{id}"),
                    None => "Actions updated".into(),
                })?;
                Ok(())
            }
            _ => {
                let mut c = self.channel.borrow_mut();
                c.refresh()?;
                let next = match settings::value(key, c.cached(key)) {
                    Some(V::Bool(b)) => V::Bool(!b),
                    Some(V::U32(n)) => V::U32((n + 1) % 7),
                    _ => return Err("Invalid preference in Xfconf".into()),
                };
                settings::change(&mut c, key, next)?;
                drop(c);
                self.sync(false)
            }
        }
    }
}
