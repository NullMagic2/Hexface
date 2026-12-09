//! Module: hex_toolkit.tests.verify_desktop_settings
//! Purpose: Verify settings-provider exclusion and typed live Xfconf channel behavior.
//! Created: 2026-12-06
//! Architecture: Each scenario owns a private D-Bus daemon and temporary XDG roots. Real
//! xfconfd verifies interoperability; an independent service injects lock, malformed-value,
//! stale-event and owner-loss cases. No host bus or desktop configuration is accessed.

use hex_toolkit::desktop_bus::{BusMessageKind, BusValue, DesktopBusConnection};
use hex_toolkit::desktop_settings::{
    DesktopSettingsOwnership, DesktopSettingsProvider as Provider,
    DesktopSettingsResponsibility as Role, SETTINGS_POLICY_NAME, XFSETTINGS_NAME,
};
use hex_toolkit::xfconf::{
    XFCONF_PATH, XFCONF_SERVICE, XfconfChannel, XfconfError, XfconfValue as V,
};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(5);
const STEP: Duration = Duration::from_millis(5);
const DO_NOT_QUEUE: u32 = 4;
const OWNER: u32 = 1;
const CHANNEL: &str = "hextk-f03";
static NEXT_DIRECTORY: AtomicUsize = AtomicUsize::new(0);

struct PrivateBus {
    directory: PathBuf,
    address: String,
    child: Child,
}

impl PrivateBus {
    fn new(activation: bool) -> Self {
        let directory = std::env::temp_dir().join(format!(
            "hextk-settings-{}-{}",
            std::process::id(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        let runtime = directory.join("runtime");
        std::fs::create_dir(&runtime).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let defaults = directory.join("system/xfce4/xfconf/xfce-perchannel-xml");
        std::fs::create_dir_all(&defaults).unwrap();
        std::fs::write(defaults.join(format!("{CHANNEL}.xml")), r#"<?xml version="1.0"?><channel name="hextk-f03" version="1.0"><property name="system-default" type="int" value="73"/></channel>"#).unwrap();
        let config = directory.join("bus.conf");
        let services = if activation {
            "<standard_session_servicedirs/>"
        } else {
            ""
        };
        std::fs::write(&config, format!(r#"<busconfig><type>session</type><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth><apparmor mode="disabled"/>{services}<policy context="default"><allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/></policy></busconfig>"#, directory.display())).unwrap();
        let mut child = Command::new("dbus-daemon")
            .arg("--nofork")
            .arg("--print-address=1")
            .arg(format!("--config-file={}", config.display()))
            .env("XDG_CONFIG_HOME", directory.join("config"))
            .env("XDG_CONFIG_DIRS", directory.join("system"))
            .env("XDG_CACHE_HOME", directory.join("cache"))
            .env("XDG_DATA_HOME", directory.join("data"))
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("GIO_USE_VFS", "local")
            .env("NO_AT_BRIDGE", "1")
            .env(
                "DBUS_SYSTEM_BUS_ADDRESS",
                "unix:path=/nonexistent-hextk-test-system-bus",
            )
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        assert!(!address.trim().is_empty(), "private bus failed to start");
        Self {
            directory,
            address: address.trim().into(),
            child,
        }
    }

    fn connection(&self) -> DesktopBusConnection {
        DesktopBusConnection::connect_address(&self.address).unwrap()
    }

    fn channel(&self) -> XfconfChannel {
        XfconfChannel::connect(self.connection(), CHANNEL).unwrap()
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

#[test]
fn settings_leases_refuse_duplicates_and_require_retained_daemon_exit_before_handoff() {
    let bus = PrivateBus::new(false);
    let mut retained = bus.connection();
    assert_eq!(
        retained
            .request_name(XFSETTINGS_NAME, DO_NOT_QUEUE)
            .unwrap(),
        OWNER
    );
    let retained_owner = retained.unique_name().to_owned();
    let mut lease =
        DesktopSettingsOwnership::acquire(bus.connection(), Provider::RetainedXfsettingsd).unwrap();
    assert_eq!(lease.provider(Role::ExactScale), Provider::Native);
    assert_eq!(lease.provider(Role::WorkspacePolicy), Provider::Native);
    for role in [
        Role::XsettingsAndResources,
        Role::OutputConfiguration,
        Role::InputSettings,
    ] {
        assert_eq!(lease.provider(role), Provider::RetainedXfsettingsd);
    }
    assert!(DesktopSettingsOwnership::acquire(bus.connection(), Provider::Native).is_err());
    assert!(lease.handoff(Provider::Native).is_err());
    assert_eq!(
        lease.retained_owner().unwrap(),
        Some(retained_owner.clone())
    );
    assert_eq!(
        retained.get_name_owner(XFSETTINGS_NAME).unwrap(),
        retained_owner
    );
    lease.check().unwrap();
    drop(retained);
    lease.handoff(Provider::Native).unwrap();
    for role in [
        Role::XsettingsAndResources,
        Role::OutputConfiguration,
        Role::InputSettings,
    ] {
        assert_eq!(lease.provider(role), Provider::Native);
    }
    let mut duplicate = bus.connection();
    assert_ne!(
        duplicate
            .request_name(XFSETTINGS_NAME, DO_NOT_QUEUE)
            .unwrap(),
        OWNER
    );
    assert_eq!(lease.retained_owner().unwrap(), None);
    lease.handoff(Provider::RetainedXfsettingsd).unwrap();
    assert_eq!(
        duplicate
            .request_name(XFSETTINGS_NAME, DO_NOT_QUEUE)
            .unwrap(),
        OWNER
    );
    drop(lease);
    let mut replacement =
        DesktopSettingsOwnership::acquire(bus.connection(), Provider::RetainedXfsettingsd).unwrap();
    replacement.check().unwrap();
    assert!(
        duplicate
            .get_name_owner(SETTINGS_POLICY_NAME)
            .unwrap()
            .starts_with(':')
    );
}

#[test]
fn real_xfconf_round_trips_values_propagates_changes_and_restores_defaults() {
    let bus = PrivateBus::new(true);
    let mut writer = bus.channel();
    let mut observer = bus.channel();
    assert_eq!(observer.get("/absent").unwrap(), None);
    let bound = observer.bind("/size", V::I32(36)).unwrap();
    assert!(bound.used_default);
    assert_eq!(bound.value, V::I32(36));
    assert_eq!(
        writer.get("/size").unwrap(),
        None,
        "binding must not write its fallback"
    );
    writer
        .set("/unknown", V::String("preserve me".into()))
        .unwrap();
    let values = [
        V::Byte(210),
        V::Bool(true),
        V::I32(-17),
        V::U32(4_000_000_000),
        V::I64(i64::MIN + 1),
        V::U64(u64::MAX - 1),
        V::Double(1.25),
        V::String("quoted ' Unicode λ".into()),
        V::Array(vec![
            V::String("launcher.desktop".into()),
            V::I32(42),
            V::Bool(false),
        ]),
    ];
    for (index, value) in values.into_iter().enumerate() {
        let property = format!("/values/item{index}");
        writer.set(&property, value.clone()).unwrap();
        assert_eq!(observer.get(&property).unwrap(), Some(value));
    }
    writer.set("/size", V::I32(48)).unwrap();
    let end = Instant::now() + TIMEOUT;
    loop {
        let change = observer.poll(STEP).unwrap();
        if change
            .as_ref()
            .is_some_and(|change| change.property == "/size")
        {
            assert_eq!(change.unwrap().value, Some(V::I32(48)));
            break;
        }
        assert!(Instant::now() < end, "live change not delivered");
    }
    writer.reset("/size", false).unwrap();
    let end = Instant::now() + TIMEOUT;
    loop {
        if let Some(change) = observer.poll(STEP).unwrap() {
            if change.property == "/size" && change.removed {
                assert_eq!(change.value, None);
                break;
            }
        }
        assert!(Instant::now() < end, "removal not delivered");
    }
    assert_eq!(
        observer.resolved("/size").unwrap().unwrap().value,
        V::I32(36)
    );
    assert!(observer.resolved("/size").unwrap().unwrap().used_default);
    assert_eq!(writer.get("/system-default").unwrap(), Some(V::I32(73)));
    writer.set("/system-default", V::I32(99)).unwrap();
    writer.reset("/system-default", false).unwrap();
    assert_eq!(observer.get("/system-default").unwrap(), Some(V::I32(73)));
    writer.reset("/values", true).unwrap();
    assert_eq!(observer.get("/values/item0").unwrap(), None);
    assert_eq!(
        writer.get("/unknown").unwrap(),
        Some(V::String("preserve me".into()))
    );
    observer.refresh().unwrap();
    assert_eq!(
        observer.cached("/unknown"),
        Some(&V::String("preserve me".into()))
    );
    assert!(writer.reset("/", false).is_err());
    assert!(writer.set("/bad//path", V::I32(1)).is_err());
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn retained_settings_duplicates_and_native_takeover_leave_xsettings_unchanged() {
    use hex_toolkit::x11::{X11Connection, X11Display};
    let bus = PrivateBus::new(true);
    let mut server = Process(
        Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                "640x480x24",
                "-nolisten",
                "tcp",
                "-noreset",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut number = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut number)
        .unwrap();
    assert!(!number.trim().is_empty(), "private Xvfb failed to start");
    let display = format!(":{}", number.trim());
    let command = || {
        let mut command = Command::new("xfsettingsd");
        command
            .arg("--disable-wm-check")
            .env("DISPLAY", &display)
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .env("GDK_BACKEND", "x11")
            .env("XDG_SESSION_TYPE", "x11")
            .env("GIO_USE_VFS", "local")
            .env("NO_AT_BRIDGE", "1")
            .env("GTK_MODULES", "")
            .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
            .env(
                "DBUS_SYSTEM_BUS_ADDRESS",
                "unix:path=/nonexistent-hextk-test-system-bus",
            )
            .env("XDG_CONFIG_HOME", bus.directory.join("config"))
            .env("XDG_CONFIG_DIRS", bus.directory.join("system"))
            .env("XDG_CACHE_HOME", bus.directory.join("cache"))
            .env("XDG_DATA_HOME", bus.directory.join("data"))
            .env("XDG_RUNTIME_DIR", bus.directory.join("runtime"))
            .env("XFSETTINGSD_NO_CLIPBOARD", "1");
        command
    };
    let mut lease =
        DesktopSettingsOwnership::acquire(bus.connection(), Provider::RetainedXfsettingsd).unwrap();
    let mut daemon = Process(command().spawn().unwrap());
    let mut native =
        X11Connection::connect(X11Display::parse(&display).unwrap(), None, TIMEOUT).unwrap();
    let deadline = Instant::now() + TIMEOUT;
    let initial = loop {
        let snapshot = native.desktop_settings(0);
        if snapshot.manager.is_some() && snapshot.stable_owner && snapshot.error.is_none() {
            break snapshot;
        }
        assert!(daemon.0.try_wait().unwrap().is_none());
        assert!(
            Instant::now() < deadline,
            "private settings daemon not ready"
        );
        std::thread::sleep(STEP);
    };
    let owner = lease.retained_owner().unwrap().unwrap();
    let mut duplicate = Process(command().spawn().unwrap());
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(status) = duplicate.0.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "duplicate settings daemon did not exit"
        );
        std::thread::sleep(STEP);
    }
    assert!(lease.handoff(Provider::Native).is_err());
    assert_eq!(lease.retained_owner().unwrap(), Some(owner));
    let after = native.desktop_settings(0);
    assert_eq!(after.manager, initial.manager);
    assert_eq!(after.bytes, initial.bytes);
    assert!(after.stable_owner && after.error.is_none());
}

#[derive(Default)]
struct Model {
    values: BTreeMap<String, BusValue>,
    locked: BTreeSet<String>,
    mutations: usize,
}

struct Service {
    state: Arc<Mutex<Model>>,
    stop: Arc<AtomicBool>,
    signals: mpsc::Sender<(String, Vec<BusValue>)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Service {
    fn new(bus: &PrivateBus) -> Self {
        let mut connection = bus.connection();
        assert_eq!(
            connection
                .request_name(XFCONF_SERVICE, DO_NOT_QUEUE)
                .unwrap(),
            OWNER
        );
        let state = Arc::new(Mutex::new(Model::default()));
        let model = state.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (signals, inbox) = mpsc::channel::<(String, Vec<BusValue>)>();
        let thread = std::thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                while let Ok((member, body)) = inbox.try_recv() {
                    connection
                        .signal(XFCONF_PATH, XFCONF_SERVICE, &member, body)
                        .unwrap();
                }
                let Some(request) = connection.receive(STEP).unwrap() else {
                    continue;
                };
                if request.kind != BusMessageKind::MethodCall {
                    continue;
                }
                let mut state = model.lock().unwrap();
                let property = match request.body.get(1) {
                    Some(BusValue::String(p)) => p.clone(),
                    _ => panic!("invalid request"),
                };
                let member = request.member.as_deref().unwrap();
                let reply = match member {
                    "IsPropertyLocked" => vec![BusValue::Bool(state.locked.contains(&property))],
                    "GetProperty" => {
                        let Some(value) = state.values.get(&property).cloned() else {
                            connection
                                .reply_error(
                                    &request,
                                    "org.xfce.Xfconf.Error.PropertyNotFound",
                                    vec![],
                                )
                                .unwrap();
                            continue;
                        };
                        vec![BusValue::Variant(Box::new(value))]
                    }
                    "GetAllProperties" => vec![BusValue::Array {
                        element_signature: "{sv}".into(),
                        values: state
                            .values
                            .iter()
                            .map(|(key, value)| {
                                BusValue::DictEntry(
                                    Box::new(BusValue::String(key.clone())),
                                    Box::new(BusValue::Variant(Box::new(value.clone()))),
                                )
                            })
                            .collect(),
                    }],
                    "SetProperty" => {
                        state.mutations += 1;
                        let BusValue::Variant(value) = request.body[2].clone() else {
                            panic!("typed set");
                        };
                        state.values.insert(property, *value);
                        vec![]
                    }
                    "ResetProperty" => {
                        state.mutations += 1;
                        state.values.remove(&property);
                        vec![]
                    }
                    _ => panic!("unexpected {member}"),
                };
                connection.reply(&request, reply).unwrap();
            }
        });
        Self {
            state,
            stop,
            signals,
            thread: Some(thread),
        }
    }

    fn change(&self, property: &str, value: BusValue) {
        self.signals
            .send((
                "PropertyChanged".into(),
                vec![
                    BusValue::String(CHANNEL.into()),
                    BusValue::String(property.into()),
                    BusValue::Variant(Box::new(value)),
                ],
            ))
            .unwrap();
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.thread.take().unwrap().join().unwrap();
    }
}

#[test]
fn locked_malformed_and_stale_updates_preserve_last_valid_values() {
    let bus = PrivateBus::new(false);
    let service = Service::new(&bus);
    {
        let mut model = service.state.lock().unwrap();
        model.values.insert("/size".into(), BusValue::I32(36));
        model
            .values
            .insert("/unknown".into(), BusValue::String("untouched".into()));
        model.locked.insert("/size".into());
    }
    let mut client = bus.channel();
    client.bind("/size", V::I32(12)).unwrap();
    let mut unrelated = bus.connection();
    unrelated
        .signal(
            XFCONF_PATH,
            XFCONF_SERVICE,
            "PropertyChanged",
            vec![
                BusValue::String(CHANNEL.into()),
                BusValue::String("/size".into()),
                BusValue::Variant(Box::new(BusValue::I32(999))),
            ],
        )
        .unwrap();
    assert!(
        client.poll(STEP).unwrap().is_none(),
        "foreign senders cannot inject updates"
    );
    assert!(matches!(
        client.set("/size", V::I32(48)),
        Err(XfconfError::Locked(_))
    ));
    assert!(matches!(
        client.reset("/size", false),
        Err(XfconfError::Locked(_))
    ));
    assert_eq!(service.state.lock().unwrap().mutations, 0);
    service.change("/size", BusValue::String("wrong type".into()));
    assert!(matches!(
        client.poll(TIMEOUT),
        Err(XfconfError::TypeMismatch(_))
    ));
    assert_eq!(client.cached("/size"), Some(&V::I32(36)));
    service
        .state
        .lock()
        .unwrap()
        .values
        .insert("/size".into(), BusValue::String("bad server read".into()));
    assert!(matches!(
        client.refresh(),
        Err(XfconfError::TypeMismatch(_))
    ));
    assert_eq!(client.cached("/size"), Some(&V::I32(36)));
    service
        .state
        .lock()
        .unwrap()
        .values
        .insert("/size".into(), BusValue::I32(90));
    assert_eq!(client.get("/size").unwrap(), Some(V::I32(90)));
    service.change("/size", BusValue::I32(36));
    assert_eq!(
        client.poll(TIMEOUT).unwrap().unwrap().value,
        Some(V::I32(90)),
        "queued old signals must re-read authoritative state"
    );
    assert_eq!(client.cached("/size"), Some(&V::I32(90)));
    drop(service);
    let replacement = Service::new(&bus);
    assert!(matches!(
        client.get("/size"),
        Err(XfconfError::OwnerChanged)
    ));
    assert_eq!(client.cached("/size"), Some(&V::I32(90)));
    drop(replacement);
}

#[test]
fn typed_value_validation_rejects_unsupported_nonfinite_and_unbounded_payloads() {
    assert!(V::Double(f64::NAN).to_bus().is_err());
    assert!(V::String("embedded\0NUL".into()).to_bus().is_err());
    assert!(
        V::String("x".repeat(hex_toolkit::xfconf::MAX_XFCONF_VALUE_BYTES))
            .to_bus()
            .is_err()
    );
    assert!(V::try_from(BusValue::ObjectPath("/not/a/setting".into())).is_err());
    let value = V::Array(vec![
        V::I16(-2),
        V::U16(7),
        V::Array(vec![V::String("nested".into())]),
    ]);
    assert_eq!(V::try_from(value.to_bus().unwrap()).unwrap(), value);
}

#[test]
fn appearance_bridge_preflights_locks_and_preserves_unselected_properties() {
    use hex_toolkit::desktop_scale_bridge::{DesktopScaleBridgeProfile, XfceScaleBridge};
    let bus = PrivateBus::new(false);
    let service = Service::new(&bus);
    {
        let mut state = service.state.lock().unwrap();
        state
            .values
            .insert("/Gtk/CursorThemeSize".into(), BusValue::I32(12));
        state.values.insert("/Xft/DPI".into(), BusValue::I32(72));
        state
            .values
            .insert("/unknown".into(), BusValue::String("retained".into()));
        state.locked.insert("/Xft/DPI".into());
    }
    let profile = DesktopScaleBridgeProfile {
        enabled: true,
        ..Default::default()
    };
    let plan = profile.appearance_plan(1).unwrap();
    let mut bridge = XfceScaleBridge::connect(bus.connection()).unwrap();
    assert!(bridge.publish(&plan).is_err());
    assert_eq!(
        service.state.lock().unwrap().mutations,
        0,
        "preflight must precede the first setter"
    );
    service.state.lock().unwrap().locked.clear();
    assert_eq!(bridge.publish(&plan).unwrap(), 2);
    assert_eq!(bridge.publish(&plan).unwrap(), 0);
    assert_eq!(
        service.state.lock().unwrap().values["/unknown"],
        BusValue::String("retained".into())
    );
}
