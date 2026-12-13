//! Coordinate one generation of settings, hardware, idle timers and input.
use super::{
    input::{Key, LOGIN, Lease, Lid},
    light::Lights,
    policy::DisplayPolicy,
    wayland::Wayland,
    xdisplay::XDisplay,
    *,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Debug)]
pub enum Mode {
    #[default]
    On,
    Blank,
    Standby,
    Suspend,
    Off,
}
#[derive(Default)]
pub struct Frame {
    pub idle: u32,
    pub reset: bool,
    pub external: Option<bool>,
    pub keys: Vec<Key>,
    pub grabbed: [bool; 9],
}
pub fn external<'a>(names: impl Iterator<Item = &'a str>) -> Option<bool> {
    let names: Vec<_> = names.collect();
    if names.len() > 1 {
        return Some(true);
    }
    let name = names.first()?.to_ascii_lowercase();
    if name.is_empty() {
        return None;
    }
    Some(
        !["edp", "lvds", "dsi", "lcd"]
            .iter()
            .any(|s| name.starts_with(s)),
    )
}
#[derive(Default)]
pub enum Display {
    #[default]
    Missing,
    X(Box<XDisplay>),
    Wayland(Box<Wayland>),
}
impl Display {
    fn connect() -> io::Result<Self> {
        if let Ok(name) = std::env::var("WAYLAND_DISPLAY") {
            return Wayland::open(&name).map(|w| Self::Wayland(Box::new(w)));
        }
        if std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland") {
            return Ok(Self::Missing);
        }
        if let Ok(name) = std::env::var("DISPLAY") {
            return XDisplay::open(&name).map(|x| Self::X(Box::new(x)));
        }
        Ok(Self::Missing)
    }
    fn poll(
        &mut self,
        times: &[u32],
        wanted: [bool; 9],
        manage: Option<bool>,
        refresh: bool,
    ) -> io::Result<Frame> {
        match self {
            Self::Missing => Ok(Frame::default()),
            Self::X(x) => x.poll(times, wanted, manage, refresh),
            Self::Wayland(w) => w.poll(times, refresh),
        }
    }
    pub fn layout(&mut self) -> Option<bool> {
        match self {
            Self::Missing => None,
            Self::X(x) => x.layout().ok(),
            Self::Wayland(w) => w.fresh_layout(),
        }
    }
    fn mode(&mut self, mode: Mode) -> io::Result<()> {
        match self {
            Self::Missing => Ok(()),
            Self::X(x) => x.mode(mode),
            Self::Wayland(w) => w.mode(mode),
        }
    }
}
#[derive(Default, Debug, PartialEq, Eq)]
struct Plan {
    inactivity: u32,
    times: Vec<u32>,
    dim: u32,
    percent: u32,
    modes: BTreeMap<u32, Mode>,
    battery: bool,
}
impl Plan {
    fn build(p: &DisplayPolicy, battery: bool, paused: bool) -> Self {
        if paused {
            return Self::default();
        }
        let t = p.source[battery as usize];
        let mut modes = BTreeMap::new();
        if p.blank != 0 {
            modes.insert(p.blank, Mode::Blank);
        }
        if p.dpms {
            if t.sleep != 0 {
                modes.insert(
                    t.sleep,
                    if p.suspend {
                        Mode::Suspend
                    } else {
                        Mode::Standby
                    },
                );
            }
            if t.off != 0 {
                modes.insert(t.off, Mode::Off);
            }
        }
        // Ignore later stages which would turn a powered-down display back on.
        let mut last = Mode::On;
        modes.retain(|_, mode| {
            if *mode <= last {
                return false;
            }
            last = *mode;
            true
        });
        let mut times: Vec<_> = modes.keys().copied().collect();
        let inactivity = if matches!(t.sleep_action, 1 | 2 | 5) {
            t.inactivity
        } else {
            0
        };
        if inactivity > 0 {
            times.push(inactivity);
            times.sort_unstable();
            times.dedup();
        }
        if t.dim != 0 {
            times.push(t.dim);
            times.sort_unstable();
            times.dedup();
        }
        Self {
            inactivity,
            times,
            dim: t.dim,
            percent: t.percent,
            modes,
            battery,
        }
    }
    fn mode(&self, idle: u32) -> Mode {
        self.modes
            .range(..=idle)
            .next_back()
            .map_or(Mode::On, |(_, m)| *m)
    }
}

#[derive(Default)]
pub struct Controls {
    pub display: Display,
    shortcuts: shortcuts::Shortcuts,
    key_retry: Option<Instant>,
    pub login: Option<String>,
    pub lights: Lights,
    pub lid: Lid,
    pub buttons: [bool; 4],
    current: bool,
    available: bool,
    lease: Lease,
    probe: Option<Instant>,
    plan: Plan,
    idle: u32,
    mode: Mode,
    grabbed_lights: bool,
    provider: Option<String>,
    pub(super) active: bool,
}
impl Controls {
    pub(super) fn resume(&mut self, bus: Option<&mut Bus>) {
        self.lights.wake(bus);
        if let Err(e) = self.display.mode(Mode::On) {
            eprintln!("Wake display: {e}")
        }
        if let Display::X(x) = &mut self.display {
            let _ = x.reset_idle();
        }
        self.invalidate();
        self.current = false;
        self.mode = Mode::On;
        self.idle = 0;
    }
    pub(super) fn still_idle(&mut self) -> io::Result<bool> {
        let deadline = self.plan.inactivity;
        if deadline == 0 || self.idle < deadline {
            return Ok(false);
        }
        match &mut self.display {
            Display::Missing => Ok(false),
            Display::X(x) => x.idle_at_least(deadline),
            Display::Wayland(w) => {
                let sample = w.poll(&self.plan.times, false)?;
                Ok(!sample.reset && sample.idle >= deadline)
            }
        }
    }
    pub fn reprobe(&mut self) {
        self.probe = None
    }
    pub fn invalidate(&mut self) {
        self.probe = None;
        self.lease = Lease::default();
        self.lid = Lid::default();
        self.buttons = [false; 4];
        self.active = false;
    }
    pub fn status(&self) -> B {
        let (backend, idle, power, failed, outputs) = match &self.display {
            Display::Missing => ("none", false, false, false, list("a{sv}", vec![])),
            Display::X(x) => (
                "x11",
                x.idle_supported(),
                x.power_supported(),
                x.failed,
                list("a{sv}", vec![]),
            ),
            Display::Wayland(w) => (
                "wayland",
                w.idle_supported(),
                w.power_supported(),
                w.failed(),
                w.status(),
            ),
        };
        let (level, max) = self.lights.state();
        fields([
            ("Backend", text(backend)),
            ("IdleSupported", B::Bool(idle)),
            ("PowerSupported", B::Bool(power)),
            ("PowerFailed", B::Bool(failed)),
            ("Outputs", outputs),
            ("Brightness", B::I32(level)),
            ("MaxBrightness", B::I32(max)),
            ("KeyboardLight", B::Bool(self.lights.keyboard)),
            ("IdleThreshold", B::U32(self.idle)),
            ("BrightnessKeys", B::Bool(self.grabbed_lights)),
            ("RequestedMode", text(&format!("{:?}", self.mode))),
        ])
    }
    pub fn finish(&mut self, bus: Option<&mut Bus>) {
        self.lights.wake(bus);
        self.lights.firmware(false);
        self.grabbed_lights = false;
        self.shortcuts = Default::default();
        self.display = Display::Missing;
        self.invalidate();
    }
}

impl Manager {
    pub(super) fn step(&mut self, action: &str, physical: bool) -> io::Result<i32> {
        if !self.valid || !self.controls.active {
            return Err(other("inactive brightness policy"));
        }
        self.controls.lights.adjust(
            self.system.as_mut(),
            &mut self.session,
            &self.policy.display,
            action,
            physical,
        )
    }
    pub(super) fn controls_tick(&mut self) {
        let c = &mut self.controls;
        let now = Instant::now();
        let probing = c.probe.is_none_or(|t| t <= now);
        if probing {
            c.probe = Some(now + RETRY);
            if matches!(c.display, Display::Missing) {
                c.display = Display::connect().unwrap_or_default()
            }
            let login = self.system.as_mut().map(|bus| owner(bus, LOGIN));
            c.available = matches!(login, Some(Ok(_)));
            c.login = login.and_then(Result::ok).flatten();
            c.active = match (self.system.as_mut(), c.login.as_deref()) {
                (Some(bus), Some(id)) => session_active(bus, id),
                _ => c.available,
            };
            c.lights
                .probe(self.system.as_mut(), c.login.is_some() && c.active);
        }
        let p = &self.policy.display;
        let ready = self.valid && c.active && c.available;
        let source = ready && self.inventory_current && self.inventory.owner.is_some();
        // A running saver owns visual blanking. Keep DPMS deadlines
        // independent so a theme is visible before the output powers down.
        let mut display_policy = p.clone();
        if self.saver_present {
            display_policy.blank = 0;
        }
        let plan = Plan::build(
            &display_policy,
            self.inventory.battery,
            !source || self.policy.presentation || self.inhibitors.active(),
        );
        let refresh = c.current != source || c.plan != plan || c.provider != self.inventory.owner;
        if c.provider != self.inventory.owner || c.current != source {
            c.lid = Lid::default();
        }
        c.provider = self.inventory.owner.clone();
        c.current = source;
        let screen = ready && p.keys && c.lights.available();
        let kbd = ready && c.lights.keyboard;
        let mut wanted = [ready, ready, ready, ready, screen, screen, kbd, kbd, kbd];
        for (i, key) in wanted[..3].iter_mut().enumerate() {
            *key &= c.login.is_none() || !p.logind[i]
        }
        let wayland = matches!(c.display, Display::Wayland(_));
        if wayland && (c.login.is_none() || c.key_retry.is_some_and(|t| t > now)) {
            wanted[..3].fill(false)
        }
        let mut frame = match c
            .display
            .poll(&plan.times, wanted, source.then_some(p.dpms), refresh)
        {
            Ok(frame) => frame,
            Err(e) => {
                eprintln!("Display disconnected: {e}");
                c.finish(self.system.as_mut());
                c.probe = Some(now + RETRY);
                c.mode = Mode::On;
                c.idle = 0;
                return;
            }
        };
        if wayland {
            c.shortcuts.poll(wanted, &mut frame);
        }
        let owned = frame.grabbed[4] && frame.grabbed[5];
        if owned != c.grabbed_lights || probing {
            c.lights.firmware(owned);
            c.grabbed_lights = owned;
        }
        let mut request = [false; 4];
        request[..3].copy_from_slice(&frame.grabbed[..3]);
        request[3] = source
            && self.inventory.closed.is_some()
            && frame.external.is_some()
            && (c.login.is_none() || !p.logind[3]);
        let permits = c.lease.update(c.login.as_deref(), request);
        if wayland && request[..3] != permits[..3] {
            wanted[..3].fill(false);
            c.shortcuts.poll(wanted, &mut Frame::default());
            c.key_retry = Some(now + RETRY);
        }
        let old = c.buttons;
        c.buttons = permits;
        c.buttons[3] = frame.grabbed[3];
        let close = c
            .lid
            .update(self.inventory.closed, frame.external, permits[3]);
        let lid_action = p.source[self.inventory.battery as usize].lid;
        let buttons = p.buttons;
        if frame.reset || refresh || frame.idle < c.idle {
            c.lights.wake(self.system.as_mut());
            c.idle = 0;
        }
        if plan.dim != 0 && c.idle < plan.dim && frame.idle >= plan.dim {
            if let Err(e) = c.lights.dim(self.system.as_mut(), p, plan.percent) {
                eprintln!("Idle dim: {e}")
            }
        }
        let sleep = plan.inactivity > 0
            && !refresh
            && !frame.reset
            && c.idle < plan.inactivity
            && frame.idle >= plan.inactivity
            && frame.keys.is_empty()
            && !close;
        let action = p.source[self.inventory.battery as usize].sleep_action;
        c.plan = plan;
        c.idle = frame.idle;
        if sleep {
            let op = match action {
                2 => Op::Hibernate,
                5 => Op::HybridSleep,
                _ => Op::Suspend,
            };
            if let Err(e) = policy::dispatch(self, op, Cause::Idle) {
                eprintln!("Inactivity action: {e}")
            }
        }
        for key in frame.keys {
            if wayland
                && self.controls.login.as_deref().is_some_and(|id| {
                    !self
                        .system
                        .as_mut()
                        .is_some_and(|bus| check(bus, LOGIN, id).is_ok() && session_active(bus, id))
                })
            {
                self.controls.invalidate();
                break;
            }
            if let Some(action) = key.light() {
                if let Err(e) = self.step(action, true) {
                    eprintln!("Light key: {e}")
                }
            } else {
                let index = key as usize;
                if old[index] && self.controls.buttons[index] {
                    if let Err(e) = self.input_action(buttons[index], false) {
                        eprintln!("Power key: {e}")
                    }
                }
            }
        }
        if close {
            if let Err(e) = self.input_action(lid_action, true) {
                eprintln!("Lid action: {e}")
            }
        }
        let c = &mut self.controls;
        let mode = if c.lid.dark {
            Mode::Off
        } else {
            c.plan.mode(c.idle)
        };
        if mode != c.mode || frame.reset {
            if let Err(e) = c.display.mode(mode) {
                eprintln!("Display power: {e}")
            }
            c.mode = mode;
        }
    }
}
pub(super) fn session_active(bus: &mut Bus, id: &str) -> bool {
    let result = call(
        bus,
        id,
        "/org/freedesktop/login1/session/auto",
        PROPERTIES,
        "Get",
        vec![text("org.freedesktop.login1.Session"), text("Active")],
    );
    matches!(result.as_deref(), Ok([B::Variant(v)]) if **v == B::Bool(true))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn order_and_pause() {
        let mut p = Policy::default().display;
        let ac = Plan::build(&p, false, false);
        assert_eq!(ac.times, [300000, 600000, 900000]);
        assert_eq!(ac.dim, 0);
        assert_eq!(ac.mode(300000), Mode::Blank);
        assert_eq!(ac.mode(600000), Mode::Standby);
        p.source[1].off = 300000;
        let tied = Plan::build(&p, true, false);
        assert_eq!(tied.times, [300000]);
        assert_eq!(tied.mode(300000), Mode::Off);
        assert_eq!(Plan::build(&p, true, true), Plan::default());
        p.source[1].off = 120000;
        assert_eq!(Plan::build(&p, true, false).mode(600000), Mode::Off);
        p.dpms = false;
        assert_eq!(Plan::build(&p, true, false).mode(600000), Mode::Blank);
    }
    #[test]
    fn lid_requires_an_edge_and_layout() {
        let mut l = Lid::default();
        let panel = external(["eDP-1"].into_iter());
        let dock = external(["eDP-1", "HDMI-A-1"].into_iter());
        assert!(!l.update(Some(true), panel, true));
        assert!(!l.update(Some(false), dock, true));
        assert!(!l.update(Some(true), dock, true));
        assert!(!l.update(Some(true), None, true));
        assert!(l.update(Some(true), panel, true));
        assert!(!l.update(Some(true), panel, true));
        assert!(!l.update(Some(false), panel, true));
        assert!(!l.update(Some(true), panel, false));
        assert!(!l.update(Some(true), panel, true));
    }
}
