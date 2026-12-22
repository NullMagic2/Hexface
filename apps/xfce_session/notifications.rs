//! Module: hex_toolkit.apps.xfce_session.notifications
//! Purpose: Replace GTK notification bubbles with native, exact-scale HexTk windows.
//! Created: 2026-11-26
//! Architecture: A private service thread owns the Notifications D-Bus name and sends immutable
//! records to the UI. Caller-thread windows own rendering, actions, expiry and output placement.

use super::*;
use hex_toolkit::Image;
use hex_toolkit::desktop_bus::{BusMessageKind, BusValue, DesktopBusConnection};
use hex_toolkit::desktop_notifications::NotificationImageData;
use hex_toolkit::gdk_window::GdkWindowTypeHint;
use hex_toolkit::geometry::PixelDimensions;

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

#[path = "../../hexface-notifications/access.rs"]
mod access;
#[path = "../../hexface-notifications/content.rs"]
mod content;
#[path = "../../hexface-notifications/lifetime.rs"]
mod lifetime;
#[path = "../../hexface-notifications/placement.rs"]
mod placement;
#[cfg(hextk_wayland_overlay)]
#[path = "../../hexface-notifications/wayland.rs"]
pub(super) mod wayland;
use hex_toolkit::geometry::PixelRect;
#[path = "../../hexface-notifications/policy.rs"]
mod policy;
#[path = "../../hexface-notifications/service.rs"]
mod service;
#[path = "../../hexface-notifications/sound.rs"]
mod sound;
#[path = "../../hexface-notifications/theme.rs"]
mod theme;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ticket(u32, u64);

const SERVICE: &str = "org.freedesktop.Notifications";
const OBJECT: &str = "/org/freedesktop/Notifications";
const DO_NOT_QUEUE: u32 = 4;
const PRIMARY_OWNER: u32 = 1;
const BUS_POLL: Duration = Duration::from_millis(20);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_NOTIFICATIONS: usize = 256;
const MAX_TEXT: usize = 8192;
const MAX_TITLE_CHARACTERS: usize = 128;
const MAX_ACTION_WORDS: usize = 32;
const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const ICON_EDGE: u32 = 48;
const BUBBLE_WIDTH: i32 = 340;

const BUBBLE_GAP: i64 = 8;
const REASON_EXPIRED: u32 = 1;
const REASON_DISMISSED: u32 = 2;
const REASON_CLOSED: u32 = 3;

#[derive(Clone)]
struct Notice {
    id: u32,
    icon: String,
    summary: String,
    body: String,
    actions: Vec<(String, String)>,
    image: Option<NotificationImageData>,
    position: Option<[i32; 2]>,
    timeout: i32,
    app: String,
    ticket: Ticket,
    hints: policy::Hints,
}

enum UiEvent {
    Appearance(content::Appearance),
    Notify(Notice),
    Closed(u32),
    Focus(Ticket),
}
enum Command {
    Close(Ticket, u32),
    Action(Ticket, String),
    Consumed,
    Stop,
}
struct Bubble {
    window: Window,
    _links: Vec<hex_toolkit::Button>,
    buttons: Vec<Button>,
    override_redirect: bool,
    size: (u32, u32),
    provider: hex_toolkit::css::CssProvider,
    current: Rc<Cell<Ticket>>,
    /// The notice has a "default" action: clicking the bubble runs it.
    default: Rc<Cell<bool>>,
    home: Option<(PixelRect, PixelRect)>,
    bounds: Option<PixelRect>,
    clipped: bool,
    image_scale: hex_toolkit::ScaleFactor,
    resource_epoch: hex_toolkit::density_resources::ResourceEpoch,
}

struct Live {
    notice: Notice,
    life: lifetime::Life,
    pin: Option<String>,
    copies: BTreeMap<String, Bubble>,
}
impl Drop for Live {
    fn drop(&mut self) {
        for b in self.copies.values() {
            b.retire();
        }
    }
}

impl Bubble {
    fn retire(&self) {
        // Destroying one output copy is not a user dismissal.
        self.current.set(Ticket(0, 0));
        self.resource_epoch.retire();
        self.window.widget().destroy();
    }
    fn place(&mut self, app: &App, home: Option<PixelRect>, output: PixelRect) -> Result<()> {
        let Some(rect) = home else {
            if self.home.take().is_some() {
                self.resource_epoch.retire();
                self.window.widget().hide()?;
                self.bounds = None;
            }
            return Ok(());
        };
        if self.bounds.is_none() {
            self.window.widget().show_all()?;
        }
        let native = self
            .window
            .widget()
            .get_window()
            .ok_or("notification window disappeared")?;
        let previous = native.get_scale_factor();
        native.set_scale_factor(self.image_scale)?;
        let binding = hex_toolkit::density_resources::RasterTarget::new(
            native.native_window().id(),
            app.runtime
                .context()
                .wait_future(native.get_parent(), NATIVE_TIMEOUT)??
                .map_or(0, |p| p.native_id()),
            rect,
            self.image_scale,
        )?;
        if self.resource_epoch.bind(binding)? {
            self.window.widget().queue_draw()?;
        }
        if previous != self.image_scale {
            self.bounds = None;
        }
        self.home = Some((rect, output));
        Ok(())
    }
    fn draw_frame(
        &mut self,
        app: &App,
        layout: placement::Layout,
        opacity: f64,
        slide: f64,
    ) -> Result<()> {
        let Some((home, output)) = self.home else {
            return Ok(());
        };
        let native = self
            .window
            .widget()
            .get_window()
            .ok_or("notification window disappeared")?;
        let ctx = app.runtime.context();
        if (self.window.widget().get_opacity() - opacity).abs() > 0.0001 {
            ctx.wait_future(native.set_opacity(opacity), NATIVE_TIMEOUT)??;
            self.window.widget().set_opacity(opacity)?;
        }
        let rtl = self.window.widget().direction()
            == hex_toolkit::widget_layout::WidgetLayoutDirection::RightToLeft;
        let right = layout.slide_right(rtl);
        // Move to the output edge, then clip the remaining travel locally so a
        // slide never paints or accepts input on an adjacent monitor.
        let distance = if right {
            output.right() - home.right()
        } else {
            home.x() - output.x()
        };
        let travel = ((distance + i64::from(home.width())) as f64 * slide).round() as i64;
        let dx = travel.min(distance);
        let rect = PixelRect::new(
            home.x() + if right { dx } else { -dx },
            home.y(),
            home.width(),
            home.height(),
        )?;
        let clip = travel > distance;
        if clip || self.clipped {
            let scale = self.image_scale;
            let logical = |px: i64| {
                (px * i64::from(scale.denominator())).div_euclid(i64::from(scale.numerator()))
            };
            let width = logical(i64::from(home.width()) - (travel - dx)).max(1);
            let x = if right {
                (logical(home.width().into()) - width).max(0)
            } else {
                0
            };
            let region = [PixelRect::new(x, 0, width as u32, self.size.1)?];
            // Shape is optional. A server without it can still move to the edge.
            self.clipped = ctx
                .wait_future(
                    native.shape_combine_region(clip.then_some(&region[..]), 0., 0.),
                    NATIVE_TIMEOUT,
                )?
                .is_ok()
                && clip;
        }
        if self.bounds != Some(rect) {
            let adapter = self
                .window
                .native_adapter()
                .ok_or("notification has no native owner")?;
            ctx.wait_future(adapter.set_physical_bounds(Some(rect)), NATIVE_TIMEOUT)??;
            self.bounds = Some(rect);
        }
        Ok(())
    }
}

// The service thread wakes the main context after enqueueing a notice.
// Arm the waker before draining so arrivals during dispatch cannot be lost.
#[derive(Default)]
struct Delivery {
    waker: std::sync::Mutex<Option<std::task::Waker>>,
}
struct Events(Sender<UiEvent>, std::sync::Arc<Delivery>);
impl Events {
    fn send(&self, event: UiEvent) -> std::result::Result<(), mpsc::SendError<UiEvent>> {
        self.0.send(event)?;
        let wake = self.1.waker.lock().unwrap().take();
        if let Some(waker) = wake {
            waker.wake();
        }
        Ok(())
    }
}

pub(super) struct NotificationHost {
    delivery: std::sync::Arc<Delivery>,
    sender: Sender<Command>,
    receiver: Receiver<UiEvent>,
    thread: Option<std::thread::JoinHandle<()>>,
    windows: RefCell<Vec<Live>>,
    appearance: RefCell<content::Appearance>,
    access: access::Bridge,
}

impl Drop for NotificationHost {
    fn drop(&mut self) {
        let _ = self.sender.send(Command::Stop);
        self.windows.get_mut().clear();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl NotificationHost {
    pub(super) fn new(role: &str, activation: bool) -> Result<Self> {
        let (sender, commands) = mpsc::channel();
        let (events, receiver) = mpsc::channel();
        let delivery = std::sync::Arc::new(Delivery::default());
        let events = Events(events, delivery.clone());
        let embedded = role == "session";
        let overlay = role == "wayland-notifications";
        let thread = if embedded || overlay || role == "notifications" {
            let (ready, startup) = mpsc::channel();
            let thread = std::thread::Builder::new()
                .name("hextk-native-notifications".into())
                .spawn(move || match service::acquire(embedded, activation) {
                    Ok(Some(mut bus)) => {
                        if ready.send(Ok::<_, String>(())).is_ok() {
                            service::serve(&mut bus, commands, events);
                        }
                    }
                    Ok(None) => {
                        let _ = ready.send(Ok(()));
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error.to_string()));
                    }
                })?;
            startup.recv_timeout(STARTUP_TIMEOUT)??;
            Some(thread)
        } else {
            None
        };
        Ok(Self {
            delivery,
            sender,
            receiver,
            thread,
            windows: Default::default(),
            appearance: Default::default(),
            access: Default::default(),
        })
    }

    pub(super) fn listen(app: &Rc<App>) {
        let weak = Rc::downgrade(app);
        let animating = Rc::new(Cell::new(false));
        app.runtime
            .context()
            .spawn_local(std::future::poll_fn(move |cx| {
                use std::task::Poll;
                let Some(app) = weak.upgrade() else {
                    return Poll::Ready(());
                };
                *app.notifications.delivery.waker.lock().unwrap() = Some(cx.waker().clone());
                if !animating.replace(true) {
                    let weak = Rc::downgrade(&app);
                    let running = animating.clone();
                    let result = app
                        .session_application
                        .main_loop()
                        .timeout_add(25, move || {
                            let Some(app) = weak.upgrade() else {
                                return false;
                            };
                            if app.busy.replace(true) {
                                return true;
                            }
                            let result = app.notifications.poll(&app);
                            app.busy.set(false);
                            app.report(result);
                            let keep = !app.notifications.windows.borrow().is_empty()
                                || app.notifications.delivery.waker.lock().unwrap().is_none();
                            running.set(keep);
                            keep
                        });
                    if let Err(e) = result {
                        animating.set(false);
                        app.report(Err(e.into()));
                    }
                }
                Poll::Pending
            }));
    }

    pub(super) fn finished(&self) -> bool {
        self.thread
            .as_ref()
            .is_some_and(|worker| worker.is_finished())
    }

    pub(super) fn redraw_color(&self) -> Result<()> {
        for bubble in self
            .windows
            .borrow()
            .iter()
            .flat_map(|live| live.copies.values())
        {
            bubble.window.widget().queue_draw()?;
        }
        Ok(())
    }
    fn present(
        &self,
        app: &Rc<App>,
        notice: &Notice,
        image_scale: hex_toolkit::ScaleFactor,
        old: Option<Bubble>,
    ) -> Result<Bubble> {
        let root = column();
        let image_root = WidgetBox::new(BoxOrientation::Vertical, 0);
        let appearance = self.appearance.borrow().clone();
        let provider = theme::provider(&appearance.theme, &app.directories)?;
        root.widget().set_name(Some("notification-content"))?;
        content::apply(&root.widget(), &provider)?;
        let image = notice_image(app, notice, image_scale).ok().flatten();
        let (summary, body) = appearance.visible(notice, image.is_some());
        let ticket = notice.ticket;
        if let Some(image) = image {
            add(&image_root, OwnedWidget::new(image), false)?;
        }
        if !image_root.snapshot().children.is_empty() {
            add(&root, OwnedWidget::new(image_root.clone()), false)?;
        }
        let (links, standalone) = content::links(app, body);
        for (text, rich) in [(summary, false), (body, true)] {
            if rich && standalone {
                continue;
            }
            if text.is_empty() {
                continue;
            }
            let label = content::text_label(app, text, rich)?;
            content::apply(&label.widget(), &provider)?;
            add(&root, OwnedWidget::new(label), false)?;
        }
        for link in &links {
            link.widget().set_name(Some("notification-action"))?;
            content::apply(link.widget(), &provider)?;
            add(&root, OwnedWidget::new(link.clone()), false)?;
        }
        if let Some(value) = notice.hints.value {
            add(&root, content::gauge(value, &provider)?, false)?;
        }
        let actions = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        let mut buttons = Vec::new();
        let mut add_button = |button: Button, key: Option<String>| -> Result<()> {
            let sender = self.sender.clone();
            let accessible = button.widget().get_accessible()?;
            accessible.set_role(crate::accessibility::AccessibleRole::PUSH_BUTTON);
            if key.is_none() {
                accessible.set_name(Some("Dismiss"));
            }
            buttons.push(button.clone());
            button.widget().set_name(Some("notification-action"))?;
            content::apply(&button.widget(), &provider)?;
            button.connect_clicked(move |_| {
                let _ = sender.send(match &key {
                    Some(key) => Command::Action(ticket, key.clone()),
                    None => Command::Close(ticket, REASON_DISMISSED),
                });
            })?;
            add(&actions, OwnedWidget::new(button), false)
        };
        if notice.hints.value.is_none() {
            // "default" is what clicking the bubble does, never a button of its own.
            for (index, (key, caption)) in notice.actions.iter().enumerate() {
                if key.is_empty() {
                    break;
                }
                if key == "default" {
                    continue;
                }
                add_button(
                    if appearance.fields == content::Fields::Application {
                        Button::new(&appearance.action_label(index, key, caption))
                    } else {
                        content::action(app, key, caption, notice.hints.action_icons)?
                    },
                    Some(key.clone()),
                )?;
            }
        }
        add_button(Button::new("Dismiss"), None)?;
        let actions_count = actions.snapshot().children.len() as i32;
        add(&root, OwnedWidget::new(actions), false)?;
        root.widget().show_all()?;
        let width = root
            .widget()
            .get_preferred_width()?
            .natural
            .min(560)
            .max(appearance.width);
        let height = root
            .widget()
            .get_preferred_height_for_width(width)?
            .natural
            .saturating_add(18 + 6 * actions_count)
            .clamp(80, 460);
        let size = (width as u32, height as u32);
        // Override redirect is a map-time attribute. Replace only this view,
        // preserving the notice revision, timeline and other monitor copies.
        let old = match old {
            Some(b) if b.override_redirect != appearance.override_redirect => {
                b.retire();
                None
            }
            value => value,
        };
        let home = old.as_ref().and_then(|b| b.home);
        let clipped = old.as_ref().is_some_and(|b| b.clipped);
        let has_default = notice.actions.iter().any(|(key, _)| key == "default");
        let (window, current, default) = match old {
            Some(old) => {
                old.resource_epoch.retire();
                old.window
                    .widget()
                    .get_style_context()?
                    .remove_css_provider(&old.provider);
                old.current.set(ticket);
                old.default.set(has_default);
                (old.window, old.current, old.default)
            }
            None => {
                let window = Window::with_environment(&app.runtime.window_environment())?;
                window.set_title(Some(&format!(
                    "Notification {} — {DESKTOP_SESSION_NAME}",
                    notice.id
                )))?;
                use hex_toolkit::gdk_event::GdkEventMask;
                use hex_toolkit::widget::WidgetEventKind;
                window.widget().set_events(
                    window
                        .widget()
                        .get_events()
                        .union(GdkEventMask::BUTTON_PRESS)
                        .union(GdkEventMask::BUTTON_RELEASE),
                )?;
                let current = Rc::new(Cell::new(ticket));
                let default = Rc::new(Cell::new(has_default));
                let live = current.clone();
                let pressed = Rc::new(Cell::new(None));
                let arm = pressed.clone();
                window.widget().connect_specific_event_after(
                    WidgetEventKind::ButtonPress,
                    move |event| {
                        arm.set((event.event.get_button() == Some(1)).then(|| live.get()));
                        false
                    },
                )?;
                let sender = self.sender.clone();
                let runs_default = default.clone();
                window.widget().connect_specific_event_after(
                    WidgetEventKind::ButtonRelease,
                    move |event| {
                        if let Some(t) = pressed.take() {
                            if event.event.get_button() == Some(1) {
                                let _ = sender.send(if runs_default.get() {
                                    Command::Action(t, "default".into())
                                } else {
                                    Command::Close(t, REASON_DISMISSED)
                                });
                                return true;
                            }
                        }
                        false
                    },
                )?;
                let sender = self.sender.clone();
                let live = current.clone();
                window.widget().connect_specific_event(
                    WidgetEventKind::KeyPress,
                    move |event| {
                        if event.event.get_keyval() == Some(0xff1b) {
                            let _ = sender.send(Command::Close(live.get(), REASON_DISMISSED));
                            return true;
                        }
                        false
                    },
                )?;
                window.request_decorated(false)?;
                window.set_accept_focus(false);
                window.set_default_size(width, height)?;
                window.widget().realize()?;
                let native = window
                    .widget()
                    .get_window()
                    .ok_or("notification realization failed")?;
                app.runtime.context().wait_future(
                    native.set_override_redirect(appearance.override_redirect),
                    NATIVE_TIMEOUT,
                )??;
                app.runtime.context().wait_future(
                    native.set_type_hint(GdkWindowTypeHint::Notification),
                    NATIVE_TIMEOUT,
                )??;
                app.runtime
                    .context()
                    .wait_future(native.set_focus_on_map(false), NATIVE_TIMEOUT)??;
                app.runtime
                    .context()
                    .wait_future(native.set_skip_taskbar_hint(true), NATIVE_TIMEOUT)??;
                app.runtime
                    .context()
                    .wait_future(native.set_skip_pager_hint(true), NATIVE_TIMEOUT)??;
                let sender = self.sender.clone();
                let live = current.clone();
                window.widget().connect_changed(move |change| {
                    if live.get().0 != 0
                        && matches!(change, hex_toolkit::widget::WidgetChange::Destroyed)
                    {
                        let _ = sender.send(Command::Close(live.get(), REASON_DISMISSED));
                    }
                })?;
                (window, current, default)
            }
        };
        // ATK_ROLE_NOTIFICATION is the stable ATK role 99. Expose only
        // the same redacted content as the rendered title and body.
        let accessible = window.widget().get_accessible()?;
        accessible.set_role(crate::accessibility::AccessibleRole(99));
        accessible.set_name(Some(if summary.is_empty() {
            "Notification"
        } else {
            summary
        }));
        accessible.set_description(Some(&content::sanitize(body).0));
        window.widget().set_name(Some("notification-window"))?;
        content::apply(&window.widget(), &provider)?;
        let viewport = hex_toolkit::ScrolledWindow::new()?;
        viewport.widget().set_name(Some("notification-viewport"))?;
        // The bubble has no window frame: its outer edge carries the outline.
        viewport.widget().get_style_context()?.add_class("notification-frame")?;
        content::apply(&viewport.widget(), &provider)?;
        viewport.set_child(Some(OwnedWidget::new(root)))?;
        if let Some(view) = viewport.viewport() {
            view.widget().set_name(Some("notification-viewport"))?;
            content::apply(&view.widget(), &provider)?;
        }
        if let Some(retired) = window.set_child(Some(&OwnedWidget::new(viewport)))? {
            retired.widget_state().destroy();
        }
        window.set_title(Some(&format!(
            "Notification {} — {DESKTOP_SESSION_NAME} · {}",
            notice.id,
            summary
                .chars()
                .take(MAX_TITLE_CHARACTERS)
                .collect::<String>()
        )))?;
        Ok(Bubble {
            window,
            _links: links,
            buttons,
            override_redirect: appearance.override_redirect,
            size,
            provider,
            current,
            default,
            home,
            bounds: None,
            clipped,
            image_scale,
            resource_epoch: Default::default(),
        })
    }
    fn pointer(app: &App) -> Option<(i64, i64)> {
        let p = app
            .runtime
            .context()
            .wait_future(app.display.get_native_pointer(), NATIVE_TIMEOUT)
            .ok()?
            .ok()?;
        p.same_screen.then_some((p.root_x.into(), p.root_y.into()))
    }
    pub(super) fn poll(&self, app: &Rc<App>) -> Result<()> {
        let mut windows = self.windows.borrow_mut();
        if self.finished() {
            while self.receiver.try_recv().is_ok() {}
            windows.clear();
            return Ok(());
        }
        let mut focus = None;
        let mut restyle = false;
        let mut changed = false;
        let mut received = 0;
        for event in self.receiver.try_iter().take(16) {
            received += 1;
            changed = true;
            match event {
                UiEvent::Focus(ticket) => focus = Some(ticket),
                UiEvent::Closed(id) => windows.retain(|w| w.notice.id != id),
                UiEvent::Notify(notice) => {
                    let _ = self.sender.send(Command::Consumed);
                    let life = lifetime::Life::new(notice.timeout, Instant::now());
                    if let Some(w) = windows.iter_mut().find(|w| w.notice.id == notice.id) {
                        w.life = life;
                        w.notice = notice;
                    } else {
                        windows.push(Live {
                            notice,
                            life,
                            pin: None,
                            copies: BTreeMap::new(),
                        });
                    }
                }
                UiEvent::Appearance(style) => {
                    let mut old = self.appearance.replace(style.clone());
                    if old.layout.target != style.layout.target {
                        for w in windows.iter_mut() {
                            w.pin = None;
                        }
                    }
                    old.layout = style.layout;
                    restyle |= old != style;
                }
            }
        }
        if received == 16 {
            // Keep dispatch alive even if this batch closed the last window.
            let wake = self.delivery.waker.lock().unwrap().take();
            if let Some(waker) = wake { waker.wake(); }
        }
        if changed {
            self.access.update(
                windows.iter().map(|w| &w.notice),
                &self.appearance.borrow(),
                &self.sender,
            );
        }
        if windows.is_empty() {
            return Ok(());
        }
        let pointer = Self::pointer(app);
        let mut outputs = placement::outputs(app);
        let layout = self.appearance.borrow().layout;
        for w in windows.iter_mut() {
            let hint = w.notice.position.map(|[x, y]| (x.into(), y.into()));
            let selected = placement::select(&outputs, layout.target, &mut w.pin, pointer.or(hint));
            if let [i] = selected.as_slice() {
                let name = &outputs[*i].name;
                if !w.copies.contains_key(name)
                    && let Some((_, b)) = w.copies.pop_first()
                {
                    w.copies.insert(name.clone(), b);
                }
            }
            w.copies.retain(|name, b| {
                if selected.iter().any(|i| outputs[*i].name == *name) {
                    true
                } else {
                    b.retire();
                    false
                }
            });
            for i in selected {
                let output = &mut outputs[i];
                let old = w.copies.remove(&output.name);
                let mut b = match old {
                    Some(b)
                        if !restyle
                            && b.current.get() == w.notice.ticket
                            && b.image_scale == output.scale =>
                    {
                        b
                    }
                    old => self.present(app, &w.notice, output.scale, old)?,
                };
                let home = output.allocate(b.size, layout);
                b.place(app, home, output.bounds)?;
                w.copies.insert(output.name.clone(), b);
            }
        }
        self.animate(app, &mut windows, pointer)?;
        if let Some(ticket) = focus
            && let Some(b) = windows
                .iter()
                .find(|w| w.notice.ticket == ticket)
                .and_then(|w| w.copies.values().find(|b| b.bounds.is_some()))
            && let Some(native) = b.window.widget().get_window()
        {
            // Only the explicit --focus-latest command may request activation.
            app.runtime.context().wait_future(
                native.focus(crate::x11::X11FocusTime::current_time()),
                NATIVE_TIMEOUT,
            )??;
            if let Some(button) = b.buttons.first() {
                button.widget().grab_focus()?;
            }
        }
        Ok(())
    }
    pub(super) fn tick(&self, app: &App) -> Result<()> {
        let Ok(mut windows) = self.windows.try_borrow_mut() else {
            return Ok(());
        };
        if windows.is_empty() {
            return Ok(());
        }
        self.animate(app, &mut windows, Self::pointer(app))
    }
    fn animate(&self, app: &App, windows: &mut [Live], pointer: Option<(i64, i64)>) -> Result<()> {
        let style = self.appearance.borrow();
        let layout = style.layout;
        let composited = app.display.get_default_screen().is_composited();
        let opacity = if composited { style.opacity } else { 1. };
        let now = Instant::now();
        for w in windows {
            let over = pointer.map(|p| {
                w.copies.values().any(|b| {
                    b.bounds
                        .is_some_and(|r| b.window.has_toplevel_focus() || placement::contains(r, p))
                })
            });
            match w
                .life
                .frame(now, over, opacity, composited && layout.fade, layout.slide)
            {
                lifetime::Frame::Close => {
                    let _ = self
                        .sender
                        .send(Command::Close(w.notice.ticket, REASON_EXPIRED));
                }
                lifetime::Frame::AwaitRemoval => (),
                lifetime::Frame::Display { opacity, slide } => {
                    for b in w.copies.values_mut() {
                        b.draw_frame(app, layout, opacity, slide)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn notice_image(
    app: &App,
    notice: &Notice,
    scale: hex_toolkit::ScaleFactor,
) -> Result<Option<Image>> {
    if let Some(image) = notice.image.as_ref().and_then(|raw| raw_image(raw).ok()) {
        return Ok(Some(image));
    }
    for icon in [
        notice.hints.image_path.as_deref(),
        Some(notice.icon.as_str()),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    {
        if let Ok(Some(image)) = named_image(app, icon, scale) {
            return Ok(Some(image));
        }
    }
    if let Some(image) = notice
        .hints
        .icon_data
        .as_ref()
        .and_then(|raw| raw_image(raw).ok())
    {
        return Ok(Some(image));
    }
    if let Some(desktop) = notice
        .hints
        .desktop
        .as_deref()
        .filter(|s| !s.is_empty() && !s.contains('/'))
    {
        let id = format!(
            "{}.desktop",
            desktop.strip_suffix(".desktop").unwrap_or(desktop)
        );
        if let Some(icon) = DesktopAppRegistry::new(&app.directories)
            .applications()
            .into_iter()
            .find(|entry| entry.id == id)
            .and_then(|entry| entry.icon)
        {
            return named_image(app, &icon, scale);
        }
    }
    Ok(None)
}

fn raw_image(image: &NotificationImageData) -> Result<Image> {
    let [width, height] = image.dimensions();
    let channels = if image.has_alpha() { 4 } else { 3 };
    let mut surface = hex_toolkit::surface::CpuSurface::new(
        PixelDimensions::new(width, height)?,
        hex_toolkit::surface::RgbaPixel::new(0, 0, 0, 0),
    )?;
    for (y, row) in image
        .bytes()
        .chunks(image.row_stride() as usize)
        .take(height as usize)
        .enumerate()
    {
        for (x, pixel) in row[..width as usize * channels]
            .chunks_exact(channels)
            .enumerate()
        {
            surface.set_pixel(
                x as u32,
                y as u32,
                hex_toolkit::surface::RgbaPixel::new(
                    pixel[0],
                    pixel[1],
                    pixel[2],
                    if image.has_alpha() { pixel[3] } else { u8::MAX },
                ),
            )?;
        }
    }
    let logical = if width >= height {
        PixelDimensions::new(ICON_EDGE, (height * ICON_EDGE / width).max(1))?
    } else {
        PixelDimensions::new((width * ICON_EDGE / height).max(1), ICON_EDGE)?
    };
    let pixels = std::sync::Arc::new(hex_toolkit::image::ImagePixels::new(
        surface,
        hex_toolkit::color::RgbProfile::Srgb,
    ));
    Ok(Image::new_from_scaled_pixels(pixels, logical)?)
}
fn named_image(app: &App, icon: &str, scale: hex_toolkit::ScaleFactor) -> Result<Option<Image>> {
    let path = if std::path::Path::new(icon).is_absolute() {
        Some(PathBuf::from(icon))
    } else {
        hex_toolkit::uri_launcher::file_uri_path(icon)
    };
    if let Some(path) = path {
        if !path.is_file() {
            return Ok(None);
        }
        // Ordinary desktop icons often omit the profile. Keep embedded profile
        // validation enabled, and bound decoded memory independently of file size.
        let options = hex_toolkit::png::PngDecodeOptions {
            unmarked_profile: Some(hex_toolkit::color::RgbProfile::Srgb),
            max_decoded_bytes: 16 * 1024 * 1024,
            ..Default::default()
        };
        let (pixels, logical) = hex_toolkit::density_resources::file_asset_with_options(
            &path, ICON_EDGE, scale, options,
        )?;
        return Ok(Some(Image::new_from_scaled_pixels(pixels, logical)?));
    }
    if !app.runtime.window_environment().icon_theme().has_icon(icon) {
        return Ok(None);
    }
    Ok(Some(Image::new_from_icon_name(
        Some(icon),
        hex_toolkit::icon_set::IconSize::DIALOG,
        Rc::new(app.runtime.window_environment().icon_theme()),
    )?))
}

fn parse(body: &[BusValue]) -> Result<Notice> {
    let [
        BusValue::String(app),
        BusValue::U32(id),
        BusValue::String(icon),
        BusValue::String(summary),
        BusValue::String(body),
        BusValue::Array {
            element_signature: action_kind,
            values: actions,
        },
        BusValue::Array {
            element_signature: hint_kind,
            values: hints,
        },
        BusValue::I32(timeout),
    ] = body
    else {
        return Err("invalid Notify arguments".into());
    };
    if action_kind != "s"
        || hint_kind != "{sv}"
        || hints.len() > 64
        || actions.len() > MAX_ACTION_WORDS
        || actions.len() % 2 != 0
        || [app, icon, summary, body]
            .iter()
            .any(|text| text.len() > MAX_TEXT)
        || *timeout < -1
    {
        return Err("invalid notification fields".into());
    }
    let mut parsed_actions = Vec::new();
    for pair in actions.chunks_exact(2) {
        let [BusValue::String(id), BusValue::String(label)] = pair else {
            return Err("invalid notification action".into());
        };
        if id.len() > MAX_TEXT || label.len() > MAX_TEXT {
            return Err("notification action too long".into());
        }
        parsed_actions.push((id.clone(), label.clone()));
    }
    let mut position = [None; 2];
    let mut image = None;
    let mut normalized = policy::Hints {
        urgency: 1,
        ..Default::default()
    };
    for hint in hints {
        let BusValue::DictEntry(key, value) = hint else {
            return Err("invalid notification hint".into());
        };
        let (BusValue::String(key), BusValue::Variant(value)) = (key.as_ref(), value.as_ref())
        else {
            return Err("invalid notification hint type".into());
        };
        if key.len() > 255 || matches!(value.as_ref(), BusValue::String(s) if s.len() > MAX_TEXT) {
            return Err("notification hint too long".into());
        }
        match (key.as_str(), value.as_ref()) {
            ("x", BusValue::I32(x)) => position[0] = Some(*x),
            ("y", BusValue::I32(y)) => position[1] = Some(*y),
            ("resident", BusValue::Bool(_)) => (), // Xfce always dismisses after an action.
            ("urgency", BusValue::Byte(v @ 0..=2)) => normalized.urgency = *v,
            ("desktop-entry" | "desktop_entry", BusValue::String(v)) => {
                normalized.desktop = Some(v.clone())
            }
            ("image-path" | "image_path", BusValue::String(v)) => {
                normalized.image_path = Some(v.clone())
            }
            ("value", BusValue::I32(v)) => normalized.value = Some(*v),
            ("transient", _) => normalized.transient = true,
            ("x-canonical-private-icon-only", _) => normalized.icon_only = true,
            ("action-icons", BusValue::Bool(v)) => normalized.action_icons = *v,
            ("sound-file", BusValue::String(v)) => normalized.sound_file = Some(v.clone()),
            ("sound-name", BusValue::String(v)) => normalized.sound_name = Some(v.clone()),
            ("suppress-sound", BusValue::Bool(v)) => normalized.suppress |= *v,
            ("image-data" | "image_data" | "icon-data" | "icon_data", BusValue::Struct(fields)) => {
                let [
                    BusValue::I32(w),
                    BusValue::I32(h),
                    BusValue::I32(stride),
                    BusValue::Bool(alpha),
                    BusValue::I32(bits),
                    BusValue::I32(channels),
                    BusValue::ByteArray(bytes),
                ] = fields.as_slice()
                else {
                    return Err("invalid notification image".into());
                };
                // Malformed image pixels do not invalidate the message. The SDK
                // checks row padding and the possibly short final scanline.
                let raw = if *bits == 8
                    && *channels == if *alpha { 4 } else { 3 }
                    && bytes.len() <= MAX_IMAGE_BYTES
                    && (1..=8192).contains(w)
                    && (1..=8192).contains(h)
                    && *stride > 0
                {
                    NotificationImageData::new(
                        *w as u32,
                        *h as u32,
                        *stride as u32,
                        *alpha,
                        bytes.clone(),
                    )
                    .ok()
                } else {
                    None
                };
                if key.starts_with("icon") {
                    normalized.icon_data = raw;
                } else {
                    image = raw;
                }
            }
            (
                "urgency" | "desktop-entry" | "desktop_entry" | "image-path" | "image_path"
                | "value" | "action-icons" | "sound-file" | "sound-name" | "suppress-sound"
                | "icon-data" | "icon_data" | "image-data" | "image_data" | "x" | "y" | "resident",
                _,
            ) => {
                return Err("incorrect notification hint type".into());
            }
            // Extension hints are optional. Do not retain unknown payloads.
            _ => (),
        }
    }
    Ok(Notice {
        id: *id,
        icon: icon.clone(),
        summary: summary.clone(),
        body: body.clone(),
        actions: parsed_actions,
        image,
        position: position[0].zip(position[1]).map(|(x, y)| [x, y]),
        timeout: *timeout,
        ticket: Ticket(*id, 0),
        app: normalized.desktop.clone().unwrap_or_else(|| app.clone()),
        hints: normalized,
    })
}
