//! Native notification preferences and live history. The UI only owns widgets
//! and snapshots. The viewer never requests either notification service name.
use super::*;
use hex_toolkit::{
    CheckButton, ComboBoxText, Entry, ScrolledWindow, SpinButton,
    xfconf::{XfconfChannel as Channel, XfconfValue as V},
};
use shell::indicator::{
    images::history_icon,
    recent::{self, Row},
};
use std::collections::BTreeSet;
mod form;
pub(super) mod prefs;
mod viewer;
mod worker;
use worker::{Event, Job, Worker};
type Values = BTreeMap<String, V>;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Appearance,
    Behavior,
    Apps,
    Logging,
    History,
}

pub fn command(args: Vec<String>) -> Result<()> {
    let mut host = vec!["--notification-settings".to_owned()];
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-V" | "--version" => {
                println!(
                    "hexface-notifications-settings {}",
                    env!("CARGO_PKG_VERSION")
                );
                return Ok(());
            }
            "-h" | "--help" => {
                println!(
                    "hexface-notifications-settings [--socket-id ID] [--display DISPLAY] [--version]"
                );
                return Ok(());
            }
            "--display" | "--config" | "--status-file" | "--duration" => {
                host.push(arg);
                host.push(args.next().ok_or("Missing option value")?)
            }
            _ if arg == "--socket-id" || arg == "-s" || arg.starts_with("--socket-id=") => {
                let id = arg
                    .strip_prefix("--socket-id=")
                    .map(String::from)
                    .or_else(|| args.next())
                    .unwrap_or_default();
                host.extend([
                    "--notification-socket".into(),
                    id.parse::<u32>().unwrap_or_default().to_string(),
                ]);
            }
            _ => return Err(format!("Unknown notification settings option {arg}").into()),
        }
    }
    run_host(host.into_iter(), None)
}
fn attach(app: &App, id: u32, root: &WidgetBox) -> Result<Window> {
    use hex_toolkit::x11::{X11DesktopOperation as Op, X11DesktopResult as Reply};
    let Reply::PeerWindow(peer) = app.panel_x11(Op::PeerWindow { id })? else {
        return Err("Invalid settings socket".into());
    };
    if !matches!(app.panel_x11(Op::PeerAttributes{window:peer})?,Reply::Attributes(a) if !a.input_only)
    {
        return Err("Invalid socket attributes".into());
    }
    let plug = hex_toolkit::xembed::Plug::new_for_display(
        &app.runtime.window_environment(),
        &app.display,
        id,
    )?;
    if !plug.get_embedded() {
        return Err("Settings socket is unavailable".into());
    }
    let w = plug.window();
    w.set_title(Some("Notifications"))?;
    w.set_child(Some(&OwnedWidget::new(root.clone())))?;
    let show = (|| -> Result<()> {
        w.widget().show_all()?;
        plug.get_id()?;
        app.runtime
            .context()
            .wait_future(app.display.sync(), NATIVE_TIMEOUT)??;
        if let Some(e) = plug.take_failure() {
            return Err(e.into());
        }
        if let Some(e) = w.take_native_error() {
            return Err(e.into());
        }
        Ok(())
    })();
    if let Err(e) = show {
        let _ = w.set_child(None);
        w.widget().destroy();
        return Err(e);
    }
    app.panel_plugs.borrow_mut().push(plug);
    app.dialogs.borrow_mut().push(w.clone());
    Ok(w)
}
struct Ui {
    app: std::rc::Weak<App>,
    worker: Worker,
    view: ScrolledWindow,
    bar: ScrolledWindow,
    status: Label,
    service: Label,
    page: Cell<Page>,
    values: RefCell<Values>,
    ready: Cell<bool>,
    owner: RefCell<Option<String>>,
    token: Cell<u64>,
    pending: Cell<bool>,
    more: Cell<bool>,
    rows: RefCell<Vec<Row>>,
    selected: RefCell<BTreeSet<String>>,
    counts: RefCell<BTreeMap<String, u32>>,
    minute: RefCell<String>,
    resources: Cell<Option<(hex_toolkit::ScaleFactor, u64)>>,
    confirm: Cell<bool>,
    cleanup: Cell<bool>,
    dirty: Cell<bool>,
    offset: Cell<Option<f64>>,
    removal: RefCell<Option<WidgetBox>>,
    fields: RefCell<Vec<form::Field>>,
    baseline: RefCell<Values>,
    failed: Cell<bool>,
}
fn line() -> WidgetBox {
    WidgetBox::new(BoxOrientation::Horizontal, 8)
}
fn label(parent: &WidgetBox, title: &str) -> Result<()> {
    let label = Label::new(title);
    label.set_line_wrap(true)?;
    add(parent, OwnedWidget::new(label), false)
}
fn replace(view: &ScrolledWindow, content: &WidgetBox) -> Result<()> {
    let old = view.child();
    view.set_child(Some(OwnedWidget::new(content.clone())))?;
    if let Some(w) = old {
        w.widget_state().destroy()
    }
    content.widget().show_all()?;
    Ok(())
}
impl Ui {
    fn button(
        self: &Rc<Self>,
        parent: &WidgetBox,
        name: &str,
        title: &str,
        click: impl Fn(&Rc<Self>) -> Result<()> + 'static,
    ) -> Result<()> {
        let b = Button::new(title);
        b.widget().set_name(Some(name))?;
        settings_access::name(&b.widget(), title)?;
        let weak = Rc::downgrade(self);
        b.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                if let Err(e) = click(&ui) {
                    let _ = ui.status.set_text(&e.to_string());
                }
            }
        })?;
        add(parent, OwnedWidget::new(b), false)
    }
    fn send(&self, j: Job) -> Result<()> {
        self.worker
            .tx
            .try_send(j)
            .map_err(|_| "Notification service queue busy".into())
    }
    fn redraw(&self) {
        self.dirty.set(true)
    }
    fn navigate(&self, page: Page) -> Result<()> {
        self.removal.take();
        self.page.set(page);
        self.confirm.set(false);
        self.fields.borrow_mut().clear();
        self.status.set_text("")?;
        self.redraw();
        self.refresh()?;
        self.offset.set(Some(0.));
        Ok(())
    }
    fn refresh(&self) -> Result<()> {
        self.token.set(self.token.get().wrapping_add(1));
        self.pending.set(false);
        self.failed.set(false);
        self.more.set(false);
        if self.page.get() != Page::History || self.owner.borrow().is_none() {
            self.rows.borrow_mut().clear();
            self.selected.borrow_mut().clear();
        }
        if self.page.get() != Page::Apps || self.owner.borrow().is_none() {
            self.counts.borrow_mut().clear()
        }
        if self.owner.borrow().is_some() && matches!(self.page.get(), Page::History | Page::Apps) {
            self.fetch(String::new())?;
        } else {
            self.redraw()
        }
        Ok(())
    }
    fn fetch(&self, cursor: String) -> Result<()> {
        self.send(Job::Fetch(
            self.token.get(),
            self.page.get(),
            cursor,
            self.rows.borrow().len(),
        ))?;
        self.pending.set(true);
        Ok(())
    }
    fn tick(self: &Rc<Self>) -> Result<()> {
        let mut refresh = false;
        for ev in self.worker.rx.try_iter().take(32) {
            match ev {
                Event::Saved => {
                    self.fields.borrow_mut().clear();
                    self.redraw()
                }
                Event::Status(s) => self.status.set_text(&s)?,
                Event::Settings(values) => {
                    let ready = values.is_some();
                    let changed = self.ready.replace(ready) != ready;
                    if let Some(values) = values
                        && *self.values.borrow() != values
                    {
                        self.values.replace(values);
                        if self.form_changed()? {
                            self.status.set_text("Preferences changed. Apply your edits or reload to see the new values.")?;
                        } else {
                            self.redraw()
                        }
                    }
                    if changed {
                        self.redraw()
                    }
                }
                Event::Changed(owner) => {
                    if *self.owner.borrow() != owner {
                        self.owner.replace(owner);
                        self.rows.borrow_mut().clear();
                        self.selected.borrow_mut().clear();
                        self.counts.borrow_mut().clear();
                        self.confirm.set(false);
                        if matches!(self.page.get(), Page::History | Page::Apps) {
                            self.redraw()
                        }
                    }
                    refresh = matches!(self.page.get(), Page::History | Page::Apps);
                }
                Event::Rows(t, cursor, rows, more) if t == self.token.get() => {
                    self.pending.set(false);
                    self.accept_rows(cursor, rows, more);
                }
                Event::Counts(t, counts) if t == self.token.get() => {
                    self.pending.set(false);
                    self.counts.replace(counts);
                    self.redraw();
                }
                Event::Failed(t) if t == self.token.get() => {
                    self.pending.set(false);
                    self.failed.set(true);
                    self.more.set(false);
                    self.rows.borrow_mut().clear();
                    self.selected.borrow_mut().clear();
                    self.counts.borrow_mut().clear();
                    self.redraw()
                }
                _ => (),
            }
        }
        if refresh {
            self.refresh()?
        }
        let service = if self.owner.borrow().is_some() {
            "Notification service online"
        } else {
            "Notification service offline"
        };
        let text = if self.ready.get() {
            service.into()
        } else {
            format!("{service} · Waiting for preferences")
        };
        if self.service.text() != text {
            self.service.set_text(&text)?
        }
        if matches!(self.page.get(), Page::History | Page::Apps)
            && let Some(app) = self.app.upgrade()
        {
            let next = (
                self.view.widget().get_scale_factor()?,
                app.runtime.window_environment().icon_theme().revision(),
            );
            if self.resources.replace(Some(next)) != Some(next) {
                self.redraw()
            }
        }
        if self.page.get() == Page::History {
            let now = recent::now();
            let key = format!(
                "{}-{}-{:?}",
                now / 60,
                recent::stamp(now, now, "iso8601", "")
                    .chars()
                    .skip(19)
                    .collect::<String>(),
                recent::day(now)
            );
            if *self.minute.borrow() != key {
                self.minute.replace(key);
                self.redraw()
            }
        }
        let adj = self.view.vadjustment();
        if self.dirty.replace(false) {
            let old = self.offset.get().unwrap_or_else(|| adj.get_value());
            self.render()?;
            self.offset.set(Some(old));
        } else if let Some(offset) = self.offset.take() {
            adj.set_value(offset)?
        } else if self.more.get()
            && !self.pending.get()
            && adj.get_value() > 0.
            && adj.get_value() + adj.get_page_size() + 8. >= adj.get_upper()
        {
            self.older()?
        }
        Ok(())
    }
    fn render(self: &Rc<Self>) -> Result<()> {
        let root = column();
        let actions = line();
        self.fields.borrow_mut().clear();
        match self.page.get() {
            Page::History => self.history(&root, &actions)?,
            _ if !self.ready.get() => {
                label(&root, "Preferences unavailable. Retrying automatically.")?
            }
            Page::Apps => {
                if let Some(dialog) = self.removal.take() {
                    add(&root, OwnedWidget::new(dialog), false)?
                } else {
                    self.applications(&root)?
                }
            }
            page => self.form(page, &root, &actions)?,
        }
        replace(&self.bar, &actions)?;
        replace(&self.view, &root)?;
        Ok(())
    }
}
pub(super) fn open(app: &Rc<App>, socket: u32) -> Result<()> {
    let root = column();
    let tabs = line();
    let ui = Rc::new(Ui {
        app: Rc::downgrade(app),
        worker: Worker::start()?,
        view: ScrolledWindow::new()?,
        bar: ScrolledWindow::new()?,
        status: Label::new(""),
        service: Label::new("Connecting…"),
        page: Cell::new(Page::Appearance),
        values: Default::default(),
        ready: Cell::new(false),
        owner: Default::default(),
        token: Cell::new(0),
        pending: Cell::new(false),
        more: Cell::new(false),
        rows: Default::default(),
        selected: Default::default(),
        counts: Default::default(),
        minute: Default::default(),
        resources: Default::default(),
        confirm: Cell::new(false),
        cleanup: Cell::new(true),
        dirty: Cell::new(true),
        offset: Default::default(),
        removal: Default::default(),
        fields: Default::default(),
        baseline: Default::default(),
        failed: Cell::new(false),
    });
    for (page, key, title) in [
        (Page::Appearance, "appearance", "Appearance"),
        (Page::Behavior, "behavior", "Behavior"),
        (Page::Apps, "apps", "Applications"),
        (Page::Logging, "logging", "Logging"),
        (Page::History, "history", "History"),
    ] {
        ui.button(&tabs, &format!("notification-{key}"), title, move |u| {
            u.navigate(page)
        })?;
    }
    add(&root, OwnedWidget::new(tabs), false)?;
    add(&root, OwnedWidget::new(ui.service.clone()), false)?;
    ui.view.set_min_content_height(280)?;
    ui.view.set_min_content_width(360)?;
    ui.view
        .widget()
        .set_name(Some("notification-content-view"))?;
    add(&root, OwnedWidget::new(ui.view.clone()), true)?;
    ui.bar.set_min_content_height(46)?;
    add(&root, OwnedWidget::new(ui.bar.clone()), false)?;
    ui.status.set_line_wrap(true)?;
    ui.status
        .widget()
        .set_name(Some("notification-settings-status"))?;
    ui.service
        .widget()
        .set_name(Some("notification-settings-service"))?;
    add(&root, OwnedWidget::new(ui.status.clone()), false)?;
    let w = if socket != 0 {
        match attach(app, socket, &root) {
            Ok(w) => w,
            Err(_) => app.dialog("Notifications", &root)?,
        }
    } else {
        app.dialog("Notifications", &root)?
    };
    app.session_application
        .main_loop()
        .timeout_add(150, move || {
            if closed_window(&w) {
                return false;
            }
            if let Err(e) = ui.tick() {
                let _ = ui.status.set_text(&e.to_string());
            }
            true
        })?;
    Ok(())
}
