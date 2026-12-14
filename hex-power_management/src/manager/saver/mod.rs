//! Independent Xfce screensaver endpoint. Visual activation is not authentication.
use super::*;
mod client;
pub mod lock;
mod login;
mod surface;
mod themes;
pub mod visual;
pub use client::command;
pub use surface::square_color;
use surface::{Sample, Surface};
use themes::Jobs;
pub use themes::{catalog, preview, wayland_available};

const EP: Endpoint = SCREENSAVER.endpoints[0];
const STATUS: &str = "org.hexface.ScreenSaver.Status";
const METHODS: &[(&str, &str, &str)] = &[
    ("Lock", "", ""),
    ("Quit", "", ""),
    ("Cycle", "", ""),
    ("SimulateUserActivity", "", ""),
    ("Inhibit", "ss", "u"),
    ("UnInhibit", "u", ""),
    ("GetInhibitors", "", "as"),
    ("Throttle", "ss", "u"),
    ("UnThrottle", "u", ""),
    ("GetActive", "", "b"),
    ("GetActiveTime", "", "u"),
    ("SetActive", "b", ""),
    ("ShowMessage", "sss", ""),
];
fn introspect() -> String {
    let mut xml = format!("<node><interface name=\"{}\">", EP.interface);
    for (method, input, output) in METHODS {
        xml.push_str(&format!("<method name=\"{method}\">"));
        for (direction, sig) in [("in", *input), ("out", *output)] {
            if sig == "as" {
                xml.push_str("<arg direction=\"out\" type=\"as\"/>");
                continue;
            }
            for t in sig.chars() {
                xml.push_str(&format!("<arg direction=\"{direction}\" type=\"{t}\"/>"))
            }
        }
        xml.push_str("</method>");
    }
    xml.push_str(&format!(r#"<signal name="ActiveChanged"><arg type="b"/></signal></interface>
    <interface name="{STATUS}"><method name="GetStatus"><arg direction="out" type="a{{sv}}"/></method></interface>
    <interface name="org.freedesktop.DBus.Introspectable"><method name="Introspect"><arg direction="out" type="s"/></method></interface>
    <interface name="org.freedesktop.DBus.Peer"><method name="Ping"/></interface></node>"#));
    xml
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Prefs {
    sleep_lock: bool,
    lock: bool,
    grace: Option<Duration>,
    enabled: bool,
    auto: bool,
    delay: u32,
    fullscreen: bool,
    presentation: bool,
    mode: u32,
    cycle: Duration,
    themes: Vec<(String, String)>,
    options: visual::Options,
}
impl Default for Prefs {
    fn default() -> Self {
        Self {
            sleep_lock: true,
            lock: true,
            grace: Some(Duration::ZERO),
            enabled: true,
            auto: true,
            delay: 300000,
            fullscreen: true,
            presentation: false,
            mode: 0,
            cycle: Duration::from_secs(600),
            themes: vec![],
            options: Default::default(),
        }
    }
}
impl Prefs {
    fn read(p: &Profile) -> io::Result<Self> {
        use XfconfValue as V;
        let boolean = |key: &str| match p.screensaver.get(key) {
            None => Ok(true),
            Some(V::Bool(v)) => Ok(*v),
            _ => Err(invalid(key)),
        };
        let num = |key: &str, d| match p.screensaver.get(key) {
            None => Ok(d),
            Some(V::U32(n)) => Ok(*n),
            Some(V::I32(n)) => Ok((*n).max(0) as u32),
            _ => Err(invalid(key)),
        };
        let mut themes = vec![];
        match p.screensaver.get("/saver/themes/list") {
            None => (),
            Some(V::Array(items)) if items.len() <= 256 => {
                for item in items {
                    let V::String(id) = item else {
                        return Err(invalid("theme id"));
                    };
                    let args = id.split_once('-').and_then(|(_, name)| {
                        p.screensaver
                            .get(&format!("/screensavers/{name}/arguments"))
                    });
                    let args = match args {
                        Some(V::String(s)) if s.len() < 8192 => s.clone(),
                        None => String::new(),
                        _ => return Err(invalid("theme arguments")),
                    };
                    if !themes.iter().any(|(old, _)| old == id) {
                        themes.push((id.clone(), args));
                    }
                }
            }
            _ => return Err(invalid("theme list")),
        }
        let delay = num("/saver/idle-activation/delay", 5)?;
        let presentation = match p.power.get("/xfce4-power-manager/presentation-mode") {
            None => false,
            Some(V::Bool(v)) => *v,
            _ => return Err(invalid("presentation-mode")),
        };
        let mode = num("/saver/mode", 0)?;
        Ok(Self {
            sleep_lock: {
                let lock = p.sleep_lock().map_err(other)?;
                lock.power || lock.screensaver
            },
            lock: boolean("/lock/enabled")?,
            grace: boolean("/lock/saver-activation/enabled")?.then_some(Duration::from_secs(
                num("/lock/saver-activation/delay", 0)?.min(480) as u64 * 60,
            )),
            enabled: boolean("/saver/enabled")?,
            auto: boolean("/saver/idle-activation/enabled")?,
            delay: if delay == 0 {
                600000
            } else {
                delay.min(480) * 60000
            },
            fullscreen: boolean("/saver/fullscreen-inhibit")?,
            presentation,
            mode: if mode <= 2 { mode } else { 0 },
            cycle: Duration::from_secs(
                num("/saver/themes/cycle-delay", 10)?.clamp(1, 480) as u64 * 60,
            ),
            themes,
            options: visual::Options::read(&p.screensaver),
        })
    }
}
struct Entry {
    owner: String,
    description: String,
}
#[derive(Default)]
struct Cookies {
    next: u32,
    inhibit: BTreeMap<u32, Entry>,
    throttle: BTreeMap<u32, Entry>,
}
impl Cookies {
    fn add(&mut self, owner: &str, app: &str, reason: &str, throttle: bool) -> io::Result<u32> {
        if self.inhibit.len() + self.throttle.len() >= 1024 || app.len() + reason.len() > 2048 {
            return Err(invalid("cookie limit"));
        }
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| other("cookie exhaustion"))?;
        let table = if throttle {
            &mut self.throttle
        } else {
            &mut self.inhibit
        };
        use hexface_core::local_time::{CivilDate, unix_now};
        let now = unix_now();
        let date = CivilDate::from_days_since_epoch(now.div_euclid(86400));
        let seconds = now.rem_euclid(86400);
        let since = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            date.year,
            date.month,
            date.day,
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        );
        table.insert(
            self.next,
            Entry {
                owner: owner.into(),
                description: format!(
                    "Application=\"{app}\"; Since=\"{since}\"; Reason=\"{reason}\";"
                ),
            },
        );
        Ok(self.next)
    }
    fn release(&mut self, owner: &str, id: u32, throttle: bool) -> io::Result<()> {
        let table = if throttle {
            &mut self.throttle
        } else {
            &mut self.inhibit
        };
        if !table.get(&id).is_some_and(|e| e.owner == owner) {
            return Err(invalid("unknown or foreign cookie"));
        }
        table.remove(&id);
        Ok(())
    }
    fn lost(&mut self, owner: &str) {
        self.inhibit.retain(|_, e| e.owner != owner);
        self.throttle.retain(|_, e| e.owner != owner);
    }
}

struct Saver {
    login: login::Login,
    coordinator: bool,
    bus: Bus,
    address: String,
    prefs: Prefs,
    valid: bool,
    config_due: Instant,
    cookies: Cookies,
    hold: Option<(String, u32)>,
    hold_due: Instant,
    jobs: Jobs,
    surface: Option<Surface>,
    retry: Instant,
    started: Option<Instant>,
    manual: bool,
    next_idle: Instant,
    blocked: bool,
    idle_supported: bool,
    fullscreen: bool,
    native: Option<lock::Worker>,
    attempted: bool,
    failed: bool,
    delegated: Option<(hexface_core::services::saver::Locker, String)>,
    check_lock: Instant,
    quit: bool,
}
impl Saver {
    fn open() -> io::Result<Self> {
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").map_err(other)?;
        let mut bus = Bus::connect_address(&address).map_err(other)?;
        bus.add_match(OWNERS).map_err(other)?;
        bus.add_match(&format!("type='signal',sender='{XFCONF_SERVICE}',interface='{XFCONF_SERVICE}',path='{XFCONF_PATH}'")).map_err(other)?;
        if bus.request_name(EP.service, 4).map_err(other)? != 1 {
            return Err(other("screensaver already running"));
        }
        let now = Instant::now();
        Ok(Self {
            bus,
            address,
            login: Default::default(),
            coordinator: false,
            prefs: Prefs::default(),
            valid: false,
            config_due: now,
            cookies: Cookies::default(),
            hold: None,
            hold_due: now,
            jobs: Jobs::default(),
            surface: None,
            retry: now,
            started: None,
            manual: false,
            next_idle: now,
            blocked: false,
            idle_supported: false,
            fullscreen: false,
            native: None,
            attempted: false,
            failed: false,
            delegated: None,
            check_lock: now,
            quit: false,
        })
    }
    fn configure(&mut self) {
        let now = Instant::now();
        match Profile::read(&self.address)
            .map_err(other)
            .and_then(|p| Prefs::read(&p))
        {
            Ok(p) => {
                if p.mode != self.prefs.mode
                    || p.themes != self.prefs.themes
                    || p.options != self.prefs.options
                    || p.cycle != self.prefs.cycle
                    || p.enabled != self.prefs.enabled
                {
                    if let Some(s) = &mut self.surface {
                        self.jobs.clear(s)
                    }
                    self.jobs = Jobs::default();
                }
                self.prefs = p;
                self.valid = true;
                self.config_due = now + Duration::from_secs(30);
            }
            Err(_) => {
                self.valid = false;
                self.config_due = now + RETRY;
            }
        }
    }
    // A dedicated power cookie never releases another application's hold.
    fn power_hold(&mut self, wanted: bool) {
        let ep = POWER.endpoints[2];
        if !wanted {
            if let Some((owner, id)) = self.hold.take() {
                let _ = call(
                    &mut self.bus,
                    &owner,
                    ep.path,
                    ep.interface,
                    "UnInhibit",
                    vec![B::U32(id)],
                );
            }
            self.hold_due = Instant::now();
        } else if self.hold.is_none() && self.hold_due <= Instant::now() {
            self.hold_due = Instant::now() + RETRY;
            if let Ok(owner) = require(&mut self.bus, ep.service) {
                if let Ok(reply) = call(
                    &mut self.bus,
                    &owner,
                    ep.path,
                    ep.interface,
                    "Inhibit",
                    vec![text("Hexface Screensaver"), text("Screensaver inhibited")],
                ) {
                    if let [B::U32(id)] = reply.as_slice() {
                        self.hold = Some((owner, *id))
                    }
                }
            }
        }
    }
    fn active(&self) -> bool {
        self.started.is_some()
    }
    fn transition(&mut self, value: bool) -> io::Result<()> {
        if self.active() != value {
            self.started = value.then(Instant::now);
            self.bus
                .signal(EP.path, EP.interface, "ActiveChanged", vec![B::Bool(value)])
                .map_err(other)?;
        }
        Ok(())
    }
    fn activate(&mut self, manual: bool) -> io::Result<()> {
        if self.native.is_some() {
            return Ok(());
        }
        if self.active() {
            self.manual |= manual;
            return Ok(());
        }
        let surface = self
            .surface
            .as_mut()
            .ok_or_else(|| other("no visual display"))?;
        if let Err(e) = surface.activate() {
            let _ = surface.show(false);
            return Err(e);
        }
        self.attempted = false;
        self.failed = false;
        self.manual = manual;
        self.transition(true)
    }
    fn dismiss(&mut self) -> io::Result<()> {
        self.next_idle = Instant::now() + Duration::from_millis(self.prefs.delay.into());
        if self.delegated.is_some() || self.native.is_some() {
            return Ok(());
        }
        if let Some(surface) = &mut self.surface {
            self.jobs.clear(surface);
            surface.show(false)?;
        }
        self.jobs = Jobs::default();
        self.manual = false;
        self.transition(false)
    }
    fn lock(&mut self) -> io::Result<()> {
        use hexface_core::services::saver::Locker;
        if self.delegated.is_some() {
            return Ok(());
        }
        if self.native.is_none() {
            if !self.valid || !self.prefs.lock {
                return Err(other("locking unavailable under current policy"));
            }
            if lock::installed() {
                let worker = lock::Worker::start()?;
                self.native = Some(worker);
                if let Some(s) = &mut self.surface {
                    self.jobs.clear(s);
                }
            }
        }
        if self.native.is_some() {
            let deadline = Instant::now() + Duration::from_millis(650);
            loop {
                self.poll_worker()?;
                if self.confirmed() {
                    return Ok(());
                }
                if self.native.is_none() {
                    return Err(other("lock exited before confirmation"));
                }
                if Instant::now() >= deadline {
                    return Err(other("lock confirmation pending"));
                }
                std::thread::sleep(Duration::from_millis(10))
            }
        }
        // Never call the Xfce name we own and never equate a saver with a lock.
        for provider in [Locker::Cinnamon, Locker::Mate, Locker::Freedesktop] {
            if let Some(id) = owner(&mut self.bus, provider.name())? {
                if id == self.bus.unique_name() {
                    continue;
                }
                let confirmed = provider.lock(&mut self.bus, Duration::from_millis(500))?;
                self.dismiss()?;
                self.delegated = Some((provider, confirmed));
                return self.transition(true);
            }
        }
        Err(other("no independent lock provider"))
    }
    fn confirmed(&self) -> bool {
        self.native.as_ref().is_some_and(|w| w.confirmed)
    }
    fn lock_state(&self) -> &'static str {
        if self.confirmed() {
            "confirmed"
        } else if self.native.is_some() {
            "pending"
        } else if self.delegated.is_some() {
            "delegated"
        } else if self.failed {
            "failed"
        } else if self.active() {
            "saver"
        } else {
            "inactive"
        }
    }
    fn poll_worker(&mut self) -> io::Result<()> {
        let Some(w) = self.native.as_mut() else {
            return Ok(());
        };
        match w.poll() {
            Ok(true) => {
                self.native = None;
                self.dismiss()
            }
            Ok(false) if w.confirmed => {
                self.failed = false;
                if let Some(mut s) = self.surface.take() {
                    let _ = s.show(false);
                }
                self.transition(true)
            }
            Ok(false) => Ok(()),
            Err(e) => {
                self.native = None;
                self.failed = true;
                if self.surface.is_none() {
                    self.transition(false)?;
                }
                Err(e)
            }
        }
    }
    fn visuals(&mut self, cycle: bool) -> io::Result<()> {
        if !self.active() || self.delegated.is_some() || self.native.is_some() {
            return Ok(());
        }
        let surface = self.surface.as_mut().ok_or_else(|| other("lost display"))?;
        let targets = surface.show(true)?;
        self.jobs.sync(
            surface,
            &targets,
            &self.prefs,
            !self.cookies.throttle.is_empty(),
            cycle,
        );
        Ok(())
    }
    fn idle(&mut self, sample: Sample) -> io::Result<()> {
        let now = Instant::now();
        self.idle_supported = sample.supported;
        self.fullscreen = self.prefs.fullscreen && sample.fullscreen;
        let inhibit = (self.prefs.enabled && self.prefs.auto && self.fullscreen)
            || !self.cookies.inhibit.is_empty();
        self.power_hold(inhibit);
        let blocked = !self.valid
            || !self.prefs.enabled
            || !self.prefs.auto
            || self.prefs.presentation
            || inhibit;
        if self.blocked && !blocked {
            self.next_idle = now + Duration::from_millis(self.prefs.delay.into())
        }
        self.blocked = blocked;
        if self.active() && (sample.activity || (!self.manual && blocked)) {
            self.dismiss()?;
        }
        if !blocked && !self.active() && sample.supported && sample.expired && now >= self.next_idle
        {
            self.activate(false)?
        }
        if self.valid
            && self.prefs.lock
            && !self.attempted
            && self
                .started
                .zip(self.prefs.grace)
                .is_some_and(|(t, g)| t.elapsed() >= g)
        {
            self.attempted = true;
            if let Err(e) = self.lock() {
                self.failed = self.native.is_none();
                eprintln!("Saver lock: {e}");
            }
        }
        self.visuals(false)
    }
    fn tick(&mut self) -> io::Result<()> {
        let now = Instant::now();
        if now >= self.config_due {
            self.configure()
        }
        self.login_tick();
        if self.native.is_some() {
            self.power_hold(!self.cookies.inhibit.is_empty());
            if let Err(e) = self.poll_worker() {
                eprintln!("Lock worker: {e}");
            }
            return Ok(());
        }
        if let Some((provider, ref id)) = self.delegated.clone() {
            self.power_hold(!self.cookies.inhibit.is_empty());
            if now >= self.check_lock {
                self.check_lock = now + Duration::from_millis(500);
                let state = call(
                    &mut self.bus,
                    id,
                    &format!("/{}", provider.name().replace('.', "/")),
                    provider.name(),
                    "GetActive",
                    vec![],
                );
                if !matches!(state.as_deref(), Ok([B::Bool(true)])) {
                    self.delegated = None;
                    self.dismiss()?;
                }
            }
            return Ok(());
        }
        if self.surface.is_none() && now >= self.retry {
            self.surface = Surface::open().ok();
            self.retry = now + RETRY;
        }
        if let Some(surface) = &mut self.surface {
            match surface
                .sample(self.prefs.delay)
                .and_then(|sample| self.idle(sample))
            {
                Ok(()) => (),
                Err(e) => {
                    eprintln!("Saver display: {e}");
                    self.jobs = Jobs::default();
                    self.surface = None;
                    self.retry = now + RETRY;
                    self.idle_supported = false;
                    self.fullscreen = false;
                    self.transition(false)?;
                }
            }
        } else {
            self.power_hold(!self.cookies.inhibit.is_empty())
        }
        Ok(())
    }
    fn status(&self) -> B {
        fields([
            ("Presentation", B::Bool(self.prefs.presentation)),
            ("SettingsCurrent", B::Bool(self.valid)),
            ("Throttled", B::Bool(!self.cookies.throttle.is_empty())),
            ("Fullscreen", B::Bool(self.fullscreen)),
            ("IdleSupported", B::Bool(self.idle_supported)),
            ("Theme", text(self.jobs.name())),
            ("Jobs", B::U32(self.jobs.count())),
            (
                "LockGrace",
                B::U32(self.prefs.grace.map_or(u32::MAX, |d| d.as_secs() as u32)),
            ),
            ("SleepDelay", B::Bool(self.login.delaying())),
            ("SleepLockFailed", B::Bool(self.login.failure)),
            ("SessionLockRequests", B::U32(self.login.requested)),
            ("Locked", B::Bool(self.confirmed())),
            ("LockState", text(self.lock_state())),
            ("Delegated", B::Bool(self.delegated.is_some())),
        ])
    }
    fn execute(&mut self, caller: &str, member: &str, args: &[B]) -> io::Result<Vec<B>> {
        let mut out = vec![];
        match (member, args) {
            ("GetActive", []) => out.push(B::Bool(self.active())),
            ("GetActiveTime", []) => out
                .push(B::U32(self.started.map_or(0, |t| {
                    t.elapsed().as_secs().min(u32::MAX as u64) as u32
                }))),
            ("SetActive", [B::Bool(true)]) => self.activate(true)?,
            ("SetActive", [B::Bool(false)]) | ("SimulateUserActivity", []) => self.dismiss()?,
            ("Cycle", []) => self.visuals(true)?,
            ("Lock", []) => {
                if let Err(e) = self.lock() {
                    self.failed = self.native.is_none();
                    return Err(e);
                }
            }
            ("Quit", []) if self.native.is_some() => return Err(other("lock worker active")),
            ("Quit", []) => self.quit = true,
            ("ShowMessage", [B::String(summary), B::String(body), B::String(icon)]) => {
                if let Some((provider, ref id)) = self.delegated {
                    call(
                        &mut self.bus,
                        id,
                        &format!("/{}", provider.name().replace('.', "/")),
                        provider.name(),
                        member,
                        args.into(),
                    )?;
                } else if let Some(worker) = self.native.as_ref() {
                    if self.valid
                        && Profile::read(&self.address).is_ok_and(|p| {
                            matches!(
                                p.screensaver.get("/lock/status-messages/enabled"),
                                Some(XfconfValue::Bool(true))
                            )
                        })
                    {
                        worker.show_status(summary);
                    }
                } else if self.active() {
                    let id = require(&mut self.bus, NOTIFY.service)?;
                    call(
                        &mut self.bus,
                        &id,
                        NOTIFY.path,
                        NOTIFY.interface,
                        "Notify",
                        vec![
                            text("Hexface Screensaver"),
                            B::U32(0),
                            text(icon),
                            text(summary),
                            text(body),
                            list("s", vec![]),
                            fields([]),
                            B::I32(-1),
                        ],
                    )?;
                }
            }
            ("Inhibit" | "Throttle", [B::String(app), B::String(reason)]) => out.push(B::U32(
                self.cookies
                    .add(caller, app, reason, member == "Throttle")?,
            )),
            ("UnInhibit" | "UnThrottle", [B::U32(id)]) => {
                self.cookies.release(caller, *id, member == "UnThrottle")?
            }
            ("GetInhibitors", []) => out.push(list(
                "s",
                self.cookies
                    .inhibit
                    .values()
                    .map(|e| text(&e.description))
                    .collect(),
            )),
            _ => return Err(invalid("invalid screensaver request")),
        }
        Ok(out)
    }
    fn handle(&mut self, msg: &BusMessage) -> io::Result<()> {
        let Some(caller) = msg.sender.as_deref().filter(|s| s.starts_with(':')) else {
            return Ok(());
        };
        let iface = msg.interface.as_deref().unwrap_or("");
        let method = msg.member.as_deref().unwrap_or("");
        let args = msg.body.as_slice();
        let result = if msg.path.as_deref() != Some(EP.path) {
            Err(io::ErrorKind::NotFound.into())
        } else {
            match (iface, method, args) {
                ("org.freedesktop.DBus.Introspectable", "Introspect", []) => {
                    Ok(vec![text(&introspect())])
                }
                ("org.freedesktop.DBus.Peer", "Ping", []) => Ok(vec![]),
                (STATUS, "GetStatus", []) => Ok(vec![self.status()]),
                (i, _, _)
                    if (i == EP.interface || i.is_empty())
                        && METHODS.iter().any(|(m, _, _)| *m == method) =>
                {
                    self.execute(caller, method, args)
                }
                _ => Err(io::ErrorKind::Unsupported.into()),
            }
        };
        if msg.flags & 1 == 0 {
            match result {
                Ok(body) => {
                    self.bus.reply(msg, body).map_err(other)?;
                }
                Err(e) => {
                    let name = match e.kind() {
                        io::ErrorKind::InvalidData => "InvalidArgs",
                        io::ErrorKind::NotFound => "UnknownObject",
                        io::ErrorKind::Unsupported => "UnknownMethod",
                        _ => "Failed",
                    };
                    self.bus
                        .reply_error(
                            msg,
                            &format!("org.freedesktop.DBus.Error.{name}"),
                            vec![text(&e.to_string())],
                        )
                        .map_err(other)?;
                }
            }
        }
        Ok(())
    }
    fn signal(&mut self, msg: &BusMessage) {
        if let Some((name, old, new)) = ownership(msg) {
            if name == EP.service && old == self.bus.unique_name() {
                self.quit = true
            }
            if name.starts_with(':') && name == old && new.is_empty() {
                self.cookies.lost(old)
            }
            if name == XFCONF_SERVICE {
                self.valid = false;
                self.config_due = Instant::now()
            }
            if name == POWER.endpoints[2].service {
                self.hold = None;
                self.hold_due = Instant::now()
            }
            if self
                .delegated
                .as_ref()
                .is_some_and(|(p, id)| p.name() == name && id == old)
            {
                self.delegated = None;
                let _ = self.dismiss();
            }
        } else if msg.interface.as_deref() == Some(XFCONF_SERVICE)
            && matches!(msg.body.first(),Some(B::String(c)) if c==POWER.channel||c==SCREENSAVER.channel)
        {
            self.config_due = Instant::now()
        }
    }
}
pub fn serve(stop: impl Fn() -> bool) -> io::Result<()> {
    let mut saver = Saver::open()?;
    while !stop() && !saver.quit {
        saver.tick()?;
        if let Some(msg) = saver
            .bus
            .receive(Duration::from_millis(75))
            .map_err(other)?
        {
            match msg.kind {
                Kind::MethodCall => saver.handle(&msg)?,
                Kind::Signal => saver.signal(&msg),
                _ => (),
            }
        }
    }
    saver.power_hold(false);
    saver.dismiss()
}
pub fn popsquares(output: u32) -> io::Result<()> {
    surface::play(output, visual::SQUARES)
}

pub fn play(output: u32, name: &str) -> io::Result<()> {
    surface::play(output, name)
}
