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
use std::collections::BTreeSet;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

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
const BUBBLE_HEIGHT: i32 = 160;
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
    resident: bool,
}

enum UiEvent {
    Notify(Notice),
    Closed(u32),
}
enum Command {
    Close(u32, u32),
    Action(u32, String),
    Stop,
}
struct Bubble {
    window: Window,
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
    pub(super) fn new(enabled: bool) -> Result<Self> {
        let (sender, commands) = mpsc::channel();
        let (events, receiver) = mpsc::channel();
        let thread = if enabled {
            let (ready, startup) = mpsc::channel();
            let thread = std::thread::Builder::new()
                .name("hextk-native-notifications".into())
                .spawn(move || {
                    let bus = (|| -> Result<_> {
                        let mut bus = DesktopBusConnection::connect_session()?;
                        if bus.request_name(SERVICE, DO_NOT_QUEUE)? != PRIMARY_OWNER {
                            return Err("another notification service is already running".into());
                        }
                        Ok(bus)
                    })();
                    match bus {
                        Ok(mut bus) => {
                            let _ = ready.send(Ok::<_, String>(()));
                            serve(&mut bus, commands, events);
                        }
                        Err(error) => {
                            let _ = ready.send(Err(error.to_string()));
                        }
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
        })
    }

    pub(super) fn redraw_color(&self) -> Result<()> {
        for bubble in self.windows.borrow().values() {
            bubble.window.widget().queue_draw()?;
        }
        Ok(())
    }
    pub(super) fn poll(&self, app: &Rc<App>) -> Result<()> {
        while let Ok(event) = self.receiver.try_recv() {
            match event {
                UiEvent::Closed(id) => {
                    if let Some(bubble) = self.windows.borrow_mut().remove(&id) {
                        bubble.resource_epoch.retire();
                        bubble.window.widget().destroy();
                    }
                }
                UiEvent::Notify(notice) => {
                    let root = column();
                    let image_root = column();
                    let image_scale = notice
                        .position
                        .and_then(|p| app.display.get_monitor_at_point(p[0].into(), p[1].into()))
                        .or_else(|| app.display.get_primary_monitor())
                        .map(|m| m.snapshot().scale)
                        .unwrap_or_default();
                    if let Ok(Some(image)) = notice_image(app, &notice, image_scale) {
                        add(&image_root, OwnedWidget::new(image), false)?;
                    }
                    add(&root, OwnedWidget::new(image_root.clone()), false)?;
                    let summary = Label::new(&notice.summary);
                    summary.set_line_wrap(true)?;
                    summary.set_line_wrap_mode(hex_toolkit::LabelWrapMode::WordCharacter)?;
                    let body = Label::new(&notice.body);
                    body.set_line_wrap(true)?;
                    body.set_line_wrap_mode(hex_toolkit::LabelWrapMode::WordCharacter)?;
                    summary.widget().set_name(Some("notification-summary"))?;
                    body.widget().set_name(Some("notification-body"))?;
                    add(&root, OwnedWidget::new(summary), false)?;
                    add(&root, OwnedWidget::new(body), false)?;
                    let actions = WidgetBox::new(BoxOrientation::Vertical, SPACING);
                    for (key, caption) in &notice.actions {
                        let button = Button::new(caption);
                        let id = notice.id;
                        let sender = self.sender.clone();
                        let key = key.clone();
                        button.connect_clicked(move |_| {
                            let _ = sender.send(Command::Action(id, key.clone()));
                        })?;
                        add(&actions, OwnedWidget::new(button), false)?;
                    }
                    let close = Button::new("Dismiss");
                    let sender = self.sender.clone();
                    let id = notice.id;
                    close.connect_clicked(move |_| {
                        let _ = sender.send(Command::Close(id, REASON_DISMISSED));
                    })?;
                    add(&actions, OwnedWidget::new(close), false)?;
                    add(&root, OwnedWidget::new(actions), false)?;
                    let old = self.windows.borrow_mut().remove(&id);
                    let window = match old {
                        Some(old) => {
                            old.resource_epoch.retire();
                            old.window
                        }
                        None => {
                            let window =
                                Window::with_environment(&app.runtime.window_environment())?;
                            window.set_title(Some(&format!(
                                "Notification {} — {DESKTOP_SESSION_NAME}",
                                notice.id
                            )))?;
                            window.request_decorated(false)?;
                            window.set_accept_focus(false);
                            window.set_default_size(BUBBLE_WIDTH, BUBBLE_HEIGHT)?;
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
                            app.runtime.context().wait_future(
                                native.set_skip_taskbar_hint(true),
                                NATIVE_TIMEOUT,
                            )??;
                            app.runtime
                                .context()
                                .wait_future(native.set_skip_pager_hint(true), NATIVE_TIMEOUT)??;
                            let sender = self.sender.clone();
                            window.widget().connect_changed(move |change| {
                                if matches!(change, hex_toolkit::widget::WidgetChange::Destroyed) {
                                    let _ = sender.send(Command::Close(id, REASON_DISMISSED));
                                }
                            })?;
                            window
                        }
                    };
                    let viewport = hex_toolkit::ScrolledWindow::new()?;
                    viewport.set_child(Some(OwnedWidget::new(root)))?;
                    if let Some(retired) = window.set_child(Some(&OwnedWidget::new(viewport)))? {
                        retired.widget_state().destroy();
                    }
                    window.widget().show_all()?;
                    window.set_title(Some(&format!(
                        "Notification {} — {DESKTOP_SESSION_NAME} · {}",
                        notice.id,
                        notice
                            .summary
                            .chars()
                            .take(MAX_TITLE_CHARACTERS)
                            .collect::<String>()
                    )))?;
                    let deadline = (notice.timeout > 0)
                        .then(|| Instant::now() + Duration::from_millis(notice.timeout as u64));
                    self.windows.borrow_mut().insert(
                        notice.id,
                        Bubble {
                            window,
                            notice,
                            deadline,
                            bounds: None,
                            image_root,
                            image_scale,
                            resource_epoch: Default::default(),
                        },
                    );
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
                    .send(Command::Close(bubble.notice.id, REASON_EXPIRED));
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
            let Some(bounds) = viewport.notification(
                (BUBBLE_WIDTH as u32, BUBBLE_HEIGHT as u32),
                *row,
                BUBBLE_GAP as u32,
            )?
            else {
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
                .saturating_add(BUBBLE_HEIGHT as u32)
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
    if let Some(image) = &notice.image {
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
        return Ok(Some(Image::new_from_scaled_pixels(pixels, logical)?));
    }
    if notice.icon.is_empty() {
        return Ok(None);
    }
    let path = if std::path::Path::new(&notice.icon).is_absolute() {
        Some(PathBuf::from(&notice.icon))
    } else {
        hex_toolkit::uri_launcher::file_uri_path(&notice.icon)
    };
    if let Some(path) = path {
        let (pixels, logical) =
            hex_toolkit::density_resources::file_asset(&path, ICON_EDGE, scale)?;
        return Ok(Some(Image::new_from_scaled_pixels(pixels, logical)?));
    }
    Ok(Some(Image::new_from_icon_name(
        Some(&notice.icon),
        hex_toolkit::icon_set::IconSize::DIALOG,
        Rc::new(app.runtime.window_environment().icon_theme()),
    )?))
}

fn serve(bus: &mut DesktopBusConnection, commands: Receiver<Command>, events: Sender<UiEvent>) {
    let mut ids = BTreeSet::new();
    let mut next = 1u32;
    let mut resident = BTreeSet::new();
    loop {
        while let Ok(command) = commands.try_recv() {
            let (id, reason) = match command {
                Command::Stop => return,
                Command::Close(id, reason) => (id, reason),
                Command::Action(id, action) => {
                    if !ids.contains(&id) {
                        continue;
                    }
                    let _ = bus.signal(
                        OBJECT,
                        SERVICE,
                        "ActionInvoked",
                        vec![BusValue::U32(id), BusValue::String(action)],
                    );
                    if resident.contains(&id) {
                        continue;
                    }
                    (id, REASON_DISMISSED)
                }
            };
            if ids.remove(&id) {
                resident.remove(&id);
                let _ = bus.signal(
                    OBJECT,
                    SERVICE,
                    "NotificationClosed",
                    vec![BusValue::U32(id), BusValue::U32(reason)],
                );
                let _ = events.send(UiEvent::Closed(id));
            }
        }
        let message = match bus.receive(BUS_POLL) {
            Ok(Some(message)) => message,
            Ok(None) => continue,
            Err(_) => break,
        };
        if message.kind != BusMessageKind::MethodCall {
            continue;
        }
        let result = (|| -> Result<Vec<BusValue>> {
            if message.path.as_deref() != Some(OBJECT)
                || message.interface.as_deref() != Some(SERVICE)
            {
                return Err("unsupported notification object/interface".into());
            }
            match (message.member.as_deref(), message.body.as_slice()) {
                (Some("GetCapabilities"), []) => Ok(vec![BusValue::Array {
                    element_signature: "s".into(),
                    values: ["body", "actions", "icon-static"]
                        .map(|capability| BusValue::String(capability.into()))
                        .into(),
                }]),
                (Some("GetServerInformation"), []) => Ok([
                    DESKTOP_SESSION_NAME,
                    "HexTk",
                    env!("CARGO_PKG_VERSION"),
                    "1.2",
                ]
                .map(|value| BusValue::String(value.into()))
                .into()),
                (Some("Notify"), body) => {
                    let mut notice = parse(body)?;
                    if notice.id == 0 || !ids.contains(&notice.id) {
                        if ids.len() >= MAX_NOTIFICATIONS {
                            return Err("too many active notifications".into());
                        }
                        notice.id = next;
                        next = next.checked_add(1).ok_or("notification IDs exhausted")?;
                    }
                    let id = notice.id;
                    ids.insert(id);
                    if notice.resident {
                        resident.insert(id);
                    } else {
                        resident.remove(&id);
                    }
                    events.send(UiEvent::Notify(notice))?;
                    Ok(vec![BusValue::U32(id)])
                }
                (Some("CloseNotification"), [BusValue::U32(id)]) => {
                    if !ids.remove(id) {
                        return Err("notification does not exist".into());
                    }
                    resident.remove(id);
                    bus.signal(
                        OBJECT,
                        SERVICE,
                        "NotificationClosed",
                        vec![BusValue::U32(*id), BusValue::U32(REASON_CLOSED)],
                    )?;
                    events.send(UiEvent::Closed(*id))?;
                    Ok(Vec::new())
                }
                _ => Err("unsupported notification method or arguments".into()),
            }
        })();
        match result {
            Ok(body) => {
                if bus.reply(&message, body).is_err() {
                    return;
                }
            }
            Err(error) => {
                let _ = bus.reply_error(
                    &message,
                    "org.freedesktop.DBus.Error.InvalidArgs",
                    vec![BusValue::String(error.to_string())],
                );
            }
        }
    }
}

fn parse(body: &[BusValue]) -> Result<Notice> {
    let [
        BusValue::String(_app),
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
        || actions.len() > MAX_ACTION_WORDS
        || actions.len() % 2 != 0
        || [icon, summary, body]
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
    let mut resident = false;
    for hint in hints {
        let BusValue::DictEntry(key, value) = hint else {
            return Err("invalid notification hint".into());
        };
        let (BusValue::String(key), BusValue::Variant(value)) = (key.as_ref(), value.as_ref())
        else {
            return Err("invalid notification hint type".into());
        };
        match (key.as_str(), value.as_ref()) {
            ("x", BusValue::I32(x)) => position[0] = Some(*x),
            ("y", BusValue::I32(y)) => position[1] = Some(*y),
            ("resident", BusValue::Bool(value)) => resident = *value,
            ("image-data" | "image_data", BusValue::Struct(fields)) => {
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
                if *bits != 8
                    || *channels != if *alpha { 4 } else { 3 }
                    || bytes.len() > MAX_IMAGE_BYTES
                {
                    return Err("unsupported notification image".into());
                }
                image = Some(NotificationImageData::new(
                    u32::try_from(*w)?,
                    u32::try_from(*h)?,
                    u32::try_from(*stride)?,
                    *alpha,
                    bytes.clone(),
                )?);
            }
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
        resident,
    })
}
