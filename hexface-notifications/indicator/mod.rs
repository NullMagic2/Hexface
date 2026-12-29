//! The bell of a panel. Weak callbacks cannot outlive their indicator. The panel refreshes the
//! bell when its client has news. While the popup is open, a timer does so more often.
use super::*;
use center::Center;
use client::{Client, Command, Event, Options, Page, State};
use crate::session_host::{
    shell::start_menu::PanelAnchor,
    window_kit::POPUP_POLL_MS,
};
use hex_toolkit::{
    ScaleFactor,
    panel_plugins::PluginSettings,
    widget::{WidgetEventKind, WidgetStateFlags},
    widget_layout::WidgetLayoutAxis,
};
use std::{
    rc::Weak,
    time::{Duration, Instant},
};
mod center;
pub(in crate::session_host) mod client;
mod controls;
pub(in crate::session_host) mod images;
#[path = "../recent.rs"]
pub(in crate::session_host) mod recent;
#[path = "../rules.rs"]
mod rules;
mod text;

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

const EVENTS: usize = 32;
/// How long new notifications stay beside the bell, unless the pointer is over them.
const NEWS_TIME: Duration = Duration::from_secs(6);
const MOST_NEWS: usize = 3;

#[derive(Clone, Copy, PartialEq)]
struct Paint {
    scale: ScaleFactor,
    edge: u32,
    theme: u64,
    quiet: bool,
    unread: Option<usize>,
}
pub(super) struct Indicator {
    pub button: Button,
    id: u64,
    client: Client,
    state: RefCell<State>,
    painted: Cell<Option<Paint>>,
    center: RefCell<Option<Rc<Center>>>,
    /// The popup with new notifications, and when it closes.
    news: RefCell<Option<(Rc<Center>, Instant)>>,
    /// New notifications that it does not show yet.
    arrived: RefCell<Option<Page>>,
    /// The page that arrived for the popup.
    page: RefCell<Option<Option<Page>>>,
    serial: Cell<u64>,
    pending: Cell<bool>,
    dialogs: RefCell<Vec<Window>>,
}
impl Drop for Indicator {
    fn drop(&mut self) {
        if let Some(center) = self.center.get_mut().take() {
            center.close();
        }
        self.close_news();
        for w in self.dialogs.get_mut().drain(..) {
            w.widget().destroy();
        }
    }
}
impl Indicator {
    pub fn new(app: &Rc<App>, id: u64) -> Result<Rc<Self>> {
        let button = Button::new("");
        let widget = button.widget();
        widget.set_focus_on_click(false)?;
        widget.set_name(Some(&format!("plugin-notification-{id}")))?;
        window_kit::class(&widget, "notification-bell")?;
        widget.set_can_focus(true)?;
        widget
            .get_accessible()?
            .set_role(hex_toolkit::accessibility::AccessibleRole::PUSH_BUTTON);
        let this = Rc::new(Self {
            button,
            id,
            client: Client::start()?,
            state: Default::default(),
            painted: Cell::new(None),
            center: Default::default(),
            news: Default::default(),
            arrived: Default::default(),
            page: Default::default(),
            serial: Cell::new(0),
            pending: Cell::new(false),
            dialogs: Default::default(),
        });
        let (weak, host) = (Rc::downgrade(&this), Rc::downgrade(app));
        this.button.connect_clicked(move |_| {
            if let (Some(this), Some(app)) = (weak.upgrade(), host.upgrade()) {
                if this.is_open() {
                    this.close(&app);
                } else {
                    app.report(this.open(&app));
                }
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
            && !self.client.send(cmd)
        {
            return Err("Notification request queue unavailable".into());
        }
        Ok(())
    }
    pub fn is_open(&self) -> bool {
        self.pending.get() || self.center.borrow().is_some()
    }
    /// Whether the client has news for the bell or its popup.
    pub fn stirred(&self) -> bool {
        self.client.stirred()
    }
    pub(super) fn close(&self, app: &App) {
        self.pending.set(false);
        self.serial.set(self.serial.get().wrapping_add(1));
        self.page.take();
        let center = self.center.take();
        if let Some(center) = center {
            center.close();
            // Until now the dots and the badge showed what was new.
            let unread = self.state.borrow().unread.is_some_and(|unread| unread > 0);
            if let Some(command) = center.seen().filter(|_| unread) {
                app.report(self.send(app, command));
            }
        }
        let widget = self.button.widget();
        let _ = widget.unset_state_flags(WidgetStateFlags::CHECKED);
    }
    fn open(self: &Rc<Self>, app: &Rc<App>) -> Result<()> {
        if !self.button.widget().get_mapped()
            || !app.menu_current(self.id, &PluginSettings::Notifications)?
        {
            return Ok(());
        }
        if !self.client.send(Command::Load(self.serial.get())) {
            return Err("Notification log busy".into());
        }
        self.pending.set(true);
        self.close_news();
        self.button
            .widget()
            .set_state_flags(WidgetStateFlags::CHECKED, false)?;
        let (weak, host) = (Rc::downgrade(self), Rc::downgrade(app));
        app.session_application
            .main_loop()
            .timeout_add(POPUP_POLL_MS, move || {
                let (Some(this), Some(app)) = (weak.upgrade(), host.upgrade()) else {
                    return false;
                };
                let result = this.tick(&app);
                if result.is_err() {
                    this.close(&app);
                }
                app.report(result);
                this.is_open()
            })?;
        Ok(())
    }
    fn tick(self: &Rc<Self>, app: &Rc<App>) -> Result<()> {
        if app.busy.get() {
            return Ok(());
        }
        self.receive(app)?;
        let place = self.place(app);
        let page = self.page.take();
        let center = self.center.borrow().clone();
        match (center, place) {
            (Some(center), Some(place)) if !center.closed() && center.in_place(&place) => {
                if let Some(page) = page {
                    center.load(page);
                }
                center.update(app)
            }
            (None, Some(place)) if self.pending.get() => {
                if let Some(page) = page {
                    self.pending.set(false);
                    let center = Center::open(self, app, place, page, false)?;
                    self.center.replace(Some(center));
                }
                Ok(())
            }
            _ => {
                self.close(app);
                Ok(())
            }
        }
    }
    fn close_news(&self) {
        self.arrived.take();
        if let Some((news, _)) = self.news.take() {
            news.close();
        }
    }
    /// Show notifications beside the bell for a while after they arrive.
    fn show_news(self: &Rc<Self>, app: &Rc<App>, mut page: Page) -> Result<()> {
        page.rows.truncate(MOST_NEWS);
        if self.arrived.replace(Some(page)).is_some() || self.news.borrow().is_some() {
            return Ok(());
        }
        let (weak, host) = (Rc::downgrade(self), Rc::downgrade(app));
        app.session_application
            .main_loop()
            .timeout_add(POPUP_POLL_MS, move || {
                let (Some(this), Some(app)) = (weak.upgrade(), host.upgrade()) else {
                    return false;
                };
                let result = this.tick_news(&app);
                if !matches!(result, Ok(true)) {
                    this.close_news();
                }
                app.report(result.map(drop));
                this.news.borrow().is_some()
            })?;
        Ok(())
    }
    fn has_room(&self, app: &App) -> bool {
        let Ok(surfaces) = app.surfaces.try_borrow() else {
            return false;
        };
        let ours = |surface: &&OutputSurfaces| surface.indicators.contains_key(&self.id);
        surfaces
            .values()
            .find(ours)
            .is_some_and(|surface| !surface.covered && !surface.popup_open(app))
    }
    /// Whether there still is something to show.
    fn tick_news(self: &Rc<Self>, app: &Rc<App>) -> Result<bool> {
        if app.busy.get() {
            return Ok(true);
        }
        // They stay in the list of the bell, so a menu or a game is not covered.
        let Some(place) = self.place(app).filter(|_| self.has_room(app)) else {
            return Ok(false);
        };
        let shown = self.news.borrow().clone();
        let shown = shown.filter(|(news, _)| !news.closed());
        let mut end = Instant::now() + NEWS_TIME;
        let page = match (self.arrived.take(), &shown) {
            (Some(mut page), Some((news, _))) => {
                page.rows
                    .extend(news.take().map(|old| old.rows).unwrap_or_default());
                page.rows.truncate(MOST_NEWS);
                Some(page)
            }
            (Some(page), None) => Some(page),
            (None, Some((news, until))) => {
                if !news.hovered() {
                    end = *until;
                }
                Some(news)
                    .filter(|news| news.changed())
                    .and_then(|news| news.take())
            }
            (None, None) => return Ok(false),
        };
        let news = match (page, shown) {
            (Some(page), shown) => {
                if let Some((old, _)) = shown {
                    old.close();
                }
                if page.rows.is_empty() {
                    return Ok(false);
                }
                Center::open(self, app, place, Some(page), true)?
            }
            (None, Some((news, _))) if news.in_place(&place) => {
                news.lower_cards(app)?;
                news
            }
            _ => return Ok(false),
        };
        self.news.replace(Some((news, end)));
        Ok(Instant::now() < end)
    }
    fn place(&self, app: &App) -> Option<PanelAnchor> {
        let surfaces = app.surfaces.try_borrow().ok()?;
        let surface = surfaces
            .values()
            .find(|surface| surface.indicators.contains_key(&self.id))?;
        surface.anchor(&self.button.widget())
    }
    /// Take the news of the client and repaint the bell if it changed.
    fn receive(self: &Rc<Self>, app: &Rc<App>) -> Result<()> {
        for event in self.client.rx.try_iter().take(EVENTS) {
            match event {
                Event::State(state) => {
                    let old = self.state.replace(state);
                    let center = self.center.borrow().clone();
                    if let Some(center) = center {
                        let state = self.state.borrow();
                        let changed =
                            old.revision != state.revision || old.options != state.options;
                        // The popup changes once, when its new page is here.
                        if !changed || !self.client.send(Command::Load(self.serial.get())) {
                            center.touch();
                        }
                    }
                }
                Event::Failed => app.error_dialog(text::text().failed),
                Event::Page(serial, page) if serial == self.serial.get() => {
                    self.page.replace(Some(page));
                }
                Event::Page(..) => (),
                Event::New(page) => self.show_news(app, page)?,
            }
        }
        match self.painted.get() {
            Some(paint) => self.repaint(app, paint.scale, paint.edge),
            None => Ok(()),
        }
    }
    fn refresh(self: &Rc<Self>, app: &Rc<App>, scale: ScaleFactor, edge: u32) -> Result<()> {
        self.dialogs.borrow_mut().retain(|d| !closed_window(d));
        self.receive(app)?;
        self.repaint(app, scale, edge)?;
        let hide = self.state.borrow().options.hide;
        let unread = self.state.borrow().unread.is_some_and(|unread| unread > 0);
        let visible = !hide || unread || self.is_open();
        crate::session_host::window_kit::set_shown(self.button.widget(), visible)?;
        Ok(())
    }
    fn repaint(&self, app: &App, scale: ScaleFactor, edge: u32) -> Result<()> {
        let state = self.state.borrow();
        let paint = Paint {
            scale,
            edge,
            theme: app.runtime.window_environment().icon_theme().revision(),
            quiet: state.options.rules.quiet(),
            unread: state.unread,
        };
        if self.painted.replace(Some(paint)) != Some(paint) {
            images::paint(&self.button, paint)?;
        }
        Ok(())
    }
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
        for i in self.indicators.values() {
            i.refresh(app, placement.scale, edge)?;
        }
        Ok(())
    }
    pub(super) fn indicator_status(&self) -> serde_json::Value {
        serde_json::Value::Array(self.indicators.values().map(|i|{
            let state=i.state.borrow();
            let center=i.center.borrow();
            let widget=i.button.widget();
            let b=widget.allocation();
            let (x,y)=self.panel.as_ref().and_then(|w|widget.translate_coordinates(&w.widget(),0,0).ok().flatten()).unwrap_or((b.x,b.y));
            let [groups,rows]=center.as_ref().map_or([0;2],|c|c.counts());
            serde_json::json!({"id":i.id,"visible":widget.is_visible(),"bounds":[x,y,b.width,b.height],"quiet":state.options.rules.quiet(),
                "unread":state.unread,"connected":state.owner.is_some(),"open":center.as_ref().is_some_and(|c|!c.closed()),
                "groups":groups,"rows":rows,"popup":center.as_ref().filter(|c|!c.closed()).map(|c|c.status()),"icon_size":i.painted.get().map(|p|p.edge)})
        }).collect())
    }
}
impl App {
    fn indicator(&self, id: u64) -> Option<Rc<Indicator>> {
        self.surfaces
            .try_borrow()
            .ok()?
            .values()
            .find_map(|s| s.indicators.get(&id).cloned())
    }
    pub(in crate::session_host) fn popup_indicator(self: &Rc<Self>, id: u64) -> Result<bool> {
        let Some(i) = self.indicator(id) else {
            return Ok(false);
        };
        if !i.button.widget().get_mapped() {
            return Ok(false);
        }
        if !i.is_open() {
            i.open(self)?;
        }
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
