//! Native panel instance. Weak callbacks cannot outlive their indicator.
use hexface_core::ui::accessibility::WidgetAccessibility as _;
use super::*;
use client::{Client, Command, Event, Options, Page, State};
use hex_toolkit::{
    ScaleFactor,
    panel_plugins::PluginSettings,
    widget::{WidgetEventKind, WidgetStateFlags},
};
pub(in crate::session_host) mod client;
mod controls;
pub(in crate::session_host) mod images;
#[path = "../recent.rs"]
pub(in crate::session_host) mod recent;

pub fn launch_notification_settings() -> Result<()> {
    let mut direct = std::process::Command::new(std::env::current_exe()?);
    direct.arg("--notification-settings");
    for mut command in [
        std::process::Command::new("hexface-notifications-settings"),
        direct,
    ] {
        match command.spawn() {
            Ok(mut child) => {
                std::thread::Builder::new()
                    .name("notification-settings".into())
                    .spawn(move || {
                        let _ = child.wait();
                    })?;
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err("No notification settings application is installed".into())
}

struct Popup {
    menu: Menu,
    quiet: MenuItem,
    owner: Option<String>,
    count: usize,
    more: bool,
    acknowledge: Option<Command>,
}
#[derive(Clone, Copy, PartialEq)]
struct Paint {
    scale: ScaleFactor,
    edge: u32,
    theme: u64,
    quiet: bool,
    unread: Option<bool>,
}
pub(super) struct Indicator {
    pub button: Button,
    id: u64,
    client: Client,
    state: RefCell<State>,
    painted: Cell<Option<Paint>>,
    popup: RefCell<Option<Popup>>,
    serial: Cell<u64>,
    pending: Cell<bool>,
    capacity: Cell<usize>,
    cursor: RefCell<(String, usize)>,
    dialogs: RefCell<Vec<Window>>,
}
impl Drop for Indicator {
    fn drop(&mut self) {
        if let Some(p) = self.popup.get_mut().take() {
            let _ = p.menu.popdown();
            p.menu.widget().destroy();
        }
        for w in self.dialogs.get_mut().drain(..) {
            w.widget().destroy();
        }
    }
}
impl Indicator {
    pub fn new(app: &Rc<App>, id: u64) -> Result<Rc<Self>> {
        let button = Button::new("");
        button
            .widget()
            .set_name(Some(&format!("plugin-notification-{id}")))?;
        button.widget().set_can_focus(true)?;
        button
            .widget()
            .desktop_accessible()?
            .set_role(hex_toolkit::accessibility::AccessibleRole::PUSH_BUTTON);
        let this = Rc::new(Self {
            button,
            id,
            client: Client::start()?,
            state: Default::default(),
            painted: Cell::new(None),
            popup: Default::default(),
            serial: Cell::new(0),
            pending: Cell::new(false),
            capacity: Cell::new(6),
            cursor: Default::default(),
            dialogs: Default::default(),
        });
        let (weak, host) = (Rc::downgrade(&this), Rc::downgrade(app));
        this.button.connect_clicked(move |_| {
            if let (Some(this), Some(app)) = (weak.upgrade(), host.upgrade()) {
                app.report(this.open(&app, String::new(), 0));
            }
        })?;
        let (weak, host) = (Rc::downgrade(&this), Rc::downgrade(app));
        this.button.widget().connect_specific_event(
            WidgetEventKind::ButtonPress,
            move |event| {
                if event.event.get_button() != Some(2) {
                    return false;
                }
                if let (Some(this), Some(app)) = (weak.upgrade(), host.upgrade()) {
                    app.report(this.send(&app, Command::Toggle));
                }
                true
            },
        )?;
        Ok(this)
    }
    fn send(&self, app: &App, cmd: Command) -> Result<()> {
        if !self.button.widget().is_destroyed()
            && app.menu_current(self.id, &PluginSettings::Notifications)?
        {
            if !self.client.send(cmd) {
                return Err("Notification request queue unavailable".into());
            }
        }
        Ok(())
    }
    pub fn is_open(&self) -> bool {
        self.pending.get()
            || self
                .popup
                .borrow()
                .as_ref()
                .is_some_and(|p| p.menu.widget().get_mapped())
    }
    fn close(&self) {
        self.pending.set(false);
        self.serial.set(self.serial.get().wrapping_add(1));
        let old = self.popup.borrow_mut().take();
        if let Some(p) = old {
            let _ = p.menu.popdown();
            p.menu.widget().destroy();
        }
        let _ = self
            .button
            .widget()
            .unset_state_flags(WidgetStateFlags::CHECKED);
    }
    fn open(&self, app: &App, cursor: String, shown: usize) -> Result<()> {
        self.close();
        if !self.button.widget().get_mapped() {
            return Ok(());
        }
        if !app.menu_current(self.id, &PluginSettings::Notifications)? {
            return Ok(());
        }
        self.cursor.replace((cursor.clone(), shown));
        if !self.client.send(Command::Page(
            self.serial.get(),
            cursor,
            shown,
            self.capacity.get(),
        )) {
            return Err("Notification log busy".into());
        }
        self.pending.set(true);
        self.button
            .widget()
            .set_state_flags(WidgetStateFlags::CHECKED, false)?;
        Ok(())
    }
    fn refresh(
        self: &Rc<Self>,
        app: &Rc<App>,
        scale: ScaleFactor,
        edge: u32,
        height: i64,
    ) -> Result<()> {
        self.dialogs.borrow_mut().retain(|d| !closed_window(d));
        let mut response = None;
        for event in self.client.rx.try_iter().take(32) {
            match event {
                Event::State(state) => {
                    self.state.replace(state);
                }
                Event::Failed => {
                    app.error_dialog("The notification service could not apply that change.")
                }
                Event::Page(token, page) => response = Some((token, page)),
            }
        }
        let state = self.state.borrow().clone();
        let options = &state.options;
        self.capacity
            .set(((height - 270) / (i64::from(options.size) + 14)).clamp(1, 12) as usize);
        let paint = Paint {
            scale,
            edge,
            theme: app.runtime.window_environment().icon_theme().revision(),
            quiet: options.quiet,
            unread: state.unread,
        };
        if self.painted.get() != Some(paint) {
            if self
                .painted
                .get()
                .is_some_and(|p| p.scale != scale || p.theme != paint.theme || p.edge != edge)
            {
                self.close();
            }
            images::paint(app, &self.button, paint)?;
            self.painted.set(Some(paint));
        }
        let stale = self
            .popup
            .borrow()
            .as_ref()
            .is_some_and(|p| !p.menu.widget().get_mapped() || p.owner != state.owner);
        if stale {
            self.close();
        }
        // HexTk maps the popup asynchronously. Acknowledge this exact page
        // once, after mapping, while both the plugin and log owner are current.
        let acknowledge = self
            .popup
            .borrow_mut()
            .as_mut()
            .and_then(|p| p.acknowledge.take());
        if let Some(command) = acknowledge {
            self.send(app, command)?;
        }
        if let Some(p) = self.popup.borrow().as_ref() {
            let text = quiet_label(options);
            if p.quiet.get_label()?.as_deref() != Some(text) {
                p.quiet.set_label(text)?;
                p.quiet.widget().desktop_accessible()?.set_name(Some(text));
            }
        }
        if let Some((token, page)) = response
            && token == self.serial.get()
            && self.pending.replace(false)
        {
            let page = page.filter(|p| Some(&p.owner) == state.owner.as_ref());
            if self.button.widget().get_mapped()
                && app.menu_current(self.id, &PluginSettings::Notifications)?
            {
                if let Err(e) = self.show(app, page.as_ref(), &state, scale) {
                    self.close();
                    return Err(e);
                }
            } else {
                self.close();
            }
        }
        let visible = !options.hide || state.unread == Some(true) || self.is_open();
        if self.button.widget().is_visible() != visible {
            if visible {
                self.button.widget().show()?;
            } else {
                self.button.widget().hide()?;
            }
        }
        Ok(())
    }
    fn show(
        self: &Rc<Self>,
        app: &Rc<App>,
        page: Option<&Page>,
        state: &State,
        scale: ScaleFactor,
    ) -> Result<()> {
        let menu = Menu::new(&app.menus)?;
        let quiet = self.item(app, &menu, quiet_label(&state.options), |this, app| {
            this.send(app, Command::Toggle)
        })?;
        let mut count = 0;
        let mut more = false;
        if let Some(page) = page {
            let opts = &page.options;
            let now = recent::now();
            for row in &page.rows {
                let stamp = recent::stamp(row.seconds, now, &opts.format, &opts.custom);
                let summary = if row.summary.is_empty() {
                    &row.app
                } else {
                    &row.summary
                };
                let title = format!(
                    "{}{}   {}",
                    if row.unread { "● " } else { "" },
                    recent::plain(summary, 34),
                    stamp
                );
                let entry = hex_toolkit::menu::ImageMenuItem::new_with_label(&title)?;
                if let Ok(icon) = images::history_icon(app, &row.icon, opts.size, scale) {
                    entry.set_image(Some(&icon))?;
                    icon.set_pixel_size(opts.size as i32)?;
                    entry.set_always_show_image(true)?;
                }
                let item = entry.item();
                let detail = format!("{} · {}\n{}\n{}", row.app, stamp, row.summary, row.body);
                item.widget().set_tooltip_text(Some(&detail))?;
                item.widget().desktop_accessible()?.set_name(Some(&detail));
                menu.shell().append(&item)?;
            }
            count = page.rows.len();
            more = page.more;
            if page.rows.is_empty() {
                note(
                    &menu,
                    if opts.unread_only {
                        "No unread notifications"
                    } else {
                        "No notifications"
                    },
                )?;
            }
            if let Some(last) = page.rows.last().filter(|_| more) {
                let id = last.id.clone();
                let shown = self.cursor.borrow().1 + count;
                self.item(app, &menu, "Older notifications", move |this, app| {
                    this.open(app, id.clone(), shown)
                })?;
            }
            if self.cursor.borrow().1 != 0 {
                self.item(app, &menu, "Newest notifications", |this, app| {
                    this.open(app, String::new(), 0)
                })?;
            }
            let owner = page.owner.clone();
            self.item(app, &menu, "Mark all read", move |this, app| {
                this.send(app, Command::All(owner.clone()))
            })?;
            let owner = page.owner.clone();
            self.item(app, &menu, "Clear history…", move |this, app| {
                this.clear(app, owner.clone())
            })?;
        } else {
            note(&menu, "Notification history unavailable")?;
        }
        self.item(app, &menu, "Notification settings…", |_, _| {
            launch_notification_settings()
        })?;
        self.item(app, &menu, "Indicator preferences…", |this, app| {
            app.indicator_preferences(this.id)
        })?;
        self.item(app, &menu, "About Notifications", |this, app| {
            this.about(app)
        })?;
        menu.attach_to_widget(&self.button.widget(), None)?;
        menu.widget().show_all()?;
        use hex_toolkit::gdk_window::GdkGravity;
        menu.popup_at_widget(
            &self.button.widget(),
            GdkGravity::SouthWest,
            GdkGravity::NorthWest,
        )?;
        self.popup.replace(Some(Popup {
            menu,
            quiet,
            owner: state.owner.clone(),
            count,
            more,
            acknowledge: page.and_then(|page| match page.options.read.as_str() {
                "mark-all-read" => Some(Command::All(page.owner.clone())),
                "mark-shown-read" if count > 0 => Some(Command::Mark(
                    page.owner.clone(),
                    page.rows.iter().map(|r| r.id.clone()).collect(),
                )),
                _ => None,
            }),
        }));
        app.plugin_menu_generation
            .set(app.plugin_menu_generation.get().wrapping_add(1));
        Ok(())
    }
    fn item(
        self: &Rc<Self>,
        app: &Rc<App>,
        menu: &Menu,
        title: &str,
        action: impl Fn(&Rc<Self>, &Rc<App>) -> Result<()> + 'static,
    ) -> Result<MenuItem> {
        let item = MenuItem::new_with_label(title)?;
        item.widget().desktop_accessible()?.set_name(Some(title));
        let (weak, host) = (Rc::downgrade(self), Rc::downgrade(app));
        item.connect_activate(move |_| {
            if let (Some(this), Some(app)) = (weak.upgrade(), host.upgrade()) {
                app.report(action(&this, &app));
            }
        });
        menu.shell().append(&item)?;
        Ok(item)
    }
}
fn quiet_label(options: &Options) -> &'static str {
    if options.quiet {
        "Do Not Disturb   On"
    } else {
        "Do Not Disturb   Off"
    }
}
fn note(menu: &Menu, text: &str) -> Result<()> {
    let item = MenuItem::new_with_label(text)?;
    item.widget().set_sensitive(false)?;
    menu.shell().append(&item)?;
    Ok(())
}
impl OutputSurfaces {
    pub(super) fn refresh_indicators(&self, app: &Rc<App>) -> Result<()> {
        let Some(placement) = &self.placement else {
            return Ok(());
        };
        let edge = app
            .panel_layout_for(&self.panel_key)
            .effective_icon_size(app.panel_height_for(&self.panel_key))
            .clamp(8, 128) as u32;
        let height = self
            .snapshot
            .as_ref()
            .map_or(480, |m| m.workarea.height as i64);
        for i in self.indicators.values() {
            i.refresh(app, placement.scale, edge, height)?;
        }
        Ok(())
    }
    pub(super) fn indicator_status(&self) -> serde_json::Value {
        serde_json::Value::Array(self.indicators.values().map(|i|{
            let state=i.state.borrow();
            let popup=i.popup.borrow();
            let widget=i.button.widget();
            let b=widget.allocation();
            let (x,y)=self.panel.as_ref().and_then(|w|widget.translate_coordinates(&w.widget(),0,0).ok().flatten()).unwrap_or((b.x,b.y));
            serde_json::json!({"id":i.id,"visible":widget.is_visible(),"bounds":[x,y,b.width,b.height],"quiet":state.options.quiet,
                "unread":state.unread,"connected":state.owner.is_some(),"open":popup.as_ref().is_some_and(|p|p.menu.widget().get_mapped()),
                "rows":popup.as_ref().map(|p|p.count),"more":popup.as_ref().is_some_and(|p|p.more),"icon_size":i.painted.get().map(|p|p.edge)})
        }).collect())
    }
}
impl App {
    fn indicator(&self, id: u64) -> Option<Rc<Indicator>> {
        self.surfaces
            .borrow()
            .values()
            .find_map(|s| s.indicators.get(&id).cloned())
    }
    pub(in crate::session_host) fn popup_indicator(&self, id: u64) -> Result<bool> {
        let Some(i) = self.indicator(id) else {
            return Ok(false);
        };
        if !i.button.widget().get_mapped() {
            return Ok(false);
        }
        i.open(self, String::new(), 0)?;
        Ok(true)
    }
    pub(in crate::session_host) fn indicator_preferences(self: &Rc<Self>, id: u64) -> Result<()> {
        // The separate Panel Items editor has a registry but no panel surface.
        let window = Indicator::preferences(self, id)?;
        if let Some(i) = self.indicator(id) {
            i.dialogs.borrow_mut().push(window);
        }
        Ok(())
    }
}
