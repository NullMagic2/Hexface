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

#[path = "../../hexface-notifications/content.rs"]
mod content;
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
const DEFAULT_EXPIRE_MS: i32 = 6000;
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
}
enum Command {
    Close(Ticket, u32),
    Action(Ticket, String),
    Consumed,
    Stop,
}
struct Bubble {
    window: Window,
    _links: Vec<hex_toolkit::LinkButton>,
    size: (u32, u32),
    provider: hex_toolkit::css::CssProvider,
    current: Rc<Cell<Ticket>>,
    notice: Notice,
    deadline: Option<Instant>,
    bounds: Option<hex_toolkit::geometry::PixelRect>,
    image_root: WidgetBox,
    image_scale: hex_toolkit::ScaleFactor,
    resource_epoch: hex_toolkit::density_resources::ResourceEpoch,
}

pub(super) struct NotificationHost {
    sender: Sender<Command>,
    receiver: Receiver<UiEvent>,
    thread: Option<std::thread::JoinHandle<()>>,
    windows: RefCell<BTreeMap<u32, Bubble>>,
    appearance: RefCell<content::Appearance>,
}

impl Drop for NotificationHost {
    fn drop(&mut self) {
        let _ = self.sender.send(Command::Stop);
        for bubble in self.windows.get_mut().values() {
            bubble.resource_epoch.retire();
            bubble.window.widget().destroy();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl NotificationHost {
    pub(super) fn new(role: &str, activation: bool) -> Result<Self> {
        let (sender, commands) = mpsc::channel();
        let (events, receiver) = mpsc::channel();
        let embedded = role == "session";
        let thread = if embedded || role == "notifications" {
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
            sender,
            receiver,
            thread,
            windows: RefCell::new(BTreeMap::new()),
            appearance: Default::default(),
        })
    }

    pub(super) fn finished(&self) -> bool {
        self.thread
            .as_ref()
            .is_some_and(|worker| worker.is_finished())
    }

    pub(super) fn redraw_color(&self) -> Result<()> {
        for bubble in self.windows.borrow().values() {
            bubble.window.widget().queue_draw()?;
        }
        Ok(())
    }
    fn present(&self, app: &Rc<App>, notice: Notice, deadline: Option<Instant>) -> Result<()> {
        let root = column();
        let image_root = WidgetBox::new(BoxOrientation::Vertical, 0);
        let image_scale = notice
            .position
            .and_then(|p| app.display.get_monitor_at_point(p[0].into(), p[1].into()))
            .or_else(|| app.display.get_primary_monitor())
            .map(|m| m.snapshot().scale)
            .unwrap_or_default();
        let appearance = self.appearance.borrow().clone();
        let provider = theme::provider(&appearance.theme, &app.directories)?;
        root.widget().set_name(Some("notification-content"))?;
        content::apply(&root.widget(), &provider)?;
        let image = notice_image(app, &notice, image_scale).ok().flatten();
        let (summary, body) = appearance.visible(&notice, image.is_some());
        let ticket = notice.ticket;
        let id = notice.id;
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
            add(&root, OwnedWidget::new(link.button().clone()), false)?;
        }
        if let Some(value) = notice.hints.value {
            add(&root, content::gauge(value)?, false)?;
        }
        let actions = WidgetBox::new(BoxOrientation::Vertical, SPACING);
        let add_button = |button: Button, key: Option<String>| -> Result<()> {
            let sender = self.sender.clone();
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
            for (key, caption) in &notice.actions {
                if key.is_empty() {
                    break;
                }
                add_button(
                    content::action(app, key, caption, notice.hints.action_icons)?,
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
        let old = self.windows.borrow_mut().remove(&id);
        let (window, current) = match old {
            Some(old) => {
                old.resource_epoch.retire();
                old.window
                    .widget()
                    .get_style_context()?
                    .remove_css_provider(&old.provider);
                old.current.set(ticket);
                (old.window, old.current)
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
                window.widget().connect_specific_event_after(
                    WidgetEventKind::ButtonRelease,
                    move |event| {
                        if let Some(t) = pressed.take() {
                            if event.event.get_button() == Some(1) {
                                let _ = sender.send(Command::Close(t, REASON_DISMISSED));
                                return true;
                            }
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
                    if matches!(change, hex_toolkit::widget::WidgetChange::Destroyed) {
                        let _ = sender.send(Command::Close(live.get(), REASON_DISMISSED));
                    }
                })?;
                (window, current)
            }
        };
        window.widget().set_name(Some("notification-window"))?;
        content::apply(&window.widget(), &provider)?;
        let viewport = hex_toolkit::ScrolledWindow::new()?;
        viewport.widget().set_name(Some("notification-viewport"))?;
        content::apply(&viewport.widget(), &provider)?;
        viewport.set_child(Some(OwnedWidget::new(root)))?;
        if let Some(view) = viewport.viewport() {
            view.widget().set_name(Some("notification-viewport"))?;
            content::apply(&view.widget(), &provider)?;
        }
        if let Some(retired) = window.set_child(Some(&OwnedWidget::new(viewport)))? {
            retired.widget_state().destroy();
        }
        window.widget().show_all()?;
        window.set_title(Some(&format!(
            "Notification {} — {DESKTOP_SESSION_NAME} · {}",
            notice.id,
            summary
                .chars()
                .take(MAX_TITLE_CHARACTERS)
                .collect::<String>()
        )))?;
        self.windows.borrow_mut().insert(
            notice.id,
            Bubble {
                window,
                _links: links,
                size,
                provider,
                current,
                notice,
                deadline,
                bounds: None,
                image_root,
                image_scale,
                resource_epoch: Default::default(),
            },
        );
        Ok(())
    }
    pub(super) fn poll(&self, app: &Rc<App>) -> Result<()> {
        if self.finished() {
            // Embedded mode releases the service without stopping the desktop.
            while self.receiver.try_recv().is_ok() {}
            for (_, bubble) in std::mem::take(&mut *self.windows.borrow_mut()) {
                bubble.resource_epoch.retire();
                bubble.window.widget().destroy();
            }
            return Ok(());
        }
        // Give the main loop a turn even when a client continually replaces a bubble.
        for event in self.receiver.try_iter().take(16) {
            match event {
                UiEvent::Closed(id) => {
                    if let Some(bubble) = self.windows.borrow_mut().remove(&id) {
                        bubble.resource_epoch.retire();
                        bubble.window.widget().destroy();
                    }
                }
                UiEvent::Notify(notice) => {
                    let _ = self.sender.send(Command::Consumed);
                    let deadline = (notice.timeout > 0)
                        .then(|| Instant::now() + Duration::from_millis(notice.timeout as u64));
                    self.present(app, notice, deadline)?;
                }
                UiEvent::Appearance(style) => {
                    self.appearance.replace(style);
                    // Rebuild the visible view only. Preserve identity, timeout and audio.
                    let notices: Vec<_> = self
                        .windows
                        .borrow()
                        .values()
                        .map(|b| (b.notice.clone(), b.deadline))
                        .collect();
                    for (n, deadline) in notices {
                        self.present(app, n, deadline)?;
                    }
                }
            }
        }
        let mut windows = self.windows.borrow_mut();
        let mut rows = BTreeMap::<String, u32>::new();
        for bubble in windows.values_mut() {
            if bubble
                .deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
            {
                bubble.deadline = None;
                let _ = self
                    .sender
                    .send(Command::Close(bubble.notice.ticket, REASON_EXPIRED));
            }
            let monitor = bubble
                .notice
                .position
                .and_then(|position| {
                    app.display
                        .get_monitor_at_point(f64::from(position[0]), f64::from(position[1]))
                })
                .or_else(|| app.display.get_primary_monitor());
            let Some(monitor) = monitor else {
                bubble.resource_epoch.retire();
                bubble.window.widget().hide()?;
                bubble.bounds = None;
                continue;
            };
            let snapshot = monitor.snapshot();
            let native = bubble
                .window
                .widget()
                .get_window()
                .ok_or("notification window disappeared")?;
            let opacity = if app.display.get_default_screen().is_composited() {
                self.appearance.borrow().opacity
            } else {
                1.
            };
            if (bubble.window.widget().get_opacity() - opacity).abs() > 0.004 {
                bubble.window.widget().set_opacity(opacity)?;
                app.runtime
                    .context()
                    .wait_future(native.set_opacity(opacity), NATIVE_TIMEOUT)??;
            }
            let previous_scale = native.get_scale_factor();
            native.set_scale_factor(snapshot.scale)?;
            let viewport = match hex_toolkit::desktop_ui::OutputViewport::from_monitor(&snapshot) {
                Ok(viewport) => viewport,
                Err(_) => {
                    bubble.resource_epoch.retire();
                    bubble.window.widget().hide()?;
                    bubble.bounds = None;
                    continue;
                }
            };
            let row = rows.entry(snapshot.plug_name.clone()).or_insert(0_u32);
            let Some(bounds) = viewport.notification(bubble.size, *row, BUBBLE_GAP as u32)? else {
                bubble.resource_epoch.retire();
                bubble.window.widget().hide()?;
                bubble.bounds = None;
                continue;
            };
            let binding = hex_toolkit::density_resources::RasterTarget::new(
                native.native_window().id(),
                app.runtime
                    .context()
                    .wait_future(native.get_parent(), NATIVE_TIMEOUT)??
                    .map_or(0, |p| p.native_id()),
                bounds,
                snapshot.scale,
            )?;
            if bubble.resource_epoch.bind(binding)? {
                bubble.window.widget().queue_draw()?;
            }
            if bubble.image_scale != snapshot.scale {
                match notice_image(app, &bubble.notice, snapshot.scale) {
                    Ok(next) => {
                        for old in bubble.image_root.snapshot().children {
                            bubble.image_root.remove(old.id)?;
                            old.object.widget_state().destroy();
                        }
                        if let Some(image) = next {
                            add(&bubble.image_root, OwnedWidget::new(image), false)?;
                        }
                    }
                    Err(error) => {
                        eprintln!("Hexface notification retained previous image: {error}")
                    }
                }
                bubble.image_scale = snapshot.scale;
                bubble.image_root.widget().show_all()?;
            }
            if bubble.bounds != Some(bounds) || previous_scale != snapshot.scale {
                let adapter = bubble
                    .window
                    .native_adapter()
                    .ok_or("notification has no native owner")?;
                app.runtime
                    .context()
                    .wait_future(adapter.set_physical_bounds(Some(bounds)), NATIVE_TIMEOUT)??;
                bubble.bounds = Some(bounds);
            }
            bubble.window.widget().show()?;
            *row = row
                .saturating_add(bubble.size.1)
                .saturating_add(BUBBLE_GAP as u32);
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
        timeout: if *timeout == -1 {
            DEFAULT_EXPIRE_MS
        } else {
            *timeout
        },
        ticket: Ticket(*id, 0),
        app: normalized.desktop.clone().unwrap_or_else(|| app.clone()),
        hints: normalized,
    })
}
