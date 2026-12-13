//! Native settings pages used by the dashboard and the two standalone tools.
use super::*;
use hex_power_management::manager::{
    preferences::{Action, Client, PREFIX, Snapshot, uint},
    saver,
};
use hex_toolkit::{
    CheckButton, ComboBoxText, Image, ScrolledWindow, SpinButton, xfconf::XfconfValue as V,
};
use std::{
    io::Read,
    process::{Command, Stdio},
    sync::mpsc,
};

pub fn command(role: &str) -> Result<()> {
    let mut args = vec![format!("--{role}-settings")];
    let mut input = std::env::args().skip(1);
    while let Some(s) = input.next() {
        match s.as_str() {
            "--help" | "-h" => {
                println!(
                    "{} [--display DISPLAY] {}",
                    std::env::args().next().unwrap_or_default(),
                    if role == "power" {
                        "[--device-id UPOWER_PATH]"
                    } else {
                        ""
                    }
                );
                return Ok(());
            }
            "-V" | "--version" => {
                println!("Hexface {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--display" | "--duration" | "--status-file" | "--config" => {
                args.push(s);
                args.push(input.next().ok_or("Missing value")?);
            }
            "--device" | "--device-id" | "-d" if role == "power" => {
                args.push("--device-id".into());
                args.push(input.next().ok_or("Missing device")?);
            }
            _ if role == "power" && s.starts_with("--device-id=") => {
                args.extend(["--device-id".into(), s[12..].into()])
            }
            _ => return Err(format!("Unknown option {s}").into()),
        }
    }
    run_host(args.into_iter(), None)
}
type Values = Vec<(V, String)>;
pub(super) enum Field {
    Flag(bool),
    Path,
    Num(u32, u32, u32),
    Choice(Values, V),
}
fn options(list: &[(u32, &str)], default: u32) -> Field {
    Field::Choice(
        list.iter()
            .map(|(n, s)| (V::U32(*n), s.to_string()))
            .collect(),
        V::U32(default),
    )
}
fn line() -> WidgetBox {
    WidgetBox::new(BoxOrientation::Horizontal, 8)
}
fn label(parent: &WidgetBox, text: &str) -> Result<()> {
    let b = Label::new(text);
    b.set_xalign(0.)?;
    b.set_line_wrap(true)?;
    add(parent, OwnedWidget::new(b), true)
}
fn button(
    parent: &WidgetBox,
    name: &str,
    title: &str,
    click: impl Fn() + 'static,
) -> Result<Button> {
    let b = Button::new(title);
    b.widget().set_name(Some(name))?;
    settings_access::name(&b.widget(), title)?;
    b.connect_clicked(move |_| click())?;
    add(parent, OwnedWidget::new(b.clone()), false)?;
    Ok(b)
}
struct Ui {
    client: Client,
    saver: bool,
    page: Cell<&'static str>,
    data: RefCell<Snapshot>,
    device: RefCell<Option<String>>,
    status: Label,
    service: Label,
    view: ScrolledWindow,
    dirty: Cell<bool>,
    preview: RefCell<Option<(Image, mpsc::Receiver<Vec<u8>>)>>,
}
impl Ui {
    fn show_result(&self, r: Result<()>) {
        if let Err(e) = r {
            let _ = self.status.set_text(&e.to_string());
        }
    }
    fn go(&self, page: &'static str) {
        self.page.set(page);
        self.dirty.set(true);
        let _ = self.status.set_text("");
    }
    fn edit(&self, key: &str, v: Option<V>) -> Result<()> {
        let data = self.data.borrow();
        self.client.send(
            &data.live.owner,
            Action::Edit(data.settings.clone(), key.into(), v),
        )?;
        self.status.set_text("Saving…")?;
        Ok(())
    }
    fn field(self: &Rc<Self>, root: &WidgetBox, key: &str, title: &str, kind: Field) -> Result<()> {
        let key = if self.saver {
            key.to_owned()
        } else {
            format!("{PREFIX}{key}")
        };
        let data = self.data.borrow();
        let old = data.settings.values.get(&key);
        let row = line();
        let locked = data.settings.locked.contains(&key);
        let (widget, read): (OwnedWidget, Box<dyn Fn() -> Result<V>>) = match kind {
            Field::Path => {
                label(&row, title)?;
                let value = match old {
                    Some(V::String(s)) => s.as_str(),
                    _ => "",
                };
                let entry = hex_toolkit::Entry::new(value)?;
                (
                    OwnedWidget::new(entry.clone()),
                    Box::new(move || Ok(V::String(entry.get_text()?))),
                )
            }
            Field::Flag(default) => {
                let b = CheckButton::new(title);
                b.set_active(if let Some(V::Bool(v)) = old {
                    *v
                } else {
                    default
                })?;
                (
                    OwnedWidget::new(b.clone()),
                    Box::new(move || Ok(V::Bool(b.is_active()))),
                )
            }
            Field::Num(low, high, d) => {
                label(&row, title)?;
                let b = SpinButton::with_range(low as f64, high as f64, 1.)?;
                b.set_value(uint(old, d).clamp(low, high) as f64)?;
                (
                    OwnedWidget::new(b.clone()),
                    Box::new(move || Ok(V::U32(b.value_as_int()? as u32))),
                )
            }
            Field::Choice(opts, d) => {
                if opts.is_empty() {
                    return Ok(());
                }
                label(&row, title)?;
                let b = ComboBoxText::new()?;
                let current = old.unwrap_or(&d);
                for (i, (val, name)) in opts.iter().enumerate() {
                    b.append(Some(&i.to_string()), name)?;
                    if val == current || matches!(val,V::U32(n) if *n==uint(Some(current),u32::MAX))
                    {
                        b.set_active_id(Some(&i.to_string()))?;
                    }
                }
                (
                    OwnedWidget::new(b.clone()),
                    Box::new(move || {
                        let i = b
                            .get_active_id()
                            .ok_or("Select an available option")?
                            .parse::<usize>()?;
                        Ok(opts.get(i).ok_or("Option changed")?.0.clone())
                    }),
                )
            }
        };
        let name = key.rsplit('/').next().unwrap_or("option");
        let state = widget.widget_state();
        state.set_name(Some(&format!(
            "power-{}",
            key.trim_matches('/').replace('/', "-")
        )))?;
        settings_access::name(&state, title)?;
        state.set_sensitive(!locked)?;
        add(&row, widget, true)?;
        if locked {
            label(&row, "Locked")?;
        } else {
            let signed =
                matches!(old, Some(V::I32(_))) || self.saver || key.ends_with("show-panel-label");
            let weak = Rc::downgrade(self);
            let k = key.clone();
            button(&row, &format!("apply-{name}"), "Apply", move || {
                if let Some(ui) = weak.upgrade() {
                    ui.show_result(read().and_then(|v| {
                        ui.edit(
                            &k,
                            Some(match v {
                                V::U32(n) if signed => V::I32(n as i32),
                                other => other,
                            }),
                        )
                    }))
                }
            })?;
            let weak = Rc::downgrade(self);
            let k = key.clone();
            button(&row, &format!("reset-{name}"), "Reset", move || {
                if let Some(ui) = weak.upgrade() {
                    ui.show_result(ui.edit(&k, None))
                }
            })?;
        }
        add(root, OwnedWidget::new(row), false)
    }
    fn power(self: &Rc<Self>, root: &WidgetBox, data: &Snapshot) -> Result<()> {
        let l = &data.live;
        if self.page.get() == "Devices" {
            if l.devices.is_empty() {
                label(root, "No power devices connected")?;
            }
            let selected = self.device.borrow().clone();
            for device in &l.devices {
                let weak = Rc::downgrade(self);
                let path = device.path.clone();
                button(root, "power-device", &device.description, move || {
                    if let Some(u) = weak.upgrade() {
                        u.device.replace(Some(path.clone()));
                        u.dirty.set(true);
                    }
                })?;
                if selected.as_ref() == Some(&device.path) {
                    label(root, &format!("{}  ·  {}", device.kind, device.path))?;
                    for detail in &device.details {
                        label(root, detail)?;
                    }
                }
            }
            return Ok(());
        }
        if matches!(self.page.get(), "AC" | "Battery") && l.has("IdleSupported") {
            label(
                root,
                "Use zero minutes to disable a timer. A dim delay of 9 seconds disables dimming.",
            )?;
        }
        power_fields(self.page.get(), data, |k, title, kind| {
            self.field(root, k, title, kind)
        })
    }
    fn screensaver(self: &Rc<Self>, root: &WidgetBox, data: &Snapshot) -> Result<()> {
        saver_fields(self.page.get(), |k, title, kind| {
            self.field(root, k, title, kind)
        })?;
        if self.page.get() != "Themes" {
            return Ok(());
        }
        let key = "/saver/themes/list";
        let (names, selected) = theme_names(data);
        let image = Image::new();
        let random = uint(data.settings.values.get("/saver/mode"), 0) == 1;
        for name in names {
            let row = line();
            let chosen = selected.contains(&name);
            label(&row, &name)?;
            let weak = Rc::downgrade(self);
            let picture = image.clone();
            let theme = name.clone();
            button(
                &row,
                &format!("power-preview-{name}"),
                "Preview",
                move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.show_result(ui.start_preview(&picture, &theme))
                    }
                },
            )?;
            if !data.settings.locked.contains(key) {
                let mut list = if random { selected.clone() } else { vec![] };
                if chosen && random {
                    list.retain(|n| n != &name)
                } else {
                    list.push(name)
                }
                let weak = Rc::downgrade(self);
                let b = button(
                    &row,
                    "power-select-theme",
                    if chosen && random {
                        "Remove"
                    } else if chosen {
                        "Selected"
                    } else {
                        "Select"
                    },
                    move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.show_result(ui.edit(
                                key,
                                Some(V::Array(list.iter().cloned().map(V::String).collect())),
                            ))
                        }
                    },
                )?;
                b.widget().set_sensitive(!chosen || random)?;
            } else {
                label(&row, "Locked")?
            }
            add(root, OwnedWidget::new(row), false)?;
        }
        add(root, OwnedWidget::new(image), false)
    }
    fn start_preview(&self, image: &Image, name: &str) -> Result<()> {
        self.preview.take();
        let path = std::env::current_exe()?.with_file_name("hex-screensaver");
        let mut command = Command::new("/usr/bin/xvfb-run");
        saver::visual::Options::read(&self.data.borrow().settings.values)
            .export(&mut command, name);
        let mut child = command
            .args([
                "-a",
                "-s",
                "-screen 0 288x144x24 -nolisten tcp -extension GLX",
                "/usr/bin/timeout",
                "7",
            ])
            .arg(path)
            .arg("--preview")
            .arg(name)
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .stdout(Stdio::piped())
            .stdin(Stdio::null())
            .spawn()?;
        let (tx, rx) = mpsc::sync_channel(2);
        let mut out = child.stdout.take().ok_or("Preview unavailable")?;
        std::thread::spawn(move || {
            for _ in 0..24 {
                let mut bytes = vec![0; 288 * 144 * 4];
                if out.read_exact(&mut bytes).is_err() || tx.send(bytes).is_err() {
                    break;
                }
            }
            drop(out);
            if child.wait().is_ok_and(|s| s.success()) {
                let _ = tx.send(vec![]);
            }
        });
        self.preview.replace(Some((image.clone(), rx)));
        self.status.set_text("Starting isolated preview…")?;
        Ok(())
    }
    fn frame(&self) -> Result<()> {
        use hex_toolkit::{
            color::RgbProfile,
            geometry::PixelDimensions,
            surface::{CpuSurface, RgbaPixel},
        };
        let mut preview = self.preview.borrow_mut();
        let Some((image, rx)) = preview.as_ref() else {
            return Ok(());
        };
        match rx.try_recv() {
            Ok(bytes) if bytes.is_empty() => {
                self.status.set_text("Preview finished")?;
                *preview = None;
            }
            Ok(bytes) => {
                let mut frame =
                    CpuSurface::new(PixelDimensions::new(288, 144)?, RgbaPixel::TRANSPARENT)?;
                for (i, v) in bytes.chunks_exact(4).enumerate() {
                    frame.set_pixel(
                        i as u32 % 288,
                        i as u32 / 288,
                        RgbaPixel::new(v[2], v[1], v[0], 255),
                    )?;
                }
                image.set_from_surface(frame, RgbProfile::Srgb)?;
                self.status.set_text("Previewing on a private display")?;
            }
            Err(mpsc::TryRecvError::Empty) => (),
            Err(_) => {
                self.status
                    .set_text("Theme missing or preview interrupted")?;
                *preview = None;
            }
        }
        Ok(())
    }
    fn tick(self: &Rc<Self>) -> Result<()> {
        self.frame()?;
        for (snap, msg) in self.client.updates() {
            let old = self.data.borrow();
            let l = &snap.live;
            if old.settings != snap.settings
                || l.capabilities != old.live.capabilities
                || l.profiles != old.live.profiles
                || self.page.get() == "Devices" && l.devices != old.live.devices
            {
                self.dirty.set(true)
            }
            drop(old);
            if self.page.get() == "Battery" && !l.has("has-battery") {
                self.go("General")
            }
            if self
                .device
                .borrow()
                .as_ref()
                .is_some_and(|path| !l.devices.iter().any(|d| d.path == *path))
            {
                self.device.take();
                self.status
                    .set_text("The selected device is no longer available")?;
            }
            self.service.set_text(if snap.settings.owner.is_empty() {
                "Settings service unavailable"
            } else if self.saver {
                "Changes apply without starting the screensaver"
            } else if l.owner.is_empty() {
                "Power manager unavailable"
            } else if l.battery {
                "On battery"
            } else {
                "Connected to power"
            })?;
            if let Some(s) = msg {
                self.status.set_text(&s)?;
            }
            self.data.replace(snap);
        }
        if !self.dirty.replace(false) {
            return Ok(());
        }
        self.preview.take();
        let data = self.data.borrow();
        let root = column();
        let tabs = line();
        let pages: &[&str] = if self.saver {
            &["Themes", "Lock", "Floaters", "Slideshow"]
        } else {
            &["General", "AC", "Battery", "Devices"]
        };
        for &page in pages {
            if page == "Battery" && !data.live.has("has-battery") {
                continue;
            }
            if page == "AC" && data.live.owner.is_empty() {
                continue;
            }
            let weak = Rc::downgrade(self);
            let b = button(&tabs, &format!("power-page-{page}"), page, move || {
                if let Some(ui) = weak.upgrade() {
                    ui.go(page)
                }
            })?;
            b.widget().set_sensitive(page != self.page.get())?;
        }
        add(&root, OwnedWidget::new(tabs), false)?;
        if !data.settings.owner.is_empty() {
            if self.saver {
                self.screensaver(&root, &data)?
            } else {
                self.power(&root, &data)?
            }
        }
        let old = self.view.child();
        self.view.set_child(Some(OwnedWidget::new(root.clone())))?;
        if let Some(w) = old {
            w.widget_state().destroy()
        }
        root.widget().show_all()?;
        Ok(())
    }
}
pub(super) fn open(app: &Rc<App>, saver: bool, device: Option<String>) -> Result<()> {
    let root = column();
    let page = if saver {
        "Themes"
    } else if device.is_some() {
        "Devices"
    } else {
        "General"
    };
    let ui = Rc::new(Ui {
        client: Client::start(true, saver)?,
        saver,
        page: Cell::new(page),
        data: Default::default(),
        device: RefCell::new(device),
        status: Label::new(""),
        service: Label::new("Connecting…"),
        view: ScrolledWindow::new()?,
        dirty: Cell::new(true),
        preview: Default::default(),
    });
    ui.view.set_min_content_width(410)?;
    ui.view.set_min_content_height(332)?;
    ui.status.widget().set_name(Some("power-settings-status"))?;
    ui.service
        .widget()
        .set_name(Some("power-settings-service"))?;
    ui.status.set_line_wrap(true)?;
    add(&root, OwnedWidget::new(ui.service.clone()), false)?;
    add(&root, OwnedWidget::new(ui.view.clone()), true)?;
    add(&root, OwnedWidget::new(ui.status.clone()), false)?;
    let w = app.dialog(
        if saver {
            "Screensaver"
        } else {
            "Power Manager"
        },
        &root,
    )?;
    app.session_application
        .main_loop()
        .timeout_add(100, move || {
            if closed_window(&w) {
                return false;
            }
            ui.show_result(ui.tick());
            true
        })?;
    Ok(())
}

// Both backends use the same capability checks, ranges and persisted values.
pub(super) fn power_fields(
    page: &str,
    data: &Snapshot,
    mut field: impl FnMut(&str, &str, Field) -> Result<()>,
) -> Result<()> {
    use Field::*;
    let l = &data.live;
    let sleep = l.sleep_choices();
    let mut actions = vec![(0, "Do nothing"), (3, "Ask")];
    actions.extend(sleep.clone());
    if l.has("can-shutdown") {
        actions.push((4, "Shut down"))
    }
    if page == "General" {
        field("general-notification", "Power notifications", Flag(true))?;
        field(
            "show-panel-label",
            "Panel label",
            options(
                &[
                    (0, "Icon only"),
                    (1, "Percentage"),
                    (2, "Time"),
                    (3, "Percentage and time"),
                ],
                1,
            ),
        )?;
        field(
            "show-tray-icon",
            "Use the system tray when present",
            Flag(false),
        )?;
        field(
            "show-presentation-indicator",
            "Mark presentation mode",
            Flag(false),
        )?;
        if !sleep.is_empty() {
            field(
                "lock-screen-suspend-hibernate",
                "Lock before sleep",
                Flag(true),
            )?;
        }
        for (key, title) in [
            ("power", "Power button"),
            ("sleep", "Sleep button"),
            ("hibernate", "Hibernate button"),
            ("battery", "Battery button"),
        ] {
            if l.has(&format!("{key}-button")) {
                field(&format!("{key}-button-action"), title, options(&actions, 0))?;
            }
        }
        if l.has("PowerSupported") {
            field("dpms-enabled", "Manage display power", Flag(true))?;
        }
        if l.has("has-brightness") {
            field("brightness-step-count", "Brightness steps", Num(2, 100, 10))?;
            field(
                "brightness-exponential",
                "Exponential brightness steps",
                Flag(false),
            )?;
            field(
                "handle-brightness-keys",
                "Handle brightness keys",
                Flag(true),
            )?;
            field(
                "show-brightness-popup",
                "Show brightness notifications",
                Flag(true),
            )?;
        }
        return Ok(());
    }
    let battery = page == "Battery";
    let src = if battery { "battery" } else { "ac" };
    if battery {
        field(
            "critical-power-level",
            "Critical charge (%)",
            Num(1, 70, 10),
        )?;
        actions.remove(0);
        field(
            "critical-power-action",
            "At critical charge",
            options(&actions, 3),
        )?;
    }
    if !l.profiles.is_empty() {
        field(
            &format!("profile-on-{src}"),
            "Power profile",
            Choice(
                l.profiles
                    .iter()
                    .map(|s| (V::String(s.clone()), s.clone()))
                    .collect(),
                V::String("balanced".into()),
            ),
        )?;
    }
    if l.has("has-lid") {
        let mut lid = vec![
            (4, "Do nothing"),
            (0, "Turn display off"),
            (3, "Lock screen"),
        ];
        lid.extend(sleep.clone());
        if l.has("can-shutdown") {
            lid.push((6, "Shut down"))
        }
        field(
            &format!("lid-action-on-{src}"),
            "When the lid closes",
            options(&lid, 3),
        )?;
    }
    if l.has("IdleSupported") {
        if l.has("has-brightness") {
            field(
                &format!("brightness-on-{src}"),
                "Dim after (seconds)",
                Num(9, 3600, if battery { 300 } else { 9 }),
            )?;
            field(
                &format!("brightness-level-on-{src}"),
                "Dim to (%)",
                Num(1, 100, if battery { 20 } else { 80 }),
            )?;
        }
        if l.has("PowerSupported") {
            field(
                &format!("dpms-on-{src}-sleep"),
                "Display sleep (minutes)",
                Num(0, 480, if battery { 5 } else { 10 }),
            )?;
            field(
                &format!("dpms-on-{src}-off"),
                "Display off (minutes)",
                Num(0, 480, if battery { 10 } else { 15 }),
            )?;
        }
        if !sleep.is_empty() {
            field(
                &format!("inactivity-sleep-mode-on-{src}"),
                "System sleep mode",
                options(&sleep, 1),
            )?;
            field(
                &format!("inactivity-on-{src}"),
                "System sleep (minutes)",
                Num(0, 480, 0),
            )?;
        }
    }
    Ok(())
}

pub(super) fn saver_fields(
    page: &str,
    mut f: impl FnMut(&str, &str, Field) -> Result<()>,
) -> Result<()> {
    use Field::*;
    use saver::visual as vis;
    if page == "Floaters" {
        f(vis::IMAGE, "Image path (empty for hexagons)", Path)?;
        f(vis::COUNT, "Floating objects", Num(1, 32, 5))?;
        return f(vis::SPEED, "Motion speed", Num(1, 10, 3));
    }
    if page == "Slideshow" {
        f(vis::FOLDER, "Folder (empty for ~/Pictures)", Path)?;
        f(vis::INTERVAL, "Seconds per picture", Num(1, 3600, 10))?;
        f(vis::SHUFFLE, "Shuffle pictures", Flag(false))?;
        return f(vis::FILL, "Fill and crop", Flag(false));
    }
    if page == "Lock" {
        f(
            "/lock/status-messages/enabled",
            "Show status on lock screen",
            Flag(false),
        )?;
        f("/lock/enabled", "Allow locking", Flag(true))?;
        f(
            "/lock/saver-activation/enabled",
            "Lock when the saver starts",
            Flag(true),
        )?;
        f(
            "/lock/saver-activation/delay",
            "Lock delay (minutes)",
            Num(0, 480, 0),
        )?;
        f("/lock/sleep-activation", "Lock on sleep", Flag(true))?;
        f(
            "/lock/embedded-keyboard/enabled",
            "On-screen keyboard",
            Flag(false),
        )?;
        f(
            "/lock/embedded-keyboard/displayed",
            "Show keyboard by default",
            Flag(false),
        )?;
        f(
            "/lock/user-switching/enabled",
            "Allow switching users",
            Flag(true),
        )?;
        f("/lock/logout/enabled", "Allow delayed logout", Flag(false))?;
        f(
            "/lock/logout/delay",
            "Logout delay (minutes)",
            Num(0, 480, 120),
        )?;
        f(
            "/lock/logout/command",
            "Logout request",
            Choice(
                vec![
                    (
                        V::String("hexface-session-logout --logout".into()),
                        "Hexface session".into(),
                    ),
                    (
                        V::String("xfce4-session-logout --logout".into()),
                        "Xfce session".into(),
                    ),
                ],
                V::String(String::new()),
            ),
        )?;
        return Ok(());
    }
    f("/saver/enabled", "Enable screensaver", Flag(true))?;
    f(
        "/saver/idle-activation/enabled",
        "Start when idle",
        Flag(true),
    )?;
    f(
        "/saver/idle-activation/delay",
        "Idle time (minutes)",
        Num(1, 480, 5),
    )?;
    f(
        "/saver/fullscreen-inhibit",
        "Pause for fullscreen windows",
        Flag(true),
    )?;
    f(
        "/saver/mode",
        "Mode",
        options(
            &[(0, "Blank"), (1, "Random rotation"), (2, "Single theme")],
            0,
        ),
    )?;
    f(
        "/saver/themes/cycle-delay",
        "Cycle time (minutes)",
        Num(1, 480, 10),
    )?;
    Ok(())
}
pub(super) fn theme_names(data: &Snapshot) -> (Vec<String>, Vec<String>) {
    let key = "/saver/themes/list";
    let mut names = saver::catalog();
    let mut selected = vec![];
    if let Some(V::Array(values)) = data.settings.values.get(key) {
        for v in values {
            if let V::String(name) = v {
                selected.push(name.clone());
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
    }
    // Keep the active choice visible even when the catalog extends below the fold.
    names.sort_by_key(|name| !selected.contains(name));
    (names, selected)
}
