//! Module: hexface.display_policy
//! Purpose: Reconcile stable output identities, saved profiles, lid state and resume events.
//! Created: 2026-12-07
//! Architecture: Pure intent policy feeds the independent display guardian. A headless service
//! owns settings leases and SDK XSETTINGS publication; retained input services are not emulated.

use crate::desktop_bus::{BusMessageKind, BusValue, DesktopBusConnection};
use crate::display_modes::{
    Choice, ROTATE_LEFT, ROTATE_NORMAL, ROTATE_RIGHT, Randr, Snapshot, plan, recovery_choices,
};
use crate::display_profiles::{DisplayProfile, DisplayProfiles, NewDisplay};
use crate::display_transaction::DisplayWatchdog;
use crate::settings_publication::{SettingsPublisher, from_xfconf};
use crate::xfconf::XfconfChannel;
use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};
const POLL: Duration = Duration::from_millis(500);
const RECONNECT_INTERVAL: Duration = Duration::from_secs(5);
const SERVICE_TIMEOUT: Duration = Duration::from_millis(500);
const STABLE_SAMPLES: u8 = 2;
const LEASE_FLAGS: u32 = 4;
const PRIMARY_OWNER: u32 = 1;
const MAX_MESSAGES: usize = 64;
const UPOWER: &str = "org.freedesktop.UPower";
const LOGIN: &str = "org.freedesktop.login1";

fn invalid(s: &str) -> io::Error {
    io::Error::other(s)
}

pub fn internal(name: &str) -> bool {
    ["eDP", "LVDS", "DSI"].iter().any(|p| name.starts_with(p))
}

#[derive(Default)]
pub struct OutputPolicy {
    before_lid: Option<DisplayProfile>,
}

impl OutputPolicy {
    pub fn committed(&mut self, lid: Option<bool>) {
        if lid == Some(false) {
            self.before_lid = None;
        }
    }

    pub fn reconcile(
        &mut self,
        snapshot: &Snapshot,
        settings: &DisplayProfiles,
        lid: Option<bool>,
        previous: &BTreeSet<u32>,
    ) -> io::Result<Vec<Choice>> {
        let mut choices = if settings.automatic {
            match settings.matching(snapshot)? {
                Some(profile) => profile.resolve(snapshot)?,
                None => snapshot.choices(),
            }
        } else {
            snapshot.choices()
        };
        let known_profile = settings.automatic && settings.matching(snapshot)?.is_some();
        if !known_profile {
            match settings.new_display {
                NewDisplay::Preserve => (),
                NewDisplay::Extend => {
                    let mut edge = 0i32;
                    for choice in &choices {
                        if let Some(mode) = choice.mode.and_then(|m| snapshot.modes.get(&m)) {
                            edge = edge.max(
                                choice.x
                                    + i32::from(
                                        if choice.rotation & (ROTATE_LEFT | ROTATE_RIGHT) != 0 {
                                            mode.height
                                        } else {
                                            mode.width
                                        },
                                    ),
                            );
                        }
                    }
                    for choice in &mut choices {
                        if !previous.contains(&choice.output) && choice.mode.is_none() {
                            let o = snapshot
                                .outputs
                                .iter()
                                .find(|o| o.id == choice.output)
                                .unwrap();
                            if let Some(mode) =
                                o.modes.iter().filter_map(|m| snapshot.modes.get(m)).next()
                            {
                                choice.mode = Some(mode.id);
                                choice.x = edge;
                                choice.y = 0;
                                choice.rotation = ROTATE_NORMAL;
                                edge += i32::from(mode.width);
                            }
                        }
                    }
                }
                NewDisplay::Mirror => {
                    let connected = snapshot
                        .outputs
                        .iter()
                        .filter(|o| o.connected)
                        .collect::<Vec<_>>();
                    let common = snapshot
                        .modes
                        .values()
                        .filter(|m| connected.iter().all(|o| o.modes.contains(&m.id)))
                        .max_by_key(|m| {
                            (u32::from(m.width) * u32::from(m.height), m.refresh_millihz)
                        });
                    let mode =
                        common.ok_or_else(|| invalid("No common mode for automatic mirroring"))?;
                    for choice in &mut choices {
                        choice.mode = Some(mode.id);
                        choice.x = 0;
                        choice.y = 0;
                        choice.rotation = ROTATE_NORMAL;
                    }
                }
            }
        }
        if settings.lid {
            match lid {
                Some(true) => {
                    let external = choices.iter().any(|c| {
                        c.mode.is_some()
                            && snapshot
                                .outputs
                                .iter()
                                .any(|o| o.id == c.output && !internal(&o.name))
                    });
                    if external {
                        if self.before_lid.is_none() {
                            self.before_lid = DisplayProfile::capture("Before lid close", snapshot)
                                .ok()
                                .map(|mut profile| {
                                    profile.outputs.retain(|output| internal(&output.connector));
                                    profile
                                });
                        }
                        for c in &mut choices {
                            if snapshot
                                .outputs
                                .iter()
                                .any(|o| o.id == c.output && internal(&o.name))
                            {
                                c.mode = None;
                                c.primary = false;
                            }
                        }
                    }
                }
                Some(false) => {
                    if let Some(saved) = self.before_lid.as_ref() {
                        // Preserve independently changed external state. Restore only the saved
                        // internal choices when their identities and advertised modes still resolve.
                        let mut internal_snapshot = snapshot.clone();
                        internal_snapshot
                            .outputs
                            .retain(|output| internal(&output.name));
                        if let Ok(old) = saved.resolve(&internal_snapshot) {
                            for c in &mut choices {
                                if c.mode.is_none()
                                    && snapshot
                                        .outputs
                                        .iter()
                                        .any(|o| o.id == c.output && internal(&o.name))
                                {
                                    let prior = old.iter().find(|o| o.output == c.output).unwrap();
                                    c.mode = prior.mode;
                                    c.x = prior.x;
                                    c.y = prior.y;
                                    c.rotation = prior.rotation;
                                }
                            }
                        }
                    }
                }
                None => (),
            }
        }
        if choices.iter().all(|c| c.mode.is_none()) {
            choices = recovery_choices(&snapshot.choices(), snapshot);
        }
        if !choices.iter().any(|c| c.primary && c.mode.is_some()) {
            for c in &mut choices {
                c.primary = false;
            }
            if let Some(c) = choices.iter_mut().find(|c| c.mode.is_some()) {
                c.primary = true;
            }
        }
        plan(snapshot, &choices)?;
        Ok(choices)
    }
}

/// Two consecutive equal topology/lid observations debounce dock/resume churn. Applied geometry
/// is excluded from this signature so manual rearrangements do not trigger automatic rewrites.
#[derive(Default)]
pub struct ReconcileGate {
    candidate: Option<String>,
    settled: Option<String>,
    samples: u8,
}

impl ReconcileGate {
    pub fn observe(
        &mut self,
        snapshot: &Snapshot,
        lid: Option<bool>,
        resume: u64,
        settings: &DisplayProfiles,
    ) -> bool {
        let identity = snapshot
            .outputs
            .iter()
            .map(|o| (&o.name, o.connected, &o.edid, &o.modes))
            .collect::<Vec<_>>();
        let key = format!("{identity:?}/{lid:?}/{resume}/{settings:?}");
        if self.candidate.as_ref() != Some(&key) {
            self.candidate = Some(key.clone());
            self.samples = 1;
            return false;
        }
        self.samples = self.samples.saturating_add(1);
        if self.samples >= STABLE_SAMPLES && self.settled.as_ref() != Some(&key) {
            self.settled = Some(key);
            true
        } else {
            false
        }
    }

    pub fn retry(&mut self) {
        self.settled = None;
        self.samples = 0;
    }
}

pub struct LidObserver {
    bus: DesktopBusConnection,
    pub resume: u64,
}

impl LidObserver {
    pub fn connect() -> io::Result<Self> {
        Self::with_connection(DesktopBusConnection::connect_system().map_err(io::Error::other)?)
    }

    pub fn with_connection(mut bus: DesktopBusConnection) -> io::Result<Self> {
        bus.add_match("type='signal',interface='org.freedesktop.login1.Manager',member='PrepareForSleep',path='/org/freedesktop/login1'").map_err(io::Error::other)?;
        Ok(Self { bus, resume: 0 })
    }

    pub fn observe(&mut self) -> io::Result<Option<bool>> {
        let login = self.bus.get_name_owner(LOGIN).ok();
        let mut messages = self.bus.take_pending();
        for _ in 0..MAX_MESSAGES {
            match self.bus.receive(Duration::ZERO).map_err(io::Error::other)? {
                Some(m) => messages.push(m),
                None => break,
            }
        }
        for m in messages {
            if m.kind == BusMessageKind::Signal
                && m.sender.as_ref() == login.as_ref()
                && login.is_some()
                && m.path.as_deref() == Some("/org/freedesktop/login1")
                && m.interface.as_deref() == Some("org.freedesktop.login1.Manager")
                && m.member.as_deref() == Some("PrepareForSleep")
                && m.body == [BusValue::Bool(false)]
            {
                self.resume = self.resume.wrapping_add(1);
            }
        }
        let owner = match self.bus.get_name_owner(UPOWER) {
            Ok(owner) => owner,
            Err(crate::desktop_bus::DesktopBusError::RemoteError(message))
                if message.error_name.as_deref()
                    == Some("org.freedesktop.DBus.Error.NameHasNoOwner") =>
            {
                return Ok(None);
            }
            Err(e) => return Err(io::Error::other(e)),
        };
        let mut values = Vec::new();
        for property in ["LidIsPresent", "LidIsClosed"] {
            let reply = self
                .bus
                .call_timeout(
                    &owner,
                    "/org/freedesktop/UPower",
                    "org.freedesktop.DBus.Properties",
                    "Get",
                    vec![
                        BusValue::String(UPOWER.into()),
                        BusValue::String(property.into()),
                    ],
                    SERVICE_TIMEOUT,
                )
                .map_err(io::Error::other)?;
            match (reply.kind, reply.body.as_slice()) {
                (BusMessageKind::MethodReturn, [BusValue::Variant(v)]) => match v.as_ref() {
                    BusValue::Bool(b) => values.push(*b),
                    _ => return Err(invalid("Invalid lid property type")),
                },
                _ => return Err(invalid("Lid state unavailable")),
            }
        }
        if self.bus.get_name_owner(UPOWER).map_err(io::Error::other)? != owner {
            return Err(invalid("Lid service owner changed"));
        }
        Ok(if values[0] { Some(values[1]) } else { None })
    }
}

pub fn run(
    display: &str,
    config: &Path,
    duration: Option<Duration>,
    status: Option<&Path>,
) -> io::Result<()> {
    let mut bus = DesktopBusConnection::connect_session().map_err(io::Error::other)?;
    for name in [
        crate::desktop_settings::SETTINGS_POLICY_NAME,
        crate::desktop_settings::XFSETTINGS_NAME,
    ] {
        if bus
            .request_name(name, LEASE_FLAGS)
            .map_err(io::Error::other)?
            != PRIMARY_OWNER
        {
            return Err(invalid(
                "A retained/native settings service is already active; explicit handoff is required",
            ));
        }
    }
    let d = crate::x11::X11Display::parse(display).map_err(io::Error::other)?;
    let base = format!(":{}", d.display);
    let mut publishers = vec![SettingsPublisher::connect(&format!("{base}.0"))?];
    for screen in 1..publishers[0].screen_count() {
        publishers.push(SettingsPublisher::connect(&format!("{base}.{screen}"))?);
    }
    let executable = std::env::current_exe()?;
    let mut channel = Some(XfconfChannel::connect_session("xsettings").map_err(io::Error::other)?);
    let mut gtk = crate::gtk_propagation::GtkPropagation::connect().ok();
    let mut keyboard = crate::keyboard_policy::KeyboardService::connect(display).ok();
    let mut layouts = crate::keyboard_layout::LayoutService::connect(display).ok();
    let mut pointers = crate::pointer_policy::PointerService::connect(display).ok();
    let mut accessibility =
        crate::keyboard_accessibility::AccessibilityService::connect(display).ok();
    let shortcuts = crate::application_shortcuts::ShortcutWorker::start(display)?;
    let mut input_diagnostics = Vec::<String>::new();
    let mut lid = LidObserver::connect().ok();
    let mut lid_retry = Instant::now();
    let mut policy = OutputPolicy::default();
    let mut gate = ReconcileGate::default();
    let mut previous = BTreeSet::new();
    let start = Instant::now();
    let mut message =
        String::from("Native display, keyboard accessibility and pointer settings active");
    while duration.is_none_or(|d| start.elapsed() < d) {
        for name in [
            crate::desktop_settings::SETTINGS_POLICY_NAME,
            crate::desktop_settings::XFSETTINGS_NAME,
        ] {
            if bus.get_name_owner(name).map_err(io::Error::other)? != bus.unique_name() {
                return Err(invalid("Native settings service lease lost"));
            }
        }
        if channel.is_none() {
            channel = XfconfChannel::connect_session("xsettings").ok();
        }
        if let Some(c) = channel.as_mut() {
            match c.refresh() {
                Ok(()) => {
                    if let Some(sync) = &mut gtk {
                        if let Err(error) = sync.refresh(c) {
                            message = format!("External toolkit propagation: {error}");
                        }
                    }
                    for publisher in &mut publishers {
                        let values = from_xfconf(c.cached_properties(), publisher.screen_dpi())?;
                        publisher.publish(&values)?;
                    }
                }
                Err(e) => {
                    message = format!("Xfconf unavailable: {e}");
                    channel = None;
                }
            }
        }
        for publisher in &mut publishers {
            publisher.check()?;
        }
        if let Some(service) = &mut keyboard {
            if let Err(error) = service.refresh() {
                message = format!("Keyboard policy unavailable: {error}");
            }
        }
        input_diagnostics.clear();
        if let Some(service) = &mut layouts {
            if let Err(error) = service.refresh() {
                input_diagnostics.push(format!("Keyboard layouts: {error}"));
            }
        }
        if let Some(service) = &mut accessibility {
            if let Err(error) = service.refresh() {
                input_diagnostics.push(format!("Keyboard accessibility: {error}"));
            }
        }
        if let Some(service) = &mut pointers {
            if let Err(error) = service.refresh() {
                input_diagnostics.push(format!("Pointer profiles: {error}"));
            }
            input_diagnostics.extend(service.diagnostics.clone());
        }
        if lid_retry.elapsed() >= RECONNECT_INTERVAL {
            if gtk.is_none() {
                gtk = crate::gtk_propagation::GtkPropagation::connect().ok();
            }
            if layouts.is_none() {
                layouts = crate::keyboard_layout::LayoutService::connect(display).ok();
            }
            if accessibility.is_none() {
                accessibility =
                    crate::keyboard_accessibility::AccessibilityService::connect(display).ok();
            }
            if pointers.is_none() {
                pointers = crate::pointer_policy::PointerService::connect(display).ok();
            }
            if keyboard.is_none() {
                keyboard = crate::keyboard_policy::KeyboardService::connect(display).ok();
            }
        }
        let settings = DisplayProfiles::load(config);
        let mut r = Randr::connect(display)?;
        let snapshot = r.snapshot()?;
        drop(r);
        if lid.is_none() && lid_retry.elapsed() >= RECONNECT_INTERVAL {
            lid = LidObserver::connect().ok();
            lid_retry = Instant::now();
        }
        let closed = match lid.as_mut().map(LidObserver::observe) {
            Some(Ok(s)) => s,
            Some(Err(_)) => {
                lid = None;
                None
            }
            None => None,
        };
        let resume = lid.as_ref().map_or(0, |l| l.resume);
        match settings {
            Ok(settings) if gate.observe(&snapshot, closed, resume, &settings) => {
                match policy.reconcile(&snapshot, &settings, closed, &previous) {
                    Ok(choices) => {
                        let target = plan(&snapshot, &choices)?;
                        let mut committed = snapshot.matches(&target);
                        if !committed {
                            match DisplayWatchdog::start(
                                &executable,
                                display,
                                config,
                                &snapshot,
                                &choices,
                            ) {
                                Ok(mut guardian) if guardian.initial["phase"] == "pending" => {
                                    // Automatic policy applies an already saved preference; successful
                                    // capability/post-state checks are confirmed without a UI prompt.
                                    if let Err(e) = guardian.keep() {
                                        message = e.to_string();
                                        gate.retry();
                                    } else {
                                        loop {
                                            match guardian.poll() {
                                                Ok(Some(result)) => {
                                                    message = result["message"]
                                                        .as_str()
                                                        .unwrap_or("Display policy ended")
                                                        .into();
                                                    committed = result["phase"] == "kept";
                                                    if !committed {
                                                        gate.retry();
                                                    }
                                                    break;
                                                }
                                                Ok(None) => std::thread::sleep(POLL),
                                                Err(e) => {
                                                    message = e.to_string();
                                                    gate.retry();
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                }
                                Ok(guardian) => {
                                    message = guardian.initial["message"]
                                        .as_str()
                                        .unwrap_or("Display recovery completed")
                                        .into();
                                    gate.retry();
                                }
                                Err(e) => {
                                    message = format!("Display policy deferred: {e}");
                                    gate.retry();
                                }
                            }
                        }
                        if committed {
                            policy.committed(closed);
                            previous = snapshot
                                .outputs
                                .iter()
                                .filter(|o| o.connected)
                                .map(|o| o.id)
                                .collect();
                        }
                    }
                    Err(e) => message = format!("Display policy unchanged: {e}"),
                }
            }
            Err(e) => message = format!("Display preferences unavailable: {e}"),
            _ => (),
        }
        if let Some(path) = status {
            let value = serde_json::json!({"service":"native-settings","message":message,"lid":closed,"resume":resume,"snapshot":snapshot.value(),"screens":publishers.len(),"keyboard_available":keyboard.is_some(),"layout_available":layouts.is_some(),"pointer_available":pointers.is_some(),"accessibility_available":accessibility.is_some(),"accessibility":accessibility.as_ref().and_then(|a|a.observed.as_ref()).map(|s|s.value()),"accessibility_feedback":accessibility.as_ref().map(|a|a.feedback.clone()),"input_diagnostics":input_diagnostics,"application_shortcuts":shortcuts.status.lock().unwrap().clone(),"gtk_sync_available":gtk.as_ref().is_some_and(|g|g.external_available()),"decoration_available":gtk.is_some()});
            crate::display_scaling::replace_private_file(path, &serde_json::to_vec(&value)?)
                .map_err(io::Error::other)?;
        }
        std::thread::sleep(POLL);
    }
    Ok(())
}
