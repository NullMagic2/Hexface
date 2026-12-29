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
use crate::settings_publication::SettingsPublisher;
use crate::xfconf::XfconfChannel;
use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};
const POLL: Duration = Duration::from_millis(500);
const TRANSACTION_POLL: Duration = Duration::from_millis(20);
const RECONNECT_INTERVAL: Duration = Duration::from_secs(5);
const SERVICE_TIMEOUT: Duration = Duration::from_millis(500);
use hexface_core::dbus::{DO_NOT_QUEUE as LEASE_FLAGS, PRIMARY_OWNER};
const STABLE_SAMPLES: u8 = 2;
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
            Err(ref err)
                if err
                    .dbus_remote_error()
                    .is_some_and(|message| {
                        message.error_name.as_deref()
                            == Some("org.freedesktop.DBus.Error.NameHasNoOwner")
                    }) =>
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

/// Apply a unique matching automatic display profile immediately at session
/// startup without waiting for hotplug debounce samples or spawning a worker.
pub fn apply_startup_profile(display: &str, config: &Path) -> io::Result<bool> {
    let settings = DisplayProfiles::load(config)?;
    if !settings.automatic || settings.profiles.is_empty() {
        return Ok(false);
    }
    let mut randr = Randr::connect(display)?;
    let snapshot = randr.snapshot()?;
    let Some(profile) = settings.matching(&snapshot)? else {
        return Ok(false);
    };
    let choices = profile.resolve(&snapshot)?;
    let target = plan(&snapshot, &choices)?;
    if snapshot.matches(&target) {
        return Ok(false);
    }
    randr.apply(&snapshot, &target, None)?;
    Ok(true)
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
    let _ = apply_startup_profile(display, config);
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
    let _keyway_shortcuts = crate::keyway_config::X11KeywayWorker::start(display).ok();
    let mut input_diagnostics = Vec::<String>::new();
    let mut lid = LidObserver::connect().ok();
    let mut lid_retry = Instant::now();
    let mut policy = OutputPolicy::default();
    let mut gate = ReconcileGate::default();
    let mut output_watch = crate::display_modes::OutputWatch::new(display);
    let mut input_watch = InputWatch::connect(display);
    let mut last_settings = None;
    let mut topology = None;
    let mut previous = BTreeSet::new();
    let start = Instant::now();
    let mut message =
        String::from("Native display, keyboard accessibility and pointer settings active");
    while duration.is_none_or(|d| start.elapsed() < d) {
        // D-Bus unicasts NameLost to the previous owner, including for
        // replacement. A disconnected bus also terminates this lease.
        while let Some(event) = bus.receive(Duration::ZERO).map_err(io::Error::other)? {
            if event.kind == BusMessageKind::Signal
                && event.sender.as_deref() == Some("org.freedesktop.DBus")
                && event.member.as_deref() == Some("NameLost")
                && let [BusValue::String(name)] = event.body.as_slice()
                && matches!(name.as_str(), crate::desktop_settings::SETTINGS_POLICY_NAME | crate::desktop_settings::XFSETTINGS_NAME)
            {
                return Err(invalid("Native settings service lease lost"));
            }
        }
        let outputs_changed = output_watch.due();
        if channel.is_none() {
            channel = XfconfChannel::connect_session("xsettings").ok();
        }
        if let Some(c) = channel.as_mut() {
            match c.update() {
                Ok(_) => {
                    if let Some(sync) = &mut gtk {
                        if let Err(error) = sync.refresh(c) {
                            message = format!("External toolkit propagation: {error}");
                        }
                    }
                    if outputs_changed || publishers.len() > 1 || last_settings.as_ref() != Some(c.cached_properties()) {
                        for publisher in &mut publishers {
                            publisher.publish_desktop(c.cached_properties())?;
                        }
                        last_settings = Some(c.cached_properties().clone());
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
        let input = InputWatch::changes(&mut input_watch);
        if let Some(service) = &mut keyboard {
            if let Err(error) = service.update(input.controls) {
                message = format!("Keyboard policy unavailable: {error}");
            }
        }
        input_diagnostics.clear();
        if let Some(service) = &mut layouts {
            if let Err(error) = service.update(input.mapping) {
                input_diagnostics.push(format!("Keyboard layouts: {error}"));
            }
        }
        if let Some(service) = &mut accessibility {
            if let Err(error) = service.update(input.controls || input.topology) {
                input_diagnostics.push(format!("Keyboard accessibility: {error}"));
            }
        }
        if let Some(service) = &mut pointers {
            // The exact scale (1.25, 1.5, ...) when the outputs report one, else the
            // whole-number window scale.
            let scale = publishers.first().and_then(|p| p.scale).unwrap_or_else(|| {
                match channel.as_ref().and_then(|c| c.cached("/Gdk/WindowScalingFactor")) {
                    Some(crate::xfconf::XfconfValue::I32(n)) => f64::from(*n),
                    _ => 1.0,
                }
            });
            if let Err(error) = service.set_scale(scale) {
                input_diagnostics.push(format!("Pointer scale: {error}"));
            }
            if let Err(error) = service.update(input.topology) {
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
        // Preserve the two independent observations used for hotplug debounce.
        if outputs_changed || topology.is_none() || gate.samples < STABLE_SAMPLES {
            topology = Some(Randr::connect(display)?.snapshot()?);
        }
        let snapshot = topology.as_ref().unwrap();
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
            Ok(settings) if gate.observe(snapshot, closed, resume, &settings) => {
                match policy.reconcile(snapshot, &settings, closed, &previous) {
                    Ok(choices) => {
                        let target = plan(snapshot, &choices)?;
                        let mut committed = snapshot.matches(&target);
                        if !committed {
                            match DisplayWatchdog::start(
                                &executable,
                                display,
                                config,
                                snapshot,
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
                                                Ok(None) => std::thread::sleep(TRANSACTION_POLL),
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

// Subscribe before the first snapshot. Keep device discovery out of steady
// state, while retaining the original fallback on servers without XI2/XKB.
struct InputWatch(x11rb::rust_connection::RustConnection);

#[derive(Default)]
struct InputChanges {
    topology: bool,
    controls: bool,
    mapping: bool,
}

impl InputWatch {
    fn connect(display: &str) -> Option<Self> {
        use x11rb::{connection::Connection, protocol::{xinput::{self, ConnectionExt as _}, xkb::{self, ConnectionExt as _}}};
        let (x, screen) = x11rb::connect(Some(display)).ok()?;
        let root = x.setup().roots.get(screen)?.root;
        x.xinput_xi_query_version(2, 0).ok()?.reply().ok()?;
        x.xinput_xi_select_events(root, &[xinput::EventMask {
            deviceid: 0, // XIAllDevices
            mask: vec![xinput::XIEventMask::HIERARCHY],
        }]).ok()?.check().ok()?;
        if !x.xkb_use_extension(1, 0).ok()?.reply().ok()?.supported {
            return None;
        }
        let events = xkb::EventType::CONTROLS_NOTIFY | xkb::EventType::INDICATOR_STATE_NOTIFY
            | xkb::EventType::NEW_KEYBOARD_NOTIFY | xkb::EventType::NAMES_NOTIFY;
        x.xkb_select_events(xkb::ID::USE_CORE_KBD.into(), 0u16.into(), events,
            0u16.into(), 0u16.into(), &xkb::SelectEventsAux::default()).ok()?.check().ok()?;
        Some(Self(x))
    }

    fn changes(watch: &mut Option<Self>) -> InputChanges {
        use x11rb::{connection::Connection, protocol::Event};
        let mut changes = InputChanges::default();
        if let Some(Self(x)) = watch {
            for _ in 0..256 {
                match x.poll_for_event() {
                    Ok(Some(Event::XinputHierarchy(_))) => changes.topology = true,
                    Ok(Some(Event::XkbControlsNotify(_) | Event::XkbIndicatorStateNotify(_))) => changes.controls = true,
                    Ok(Some(Event::XkbNewKeyboardNotify(_) | Event::XkbNamesNotify(_) | Event::MappingNotify(_))) => changes.mapping = true,
                    Ok(Some(_)) => (),
                    Ok(None) => break,
                    Err(_) => { *watch = None; break; }
                }
            }
        }
        if watch.is_none() {
            return InputChanges { topology: true, controls: true, mapping: true };
        }
        changes
    }
}
