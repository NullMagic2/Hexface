//! Module: hexface.tests.session_manager_native
//! Purpose: Observe real manager authority, admission, typed replies and ordered bus events.
//! Created: 2026-12-08
//! Architecture: Each fixture owns a private Xvfb, D-Bus daemon and independent Xfconf endpoint.
//! CLI and SDK clients never use the host display, session bus, settings or system services.
#[path = "support/system_fixture.rs"]
mod system_fixture;
use hexface::desktop_bus::{
    BUS_NO_REPLY_EXPECTED, BusMessage, BusMessageKind, BusValue as B, DesktopBusConnection,
};
use hexface::session_manager::*;
use hexface::xfconf::{XFCONF_PATH, XFCONF_SERVICE, XfconfValue as V};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
const WAIT: Duration = Duration::from_secs(5);
const STEP: Duration = Duration::from_millis(10);
const PROGRAM: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Default)]
struct BackendState {
    values: BTreeMap<String, V>,
    locked: BTreeSet<String>,
    denied: bool,
    malformed_lock: bool,
    change_during_read: bool,
    change_startup_during_read: bool,
    reads: usize,
    writes: usize,
    allow_writes: bool,
    channels: BTreeMap<String, BTreeMap<String, V>>,
}

struct Backend {
    state: Arc<Mutex<BackendState>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Backend {
    fn new(address: &str) -> Self {
        let mut bus = DesktopBusConnection::connect_address(address).unwrap();
        assert_eq!(bus.request_name(XFCONF_SERVICE, 4).unwrap(), 1);
        let state = Arc::new(Mutex::new(BackendState::default()));
        let shared = state.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                let message = match bus.receive(STEP) {
                    Ok(Some(m)) => m,
                    Ok(None) => continue,
                    Err(_) => break,
                };
                if message.kind != BusMessageKind::MethodCall {
                    continue;
                }
                let mut state = shared.lock().unwrap();
                let result = if state.denied {
                    bus.reply_error(&message, "org.freedesktop.DBus.Error.AccessDenied", vec![])
                } else if message.path.as_deref() != Some(XFCONF_PATH)
                    || message.interface.as_deref() != Some(XFCONF_SERVICE)
                {
                    bus.reply_error(&message, "org.freedesktop.DBus.Error.UnknownMethod", vec![])
                } else {
                    match message.member.as_deref() {
                        Some("GetAllProperties") => {
                            state.reads += 1;
                            if state.change_during_read && state.reads % 2 == 0 {
                                let revision = state.reads;
                                state.values.insert(
                                    "/general/SessionName".into(),
                                    V::String(format!("changed{revision}")),
                                );
                            }
                            if state.change_startup_during_read {
                                let revision = state.reads as i32;
                                state.values.insert(
                                    "/sessions/Fixture/Client0_Priority".into(),
                                    V::I32(revision),
                                );
                            }
                            let [B::String(channel), B::String(_)] = message.body.as_slice() else {
                                panic!("bad query")
                            };
                            let selected = state.channels.get(channel).unwrap_or(&state.values);
                            let values = selected
                                .iter()
                                .map(|(key, value)| {
                                    B::DictEntry(
                                        Box::new(B::String(key.clone())),
                                        Box::new(B::Variant(Box::new(value.to_bus().unwrap()))),
                                    )
                                })
                                .collect();
                            bus.reply(
                                &message,
                                vec![B::Array {
                                    element_signature: "{sv}".into(),
                                    values,
                                }],
                            )
                        }
                        Some("IsPropertyLocked") => {
                            let [B::String(_), B::String(property)] = message.body.as_slice()
                            else {
                                panic!("wrong lock query")
                            };
                            let value = if state.malformed_lock {
                                B::String("yes".into())
                            } else {
                                B::Bool(state.locked.contains(property))
                            };
                            bus.reply(&message, vec![value])
                        }
                        Some("GetProperty") => {
                            let [B::String(channel), B::String(property)] = message.body.as_slice()
                            else {
                                panic!("bad property query")
                            };
                            match state
                                .channels
                                .get(channel)
                                .unwrap_or(&state.values)
                                .get(property)
                            {
                                Some(value) => bus.reply(
                                    &message,
                                    vec![B::Variant(Box::new(value.to_bus().unwrap()))],
                                ),
                                None => bus.reply_error(
                                    &message,
                                    "org.xfce.Xfconf.Error.PropertyNotFound",
                                    vec![],
                                ),
                            }
                        }
                        Some("SetProperty" | "ResetProperty") if state.allow_writes => {
                            state.writes += 1;
                            let [B::String(channel), B::String(property), value] =
                                message.body.as_slice()
                            else {
                                panic!("bad property write")
                            };
                            if state.locked.contains(property) {
                                bus.reply_error(
                                    &message,
                                    "org.freedesktop.DBus.Error.AccessDenied",
                                    vec![],
                                )
                            } else {
                                let selected = if state.channels.contains_key(channel) {
                                    state.channels.get_mut(channel).unwrap()
                                } else {
                                    &mut state.values
                                };
                                if message.member.as_deref() == Some("SetProperty") {
                                    let B::Variant(value) = value else {
                                        panic!("bad property variant")
                                    };
                                    selected.insert(
                                        property.clone(),
                                        V::try_from(*value.clone()).unwrap(),
                                    );
                                } else {
                                    assert_eq!(value, &B::Bool(false));
                                    selected.remove(property);
                                }
                                bus.reply(&message, vec![])
                            }
                        }
                        Some("SetProperty" | "ResetProperty") => {
                            state.writes += 1;
                            bus.reply_error(
                                &message,
                                "org.freedesktop.DBus.Error.AccessDenied",
                                vec![],
                            )
                        }
                        _ => bus.reply_error(
                            &message,
                            "org.freedesktop.DBus.Error.UnknownMethod",
                            vec![],
                        ),
                    }
                };
                if result.is_err() {
                    break;
                }
            }
        });
        Self {
            state,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}

struct Fixture {
    directory: PathBuf,
    address: String,
    display: String,
    backend: Option<Backend>,
    bus: Process,
    server: Process,
}

impl Fixture {
    fn new() -> Self {
        Self::with_screens(false)
    }
    fn with_screens(dual: bool) -> Self {
        let directory = std::env::temp_dir().join(format!(
            "hexface-sm-native-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        for name in ["config", "cache", "runtime", "data", "policy", "activation"] {
            std::fs::create_dir(directory.join(name)).unwrap();
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            directory.join("runtime"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let config = directory.join("bus.conf");
        std::fs::write(&config,format!(r#"<busconfig><type>session</type><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth><apparmor mode="disabled"/><servicedir>{}</servicedir><policy context="default"><allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/></policy></busconfig>"#,directory.join("runtime").display(),directory.join("activation").display())).unwrap();
        let mut bus = Process(
            Command::new("dbus-daemon")
                .args(["--nofork", "--print-address=1"])
                .arg(format!("--config-file={}", config.display()))
                .env_clear()
                .env("HOME", &directory)
                .env("PATH", "/usr/bin:/bin")
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let mut address = String::new();
        BufReader::new(bus.0.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        assert!(!address.trim().is_empty());
        let mut command = Command::new("Xvfb");
        command.args([
            "-displayfd",
            "1",
            "-screen",
            "0",
            "640x480x24",
            "-nolisten",
            "tcp",
            "-ac",
            "-noreset",
        ]);
        if dual {
            command.args(["-screen", "1", "800x600x24"]);
        }
        let mut server = Process(
            command
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let mut display = String::new();
        BufReader::new(server.0.stdout.take().unwrap())
            .read_line(&mut display)
            .unwrap();
        assert!(!display.trim().is_empty());
        let address = address.trim().to_owned();
        let backend = Some(Backend::new(&address));
        Self {
            directory,
            address,
            display: format!(":{}", display.trim()),
            backend,
            bus,
            server,
        }
    }
    fn connection(&self) -> DesktopBusConnection {
        DesktopBusConnection::connect_address(&self.address).unwrap()
    }
    fn config(&self) -> PathBuf {
        self.directory.join("scales.session-manager.json")
    }
    fn admission(&self) -> SessionAdmission {
        SessionAdmission::load_with_kiosk(
            &self.config(),
            &self.display,
            &self.address,
            KioskSource::new(
                self.directory.join("policy"),
                PolicyIdentity {
                    user: "fixture".into(),
                    groups: BTreeSet::from(["staff".into()]),
                },
            ),
        )
        .unwrap()
    }
    fn service(&self) -> ManagerService {
        ManagerService::acquire(self.admission(), self.connection(), None).unwrap()
    }
    fn state(&self) -> Arc<Mutex<BackendState>> {
        self.backend.as_ref().unwrap().state.clone()
    }
    fn command(&self) -> Command {
        let mut command = Command::new(PROGRAM);
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.directory)
            .env("XDG_CONFIG_HOME", self.directory.join("config"))
            .env("XDG_DATA_HOME", self.directory.join("data"))
            .env("XDG_CACHE_HOME", self.directory.join("cache"))
            .env("XDG_RUNTIME_DIR", self.directory.join("runtime"))
            .env("XAUTHORITY", self.directory.join("no-authority"))
            .env("DISPLAY", &self.display)
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            .env("DBUS_SYSTEM_BUS_ADDRESS", &self.address);
        command
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.backend.take();
        let _ = self.server.0.kill();
        let _ = self.server.0.wait();
        let _ = self.bus.0.kill();
        let _ = self.bus.0.wait();
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

enum Control {
    LogoutChoice(LogoutChoice, mpsc::Sender<bool>),
    Finalize(mpsc::Sender<bool>),
    Transition(ManagerState, mpsc::Sender<bool>),
    Register(String, mpsc::Sender<bool>),
    Remove(String, mpsc::Sender<bool>),
    Retire(mpsc::Sender<bool>),
    CancelSave(u64, mpsc::Sender<bool>),
    BeginSave(SaveParameters, mpsc::Sender<Option<u64>>),
    CommitEnd(u64, mpsc::Sender<bool>),
    CheckpointResult(mpsc::Sender<Option<CheckpointResult>>),
    ResolveEndDialog(u64, bool, bool, mpsc::Sender<bool>),
    Resign(String, mpsc::Sender<bool>),
}
struct Running {
    controls: mpsc::Sender<Control>,
    stop: Arc<AtomicBool>,
    lost: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Running {
    fn new(mut service: ManagerService) -> Self {
        let (controls, receive) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let lost = Arc::new(AtomicBool::new(false));
        let losing = lost.clone();
        let thread = std::thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                while let Ok(command) = receive.try_recv() {
                    match command {
                        Control::LogoutChoice(choice, reply) => {
                            let _ = reply.send(service.resolve_logout_choice(choice).is_ok());
                        }
                        Control::Finalize(reply) => {
                            let _ = reply.send(service.finalize_end_session().is_ok());
                        }
                        Control::Transition(state, reply) => {
                            let _ = reply.send(service.transition(state).is_ok());
                        }
                        Control::Register(path, reply) => {
                            let _ = reply.send(service.client_registered(&path).is_ok());
                        }
                        Control::Remove(path, reply) => {
                            let _ = reply.send(service.client_disconnected(&path).is_ok());
                        }
                        Control::BeginSave(parameters, reply) => {
                            let _ =
                                reply.send(service.begin_client_save(None, parameters, true).ok());
                        }
                        Control::CheckpointResult(reply) => {
                            let _ = reply.send(service.last_checkpoint().cloned());
                        }
                        Control::Resign(path, reply) => {
                            let _ = reply.send(service.resign_retained_client(&path).is_ok());
                        }
                        Control::ResolveEndDialog(id, confirmed, save, reply) => {
                            let _ =
                                reply.send(service.resolve_end_dialog(id, confirmed, save).is_ok());
                        }
                        Control::CommitEnd(generation, reply) => {
                            let _ =
                                reply.send(service.commit_client_end_session(generation).is_ok());
                        }
                        Control::CancelSave(generation, reply) => {
                            let _ = reply.send(service.cancel_client_save(generation).is_ok());
                        }
                        Control::Retire(reply) => {
                            service.retire();
                            let _ = reply.send(true);
                            return;
                        }
                    }
                }
                if service.poll().is_err() {
                    losing.store(true, Ordering::Relaxed);
                    return;
                }
            }
        });
        Self {
            controls,
            stop,
            lost,
            thread: Some(thread),
        }
    }
    fn logout_choice(&self, choice: LogoutChoice) -> bool {
        let (tx, rx) = mpsc::channel();
        self.controls
            .send(Control::LogoutChoice(choice, tx))
            .unwrap();
        rx.recv_timeout(WAIT).unwrap()
    }
    fn finalize(&self) -> bool {
        let (tx, rx) = mpsc::channel();
        self.controls.send(Control::Finalize(tx)).unwrap();
        rx.recv_timeout(WAIT).unwrap()
    }
    fn begin_save(&self, shutdown: bool) -> Option<u64> {
        let (tx, rx) = mpsc::channel();
        self.controls
            .send(Control::BeginSave(
                SaveParameters {
                    save_type: 2,
                    shutdown,
                    interaction: 0,
                    fast: false,
                },
                tx,
            ))
            .unwrap();
        rx.recv_timeout(WAIT).unwrap()
    }
    fn checkpoint_result(&self) -> Option<CheckpointResult> {
        let (tx, rx) = mpsc::channel();
        self.controls.send(Control::CheckpointResult(tx)).unwrap();
        rx.recv_timeout(WAIT).unwrap()
    }
    fn resign(&self, path: &str) -> bool {
        let (tx, rx) = mpsc::channel();
        self.controls
            .send(Control::Resign(path.into(), tx))
            .unwrap();
        rx.recv_timeout(WAIT).unwrap()
    }
    fn resolve_end_dialog(&self, id: u64, confirmed: bool, save: bool) -> bool {
        let (tx, rx) = mpsc::channel();
        self.controls
            .send(Control::ResolveEndDialog(id, confirmed, save, tx))
            .unwrap();
        rx.recv_timeout(WAIT).unwrap()
    }
    fn commit_end(&self, generation: u64) -> bool {
        let (tx, rx) = mpsc::channel();
        self.controls
            .send(Control::CommitEnd(generation, tx))
            .unwrap();
        rx.recv_timeout(WAIT).unwrap()
    }
    fn cancel_save(&self, generation: u64) -> bool {
        let (tx, rx) = mpsc::channel();
        self.controls
            .send(Control::CancelSave(generation, tx))
            .unwrap();
        rx.recv_timeout(WAIT).unwrap()
    }
    fn transition(&self, state: ManagerState) -> bool {
        let (tx, rx) = mpsc::channel();
        self.controls.send(Control::Transition(state, tx)).unwrap();
        rx.recv_timeout(WAIT).unwrap()
    }
    fn register(&self, path: &str) -> bool {
        let (tx, rx) = mpsc::channel();
        self.controls
            .send(Control::Register(path.into(), tx))
            .unwrap();
        rx.recv_timeout(WAIT).unwrap()
    }
    fn remove(&self, path: &str) -> bool {
        let (tx, rx) = mpsc::channel();
        self.controls
            .send(Control::Remove(path.into(), tx))
            .unwrap();
        rx.recv_timeout(WAIT).unwrap()
    }
    fn retire(&self) {
        let (tx, rx) = mpsc::channel();
        self.controls.send(Control::Retire(tx)).unwrap();
        assert!(rx.recv_timeout(WAIT).unwrap());
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}

fn call(bus: &mut DesktopBusConnection, interface: &str, member: &str, body: Vec<B>) -> BusMessage {
    bus.call_timeout(SERVICE, PATH, interface, member, body, WAIT)
        .unwrap()
}
fn state(bus: &mut DesktopBusConnection) -> u32 {
    let reply = call(bus, INTERFACE, "GetState", vec![]);
    assert_eq!(reply.kind, BusMessageKind::MethodReturn);
    let [B::U32(state)] = reply.body.as_slice() else {
        panic!("{reply:?}")
    };
    *state
}
fn status(bus: &mut DesktopBusConnection) -> Value {
    let reply = call(bus, NATIVE_INTERFACE, "GetStatus", vec![]);
    let [B::String(value)] = reply.body.as_slice() else {
        panic!("{reply:?}")
    };
    serde_json::from_str(value).unwrap()
}
fn error(reply: BusMessage, name: &str) {
    assert_eq!(reply.kind, BusMessageKind::Error, "{reply:?}");
    assert_eq!(reply.error_name.as_deref(), Some(name));
}
fn absent(bus: &mut DesktopBusConnection) {
    assert!(bus.get_name_owner(SERVICE).is_err());
}

#[test]
fn admission_observes_locked_preferences_and_rejects_malformed_denied_or_changing_settings_before_authority()
 {
    let mut f = Fixture::new();
    let shared = f.state();
    {
        let mut s = shared.lock().unwrap();
        s.values
            .insert("/general/SessionName".into(), V::String("Work".into()));
        s.values.insert("/general/SaveOnExit".into(), V::Bool(true));
        s.locked.insert("/general/SaveOnExit".into());
    }
    let admitted = f.admission();
    assert_eq!(admitted.settings().session_name, "Work");
    assert!(admitted.settings().locked.contains("/general/SaveOnExit"));
    assert!(admitted.settings().booleans["/general/SaveOnExit"]);
    assert_eq!(shared.lock().unwrap().writes, 0);
    assert!(!f.config().exists());
    absent(&mut f.connection());
    shared
        .lock()
        .unwrap()
        .values
        .insert("/general/SaveOnExit".into(), V::String("true".into()));
    assert!(SessionAdmission::load(&f.config(), &f.display, &f.address).is_err());
    {
        let mut s = shared.lock().unwrap();
        s.values.remove("/general/SaveOnExit");
        s.denied = true;
    }
    assert!(SessionAdmission::load(&f.config(), &f.display, &f.address).is_err());
    {
        let mut s = shared.lock().unwrap();
        s.denied = false;
        s.malformed_lock = true;
    }
    assert!(SessionAdmission::load(&f.config(), &f.display, &f.address).is_err());
    {
        let mut s = shared.lock().unwrap();
        s.malformed_lock = false;
        s.change_during_read = true;
        s.reads = 0;
    }
    assert!(SessionAdmission::load(&f.config(), &f.display, &f.address).is_err());
    absent(&mut f.connection());
    f.backend.take();
    assert!(SessionAdmission::load(&f.config(), &f.display, &f.address).is_err());
    absent(&mut f.connection());
}

#[test]
fn exclusive_nonqueued_nonreplaceable_owner_retires_without_releasing_a_successor() {
    let f = Fixture::new();
    let old = Running::new(f.service());
    let mut observer = f.connection();
    let original = observer.get_name_owner(SERVICE).unwrap();
    assert!(ManagerService::acquire(f.admission(), f.connection(), None).is_err());
    assert_eq!(observer.get_name_owner(SERVICE).unwrap(), original);
    let mut replacement = f.connection();
    assert_eq!(
        replacement.request_name(SERVICE, 6).unwrap(),
        3,
        "not replaceable or queued"
    );
    old.retire();
    let deadline = Instant::now() + WAIT;
    while observer.get_name_owner(SERVICE).is_ok() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(STEP);
    }
    let next = Running::new(f.service());
    let successor = observer.get_name_owner(SERVICE).unwrap();
    assert_ne!(original, successor);
    drop(old);
    assert_eq!(observer.get_name_owner(SERVICE).unwrap(), successor);
    assert_eq!(state(&mut observer), 0);
    drop(next);
    absent(&mut observer);
}

#[test]
fn stale_unverified_and_nonunicode_inherited_manager_values_never_take_over() {
    use std::os::unix::ffi::OsStringExt;
    let f = Fixture::new();
    for inherited in [
        format!("unix/localhost:{}/missing-ice", f.directory.display()),
        "local/host:@/tmp/.ICE-unix/0".into(),
        "tcp/remote:1234".into(),
    ] {
        assert!(ManagerService::acquire(f.admission(), f.connection(), Some(&inherited)).is_err());
        absent(&mut f.connection());
    }
    let output = f
        .command()
        .args(["--session-manager", "--duration", "0"])
        .env("SESSION_MANAGER", std::ffi::OsString::from_vec(vec![0xff]))
        .output()
        .unwrap();
    assert!(!output.status.success());
    absent(&mut f.connection());
    let _live = Running::new(f.service());
    let owner = f.connection().get_name_owner(SERVICE).unwrap();
    assert!(ManagerService::acquire(f.admission(), f.connection(), Some("stale")).is_err());
    assert_eq!(f.connection().get_name_owner(SERVICE).unwrap(), owner);
}

#[test]
fn independent_clients_observe_exact_queries_signature_errors_unavailable_actions_and_no_reply_calls()
 {
    let f = Fixture::new();
    let _manager = Running::new(f.service());
    let mut bus = f.connection();
    let info = call(&mut bus, INTERFACE, "GetInfo", vec![]);
    assert_eq!(
        info.body,
        vec![
            B::String("Hexface Session Manager".into()),
            B::String("0.5.0".into()),
            B::String("Hexface".into())
        ]
    );
    assert_eq!(state(&mut bus), 0);
    assert_eq!(
        call(&mut bus, INTERFACE, "ListClients", vec![]).body,
        vec![B::Array {
            element_signature: "o".into(),
            values: vec![]
        }]
    );
    let intro = call(
        &mut bus,
        "org.freedesktop.DBus.Introspectable",
        "Introspect",
        vec![],
    );
    assert_eq!(intro.body, vec![B::String(introspection())]);
    let frozen: Value = serde_json::from_str(include_str!(
        "../../../reports/hexface-session-source-baseline.json"
    ))
    .unwrap();
    for method in frozen["dbus_interfaces"][0]["methods"].as_array().unwrap() {
        let name = method["name"].as_str().unwrap();
        error(
            call(&mut bus, INTERFACE, name, vec![B::Byte(1)]),
            "org.freedesktop.DBus.Error.InvalidArgs",
        );
        let body = method["in"]
            .as_str()
            .unwrap()
            .chars()
            .map(|kind| match kind {
                's' => B::String("fixture".into()),
                'u' => B::U32(1),
                'b' => B::Bool(false),
                'o' => B::ObjectPath("/org/xfce/SessionClients/fixture".into()),
                _ => panic!("unknown fixture type"),
            })
            .collect();
        let reply = call(&mut bus, INTERFACE, name, body);
        if name.starts_with("Can") {
            assert_eq!(reply.body, vec![B::Bool(false)]);
        } else if name == "RegisterClient" {
            assert_eq!(reply.kind, BusMessageKind::MethodReturn);
            let [B::ObjectPath(path)] = reply.body.as_slice() else {
                panic!("{reply:?}");
            };
            assert_eq!(
                call(
                    &mut bus,
                    INTERFACE,
                    "UnregisterClient",
                    vec![B::ObjectPath(path.clone())]
                )
                .kind,
                BusMessageKind::MethodReturn
            );
        } else if ["Checkpoint", "Logout", "Shutdown", "Restart"].contains(&name) {
            error(reply, "org.xfce.SessionManager.Error.Failed");
        } else if name == "Inhibit" {
            let [B::U32(cookie)] = reply.body.as_slice() else {
                panic!("{reply:?}")
            };
            assert_eq!(
                call(&mut bus, INTERFACE, "Uninhibit", vec![B::U32(*cookie)]).kind,
                BusMessageKind::MethodReturn
            );
        } else if name == "Uninhibit" {
            error(reply, "org.freedesktop.DBus.Error.InvalidArgs");
        } else if name == "IsInhibited" {
            assert_eq!(reply.body, vec![B::Bool(false)]);
        } else if name == "UnregisterClient" {
            error(reply, "org.freedesktop.DBus.Error.UnknownObject");
        } else if !["GetInfo", "GetState", "ListClients"].contains(&name) {
            error(reply, "org.freedesktop.DBus.Error.NotSupported");
        }
    }
    error(
        call(&mut bus, INTERFACE, "NotAMethod", vec![]),
        "org.freedesktop.DBus.Error.UnknownMethod",
    );
    error(
        call(&mut bus, "org.example.Other", "GetState", vec![]),
        "org.freedesktop.DBus.Error.UnknownInterface",
    );
    error(
        call(&mut bus, "org.freedesktop.DBus.Peer", "Unknown", vec![]),
        "org.freedesktop.DBus.Error.UnknownMethod",
    );
    let reply = bus
        .call_timeout(SERVICE, "/unknown", INTERFACE, "GetState", vec![], WAIT)
        .unwrap();
    error(reply, "org.freedesktop.DBus.Error.UnknownObject");
    error(
        call(
            &mut bus,
            INTERFACE,
            "Checkpoint",
            vec![B::String("x".repeat(MAX_REQUEST_BYTES))],
        ),
        "org.freedesktop.DBus.Error.LimitsExceeded",
    );
    let mut message = BusMessage::new(BusMessageKind::MethodCall, vec![]);
    message.path = Some(PATH.into());
    message.interface = Some(INTERFACE.into());
    message.member = Some("GetState".into());
    message.destination = Some(SERVICE.into());
    message.flags = BUS_NO_REPLY_EXPECTED;
    let serial = bus.send(message).unwrap();
    let end = Instant::now() + Duration::from_millis(100);
    while Instant::now() < end {
        if let Some(message) = bus.receive(STEP).unwrap() {
            assert_ne!(message.reply_serial, Some(serial));
        }
    }
    assert_eq!(state(&mut bus), 0);
    assert_eq!(status(&mut bus)["application_launches"], false);
}

#[test]
fn coordinator_state_and_client_events_are_ordered_while_readers_interleave_queries() {
    let f = Fixture::new();
    let manager = Running::new(f.service());
    let mut watcher = f.connection();
    watcher
        .add_match(&format!(
            "type='signal',sender='{SERVICE}',interface='{INTERFACE}',path='{PATH}'"
        ))
        .unwrap();
    assert!(manager.transition(ManagerState::Idle));
    assert!(manager.transition(ManagerState::Checkpoint));
    assert!(!manager.transition(ManagerState::ShutdownPhase2));
    assert!(manager.transition(ManagerState::Idle));
    assert!(manager.transition(ManagerState::Shutdown));
    assert!(manager.transition(ManagerState::Checkpoint));
    assert!(manager.transition(ManagerState::Checkpoint));
    let client = "/org/xfce/SessionClients/provider_fixture";
    assert!(manager.register(client));
    assert!(!manager.register(client));
    let mut reader = f.connection();
    assert_eq!(state(&mut reader), 2);
    assert_eq!(
        call(&mut reader, INTERFACE, "ListClients", vec![]).body,
        vec![B::Array {
            element_signature: "o".into(),
            values: vec![B::ObjectPath(client.into())]
        }]
    );
    assert!(manager.remove(client));
    assert!(manager.transition(ManagerState::Idle));
    assert!(manager.transition(ManagerState::Shutdown));
    assert!(manager.transition(ManagerState::ShutdownPhase2));
    assert!(!manager.transition(ManagerState::Idle));
    let expected = vec![
        ("StateChanged", vec![B::U32(0), B::U32(1)]),
        ("StateChanged", vec![B::U32(1), B::U32(2)]),
        ("StateChanged", vec![B::U32(2), B::U32(1)]),
        ("StateChanged", vec![B::U32(1), B::U32(3)]),
        ("StateChanged", vec![B::U32(3), B::U32(2)]),
        ("ShutdownCancelled", vec![]),
        ("ClientRegistered", vec![B::ObjectPath(client.into())]),
        ("StateChanged", vec![B::U32(2), B::U32(1)]),
        ("StateChanged", vec![B::U32(1), B::U32(3)]),
        ("StateChanged", vec![B::U32(3), B::U32(4)]),
    ];
    let mut received = Vec::new();
    let deadline = Instant::now() + WAIT;
    while received.len() < expected.len() {
        assert!(Instant::now() < deadline);
        if let Some(message) = watcher.receive(STEP).unwrap() {
            if message.interface.as_deref() == Some(INTERFACE) {
                received.push((message.member.unwrap(), message.body));
            }
        }
    }
    assert_eq!(
        received,
        expected
            .into_iter()
            .map(|(name, body)| (name.to_owned(), body))
            .collect::<Vec<_>>()
    );
    assert_eq!(state(&mut reader), 4);
    let mut workers = Vec::new();
    for _ in 0..4 {
        let address = f.address.clone();
        workers.push(std::thread::spawn(move || {
            let mut bus = DesktopBusConnection::connect_address(&address).unwrap();
            for _ in 0..8 {
                assert_eq!(state(&mut bus), 4);
            }
        }));
    }
    for worker in workers {
        worker.join().unwrap();
    }
}

#[test]
fn real_cli_keeps_separate_configuration_status_and_bounded_lifetime_without_application_startup() {
    let f = Fixture::new();
    let bytes = SessionConfig::default().value().to_string();
    std::fs::write(f.config(), &bytes).unwrap();
    let mut child = Process(
        f.command()
            .args(["--session-manager", "--duration", "2", "--config"])
            .arg(f.directory.join("scales.json"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut line = String::new();
    BufReader::new(child.0.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(!line.is_empty());
    let value: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(value["state"], 0);
    assert_eq!(
        value["admission"]["configuration"],
        f.config().to_str().unwrap()
    );
    assert_eq!(value["xsmp_server"], false);
    let output = f
        .command()
        .arg("--session-manager-status")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let inspected: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(inspected["owner"], value["owner"]);
    let other = f
        .command()
        .args(["--session-manager", "--duration", "0"])
        .output()
        .unwrap();
    assert!(!other.status.success());
    assert_eq!(
        f.connection().get_name_owner(SERVICE).unwrap(),
        value["owner"].as_str().unwrap()
    );
    assert!(child.0.wait().unwrap().success());
    absent(&mut f.connection());
    assert_eq!(std::fs::read_to_string(f.config()).unwrap(), bytes);
    assert_eq!(f.state().lock().unwrap().writes, 0);
    let help = f.command().arg("--help").output().unwrap();
    assert!(String::from_utf8_lossy(&help.stdout).contains("--session-manager"));
    let explicit = f
        .command()
        .env_remove("HOME")
        .env_remove("XDG_CONFIG_HOME")
        .args(["--session-manager", "--duration", "0", "--config"])
        .arg(f.directory.join("scales.json"))
        .output()
        .unwrap();
    assert!(
        explicit.status.success(),
        "{}",
        String::from_utf8_lossy(&explicit.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&explicit.stdout).unwrap()["admission"]["configuration"],
        f.config().to_str().unwrap()
    );
    absent(&mut f.connection());
    for arguments in [
        vec!["--session-manager", "--session"],
        vec!["--session-manager", "--duration", "18446744073709551615"],
        vec!["--session-manager", "--duration", "0", "--duration", "1"],
    ] {
        assert!(
            !f.command()
                .args(arguments)
                .output()
                .unwrap()
                .status
                .success()
        );
        absent(&mut f.connection());
    }
}

#[test]
fn bus_loss_retires_the_connection_without_reconnect_or_authority_reclaim() {
    let mut f = Fixture::new();
    let manager = Running::new(f.service());
    f.bus.0.kill().unwrap();
    f.bus.0.wait().unwrap();
    let end = Instant::now() + WAIT;
    while !manager.lost.load(Ordering::Relaxed) {
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    drop(manager);
}

fn policy(bus: &mut DesktopBusConnection) -> Value {
    let reply = call(bus, NATIVE_INTERFACE, "GetPolicy", vec![]);
    let [B::String(value)] = reply.body.as_slice() else {
        panic!("{reply:?}")
    };
    serde_json::from_str(value).unwrap()
}

#[test]
fn live_policy_revisions_recheck_kiosk_settings_locks_and_permission_changes_before_admission() {
    let f = Fixture::new();
    f.state()
        .lock()
        .unwrap()
        .values
        .insert("/general/SaveOnExit".into(), V::Bool(true));
    let _manager = Running::new(f.service());
    let mut bus = f.connection();
    let first = policy(&mut bus);
    let revision = first["revision"].as_u64().unwrap();
    let authorize = |bus: &mut DesktopBusConnection, name: &str, revision: u64| {
        call(
            bus,
            NATIVE_INTERFACE,
            "Authorize",
            vec![B::String(name.into()), B::Bool(true), B::U64(revision)],
        )
    };
    let allowed = authorize(&mut bus, "Shutdown", revision);
    let [B::String(value)] = allowed.body.as_slice() else {
        panic!("{allowed:?}")
    };
    assert!(
        serde_json::from_str::<Value>(value).unwrap()["save_session"]
            .as_bool()
            .unwrap()
    );
    std::fs::write(
        f.directory.join("policy/xfce4-session.kioskrc"),
        "Shutdown=NONE\nSaveSession=NONE\n",
    )
    .unwrap();
    error(
        authorize(&mut bus, "Shutdown", revision),
        "org.hexface.Session.Error.Conflict",
    );
    let denied = policy(&mut bus);
    let revision = denied["revision"].as_u64().unwrap();
    error(
        authorize(&mut bus, "Shutdown", revision),
        "org.freedesktop.DBus.Error.AccessDenied",
    );
    error(
        call(
            &mut bus,
            INTERFACE,
            "Checkpoint",
            vec![B::String(String::new())],
        ),
        "org.freedesktop.DBus.Error.AccessDenied",
    );
    std::fs::write(
        f.directory.join("policy/xfce4-session.kioskrc"),
        "Shutdown=ALL\nSaveSession=ALL\n",
    )
    .unwrap();
    let current = policy(&mut bus);
    f.state()
        .lock()
        .unwrap()
        .values
        .insert("/general/SaveOnExit".into(), V::Bool(false));
    f.state()
        .lock()
        .unwrap()
        .locked
        .insert("/general/SaveOnExit".into());
    error(
        authorize(&mut bus, "Shutdown", current["revision"].as_u64().unwrap()),
        "org.hexface.Session.Error.Conflict",
    );
    let current = policy(&mut bus);
    let result = authorize(&mut bus, "Shutdown", current["revision"].as_u64().unwrap());
    let [B::String(value)] = result.body.as_slice() else {
        panic!("{result:?}")
    };
    assert_eq!(
        serde_json::from_str::<Value>(value).unwrap()["save_session"],
        false
    );
    assert_eq!(f.state().lock().unwrap().writes, 0);
    std::fs::write(f.directory.join("policy/kioskrc"), "malformed").unwrap();
    error(
        authorize(&mut bus, "Shutdown", 0),
        "org.hexface.Session.Error.PolicyUnavailable",
    );
    assert_eq!(status(&mut bus)["policy"]["available"], false);
    std::fs::remove_file(f.directory.join("policy/kioskrc")).unwrap();
    assert_eq!(policy(&mut bus)["available"], true);
}

#[test]
fn alternate_channel_cannot_override_canonical_locked_preferences() {
    let f = Fixture::new();
    let mut config = SessionConfig::default();
    config.settings_channel = "custom".into();
    std::fs::write(f.config(), config.value().to_string()).unwrap();
    {
        let shared = f.state();
        let mut s = shared.lock().unwrap();
        s.values
            .insert("/general/SaveOnExit".into(), V::Bool(false));
        s.locked.insert("/general/SaveOnExit".into());
        s.channels.insert(
            "custom".into(),
            BTreeMap::from([("/general/SaveOnExit".into(), V::Bool(true))]),
        );
    }
    let _manager = Running::new(f.service());
    let current = policy(&mut f.connection());
    assert_eq!(current["preferences"]["/general/SaveOnExit"], false);
    assert!(
        current["locked"]
            .as_array()
            .unwrap()
            .contains(&Value::String("/general/SaveOnExit".into()))
    );
}

fn capture_child(f: &Fixture, name: &str, required: bool) -> (ChildSpec, PathBuf) {
    let record = f.directory.join(name);
    let script = r#"import os,sys,json,time
fds={}
for fd in os.listdir('/proc/self/fd'):
 try: fds[fd]=os.readlink('/proc/self/fd/'+fd)
 except FileNotFoundError: pass
with open(sys.argv[1],'w') as file: json.dump({'pid':os.getpid(),'cwd':os.getcwd(),'env':dict(os.environ),'args':sys.argv[2:],'fds':fds},file)
time.sleep(40)
"#;
    (
        ChildSpec {
            program: "/usr/bin/python3".into(),
            arguments: vec![
                "-c".into(),
                script.into(),
                record.to_str().unwrap().into(),
                "one space".into(),
                "$HOME".into(),
                "`literal`".into(),
            ],
            required,
        },
        record,
    )
}

fn wait_record(path: &std::path::Path) -> Value {
    let end = Instant::now() + WAIT;
    loop {
        if let Ok(data) = std::fs::read(path) {
            if let Ok(value) = serde_json::from_slice(&data) {
                return value;
            }
        }
        assert!(Instant::now() < end, "missing {}", path.display());
        std::thread::sleep(STEP);
    }
}

#[test]
fn supervised_cli_preserves_argv_environment_and_private_fds_and_propagates_required_exit() {
    let f = Fixture::new();
    let (capture, record) = capture_child(&f, "child.json", false);
    let mut config = SessionConfig::default();
    config.children = vec![
        capture,
        ChildSpec {
            program: "/usr/bin/python3".into(),
            arguments: vec![
                "-c".into(),
                "import time,sys;time.sleep(.7);sys.exit(7)".into(),
            ],
            required: true,
        },
    ];
    std::fs::write(f.config(), config.value().to_string()).unwrap();
    let output = f
        .command()
        .args(["--session-manager", "--config"])
        .arg(f.directory.join("scales.json"))
        .env("SSH_AUTH_SOCK", "/private/existing-agent")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(7),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let captured = wait_record(&record);
    assert_eq!(
        captured["args"],
        serde_json::json!(["one space", "$HOME", "`literal`"])
    );
    assert_eq!(captured["env"]["DISPLAY"], f.display);
    assert_eq!(captured["env"]["XDG_CURRENT_DESKTOP"], "Hexface:XFCE");
    assert_eq!(captured["env"]["SSH_AUTH_SOCK"], "/private/existing-agent");
    assert!(
        captured["fds"]
            .as_object()
            .unwrap()
            .keys()
            .all(|key| key.parse::<u32>().unwrap() <= 2),
        "unexpected child fds: {}",
        captured["fds"]
    );
    assert!(
        !std::path::Path::new(&format!("/proc/{}", captured["pid"].as_u64().unwrap())).exists()
    );
    absent(&mut f.connection());
    let observed: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(observed["supervised_children"].as_array().unwrap().len(), 2);
    assert_eq!(observed["activation"]["session_bus"], "updated");
    assert_eq!(observed["application_launches"], true);
}

#[test]
fn partial_spawn_failure_and_bus_loss_reap_only_owned_direct_children() {
    let mut f = Fixture::new();
    let environment = SessionEnvironment::new(
        f.command()
            .get_envs()
            .filter_map(|(k, v)| v.map(|v| (k.to_owned(), v.to_owned())))
            .collect(),
        &f.display,
    )
    .unwrap();
    let descendants = || {
        std::fs::read_to_string(format!("/proc/self/task/{}/children", std::process::id()))
            .unwrap_or_default()
    };
    let before = descendants();
    let specs = vec![
        ChildSpec {
            program: "/bin/sleep".into(),
            arguments: vec!["40".into()],
            required: false,
        },
        ChildSpec {
            program: f.directory.join("absent"),
            arguments: vec![],
            required: true,
        },
    ];
    assert!(SessionSupervisor::start(&specs, &environment).is_err());
    assert_eq!(descendants(), before);
    let (capture, record) = capture_child(&f, "bus-loss-child.json", false);
    let mut config = SessionConfig::default();
    config.children = vec![capture];
    std::fs::write(f.config(), config.value().to_string()).unwrap();
    let mut foreign = Process(Command::new("/bin/sleep").arg("40").spawn().unwrap());
    let mut manager = Process(
        f.command()
            .args(["--session-manager", "--config"])
            .arg(f.directory.join("scales.json"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let captured = wait_record(&record);
    f.bus.0.kill().unwrap();
    f.bus.0.wait().unwrap();
    let end = Instant::now() + WAIT;
    loop {
        if let Some(status) = manager.0.try_wait().unwrap() {
            assert!(!status.success());
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    assert!(
        !std::path::Path::new(&format!("/proc/{}", captured["pid"].as_u64().unwrap())).exists()
    );
    assert!(foreign.0.try_wait().unwrap().is_none());
}

#[test]
fn absent_bus_bootstrap_uses_an_owned_private_bus_and_cleans_it_on_exit() {
    let f = Fixture::new();
    let (capture, record) = capture_child(&f, "new-bus-child.json", false);
    let mut config = SessionConfig::default();
    config.children = vec![capture];
    std::fs::write(f.config(), config.value().to_string()).unwrap();
    let output = f
        .command()
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .args(["--session-manager", "--duration", "1", "--config"])
        .arg(f.directory.join("scales.json"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let captured = wait_record(&record);
    let address = captured["env"]["DBUS_SESSION_BUS_ADDRESS"]
        .as_str()
        .unwrap();
    assert_ne!(address, f.address);
    assert!(DesktopBusConnection::connect_address(address).is_err());
    assert!(f.connection().get_name_owner(XFCONF_SERVICE).is_ok());
    let failed = f
        .command()
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env_remove("DISPLAY")
        .args(["--session-manager", "--duration", "0"])
        .output()
        .unwrap();
    assert!(!failed.status.success());
}

#[test]
fn managed_starter_selects_native_explicitly_and_preserves_default_retained_selection() {
    let f = Fixture::new();
    let prefix = f.directory.join("prefix");
    let shared = f.directory.join("scales.json");
    let installation = hexface::desktop_installation::DesktopComponentInstallation::new(
        &prefix,
        &f.directory.join("config"),
        &f.directory.join("data"),
        &shared,
    )
    .unwrap();
    installation.install(std::path::Path::new(PROGRAM)).unwrap();
    let mut config = SessionConfig::default();
    config.children = vec![ChildSpec {
        program: "/bin/true".into(),
        arguments: vec![],
        required: true,
    }];
    std::fs::write(f.config(), config.value().to_string()).unwrap();
    let native = f
        .command()
        .args(["--start-session", "--session-backend", "native", "--prefix"])
        .arg(&prefix)
        .arg("--config")
        .arg(&shared)
        .output()
        .unwrap();
    assert!(
        native.status.success(),
        "{}",
        String::from_utf8_lossy(&native.stderr)
    );
    let status: Value = serde_json::from_slice(&native.stdout).unwrap();
    assert_eq!(status["state"], 0);
    absent(&mut f.connection());
    let stub = prefix.join("bin/xfce4-session");
    let record = f.directory.join("retained.txt");
    std::fs::write(
        &stub,
        format!("#!/bin/sh\nprintf retained > '{}'\n", record.display()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o700)).unwrap();
    let retained = f
        .command()
        .args(["--start-session", "--prefix"])
        .arg(&prefix)
        .arg("--config")
        .arg(&shared)
        .output()
        .unwrap();
    assert!(
        retained.status.success(),
        "{}",
        String::from_utf8_lossy(&retained.stderr)
    );
    assert_eq!(std::fs::read_to_string(record).unwrap(), "retained");
    installation.uninstall().unwrap();
}

#[test]
fn activation_environment_reaches_bus_launched_children_and_current_user_manager_endpoint() {
    let f = Fixture::new();
    let _manager = Running::new(f.service());
    let mut endpoint = f.connection();
    assert_eq!(
        endpoint
            .request_name("org.freedesktop.systemd1", 4)
            .unwrap(),
        1
    );
    let (tx, rx) = mpsc::channel();
    let endpoint = std::thread::spawn(move || {
        let end = Instant::now() + WAIT;
        loop {
            assert!(Instant::now() < end);
            if let Some(message) = endpoint.receive(STEP).unwrap() {
                if message.kind == BusMessageKind::MethodCall
                    && message.member.as_deref() == Some("SetEnvironment")
                {
                    tx.send(message.body.clone()).unwrap();
                    endpoint.reply(&message, vec![]).unwrap();
                    std::thread::sleep(Duration::from_millis(50));
                    break;
                }
            }
        }
    });
    let mut environment = SessionEnvironment::new(
        f.command()
            .get_envs()
            .filter_map(|(k, v)| v.map(|v| (k.to_owned(), v.to_owned())))
            .collect(),
        &f.display,
    )
    .unwrap();
    environment
        .set("SSH_AUTH_SOCK", "/private/preserved-agent")
        .unwrap();
    let receipt = environment.publish(&mut f.connection()).unwrap();
    assert_eq!(receipt["user_manager"], "updated");
    let imported = rx.recv_timeout(WAIT).unwrap();
    let [
        B::Array {
            element_signature,
            values,
        },
    ] = imported.as_slice()
    else {
        panic!("{imported:?}")
    };
    assert_eq!(element_signature, "s");
    assert!(values.contains(&B::String("XDG_CURRENT_DESKTOP=Hexface:XFCE".into())));
    assert!(
        !values
            .iter()
            .any(|v| matches!(v,B::String(s) if s.starts_with("SSH_AUTH_SOCK=")))
    );
    endpoint.join().unwrap();
    let record = f.directory.join("activation-env.json");
    let script = f.directory.join("activation-probe.py");
    std::fs::write(
        &script,
        format!(
            "import os,json,sys\nwith open({:?},'w') as f: json.dump(dict(os.environ),f)\nsys.exit(3)\n",
            record.to_str().unwrap()
        ),
    )
    .unwrap();
    std::fs::write(
        f.directory.join("activation/org.hexface.EnvProbe.service"),
        format!(
            "[D-BUS Service]\nName=org.hexface.EnvProbe\nExec=/usr/bin/python3 {}\n",
            script.display()
        ),
    )
    .unwrap();
    let reply = f
        .connection()
        .call_timeout(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "StartServiceByName",
            vec![B::String("org.hexface.EnvProbe".into()), B::U32(0)],
            WAIT,
        )
        .unwrap();
    assert_eq!(
        reply.kind,
        BusMessageKind::Error,
        "probe intentionally exits after recording environment instead of owning a service"
    );
    let imported = wait_record(&record);
    assert_eq!(imported["DISPLAY"], f.display);
    assert_eq!(imported["XDG_CURRENT_DESKTOP"], "Hexface:XFCE");
    assert_eq!(imported["XDG_SESSION_TYPE"], "x11");
}

fn startup_environment(f: &Fixture) -> SessionEnvironment {
    use std::ffi::OsString;
    SessionEnvironment::new(
        BTreeMap::<OsString, OsString>::from([
            ("HOME".into(), f.directory.as_os_str().into()),
            ("PATH".into(), "/usr/bin:/bin".into()),
            (
                "XDG_CONFIG_HOME".into(),
                f.directory.join("config").into_os_string(),
            ),
            (
                "XDG_CONFIG_DIRS".into(),
                f.directory.join("system-config").into_os_string(),
            ),
            ("DBUS_SESSION_BUS_ADDRESS".into(), f.address.clone().into()),
        ]),
        &f.display,
    )
    .unwrap()
}

fn startup_config(
    f: &Fixture,
    commands: Vec<(ChildSpec, i32)>,
    timeout: Duration,
) -> SessionConfig {
    let authority = f.state();
    let mut values = authority.lock().unwrap();
    values.values.insert(
        "/general/FailsafeSessionName".into(),
        V::String("Fixture".into()),
    );
    values
        .values
        .insert("/sessions/Fixture/IsFailsafe".into(), V::Bool(true));
    values.values.insert(
        "/sessions/Fixture/Count".into(),
        V::I32(commands.len() as i32),
    );
    for (i, (command, priority)) in commands.into_iter().enumerate() {
        let argv = std::iter::once(command.program.to_str().unwrap().to_owned())
            .chain(command.arguments)
            .map(V::String)
            .collect();
        values.values.insert(
            format!("/sessions/Fixture/Client{i}_Command"),
            V::Array(argv),
        );
        values.values.insert(
            format!("/sessions/Fixture/Client{i}_Priority"),
            V::I32(priority),
        );
    }
    let mut config = SessionConfig::default();
    config.startup.enabled = true;
    config.startup.timeout = timeout;
    config.startup.cache_file = Some(f.directory.join("missing-session"));
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    config
}

#[test]
fn startup_groups_release_verified_registrations_and_publish_idle_and_inventory_exactly_once() {
    let f = Fixture::new();
    let (first, first_record) = capture_child(&f, "startup-first.json", false);
    let (last, last_record) = capture_child(&f, "startup-last.json", false);
    startup_config(
        &f,
        vec![
            (first, 10),
            (
                ChildSpec {
                    program: "/bin/true".into(),
                    arguments: vec![],
                    required: false,
                },
                10,
            ),
            (last, 30),
        ],
        Duration::from_secs(2),
    );
    let autostart = f.directory.join("config/autostart");
    std::fs::create_dir(&autostart).unwrap();
    std::fs::write(
        autostart.join("eligible.desktop"),
        "[Desktop Entry]\nExec=/bin/true\nOnlyShowIn=Hexface;\n",
    )
    .unwrap();
    let mut observer = f.connection();
    observer
        .add_match("type='signal',interface='org.xfce.Session.Manager',member='StateChanged'")
        .unwrap();
    let mut service = f.service();
    service
        .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
        .unwrap();
    let first = wait_record(&first_record);
    let pid = first["pid"].as_u64().unwrap() as u32;
    assert!(!last_record.exists());
    assert!(
        service
            .startup_registered(
                LaunchTicket {
                    generation: 0,
                    index: 0
                },
                pid
            )
            .is_err()
    );
    assert!(
        service
            .startup_registered(
                LaunchTicket {
                    generation: 1,
                    index: 0
                },
                pid + 1
            )
            .is_err()
    );
    service
        .startup_registered(
            LaunchTicket {
                generation: 1,
                index: 0,
            },
            pid,
        )
        .unwrap();
    let end = Instant::now() + WAIT;
    while !last_record.exists() {
        service.poll().unwrap();
        assert!(Instant::now() < end);
    }
    let last = wait_record(&last_record);
    let last_pid = last["pid"].as_u64().unwrap() as u32;
    assert_eq!(service.state(), ManagerState::Startup);
    service
        .startup_registered(
            LaunchTicket {
                generation: 1,
                index: 2,
            },
            last_pid,
        )
        .unwrap();
    while service.state() != ManagerState::Idle {
        service.poll().unwrap();
        assert!(Instant::now() < end);
    }
    assert!(
        service
            .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
            .is_err()
    );
    for _ in 0..3 {
        service.poll().unwrap();
    }
    let snapshot = service.status();
    assert_eq!(snapshot["autostart"]["execution_implemented"], true);
    assert_eq!(snapshot["autostart"]["entries"][0]["eligible"], true);
    assert_eq!(snapshot["clients"], serde_json::json!([]));
    let mut changes = 0;
    while let Some(message) = observer.receive(Duration::from_millis(20)).unwrap() {
        if message.member.as_deref() == Some("StateChanged") {
            assert_eq!(message.body, vec![B::U32(0), B::U32(1)]);
            changes += 1;
        }
    }
    assert_eq!(changes, 1);
    let manager = Running::new(service);
    assert_eq!(state(&mut f.connection()), 1);
    assert_eq!(
        status(&mut f.connection())["startup"]["scheduler"]["complete"],
        true
    );
    drop(manager);
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    assert!(!std::path::Path::new(&format!("/proc/{last_pid}")).exists());
}

#[test]
fn real_cli_saved_startup_times_out_without_registration_keeps_argv_cwd_and_never_executes_inventory()
 {
    let f = Fixture::new();
    let (capture, record) = capture_child(&f, "saved-child.json", false);
    let cache = f.directory.join("saved-session");
    let list = std::iter::once(capture.program.to_str().unwrap().to_owned())
        .chain(capture.arguments.iter().cloned())
        .map(|s| {
            s.replace('\\', "\\\\")
                .replace('\n', "\\n")
                .replace(',', "\\,")
        })
        .collect::<Vec<_>>()
        .join(",")
        + ",";
    let saved = format!(
        "[Session: Default]\nCount=2\nClient0_ClientId=saved-child\nClient0_Hostname=fixture\nClient0_Program=python3\nClient0_RestartCommand={list}\nClient0_Priority=10\nClient0_CurrentDirectory={}\nClient1_ClientId=missing\nClient1_Hostname=fixture\nClient1_Program=missing\nClient1_RestartCommand=/missing/startup-program,\nClient1_Priority=5\n",
        f.directory.display()
    );
    std::fs::write(&cache, &saved).unwrap();
    let mut config = SessionConfig::default();
    config.startup.enabled = true;
    config.startup.cache_file = Some(cache.clone());
    config.startup.timeout = Duration::from_millis(50);
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let dir = f.directory.join("config/autostart");
    std::fs::create_dir(&dir).unwrap();
    let marker = f.directory.join("must-not-run");
    std::fs::write(
        dir.join("probe.desktop"),
        format!(
            "[Desktop Entry]\nExec=/usr/bin/touch {}\n",
            marker.display()
        ),
    )
    .unwrap();
    let mut child = Process(
        f.command()
            .env("XDG_CONFIG_DIRS", f.directory.join("no-system-config"))
            .args(["--session-manager", "--session-manager-config"])
            .arg(f.config())
            .args(["--duration", "1"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let record = wait_record(&record);
    let pid = record["pid"].as_u64().unwrap() as u32;
    let end = Instant::now() + WAIT;
    let mut bus = f.connection();
    let snapshot = loop {
        let s = status(&mut bus);
        if s["state"] == 1 {
            break s;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    };
    assert_eq!(
        snapshot["startup"]["scheduler"]["plan"]["source"],
        "saved:Default"
    );
    assert_eq!(
        snapshot["startup"]["scheduler"]["progress"][0]["phase"],
        "Failed"
    );
    assert_eq!(
        snapshot["startup"]["scheduler"]["progress"][1]["phase"],
        "TimedOut"
    );
    assert_eq!(snapshot["startup"]["errors"].as_array().unwrap().len(), 1);
    assert_eq!(
        record["args"],
        serde_json::json!(["one space", f.directory.to_str().unwrap(), "`literal`"])
    );
    assert_eq!(record["cwd"], f.directory.to_str().unwrap());
    assert!(!marker.exists());
    while child.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    assert!(child.0.wait().unwrap().success());
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    assert_eq!(std::fs::read_to_string(cache).unwrap(), saved);
    assert!(!marker.exists());
    absent(&mut bus);
}

#[test]
fn corrupt_cache_and_invalid_failsafe_fail_recoverably_before_launch_then_retry_succeeds() {
    let f = Fixture::new();
    let (capture, record) = capture_child(&f, "no-spawn.json", false);
    let mut config = startup_config(&f, vec![(capture, 10)], Duration::from_millis(20));
    let cache = f.directory.join("corrupt");
    std::fs::write(&cache, "broken cache").unwrap();
    config.startup.cache_file = Some(cache.clone());
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    f.state()
        .lock()
        .unwrap()
        .values
        .insert("/sessions/Fixture/IsFailsafe".into(), V::Bool(false));
    let failed = f
        .command()
        .env("XDG_CONFIG_DIRS", f.directory.join("no-system-config"))
        .args(["--session-manager", "--session-manager-config"])
        .arg(f.config())
        .args(["--duration", "1"])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("not marked failsafe"));
    assert!(!record.exists());
    absent(&mut f.connection());
    f.state()
        .lock()
        .unwrap()
        .values
        .insert("/sessions/Fixture/IsFailsafe".into(), V::Bool(true));
    let ok = f
        .command()
        .env("XDG_CONFIG_DIRS", f.directory.join("no-system-config"))
        .args(["--session-manager", "--session-manager-config"])
        .arg(f.config())
        .args(["--duration", "1"])
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(record.exists());
    assert_eq!(std::fs::read_to_string(cache).unwrap(), "broken cache");
    assert_eq!(f.state().lock().unwrap().writes, 0);
}

#[test]
fn startup_bus_loss_reaps_owned_priority_children_and_preserves_foreign_process() {
    let mut f = Fixture::new();
    let (capture, record) = capture_child(&f, "startup-owned.json", false);
    startup_config(&f, vec![(capture, 10)], Duration::from_secs(1));
    let mut foreign = Process(Command::new("/bin/sleep").arg("40").spawn().unwrap());
    let mut service = f.service();
    service
        .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
        .unwrap();
    let pid = wait_record(&record)["pid"].as_u64().unwrap() as u32;
    f.bus.0.kill().unwrap();
    f.bus.0.wait().unwrap();
    assert!(service.poll().is_err());
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    assert!(foreign.0.try_wait().unwrap().is_none());
    assert!(
        service
            .startup_registered(
                LaunchTicket {
                    generation: 1,
                    index: 0
                },
                pid
            )
            .is_err()
    );
}

#[test]
fn default_cache_selection_obeys_canonical_locked_startup_commands_and_rejects_racing_records() {
    let f = Fixture::new();
    let mut config = startup_config(
        &f,
        vec![(
            ChildSpec {
                program: "/bin/true".into(),
                arguments: vec![],
                required: false,
            },
            10,
        )],
        Duration::from_millis(20),
    );
    config.settings_channel = "hexface-startup-fixture".into();
    config.startup.cache_file = None;
    {
        let authority = f.state();
        let mut backend = authority.lock().unwrap();
        let mut custom = backend.values.clone();
        custom.insert(
            "/sessions/Fixture/Client0_Command".into(),
            V::Array(vec![V::String("/missing/program".into())]),
        );
        backend
            .channels
            .insert(config.settings_channel.clone(), custom);
        backend
            .locked
            .insert("/sessions/Fixture/Client0_Command".into());
    }
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let mut service = f.service();
    service
        .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
        .unwrap();
    let end = Instant::now() + WAIT;
    while service.state() != ManagerState::Idle {
        service.poll().unwrap();
        assert!(Instant::now() < end);
    }
    let snapshot = service.status();
    assert!(
        snapshot["startup"]["scheduler"]["plan"]["clients"][0]["command"][0]
            .as_str()
            .unwrap()
            .ends_with("/true")
    );
    assert_eq!(snapshot["startup"]["errors"].as_array().unwrap().len(), 0);
    assert!(!f.directory.join(".cache/sessions").exists());
    drop(service);
    f.state().lock().unwrap().change_startup_during_read = true;
    let mut service = f.service();
    assert!(
        service
            .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
            .is_err()
    );
    assert_eq!(service.status()["application_launches"], false);
}

fn desktop_argv(argv: &[String]) -> String {
    argv.iter()
        .map(|value| format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect::<Vec<_>>()
        .join(" ")
}

fn write_autostart(f: &Fixture, name: &str, argv: &[String], extra: &str) -> PathBuf {
    let directory = f.directory.join("config/autostart");
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join(name);
    std::fs::write(
        &path,
        format!(
            "[Desktop Entry]\nName=Fixture Name\nExec={}\n{extra}",
            desktop_argv(argv)
        ),
    )
    .unwrap();
    path
}

fn child_argv(child: ChildSpec) -> Vec<String> {
    let mut arguments = child.arguments;
    if child.program == std::path::Path::new("/usr/bin/python3")
        && arguments.first().is_some_and(|arg| arg == "-c")
    {
        let script = PathBuf::from(&arguments[2]).with_extension("py");
        std::fs::write(&script, &arguments[1]).unwrap();
        arguments.splice(0..2, [script.to_str().unwrap().to_owned()]);
    }
    std::iter::once(child.program.to_str().unwrap().to_owned())
        .chain(arguments)
        .collect()
}

#[test]
fn all_eight_hooks_run_literal_argv_once_and_cancellation_does_not_replay_effects() {
    let f = Fixture::new();
    let mut runner = AutostartRunner::new(startup_environment(&f), f.display.clone()).unwrap();
    let script = f.directory.join("hook.py");
    std::fs::write(&script,"import sys,os,json\nwith open(sys.argv[1],'a') as f: f.write(json.dumps({'args':sys.argv[2:],'cwd':os.getcwd(),'home':os.environ['HOME']})+'\\n')\n").unwrap();
    let hooks = [
        RunHook::Login,
        RunHook::Logout,
        RunHook::Shutdown,
        RunHook::Restart,
        RunHook::Suspend,
        RunHook::Hibernate,
        RunHook::HybridSleep,
        RunHook::SwitchUser,
    ];
    for hook in hooks {
        write_autostart(
            &f,
            &format!("hook-{}.desktop", hook as u8),
            &[
                "/usr/bin/python3".into(),
                script.to_str().unwrap().into(),
                f.directory
                    .join(format!("hook-{}.log", hook as u8))
                    .to_str()
                    .unwrap()
                    .into(),
                "one space".into(),
                "$HOME;`literal`".into(),
            ],
            &format!("RunHook={}\nPath={}\n", hook as u8, f.directory.display()),
        );
    }
    for hook in hooks {
        let generation = hook as u64 + 1;
        let receipt = runner.dispatch(generation, hook, false).unwrap();
        assert_eq!(receipt["launches"].as_array().unwrap().len(), 1);
        assert!(receipt["launches"][0].get("error").is_none(), "{receipt}");
        runner.cancel(generation).unwrap();
        assert_eq!(
            runner.dispatch(generation, hook, false).unwrap()["cancelled"],
            true
        );
        let log = f.directory.join(format!("hook-{}.log", hook as u8));
        let end = Instant::now() + WAIT;
        let (lines, record) = loop {
            runner.poll().unwrap();
            if let Ok(lines) = std::fs::read_to_string(&log) {
                if let Ok(record) = serde_json::from_str::<Value>(lines.trim()) {
                    break (lines, record);
                }
            }
            assert!(Instant::now() < end);
            std::thread::sleep(STEP);
        };
        assert_eq!(
            record["args"],
            serde_json::json!(["one space", "$HOME;`literal`"])
        );
        assert_eq!(record["cwd"], f.directory.to_str().unwrap());
        assert_eq!(lines.lines().count(), 1);
    }
    assert!(runner.dispatch(1, RunHook::Login, false).is_err());
    assert!(runner.dispatch(8, RunHook::Logout, false).is_err());
    let bad = write_autostart(
        &f,
        "malformed.desktop",
        &["/missing/command".into()],
        "RunHook=7\n",
    );
    assert!(bad.exists());
    let receipt = runner.dispatch(9, RunHook::SwitchUser, false).unwrap();
    assert!(
        receipt["launches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry.get("error").is_some())
    );
}

#[test]
fn terminal_wrapper_and_startup_notification_use_selected_environment_and_format_eight_messages() {
    use hexface::x11::{
        X11AtomName, X11Connection, X11Display, X11EventKind, X11EventMask, X11ServerMessage,
    };
    let f = Fixture::new();
    let bin = f.directory.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let terminal = bin.join("xdg-terminal-exec");
    std::fs::write(
        &terminal,
        "#!/usr/bin/python3\nimport os,sys\nos.execv(sys.argv[1],sys.argv[1:])\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&terminal, std::fs::Permissions::from_mode(0o700)).unwrap();
    let script = f.directory.join("notify.py");
    let record = f.directory.join("notify.json");
    std::fs::write(&script,"import os,sys,json,time\nwith open(sys.argv[1],'w') as f: json.dump({'id':os.environ.get('DESKTOP_STARTUP_ID'),'args':sys.argv[2:]},f)\ntime.sleep(.15)\n").unwrap();
    write_autostart(
        &f,
        "notify.desktop",
        &[
            "/usr/bin/python3".into(),
            script.to_str().unwrap().into(),
            record.to_str().unwrap().into(),
            "one space".into(),
        ],
        "Terminal=true\nStartupNotify=true\n",
    );
    let mut environment = startup_environment(&f);
    environment
        .set("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .unwrap();
    environment
        .set("DESKTOP_STARTUP_ID", "must-not-reuse")
        .unwrap();
    let mut observer =
        X11Connection::connect(X11Display::parse(&f.display).unwrap(), None, WAIT).unwrap();
    let root = observer.peer_window(observer.screen().root).unwrap();
    observer
        .set_peer_event_mask(root, X11EventMask::PROPERTY_CHANGED)
        .unwrap();
    observer.synchronize().unwrap();
    let begin = observer
        .intern_atom(
            &X11AtomName::new(b"_NET_STARTUP_INFO_BEGIN".to_vec()).unwrap(),
            false,
        )
        .unwrap()
        .unwrap();
    let next = observer
        .intern_atom(
            &X11AtomName::new(b"_NET_STARTUP_INFO".to_vec()).unwrap(),
            false,
        )
        .unwrap()
        .unwrap();
    let mut runner = AutostartRunner::new(environment, f.display.clone()).unwrap();
    let receipt = runner.dispatch(1, RunHook::Login, false).unwrap();
    assert!(receipt["launches"][0].get("error").is_none(), "{receipt}");
    assert_eq!(
        receipt["launches"][0]["argv"][0],
        terminal.to_str().unwrap()
    );
    let record = wait_record(&record);
    let id = record["id"].as_str().unwrap();
    assert_ne!(id, "must-not-reuse");
    assert_eq!(receipt["launches"][0]["startup_id"], id);
    assert_eq!(record["args"], serde_json::json!(["one space"]));
    let end = Instant::now() + WAIT;
    let mut buffer = Vec::new();
    let mut messages = Vec::new();
    while messages.len() < 2 {
        runner.poll().unwrap();
        if let Some(X11ServerMessage::Event(event)) = observer.poll_message(STEP).unwrap() {
            if let X11EventKind::ClientMessage {
                message_type,
                format,
                data,
                ..
            } = event.kind
            {
                if message_type == begin.id() || message_type == next.id() {
                    assert_eq!(format, 8);
                    if message_type == begin.id() {
                        assert!(buffer.is_empty());
                    }
                    for byte in data {
                        if byte == 0 {
                            messages.push(String::from_utf8(std::mem::take(&mut buffer)).unwrap());
                            break;
                        }
                        buffer.push(byte);
                    }
                }
            }
        }
        assert!(Instant::now() < end, "{messages:?}");
    }
    assert!(messages[0].starts_with("new: ID="));
    assert!(messages[0].contains(id));
    assert!(messages[1].starts_with("remove: ID="));
    assert!(messages[1].contains(id));
}

struct A11yBackend {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl A11yBackend {
    fn new(address: &str) -> Self {
        let mut bus = DesktopBusConnection::connect_address(address).unwrap();
        assert_eq!(bus.request_name("org.a11y.Bus", 4).unwrap(), 1);
        assert_eq!(bus.request_name("org.a11y.atspi.Registry", 4).unwrap(), 1);
        let address = address.to_owned();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                let message = match bus.receive(STEP) {
                    Ok(Some(message)) => message,
                    Ok(None) => continue,
                    Err(_) => break,
                };
                if message.kind == BusMessageKind::MethodCall {
                    if message.member.as_deref() == Some("GetAddress") {
                        bus.reply(&message, vec![B::String(address.clone())])
                            .unwrap();
                    } else {
                        bus.reply_error(
                            &message,
                            "org.freedesktop.DBus.Error.UnknownMethod",
                            vec![],
                        )
                        .unwrap();
                    }
                }
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}
impl Drop for A11yBackend {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

#[test]
fn assistive_startup_precedes_clients_waits_for_modern_registry_and_never_duplicates_login_entry() {
    let f = Fixture::new();
    let (assistive, assistive_record) = capture_child(&f, "assistive.json", false);
    write_autostart(
        &f,
        "at-spi-fixture.desktop",
        &child_argv(assistive),
        "OnlyShowIn=Other;\n",
    );
    let (ordinary, ordinary_record) = capture_child(&f, "ordinary.json", false);
    let mut config = startup_config(&f, vec![(ordinary, 10)], Duration::from_secs(1));
    config.features.autostart = true;
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    f.state()
        .lock()
        .unwrap()
        .values
        .insert("/general/StartAssistiveTechnologies".into(), V::Bool(true));
    let mut service = f.service();
    service
        .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
        .unwrap();
    wait_record(&assistive_record);
    for _ in 0..2 {
        service.poll().unwrap();
    }
    assert!(!ordinary_record.exists());
    assert_eq!(service.status()["accessibility"]["state"], "Waiting");
    let _provider = A11yBackend::new(&f.address);
    let end = Instant::now() + WAIT;
    while !ordinary_record.exists() {
        service.poll().unwrap();
        assert!(Instant::now() < end);
    }
    let ordinary = wait_record(&ordinary_record);
    assert_eq!(service.status()["accessibility"]["state"], "Ready");
    assert_eq!(
        service.status()["accessibility"]["method"],
        "accessibility-bus-and-registry"
    );
    service
        .startup_registered(
            LaunchTicket {
                generation: 1,
                index: 0,
            },
            ordinary["pid"].as_u64().unwrap() as u32,
        )
        .unwrap();
    while service.state() != ManagerState::Idle {
        service.poll().unwrap();
        assert!(Instant::now() < end);
    }
    let snapshot = service.status();
    let receipts = snapshot["autostart_execution"]["receipts"]
        .as_array()
        .unwrap();
    assert_eq!(receipts.len(), 2);
    assert_eq!(
        receipts
            .iter()
            .map(|receipt| receipt["launches"].as_array().unwrap().len())
            .sum::<usize>(),
        1
    );
    assert_eq!(
        snapshot["accessibility"]["gtk_modules_bridge"],
        "not-injected; native UI accessibility stays SDK-owned"
    );
}

#[test]
fn missing_assistive_provider_has_visible_bounded_timeout_then_ordinary_startup_continues() {
    let f = Fixture::new();
    let (assistive, _) = capture_child(&f, "missing-assistive.json", false);
    write_autostart(&f, "at-spi-unready.desktop", &child_argv(assistive), "");
    let (ordinary, ordinary_record) = capture_child(&f, "after-timeout.json", false);
    startup_config(&f, vec![(ordinary, 10)], Duration::from_millis(10));
    f.state()
        .lock()
        .unwrap()
        .values
        .insert("/general/StartAssistiveTechnologies".into(), V::Bool(true));
    let mut service = f.service();
    let start = Instant::now();
    service
        .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
        .unwrap();
    assert!(!ordinary_record.exists());
    let end = start + WAIT;
    while service.state() != ManagerState::Idle {
        service.poll().unwrap();
        assert!(Instant::now() < end);
    }
    assert!(start.elapsed() >= ACCESSIBILITY_TIMEOUT);
    assert!(ordinary_record.exists());
    let snapshot = service.status();
    assert_eq!(snapshot["accessibility"]["state"], "TimedOut");
    assert!(
        snapshot["accessibility"]["diagnostic"]
            .as_str()
            .unwrap()
            .contains("deadline")
    );
}

fn restart_plan(command: Vec<String>, hint: u8) -> StartupPlan {
    StartupPlan {
        source: "restart-fixture".into(),
        clients: vec![StartupClient {
            id: "restart".into(),
            previous_id: Some("previous".into()),
            command,
            priority: 10,
            per_screen: false,
            screen: 0,
            directory: None,
            restart_hint: hint,
        }],
        diagnostics: vec![],
    }
}

#[test]
fn immediate_crash_loop_is_bounded_and_replacement_spawn_failure_is_retained() {
    let f = Fixture::new();
    let record = f.directory.join("crashes.log");
    let script =
        "import sys,os\nwith open(sys.argv[1],'a') as f: f.write(str(os.getpid())+'\\n')\n";
    let mut executor = StartupExecutor::new(
        restart_plan(
            vec![
                "/usr/bin/python3".into(),
                "-c".into(),
                script.into(),
                record.to_str().unwrap().into(),
            ],
            2,
        ),
        1,
        Duration::from_millis(100),
        startup_environment(&f),
        f.display.clone(),
        Instant::now(),
    )
    .unwrap();
    let end = Instant::now() + WAIT;
    loop {
        executor.poll(Instant::now()).unwrap();
        if executor.value()["restart"][0]["retained_for_next_session"] == true {
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    let lines = std::fs::read_to_string(record).unwrap();
    assert_eq!(lines.lines().count(), MAX_RESTART_ATTEMPTS as usize + 1);
    assert_eq!(
        executor.value()["restart"][0]["attempts"],
        MAX_RESTART_ATTEMPTS
    );
    let mut missing = StartupExecutor::new(
        restart_plan(vec!["/missing/executable".into()], 2),
        1,
        Duration::from_millis(10),
        startup_environment(&f),
        f.display.clone(),
        Instant::now(),
    )
    .unwrap();
    let end = Instant::now() + WAIT;
    loop {
        missing.poll(Instant::now()).unwrap();
        if missing.value()["restart"][0]["retained_for_next_session"] == true {
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    assert_eq!(missing.value()["errors"].as_array().unwrap().len(), 2);
}

#[test]
fn replacement_generations_fence_stale_properties_termination_and_shutdown_suppresses_retry() {
    let f = Fixture::new();
    let record = f.directory.join("replacements.log");
    let script = "import sys,os,time\np=sys.argv[1]\ntry: n=len(open(p).readlines())\nexcept FileNotFoundError: n=0\nwith open(p,'a') as f: f.write(str(os.getpid())+'\\n')\nif n>0: time.sleep(40)\n";
    let mut plan = restart_plan(
        vec![
            "/usr/bin/python3".into(),
            "-c".into(),
            script.into(),
            record.to_str().unwrap().into(),
        ],
        2,
    );
    plan.clients.push(StartupClient {
        id: "later-group".into(),
        previous_id: None,
        command: vec!["/bin/true".into()],
        priority: 20,
        per_screen: false,
        screen: 0,
        directory: None,
        restart_hint: 3,
    });
    let mut executor = StartupExecutor::new(
        plan,
        1,
        Duration::from_secs(2),
        startup_environment(&f),
        f.display.clone(),
        Instant::now(),
    )
    .unwrap();
    let end = Instant::now() + WAIT;
    loop {
        executor.poll(Instant::now()).unwrap();
        if std::fs::read_to_string(&record).is_ok_and(|text| text.lines().count() == 2) {
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    let pids = std::fs::read_to_string(&record)
        .unwrap()
        .lines()
        .map(|line| line.parse::<u32>().unwrap())
        .collect::<Vec<_>>();
    let snapshot = executor.value();
    let generation = snapshot["scheduler"]["progress"][0]["generation"]
        .as_u64()
        .unwrap();
    assert!(generation > 1);
    assert!(
        executor
            .registered(
                LaunchTicket {
                    generation: 1,
                    index: 0
                },
                pids[0]
            )
            .is_err()
    );
    assert!(
        executor
            .update_restart_hint(
                LaunchTicket {
                    generation: 1,
                    index: 0
                },
                pids[0],
                RestartStyle::Never
            )
            .is_err()
    );
    assert!(
        executor
            .terminate(
                LaunchTicket {
                    generation: 1,
                    index: 0
                },
                pids[0]
            )
            .is_err()
    );
    let ticket = LaunchTicket {
        generation,
        index: 0,
    };
    executor.registered(ticket, pids[1]).unwrap();
    executor
        .update_restart_hint(ticket, pids[1], RestartStyle::Anyway)
        .unwrap();
    executor.terminate(ticket, pids[1]).unwrap();
    for _ in 0..3 {
        executor.poll(Instant::now()).unwrap();
    }
    assert_eq!(std::fs::read_to_string(&record).unwrap().lines().count(), 2);
    assert_eq!(executor.value()["restart"][0]["terminated"], true);
    let mut stopped = StartupExecutor::new(
        restart_plan(vec!["/bin/true".into()], 2),
        1,
        Duration::from_millis(10),
        startup_environment(&f),
        f.display.clone(),
        Instant::now(),
    )
    .unwrap();
    stopped.poll(Instant::now()).unwrap();
    stopped.quiesce(true);
    let end = Instant::now() + WAIT;
    while stopped.value()["scheduler"]["progress"][0]["phase"] != "Exited" {
        stopped.poll(Instant::now()).unwrap();
        assert!(Instant::now() < end);
    }
    assert_eq!(stopped.value()["restart"][0]["attempts"], 0);
}

#[test]
fn manager_action_hooks_recheck_kiosk_and_login_execution_remains_explicitly_enabled() {
    let f = Fixture::new();
    let script = f.directory.join("effect.py");
    let marker = f.directory.join("effect.log");
    std::fs::write(
        &script,
        "import sys\nwith open(sys.argv[1],'a') as f: f.write('effect\\n')\n",
    )
    .unwrap();
    write_autostart(
        &f,
        "shutdown.desktop",
        &[
            "/usr/bin/python3".into(),
            script.to_str().unwrap().into(),
            marker.to_str().unwrap().into(),
        ],
        "RunHook=2\n",
    );
    let mut config = startup_config(
        &f,
        vec![(
            ChildSpec {
                program: "/bin/true".into(),
                arguments: vec![],
                required: false,
            },
            10,
        )],
        Duration::from_millis(10),
    );
    config.features.autostart = true;
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let mut service = f.service();
    service
        .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
        .unwrap();
    let end = Instant::now() + WAIT;
    while service.state() != ManagerState::Idle {
        service.poll().unwrap();
        assert!(Instant::now() < end);
    }
    std::fs::write(
        f.directory.join("policy/xfce4-session.kioskrc"),
        "Shutdown=NONE\n",
    )
    .unwrap();
    assert!(
        service
            .run_action_hooks(2, PolicyOperation::Shutdown, false, None)
            .is_err()
    );
    assert!(!marker.exists());
    std::fs::write(
        f.directory.join("policy/xfce4-session.kioskrc"),
        "Shutdown=ALL\n",
    )
    .unwrap();
    service
        .run_action_hooks(2, PolicyOperation::Shutdown, false, None)
        .unwrap();
    service.cancel_action_hooks(2).unwrap();
    assert_eq!(
        service
            .run_action_hooks(2, PolicyOperation::Shutdown, false, None)
            .unwrap()["cancelled"],
        true
    );
    while !marker.exists() {
        service.poll().unwrap();
        assert!(Instant::now() < end);
    }
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "effect\n");
    assert_eq!(service.state(), ManagerState::Idle);
}

#[test]
fn legacy_assistive_root_marker_releases_startup_without_injecting_gtk_modules() {
    let f = Fixture::new();
    startup_config(
        &f,
        vec![(
            ChildSpec {
                program: "/bin/true".into(),
                arguments: vec![],
                required: false,
            },
            10,
        )],
        Duration::from_millis(20),
    );
    f.state()
        .lock()
        .unwrap()
        .values
        .insert("/general/StartAssistiveTechnologies".into(), V::Bool(true));
    let result = Command::new("/usr/bin/xprop")
        .args([
            "-display",
            &f.display,
            "-root",
            "-f",
            "AT_SPI_IOR",
            "8s",
            "-set",
            "AT_SPI_IOR",
            "IOR:private-fixture",
        ])
        .output()
        .unwrap();
    assert!(result.status.success());
    let mut env = startup_environment(&f);
    env.set("GTK_MODULES", "preserve-borrowed-module").unwrap();
    let mut service = f.service();
    service
        .begin_startup(env, &f.directory.join("scales.json"))
        .unwrap();
    let end = Instant::now() + WAIT;
    while service.state() != ManagerState::Idle {
        service.poll().unwrap();
        assert!(Instant::now() < end);
    }
    assert_eq!(service.status()["accessibility"]["state"], "Ready");
    assert_eq!(
        service.status()["accessibility"]["method"],
        "legacy-root-marker"
    );
}

#[test]
fn enabled_native_cli_executes_login_once_and_reports_receipts_without_changing_default_login() {
    let f = Fixture::new();
    let script = f.directory.join("login.py");
    let marker = f.directory.join("login.log");
    std::fs::write(
        &script,
        "import sys\nwith open(sys.argv[1],'a') as f: f.write('login\\n')\n",
    )
    .unwrap();
    write_autostart(
        &f,
        "login.desktop",
        &[
            "/usr/bin/python3".into(),
            script.to_str().unwrap().into(),
            marker.to_str().unwrap().into(),
        ],
        "",
    );
    let mut config = startup_config(
        &f,
        vec![(
            ChildSpec {
                program: "/bin/true".into(),
                arguments: vec![],
                required: false,
            },
            10,
        )],
        Duration::from_millis(20),
    );
    config.features.autostart = true;
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let mut process = Process(
        f.command()
            .env("XDG_CONFIG_DIRS", f.directory.join("system-config"))
            .args(["--session-manager", "--session-manager-config"])
            .arg(f.config())
            .args(["--duration", "1"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let end = Instant::now() + WAIT;
    while !marker.exists() {
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    let snapshot = status(&mut f.connection());
    assert_eq!(snapshot["state"], 1);
    assert_eq!(snapshot["autostart_execution"]["receipts"][0]["hook"], 0);
    assert_eq!(
        snapshot["autostart_execution"]["receipts"][0]["launches"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(process.0.wait().unwrap().success());
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "login\n");
    assert_eq!(f.state().lock().unwrap().writes, 0);
    absent(&mut f.connection());
}

fn agent_values(ssh: bool, gpg: bool) -> BTreeMap<String, V> {
    BTreeMap::from([
        ("/startup/ssh-agent/enabled".into(), V::Bool(ssh)),
        ("/startup/gpg-agent/enabled".into(), V::Bool(gpg)),
    ])
}

fn helper_script(f: &Fixture, name: &str, script: &str) -> PathBuf {
    let directory = f.directory.join("bin");
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join(name);
    std::fs::write(&path, format!("#!/usr/bin/python3\n{script}")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn helper_environment(f: &Fixture) -> SessionEnvironment {
    let mut environment = startup_environment(f);
    environment
        .set(
            "PATH",
            format!("{}:/usr/bin:/bin", f.directory.join("bin").display()),
        )
        .unwrap();
    environment
}

fn compatibility_settings(gnome: bool, kde: bool) -> SessionSettings {
    SessionSettings::from_values(
        &BTreeMap::from([
            ("/compat/LaunchGNOME".into(), V::Bool(gnome)),
            ("/compat/LaunchKDE".into(), V::Bool(kde)),
        ]),
        BTreeSet::new(),
        ":fixture".into(),
    )
    .unwrap()
}

fn root_proxy(f: &Fixture) -> String {
    let result = Command::new("/usr/bin/xprop")
        .args(["-display", &f.display, "-root", "GNOME_SM_PROXY"])
        .output()
        .unwrap();
    String::from_utf8(result.stdout).unwrap()
}

fn set_proxy(f: &Fixture, id: &str) {
    assert!(
        Command::new("/usr/bin/xprop")
            .args([
                "-display",
                &f.display,
                "-root",
                "-f",
                "GNOME_SM_PROXY",
                "32c",
                "-set",
                "GNOME_SM_PROXY",
                id
            ])
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn real_ssh_agent_reuse_and_cleanup_ignore_inherited_pid_values_and_preserve_foreign_process() {
    let f = Fixture::new();
    let mut environment = startup_environment(&f);
    let mut foreign = Process(Command::new("/bin/sleep").arg("40").spawn().unwrap());
    let owner = AgentServices::start(true, &agent_values(true, false), &mut environment).unwrap();
    assert_eq!(owner.value()["ssh"]["state"], "owned", "{}", owner.value());
    let pid = owner.value()["ssh"]["pid"].as_u64().unwrap() as u32;
    let socket = PathBuf::from(environment.get("SSH_AUTH_SOCK").unwrap());
    probe_ssh_agent(&socket).unwrap();
    let mut borrowed = environment.clone();
    borrowed
        .set("SSH_AGENT_PID", foreign.0.id().to_string())
        .unwrap();
    let lease = AgentServices::start(true, &agent_values(true, false), &mut borrowed).unwrap();
    assert_eq!(lease.value()["ssh"]["state"], "borrowed");
    drop(lease);
    probe_ssh_agent(&socket).unwrap();
    assert!(foreign.0.try_wait().unwrap().is_none());
    let mut command = Command::new("/usr/bin/python3");
    environment.apply(&mut command);
    let output=command.args(["-c","import os,json;print(json.dumps({'socket':os.environ['SSH_AUTH_SOCK'],'pid':os.environ['SSH_AGENT_PID']}))"]).output().unwrap();
    let child: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(child["socket"], socket.to_str().unwrap());
    assert_eq!(child["pid"], pid.to_string());
    drop(owner);
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    assert!(!socket.exists());
    assert!(foreign.0.try_wait().unwrap().is_none());
}

#[test]
fn real_gpg_standard_socket_is_reused_without_global_shutdown_and_owned_child_is_reaped() {
    let f = Fixture::new();
    let mut environment = startup_environment(&f);
    let home = f.directory.join("gnupg");
    environment.set("GNUPGHOME", &home).unwrap();
    let owner = AgentServices::start(
        true,
        &{
            let mut values = agent_values(true, true);
            values.insert(
                "/startup/ssh-agent/type".into(),
                V::String("gpg-agent".into()),
            );
            values
        },
        &mut environment,
    )
    .unwrap();
    assert_eq!(owner.value()["gpg"]["state"], "owned", "{}", owner.value());
    assert!(environment.get("SSH_AUTH_SOCK").is_some());
    probe_ssh_agent(std::path::Path::new(
        environment.get("SSH_AUTH_SOCK").unwrap(),
    ))
    .unwrap();
    let pid = owner.value()["gpg"]["pid"].as_u64().unwrap() as u32;
    let mut command = Command::new("/usr/bin/gpgconf");
    environment.apply(&mut command);
    let output = command
        .arg("--homedir")
        .arg(&home)
        .args(["--list-dirs", "agent-socket"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let socket = decode_agent_path(std::str::from_utf8(&output.stdout).unwrap()).unwrap();
    assert_eq!(probe_gpg_agent(&socket).unwrap(), pid);
    let mut borrowed = environment.clone();
    let lease = AgentServices::start(
        true,
        &{
            let mut values = agent_values(true, true);
            values.insert(
                "/startup/ssh-agent/type".into(),
                V::String("gpg-agent".into()),
            );
            values
        },
        &mut borrowed,
    )
    .unwrap();
    assert_eq!(lease.value()["gpg"]["state"], "borrowed");
    drop(lease);
    assert_eq!(probe_gpg_agent(&socket).unwrap(), pid);
    drop(owner);
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
}

#[test]
fn agent_helper_pid_output_and_missing_capabilities_cannot_redirect_owned_cleanup() {
    let f = Fixture::new();
    let mut foreign = Process(Command::new("/bin/sleep").arg("40").spawn().unwrap());
    let marker = f.directory.join("must-not-run");
    helper_script(
        &f,
        "ssh-agent",
        &format!(
            "import os,sys\nif '-h' in sys.argv: print('usage: ssh-agent -D -a bind');sys.exit(0)\nprint('SSH_AGENT_PID={}; export SSH_AGENT_PID;',flush=True)\nprint('DANGEROUS=$(touch {})',flush=True)\nos.execv('/usr/bin/ssh-agent',['ssh-agent']+sys.argv[1:])\n",
            foreign.0.id(),
            marker.display()
        ),
    );
    let mut environment = helper_environment(&f);
    let services =
        AgentServices::start(true, &agent_values(true, false), &mut environment).unwrap();
    assert_eq!(
        services.value()["ssh"]["state"],
        "owned",
        "{}",
        services.value()
    );
    assert_ne!(services.value()["ssh"]["pid"], foreign.0.id());
    drop(services);
    assert!(foreign.0.try_wait().unwrap().is_none());
    assert!(!marker.exists());
    let empty = f.directory.join("empty");
    std::fs::create_dir(&empty).unwrap();
    environment.set("PATH", &empty).unwrap();
    let services =
        AgentServices::start(true, &agent_values(true, false), &mut environment).unwrap();
    assert_eq!(services.value()["ssh"]["state"], "unavailable");
    assert!(foreign.0.try_wait().unwrap().is_none());
}

#[test]
fn existing_compatibility_owners_and_foreign_proxy_marker_are_preserved_without_launch() {
    let f = Fixture::new();
    let mut bus = f.connection();
    assert_eq!(bus.request_name("org.freedesktop.secrets", 4).unwrap(), 1);
    assert_eq!(bus.request_name("org.kde.klauncher", 4).unwrap(), 1);
    let unique = bus.unique_name().to_owned();
    set_proxy(&f, "4242");
    let mut environment = startup_environment(&f);
    let services = CompatibilityServices::start(
        &compatibility_settings(true, true),
        &mut environment,
        &f.display,
        1,
    )
    .unwrap();
    let snapshot = services.value();
    assert_eq!(snapshot["kde"]["state"], "foreign-preserved");
    assert_eq!(snapshot["gnome"]["proxy"]["state"], "foreign-preserved");
    assert_eq!(snapshot["gnome"]["keyring"]["state"], "borrowed-preserved");
    drop(services);
    assert_eq!(
        f.connection()
            .get_name_owner("org.freedesktop.secrets")
            .unwrap(),
        unique
    );
    assert_eq!(
        f.connection().get_name_owner("org.kde.klauncher").unwrap(),
        unique
    );
    assert!(root_proxy(&f).contains("4242"));
}

const GNOME_FIXTURE: &str = r#"import os,sys,json
if '--help' in sys.argv: print('--foreground --components --control-directory');sys.exit(0)
import dbus,dbus.service,dbus.mainloop.glib
from gi.repository import GLib
dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
control=sys.argv[sys.argv.index('--control-directory')+1]
print('GNOME_KEYRING_CONTROL='+control,flush=True)
bus=dbus.SessionBus()
names=[dbus.service.BusName(name,bus,allow_replacement=True) for name in ['org.freedesktop.secrets','org.gnome.keyring']]
with open(os.environ['HEXFACE_FIXTURE_RECORD'],'w') as f: json.dump({'pid':os.getpid(),'args':sys.argv[1:],'control':control,'ssh':os.environ.get('SSH_AUTH_SOCK')},f)
GLib.MainLoop().run()
"#;

const KDE_FIXTURE: &str = r#"import os,sys,json
if '--help' in sys.argv: print('--no-fork');sys.exit(0)
import dbus,dbus.service,dbus.mainloop.glib
from gi.repository import GLib
dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
bus=dbus.SessionBus();name=dbus.service.BusName('org.kde.klauncher',bus,allow_replacement=True);loop=GLib.MainLoop()
def log(value):
 with open(os.environ['HEXFACE_FIXTURE_RECORD'],'a') as f: f.write(json.dumps(value)+'\n')
class Launcher(dbus.service.Object):
 @dbus.service.method('org.kde.KLauncher',in_signature='ss',out_signature='')
 def setLaunchEnv(self,key,value): log({'key':str(key),'value':str(value)})
 @dbus.service.method('org.kde.KLauncher',in_signature='',out_signature='')
 def terminate_kdeinit(self): log({'stop':True});GLib.idle_add(loop.quit)
obj=Launcher(bus,'/KLauncher')
log({'pid':os.getpid(),'session':os.environ.get('SESSION_MANAGER'),'bind':os.environ.get('LD_BIND_NOW'),'dyld':os.environ.get('DYLD_FORCE_FLAT_NAMESPACE'),'ssh':os.environ.get('SSH_AUTH_SOCK')})
loop.run()
"#;

#[test]
fn owned_gnome_foreground_and_proxy_cleanup_preserve_successor_owner_and_marker() {
    let f = Fixture::new();
    helper_script(&f, "gnome-keyring-daemon", GNOME_FIXTURE);
    let record = f.directory.join("gnome.json");
    let mut environment = helper_environment(&f);
    environment.set("HEXFACE_FIXTURE_RECORD", &record).unwrap();
    let services = CompatibilityServices::start(
        &compatibility_settings(true, false),
        &mut environment,
        &f.display,
        1,
    )
    .unwrap();
    let snapshot = services.value();
    assert_eq!(snapshot["gnome"]["keyring"]["state"], "owned", "{snapshot}");
    assert_eq!(snapshot["gnome"]["proxy"]["state"], "owned");
    let pid = wait_record(&record)["pid"].as_u64().unwrap();
    assert!(root_proxy(&f).contains(&snapshot["gnome"]["proxy"]["window"].to_string()));
    assert!(environment.get("GNOME_KEYRING_CONTROL").is_some());
    let mut successor = f.connection();
    assert_eq!(
        successor
            .request_name("org.freedesktop.secrets", 6)
            .unwrap(),
        1
    );
    set_proxy(&f, "8181");
    drop(services);
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    assert_eq!(
        f.connection()
            .get_name_owner("org.freedesktop.secrets")
            .unwrap(),
        successor.unique_name()
    );
    assert!(root_proxy(&f).contains("8181"));
}

#[test]
fn missing_compatibility_helpers_are_explicit_and_owned_proxy_is_removed_on_partial_startup() {
    let f = Fixture::new();
    let empty = f.directory.join("empty");
    std::fs::create_dir(&empty).unwrap();
    let mut environment = startup_environment(&f);
    environment.set("PATH", empty).unwrap();
    let services = CompatibilityServices::start(
        &compatibility_settings(true, true),
        &mut environment,
        &f.display,
        1,
    )
    .unwrap();
    let snapshot = services.value();
    assert_eq!(snapshot["kde"]["state"], "unavailable");
    assert_eq!(snapshot["gnome"]["keyring"]["state"], "unavailable");
    assert_eq!(snapshot["gnome"]["proxy"]["state"], "owned");
    drop(services);
    assert!(!root_proxy(&f).contains("CARDINAL"));
}

#[test]
fn owned_kde_launcher_gets_literal_environment_and_conditional_stop_without_global_shutdown() {
    let f = Fixture::new();
    helper_script(&f, "kdeinit4", KDE_FIXTURE);
    let record = f.directory.join("kde.log");
    let mut environment = helper_environment(&f);
    environment.set("HEXFACE_FIXTURE_RECORD", &record).unwrap();
    environment
        .set("SESSION_MANAGER", "local/literal with space:session")
        .unwrap();
    let services = CompatibilityServices::start(
        &compatibility_settings(false, true),
        &mut environment,
        &f.display,
        2,
    )
    .unwrap();
    let snapshot = services.value();
    assert_eq!(snapshot["kde"]["state"], "owned", "{snapshot}");
    let pid = snapshot["kde"]["pid"].as_u64().unwrap();
    drop(services);
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    let records = std::fs::read_to_string(record)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(records[0]["session"], "");
    assert_eq!(records[0]["bind"], "true");
    assert_eq!(records[0]["dyld"], "");
    assert!(
        records
            .iter()
            .any(|record| record["key"] == "SESSION_MANAGER"
                && record["value"] == "local/literal with space:session")
    );
    assert!(
        records
            .iter()
            .any(|record| record["key"] == "KDE_MULTIHEAD" && record["value"] == "true")
    );
    assert!(records.last().unwrap()["stop"].as_bool().unwrap());
}

#[test]
fn native_cli_agent_environment_reaches_children_and_activation_and_cleans_only_owned_agent() {
    let f = Fixture::new();
    let (capture, record) = capture_child(&f, "agent-child.json", false);
    let mut config = startup_config(&f, vec![(capture, 10)], Duration::from_millis(20));
    config.features.agents = true;
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    f.state()
        .lock()
        .unwrap()
        .values
        .extend(agent_values(true, false));
    let mut process = Process(
        f.command()
            .env("XDG_CONFIG_DIRS", f.directory.join("system-config"))
            .args(["--session-manager", "--session-manager-config"])
            .arg(f.config())
            .args(["--duration", "1"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let record = wait_record(&record);
    let snapshot = status(&mut f.connection());
    assert_eq!(snapshot["agents"]["ssh"]["state"], "owned");
    let pid = snapshot["agents"]["ssh"]["pid"].as_u64().unwrap();
    let socket = record["env"]["SSH_AUTH_SOCK"].as_str().unwrap();
    assert!(
        snapshot["activation"]["keys"]
            .as_array()
            .unwrap()
            .iter()
            .any(|key| key == "SSH_AUTH_SOCK")
    );
    probe_ssh_agent(std::path::Path::new(socket)).unwrap();
    assert!(process.0.wait().unwrap().success());
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    assert!(!std::path::Path::new(socket).exists());
}

#[test]
fn canonical_agent_locks_override_custom_options_and_service_preparation_is_idempotent() {
    let f = Fixture::new();
    let (capture, record) = capture_child(&f, "locked-agent-child.json", false);
    let mut config = startup_config(&f, vec![(capture, 10)], Duration::from_millis(20));
    config.features.agents = true;
    config.settings_channel = "hexface-agent-fixture".into();
    {
        let authority = f.state();
        let mut state = authority.lock().unwrap();
        state.values.extend(agent_values(true, false));
        let mut custom = state.values.clone();
        custom.extend(agent_values(false, true));
        state
            .channels
            .insert(config.settings_channel.clone(), custom);
        state.locked.insert("/startup/ssh-agent/enabled".into());
        state.locked.insert("/startup/gpg-agent/enabled".into());
    }
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let mut service = f.service();
    let environment = startup_environment(&f);
    let mut wrong = environment.clone();
    wrong.set("DISPLAY", ":999").unwrap();
    assert!(service.prepare_services(wrong).is_err());
    assert!(service.status()["agents"].is_null());
    let first = service.prepare_services(environment.clone()).unwrap();
    let pid = service.status()["agents"]["ssh"]["pid"].as_u64().unwrap();
    let second = service.prepare_services(environment).unwrap();
    assert_eq!(first.get("SSH_AUTH_SOCK"), second.get("SSH_AUTH_SOCK"));
    assert_eq!(service.status()["agents"]["ssh"]["pid"], pid);
    assert_eq!(service.status()["agents"]["gpg"]["state"], "disabled");
    service
        .begin_startup(second, &f.directory.join("scales.json"))
        .unwrap();
    assert_eq!(
        wait_record(&record)["env"]["SSH_AGENT_PID"],
        pid.to_string()
    );
    drop(service);
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
}

#[test]
fn optional_services_start_in_source_order_and_publish_validated_environment_before_clients() {
    let f = Fixture::new();
    helper_script(
        &f,
        "gnome-keyring-daemon",
        &GNOME_FIXTURE.replace("HEXFACE_FIXTURE_RECORD", "HEXFACE_GNOME_RECORD"),
    );
    helper_script(
        &f,
        "kdeinit4",
        &KDE_FIXTURE.replace("HEXFACE_FIXTURE_RECORD", "HEXFACE_KDE_RECORD"),
    );
    let gnome = f.directory.join("ordered-gnome.json");
    let kde = f.directory.join("ordered-kde.log");
    let (capture, record) = capture_child(&f, "after-services.json", false);
    let mut config = startup_config(&f, vec![(capture, 10)], Duration::from_millis(20));
    config.features.agents = true;
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    {
        let authority = f.state();
        let mut state = authority.lock().unwrap();
        state.values.extend(agent_values(true, false));
        state
            .values
            .insert("/compat/LaunchGNOME".into(), V::Bool(true));
        state
            .values
            .insert("/compat/LaunchKDE".into(), V::Bool(true));
    }
    let mut environment = helper_environment(&f);
    environment.set("HEXFACE_GNOME_RECORD", &gnome).unwrap();
    environment.set("HEXFACE_KDE_RECORD", &kde).unwrap();
    let mut service = f.service();
    service
        .begin_startup(environment, &f.directory.join("scales.json"))
        .unwrap();
    let client = wait_record(&record);
    let gnome_record = wait_record(&gnome);
    let kde_record: Value = serde_json::from_str(
        std::fs::read_to_string(kde)
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(client["env"]["SSH_AUTH_SOCK"], gnome_record["ssh"]);
    assert_eq!(client["env"]["SSH_AUTH_SOCK"], kde_record["ssh"]);
    assert_eq!(
        client["env"]["GNOME_KEYRING_CONTROL"],
        gnome_record["control"]
    );
    assert!(client["env"].get("LD_BIND_NOW").is_none());
    assert_eq!(
        service.status()["compatibility"]["gnome"]["keyring"]["state"],
        "owned"
    );
    assert_eq!(service.status()["compatibility"]["kde"]["state"], "owned");
    let agent = service.status()["agents"]["ssh"]["pid"].as_u64().unwrap();
    drop(service);
    assert!(!std::path::Path::new(&format!("/proc/{agent}")).exists());
    assert!(!root_proxy(&f).contains("CARDINAL"));
}

#[test]
fn malformed_keyring_output_reaps_partial_owned_helper_and_never_signals_reported_foreign_pid() {
    let f = Fixture::new();
    let mut foreign = Process(Command::new("/bin/sleep").arg("40").spawn().unwrap());
    let script = GNOME_FIXTURE.replace(
        "print('GNOME_KEYRING_CONTROL='+control,flush=True)",
        "print('GNOME_KEYRING_PID='+os.environ['FOREIGN_PID'],flush=True)",
    );
    helper_script(&f, "gnome-keyring-daemon", &script);
    let record = f.directory.join("invalid-keyring.json");
    let mut environment = helper_environment(&f);
    environment.set("HEXFACE_FIXTURE_RECORD", &record).unwrap();
    environment
        .set("FOREIGN_PID", foreign.0.id().to_string())
        .unwrap();
    let services = CompatibilityServices::start(
        &compatibility_settings(true, false),
        &mut environment,
        &f.display,
        1,
    )
    .unwrap();
    assert_eq!(services.value()["gnome"]["keyring"]["state"], "unavailable");
    let pid = wait_record(&record)["pid"].as_u64().unwrap();
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    assert!(foreign.0.try_wait().unwrap().is_none());
    assert!(environment.get("GNOME_KEYRING_CONTROL").is_none());
    drop(services);
    assert!(!root_proxy(&f).contains("CARDINAL"));
    assert!(foreign.0.try_wait().unwrap().is_none());
}

#[test]
fn malformed_supervised_gpg_output_rolls_back_environment_and_cleans_only_owned_socket_process() {
    let f = Fixture::new();
    let mut foreign = Process(Command::new("/bin/sleep").arg("40").spawn().unwrap());
    let marker = f.directory.join("not-evaluated");
    helper_script(
        &f,
        "gpg-agent",
        &format!(
            "import os,sys\nif '--dump-options' not in sys.argv: print('UNEXPECTED=$(touch {})',flush=True)\nos.execv('/usr/bin/gpg-agent',['gpg-agent']+sys.argv[1:])\n",
            marker.display()
        ),
    );
    let mut environment = helper_environment(&f);
    let home = f.directory.join("gnupg");
    environment.set("GNUPGHOME", &home).unwrap();
    let services =
        AgentServices::start(true, &agent_values(false, true), &mut environment).unwrap();
    assert_eq!(
        services.value()["gpg"]["state"],
        "unavailable",
        "{}",
        services.value()
    );
    assert!(
        services.value()["gpg"]["error"]
            .as_str()
            .unwrap()
            .contains("Unrecognized agent environment")
    );
    assert!(foreign.0.try_wait().unwrap().is_none());
    assert!(!marker.exists());
    let mut command = Command::new("/usr/bin/gpgconf");
    environment.apply(&mut command);
    let output = command
        .arg("--homedir")
        .arg(home)
        .args(["--list-dirs", "agent-socket"])
        .output()
        .unwrap();
    let socket = decode_agent_path(std::str::from_utf8(&output.stdout).unwrap()).unwrap();
    assert!(!socket.exists());
    drop(services);
    assert!(foreign.0.try_wait().unwrap().is_none());
}

#[test]
fn startup_plan_failure_after_agent_preparation_reaps_the_owned_agent_and_releases_manager() {
    let f = Fixture::new();
    let record = f.directory.join("partial-agent.json");
    helper_script(
        &f,
        "ssh-agent",
        &format!(
            "import os,sys,json\nif '-h' in sys.argv: print('usage: -D -a socket');sys.exit(0)\nwith open({:?},'w') as f: json.dump({{'pid':os.getpid(),'socket':sys.argv[sys.argv.index('-a')+1]}},f)\nos.execv('/usr/bin/ssh-agent',['ssh-agent']+sys.argv[1:])\n",
            record.to_str().unwrap()
        ),
    );
    let mut config = startup_config(
        &f,
        vec![(
            ChildSpec {
                program: "/bin/true".into(),
                arguments: vec![],
                required: false,
            },
            10,
        )],
        Duration::from_millis(20),
    );
    config.features.agents = true;
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    {
        let authority = f.state();
        let mut state = authority.lock().unwrap();
        state.values.extend(agent_values(true, false));
        state
            .values
            .insert("/sessions/Fixture/IsFailsafe".into(), V::Bool(false));
    }
    let result = f
        .command()
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", f.directory.join("bin").display()),
        )
        .args(["--session-manager", "--session-manager-config"])
        .arg(f.config())
        .args(["--duration", "1"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    let record = wait_record(&record);
    let pid = record["pid"].as_u64().unwrap();
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    assert!(!std::path::Path::new(record["socket"].as_str().unwrap()).exists());
    absent(&mut f.connection());
}

fn client_call(
    bus: &mut DesktopBusConnection,
    path: &str,
    member: &str,
    body: Vec<B>,
) -> BusMessage {
    bus.call_timeout(SERVICE, path, CLIENT_INTERFACE, member, body, WAIT)
        .unwrap()
}

fn register_client(bus: &mut DesktopBusConnection, app: &str, startup: &str) -> String {
    let reply = call(
        bus,
        INTERFACE,
        "RegisterClient",
        vec![B::String(app.into()), B::String(startup.into())],
    );
    assert_eq!(reply.kind, BusMessageKind::MethodReturn, "{reply:?}");
    let [B::ObjectPath(path)] = reply.body.as_slice() else {
        panic!("{reply:?}");
    };
    path.clone()
}

fn sm_dictionary(values: &[(&str, B)]) -> B {
    B::Array {
        element_signature: "{sv}".into(),
        values: values
            .iter()
            .map(|(name, value)| {
                B::DictEntry(
                    Box::new(B::String((*name).into())),
                    Box::new(B::Variant(Box::new(value.clone()))),
                )
            })
            .collect(),
    }
}

fn sm_names(values: &[&str]) -> B {
    B::Array {
        element_signature: "s".into(),
        values: values
            .iter()
            .map(|name| B::String((*name).into()))
            .collect(),
    }
}

#[test]
fn dbus_client_export_precedes_registration_signal_and_unique_owners_isolate_same_pid() {
    let f = Fixture::new();
    let _manager = Running::new(f.service());
    let mut watcher = f.connection();
    watcher
        .add_match("type='signal',interface='org.xfce.Session.Manager',member='ClientRegistered'")
        .unwrap();
    let mut first = f.connection();
    let mut second = f.connection();
    let path = register_client(&mut first, "fixture.same", "");
    let event = loop {
        if let Some(message) = watcher.receive(WAIT).unwrap() {
            if message.member.as_deref() == Some("ClientRegistered") {
                break message;
            }
        }
    };
    assert_eq!(event.body, vec![B::ObjectPath(path.clone())]);
    let id = client_call(&mut watcher, &path, "GetID", vec![]);
    assert_eq!(id.kind, BusMessageKind::MethodReturn);
    assert_eq!(
        client_call(&mut watcher, &path, "GetState", vec![]).body,
        vec![B::U32(0)]
    );
    let other = register_client(&mut second, "fixture.same", "");
    assert_ne!(path, other);
    assert_ne!(
        id.body,
        client_call(&mut second, &other, "GetID", vec![]).body
    );
    error(
        call(
            &mut second,
            INTERFACE,
            "UnregisterClient",
            vec![B::ObjectPath(path.clone())],
        ),
        "org.freedesktop.DBus.Error.AccessDenied",
    );
    error(
        client_call(
            &mut second,
            &path,
            "SetSmProperties",
            vec![sm_dictionary(&[("Program", B::String("stolen".into()))])],
        ),
        "org.freedesktop.DBus.Error.AccessDenied",
    );
    assert_eq!(
        call(
            &mut first,
            INTERFACE,
            "UnregisterClient",
            vec![B::ObjectPath(path.clone())]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    error(
        client_call(&mut watcher, &path, "GetID", vec![]),
        "org.freedesktop.DBus.Error.UnknownObject",
    );
    assert_eq!(
        client_call(&mut watcher, &other, "GetState", vec![]).body,
        vec![B::U32(0)]
    );
}

#[test]
fn dbus_name_loss_removes_only_exact_owner_and_emits_disconnected_before_unexport() {
    let f = Fixture::new();
    let _manager = Running::new(f.service());
    let mut observer = f.connection();
    observer
        .add_match("type='signal',interface='org.xfce.Session.Client',member='StateChanged'")
        .unwrap();
    let mut first = f.connection();
    let path = register_client(&mut first, "fixture", "token-one");
    let mut survivor = f.connection();
    let other = register_client(&mut survivor, "fixture", "token-two");
    drop(first);
    let end = Instant::now() + WAIT;
    loop {
        let clients = status(&mut observer)["clients"].as_array().unwrap().clone();
        if clients == vec![Value::String(other.clone())] {
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    let end = Instant::now() + WAIT;
    loop {
        if let Some(signal) = observer.receive(STEP).unwrap() {
            if signal.path.as_deref() == Some(&path)
                && signal.member.as_deref() == Some("StateChanged")
            {
                assert_eq!(signal.body, vec![B::U32(0), B::U32(7)]);
                break;
            }
        }
        assert!(Instant::now() < end);
    }
    error(
        client_call(&mut observer, &path, "GetState", vec![]),
        "org.freedesktop.DBus.Error.UnknownObject",
    );
    assert_eq!(
        client_call(&mut survivor, &other, "GetState", vec![]).body,
        vec![B::U32(0)]
    );
    let fresh = register_client(&mut observer, "fixture", "token-one");
    assert_ne!(fresh, path);
}

#[test]
fn dbus_sm_properties_roundtrip_exact_variants_atomic_failures_signals_and_defaults() {
    let f = Fixture::new();
    let _manager = Running::new(f.service());
    let mut owner = f.connection();
    let path = register_client(&mut owner, "fixture", "");
    let mut observer = f.connection();
    observer
        .add_match(&format!(
            "type='signal',interface='{CLIENT_INTERFACE}',path='{path}'"
        ))
        .unwrap();
    let edit = sm_dictionary(&[
        ("Program", B::String("literal app".into())),
        ("RestartCommand", sm_names(&["/bin/echo", "; $()"])),
        ("RestartStyleHint", B::Byte(2)),
        ("_GSM_Priority", B::Byte(88)),
        ("_Vendor.Test", B::String("café".into())),
    ]);
    assert_eq!(
        client_call(&mut owner, &path, "SetSmProperties", vec![edit.clone()]).kind,
        BusMessageKind::MethodReturn
    );
    let fetched = client_call(
        &mut observer,
        &path,
        "GetSmProperties",
        vec![sm_names(&[
            "Program",
            "RestartCommand",
            "RestartStyleHint",
            "_GSM_Priority",
            "_Vendor.Test",
            "missing",
        ])],
    );
    let received = SmProperties::from_bus(&fetched.body[0]).unwrap();
    assert_eq!(received.len(), 5);
    let mut props = SmProperties::default();
    props.set(received).unwrap();
    assert_eq!(props.restart_style(), 2);
    assert_eq!(props.priority(), 88);
    let end = Instant::now() + WAIT;
    let mut signals = Vec::new();
    while signals.len() < 5 {
        if let Some(signal) = observer.receive(STEP).unwrap() {
            if signal.member.as_deref() == Some("SmPropertyChanged") {
                assert_eq!(signal.body_signature().unwrap(), "sv");
                signals.push(signal);
            }
        }
        assert!(Instant::now() < end);
    }
    let before = client_call(&mut owner, &path, "GetAllSmProperties", vec![]).body;
    for edit in [
        sm_dictionary(&[
            ("Program", B::String("partial".into())),
            ("RestartStyleHint", B::Byte(4)),
        ]),
        sm_dictionary(&[
            ("Program", B::String("partial".into())),
            ("_Vendor.Bad", B::Bool(true)),
        ]),
        sm_dictionary(&[
            ("Program", B::String("one".into())),
            ("Program", B::String("two".into())),
        ]),
        sm_dictionary(&[
            ("Program", B::String("partial".into())),
            ("ProcessID", B::String("1".into())),
        ]),
    ] {
        error(
            client_call(&mut owner, &path, "SetSmProperties", vec![edit]),
            "org.freedesktop.DBus.Error.InvalidArgs",
        );
        assert_eq!(
            client_call(&mut owner, &path, "GetAllSmProperties", vec![]).body,
            before
        );
    }
    assert_eq!(
        client_call(&mut owner, &path, "SetSmProperties", vec![edit]).kind,
        BusMessageKind::MethodReturn
    );
    assert_eq!(
        client_call(
            &mut owner,
            &path,
            "DeleteSmProperties",
            vec![sm_names(&["RestartStyleHint", "_GSM_Priority", "missing"])]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    let end = Instant::now() + WAIT;
    let mut deleted = Vec::new();
    while deleted.len() < 2 {
        if let Some(signal) = observer.receive(STEP).unwrap() {
            assert_ne!(
                signal.member.as_deref(),
                Some("SmPropertyChanged"),
                "no-op/failed edits must not emit changes"
            );
            if signal.member.as_deref() == Some("SmPropertyDeleted") {
                deleted.push(signal);
            }
        }
        assert!(Instant::now() < end);
    }
    let state = status(&mut owner);
    let registry = state["client_registry"].as_array().unwrap();
    assert_eq!(registry[0]["priority"], 50);
    assert_eq!(registry[0]["restart_style"], 0);
    let process = client_call(
        &mut owner,
        &path,
        "GetSmProperties",
        vec![sm_names(&["ProcessID"])],
    );
    assert_eq!(
        SmProperties::from_bus(&process.body[0]).unwrap(),
        vec![(
            "ProcessID".into(),
            SmValue::String(std::process::id().to_string())
        )]
    );
}

#[test]
fn client_objects_keep_frozen_introspection_signatures_and_later_save_calls_explicit() {
    let f = Fixture::new();
    let _manager = Running::new(f.service());
    let mut owner = f.connection();
    let path = register_client(&mut owner, "fixture", "");
    let xml = owner
        .call_timeout(
            SERVICE,
            &path,
            "org.freedesktop.DBus.Introspectable",
            "Introspect",
            vec![],
            WAIT,
        )
        .unwrap();
    assert_eq!(xml.body, vec![B::String(client_introspection(&path))]);
    for (member, body) in [
        ("GetID", vec![B::Byte(0)]),
        ("GetSmProperties", vec![]),
        ("SetSmProperties", vec![B::String("bad".into())]),
        ("DeleteSmProperties", vec![B::Byte(0)]),
        ("EndSessionResponse", vec![]),
    ] {
        error(
            client_call(&mut owner, &path, member, body),
            "org.freedesktop.DBus.Error.InvalidArgs",
        );
    }
    for (member, body) in [
        ("Terminate", vec![]),
        (
            "EndSessionResponse",
            vec![B::Bool(true), B::String("".into())],
        ),
    ] {
        error(
            client_call(&mut owner, &path, member, body),
            if member == "EndSessionResponse" {
                "org.xfce.SessionManager.Error.Failed"
            } else {
                "org.freedesktop.DBus.Error.NotSupported"
            },
        );
    }
    error(
        client_call(&mut owner, &path, "Unknown", vec![]),
        "org.freedesktop.DBus.Error.UnknownMethod",
    );
    let wrong = owner
        .call_timeout(SERVICE, &path, "org.example.Wrong", "GetID", vec![], WAIT)
        .unwrap();
    error(wrong, "org.freedesktop.DBus.Error.UnknownInterface");
}

#[test]
fn duplicate_stale_ids_registration_quotas_and_no_reply_calls_do_not_fabricate_extra_clients() {
    let f = Fixture::new();
    let mut config = SessionConfig::default();
    config.limits.clients = 1;
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let _manager = Running::new(f.service());
    let mut owner = f.connection();
    let mut other = f.connection();
    let mut message = BusMessage::new(
        BusMessageKind::MethodCall,
        vec![B::String("fixture".into()), B::String("external".into())],
    );
    message.path = Some(PATH.into());
    message.interface = Some(INTERFACE.into());
    message.member = Some("RegisterClient".into());
    message.destination = Some(SERVICE.into());
    message.flags = BUS_NO_REPLY_EXPECTED;
    let serial = owner.send(message).unwrap();
    let state = status(&mut other);
    let paths = state["clients"].as_array().unwrap();
    assert_eq!(paths.len(), 1);
    let path = paths[0].as_str().unwrap();
    assert!(
        owner
            .receive(Duration::from_millis(30))
            .unwrap()
            .is_none_or(|reply| reply.reply_serial != Some(serial))
    );
    error(
        call(
            &mut owner,
            INTERFACE,
            "RegisterClient",
            vec![B::String("fixture".into()), B::String("".into())],
        ),
        "org.freedesktop.DBus.Error.InvalidArgs",
    );
    error(
        call(
            &mut other,
            INTERFACE,
            "RegisterClient",
            vec![B::String("fixture".into()), B::String("external".into())],
        ),
        "org.freedesktop.DBus.Error.InvalidArgs",
    );
    assert_eq!(
        call(
            &mut owner,
            INTERFACE,
            "UnregisterClient",
            vec![B::ObjectPath(path.into())]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    let replacement = register_client(&mut other, "fixture", "external");
    assert_ne!(replacement, path);
    error(
        call(
            &mut owner,
            INTERFACE,
            "UnregisterClient",
            vec![B::ObjectPath(path.into())],
        ),
        "org.freedesktop.DBus.Error.UnknownObject",
    );
}

#[test]
fn authenticated_owned_startup_client_releases_barrier_and_restart_hint_rebinds_only_new_generation()
 {
    let f = Fixture::new();
    let script = f.directory.join("registered.py");
    let first = f.directory.join("registered-first.json");
    let second = f.directory.join("registered-second.json");
    let go = f.directory.join("exit-first");
    std::fs::write(&script, r#"import dbus,json,os,pathlib,sys,time
root=pathlib.Path(sys.argv[1]);first=root/'registered-first.json';second=root/'registered-second.json'
bus=dbus.SessionBus(private=True)
manager=dbus.Interface(bus.get_object('org.xfce.SessionManager','/org/xfce/SessionManager'),'org.xfce.Session.Manager')
path=manager.RegisterClient('fixture.owned','')
client=dbus.Interface(bus.get_object('org.xfce.SessionManager',path),'org.xfce.Session.Client')
before=client.GetAllSmProperties()
try:
 client.SetSmProperties({'Program':'partial','CurrentDirectory':'relative'})
 raise AssertionError('invalid launch edit accepted')
except dbus.DBusException:pass
assert client.GetAllSmProperties()==before
if first.exists():assert client.GetSmProperties(['_Vendor.Persistent'])['_Vendor.Persistent']=='retained'
client.SetSmProperties({'RestartStyleHint':dbus.Byte(2),'RestartCommand':dbus.Array([sys.executable,__file__,sys.argv[1],'literal ; $()'],signature='s'),'_Vendor.Persistent':'retained'})
target=second if first.exists() else first
target.write_text(json.dumps({'pid':os.getpid(),'path':str(path),'id':str(client.GetID()),'argv':sys.argv}))
if target==first:
 while not (root/'exit-first').exists():time.sleep(0.01)
else:time.sleep(30)
"#).unwrap();
    startup_config(
        &f,
        vec![(
            ChildSpec {
                program: "/usr/bin/python3".into(),
                arguments: vec![
                    script.to_str().unwrap().into(),
                    f.directory.to_str().unwrap().into(),
                ],
                required: false,
            },
            10,
        )],
        Duration::from_secs(3),
    );
    let mut service = f.service();
    service
        .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
        .unwrap();
    let manager = Running::new(service);
    let initial = wait_record(&first);
    let mut observer = f.connection();
    let end = Instant::now() + WAIT;
    while state(&mut observer) != 1 {
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    let before = status(&mut observer);
    assert_eq!(
        before["startup"]["scheduler"]["progress"][0]["phase"],
        "Registered"
    );
    let old_path = initial["path"].as_str().unwrap();
    let old_id = initial["id"].as_str().unwrap();
    error(
        call(
            &mut observer,
            INTERFACE,
            "RegisterClient",
            vec![B::String("spoof".into()), B::String(old_id.into())],
        ),
        "org.freedesktop.DBus.Error.InvalidArgs",
    );
    std::fs::write(&go, "exit").unwrap();
    let replacement = wait_record(&second);
    assert_eq!(replacement["argv"][2], "literal ; $()");
    assert_ne!(initial["pid"], replacement["pid"]);
    assert_ne!(initial["path"], replacement["path"]);
    assert_eq!(initial["id"], replacement["id"]);
    let after = status(&mut observer);
    assert_eq!(after["client_registry"].as_array().unwrap().len(), 1);
    assert_eq!(after["client_registry"][0]["restore"]["generation"], 2);
    error(
        client_call(&mut observer, old_path, "GetID", vec![]),
        "org.freedesktop.DBus.Error.UnknownObject",
    );
    assert_eq!(
        client_call(
            &mut observer,
            replacement["path"].as_str().unwrap(),
            "GetState",
            vec![]
        )
        .body,
        vec![B::U32(0)]
    );
    let pid = replacement["pid"].as_u64().unwrap() as u32;
    drop(manager);
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
}

#[test]
fn external_client_bus_disconnect_and_manager_retirement_never_kill_borrowed_process() {
    let f = Fixture::new();
    let manager = Running::new(f.service());
    let script = f.directory.join("borrowed-client.py");
    let record = f.directory.join("borrowed.json");
    std::fs::write(&script, r#"import dbus,json,os,pathlib,sys,time
root=pathlib.Path(sys.argv[1]);bus=dbus.SessionBus(private=True)
manager=dbus.Interface(bus.get_object('org.xfce.SessionManager','/org/xfce/SessionManager'),'org.xfce.Session.Manager')
path=manager.RegisterClient('fixture.borrowed','')
(root/'borrowed.json').write_text(json.dumps({'pid':os.getpid(),'path':str(path)}))
while not (root/'close-borrowed-bus').exists():time.sleep(0.01)
bus.close();(root/'borrowed-closed').write_text('closed');time.sleep(30)
"#).unwrap();
    let mut command = Command::new("/usr/bin/python3");
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &f.directory)
        .env("DBUS_SESSION_BUS_ADDRESS", &f.address)
        .args([script.as_os_str(), f.directory.as_os_str()])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut borrowed = Process(command.spawn().unwrap());
    let client = wait_record(&record);
    let mut observer = f.connection();
    let properties = client_call(
        &mut observer,
        client["path"].as_str().unwrap(),
        "GetSmProperties",
        vec![sm_names(&["ProcessID"])],
    );
    assert_eq!(
        SmProperties::from_bus(&properties.body[0]).unwrap(),
        vec![(
            "ProcessID".into(),
            SmValue::String(client["pid"].to_string())
        )]
    );
    std::fs::write(f.directory.join("close-borrowed-bus"), "close").unwrap();
    let end = Instant::now() + WAIT;
    while !status(&mut observer)["clients"]
        .as_array()
        .unwrap()
        .is_empty()
    {
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    assert!(borrowed.0.try_wait().unwrap().is_none());
    drop(manager);
    assert!(borrowed.0.try_wait().unwrap().is_none());
}

#[test]
fn deleting_owned_restart_command_suppresses_immediate_retry_instead_of_running_stale_argv() {
    let f = Fixture::new();
    let script = f.directory.join("deleted-command.py");
    let record = f.directory.join("deleted-command.json");
    std::fs::write(&script, r#"import dbus,json,os,pathlib,sys,time
root=pathlib.Path(sys.argv[1]);bus=dbus.SessionBus(private=True)
manager=dbus.Interface(bus.get_object('org.xfce.SessionManager','/org/xfce/SessionManager'),'org.xfce.Session.Manager')
path=manager.RegisterClient('fixture.delete','');client=dbus.Interface(bus.get_object('org.xfce.SessionManager',path),'org.xfce.Session.Client')
client.SetSmProperties({'RestartStyleHint':dbus.Byte(2)})
client.DeleteSmProperties(['RestartCommand'])
assert 'RestartCommand' not in client.GetAllSmProperties()
(root/'deleted-command.json').write_text(json.dumps({'pid':os.getpid()}))
while not (root/'exit-deleted').exists():time.sleep(0.01)
"#).unwrap();
    startup_config(
        &f,
        vec![(
            ChildSpec {
                program: "/usr/bin/python3".into(),
                arguments: vec![
                    script.to_str().unwrap().into(),
                    f.directory.to_str().unwrap().into(),
                ],
                required: false,
            },
            10,
        )],
        Duration::from_secs(3),
    );
    let mut service = f.service();
    service
        .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
        .unwrap();
    let _manager = Running::new(service);
    wait_record(&record);
    let mut observer = f.connection();
    let before = status(&mut observer);
    assert_eq!(before["startup"]["restart"][0]["style"], 3);
    std::fs::write(f.directory.join("exit-deleted"), "exit").unwrap();
    let end = Instant::now() + WAIT;
    loop {
        let current = status(&mut observer);
        if current["startup"]["scheduler"]["progress"][0]["phase"] == "Exited" {
            assert_eq!(current["startup"]["restart"][0]["attempts"], 0);
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    let end = Instant::now() + Duration::from_millis(300);
    while Instant::now() < end {
        let current = status(&mut observer);
        assert_eq!(
            current["startup"]["scheduler"]["progress"][0]["generation"],
            1
        );
        assert_eq!(current["startup"]["restart"][0]["attempts"], 0);
    }
}

fn xsmp_service(f: &Fixture) -> (ManagerService, SessionEnvironment) {
    let mut config = SessionConfig::default();
    config.features.xsmp = true;
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let mut service = f.service();
    let environment = service.prepare_services(startup_environment(f)).unwrap();
    service.transition(ManagerState::Idle).unwrap();
    (service, environment)
}
fn xsmp_process(
    f: &Fixture,
    environment: &SessionEnvironment,
    name: &str,
    previous: Option<&str>,
) -> (Process, PathBuf) {
    let root = f.directory.join(name);
    std::fs::create_dir(&root).unwrap();
    let mut command = Command::new("/usr/bin/python3");
    environment.apply(&mut command);
    command
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/support/xsmp_client.py"))
        .arg(&root);
    if let Some(previous) = previous {
        command.arg(previous);
    }
    command.stdout(Stdio::null()).stderr(Stdio::from(
        std::fs::File::create(root.join("stderr.log")).unwrap(),
    ));
    (Process(command.spawn().unwrap()), root)
}
fn xsmp_wait(root: &std::path::Path, predicate: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + WAIT;
    loop {
        if let Ok(bytes) = std::fs::read(root.join("failure.json")) {
            panic!("libSM failed: {}", String::from_utf8_lossy(&bytes));
        }
        if let Ok(bytes) = std::fs::read(root.join("events.json")) {
            if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
                if predicate(&value) {
                    return value;
                }
            }
        }
        assert!(
            Instant::now() < end,
            "libSM timeout: {}",
            std::fs::read_to_string(root.join("stderr.log")).unwrap_or_default()
        );
        std::thread::sleep(STEP);
    }
}
fn xsmp_command(root: &std::path::Path, value: Value) {
    let temporary = root.join("command.tmp");
    std::fs::write(&temporary, serde_json::to_vec(&value).unwrap()).unwrap();
    std::fs::rename(temporary, root.join("command.json")).unwrap();
}
fn count_event(value: &Value, event: &str) -> usize {
    value["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|value| value.as_str() == Some(event))
        .count()
}

#[test]
fn independent_libsm_registers_exchanges_properties_deletes_and_closes_over_authenticated_rust_ice()
{
    let f = Fixture::new();
    let (service, environment) = xsmp_service(&f);
    let manager = Running::new(service);
    let (_process, root) = xsmp_process(&f, &environment, "libsm", None);
    let ready = xsmp_wait(&root, |v| {
        v["properties"]["Program"]["values"][0] == "666978747572652d78736d70"
            && count_event(v, "complete") == 1
    });
    assert!(ready["id"].as_str().unwrap().starts_with("hexface_"));
    assert_eq!(
        ready["properties"]["RestartCommand"]["values"][1],
        "6c69746572616c203b20242829"
    );
    let mut observer = f.connection();
    let value = status(&mut observer);
    assert_eq!(value["ice"]["tcp"], false);
    assert_eq!(value["clients"].as_array().unwrap().len(), 1);
    assert_eq!(value["xsmp_server"], true);
    let path = value["clients"][0].as_str().unwrap();
    assert_eq!(
        client_call(&mut observer, path, "GetID", vec![]).body,
        vec![B::String(ready["id"].as_str().unwrap().into())]
    );
    xsmp_command(&root, serde_json::json!({"action":"delete"}));
    xsmp_wait(&root, |v| {
        count_event(v, "properties") >= 3 && v["properties"].get("_Vendor.Test").is_none()
    });
    xsmp_command(&root, serde_json::json!({"action":"close"}));
    xsmp_wait(&root, |v| count_event(v, "closed") == 1);
    let end = Instant::now() + WAIT;
    while !status(&mut observer)["clients"]
        .as_array()
        .unwrap()
        .is_empty()
    {
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    let authority = PathBuf::from(environment.get("ICEAUTHORITY").unwrap());
    let socket = PathBuf::from(
        environment
            .get("SESSION_MANAGER")
            .unwrap()
            .to_str()
            .unwrap()
            .split_once(':')
            .unwrap()
            .1,
    );
    assert!(authority.exists());
    drop(manager);
    assert!(!authority.exists());
    assert!(!socket.exists());
}

#[test]
fn libsm_local_save_interaction_phase_two_and_global_dbus_snapshot_use_shared_coordinator() {
    let f = Fixture::new();
    let (service, environment) = xsmp_service(&f);
    let _manager = Running::new(service);
    let (_process, root) = xsmp_process(&f, &environment, "callbacks", None);
    xsmp_wait(&root, |v| count_event(v, "complete") == 1);
    let mut dbus = f.connection();
    let path = register_client(&mut dbus, "fixture.dbus", "");
    xsmp_command(
        &root,
        serde_json::json!({"action":"save","interaction":2,"phase_two":true,"global":true}),
    );
    let value = xsmp_wait(&root, |v| count_event(v, "complete") == 2);
    assert_eq!(count_event(&value, "interact"), 1);
    assert_eq!(count_event(&value, "phase-two"), 1);
    assert_eq!(state(&mut dbus), 1);
    assert_eq!(
        client_call(&mut dbus, &path, "GetState", vec![]).body,
        vec![B::U32(0)]
    );
    let status = status(&mut dbus);
    assert!(
        status["save_callbacks"]["operations"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(status["save_callbacks"]["last_generation"], 2);
}

#[test]
fn mixed_dbus_xsmp_shutdown_queries_prepare_without_termination_and_cancel_returns_idle() {
    let f = Fixture::new();
    let (service, environment) = xsmp_service(&f);
    let manager = Running::new(service);
    let (_process, root) = xsmp_process(&f, &environment, "shutdown", None);
    xsmp_wait(&root, |v| count_event(v, "complete") == 1);
    let mut dbus = f.connection();
    let path = register_client(&mut dbus, "fixture.dbus", "");
    dbus.add_match(&format!(
        "type='signal',interface='{CLIENT_INTERFACE}',path='{path}',member='QueryEndSession'"
    ))
    .unwrap();
    xsmp_command(
        &root,
        serde_json::json!({"action":"save","shutdown":true,"interaction":0,"global":true}),
    );
    let end = Instant::now() + WAIT;
    loop {
        if let Some(message) = dbus.receive(STEP).unwrap() {
            if message.member.as_deref() == Some("QueryEndSession") {
                assert_eq!(message.body, vec![B::U32(1)]);
                break;
            }
        }
        assert!(Instant::now() < end);
    }
    let mut foreign = f.connection();
    error(
        client_call(
            &mut foreign,
            &path,
            "EndSessionResponse",
            vec![B::Bool(true), B::String("forged".into())],
        ),
        "org.freedesktop.DBus.Error.AccessDenied",
    );
    assert_eq!(
        client_call(
            &mut dbus,
            &path,
            "EndSessionResponse",
            vec![B::Bool(true), B::String("ok".into())]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    let end = Instant::now() + WAIT;
    let operation = loop {
        let value = status(&mut dbus);
        if value["save_callbacks"]["operations"][0]["prepared"] == true {
            break value["save_callbacks"]["operations"][0].clone();
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    };
    assert_eq!(state(&mut dbus), 3);
    assert!(manager.cancel_save(operation["generation"].as_u64().unwrap()));
    assert_eq!(state(&mut dbus), 1);
    let value = xsmp_wait(&root, |v| count_event(v, "cancelled") == 1);
    assert_eq!(count_event(&value, "unexpected-die"), 0);
    error(
        client_call(
            &mut dbus,
            &path,
            "EndSessionResponse",
            vec![B::Bool(true), B::String("late".into())],
        ),
        "org.xfce.SessionManager.Error.Failed",
    );
}

#[test]
fn ice_feature_is_opt_in_tcp_is_explicitly_unsupported_and_environment_never_mutates_parent() {
    let f = Fixture::new();
    let original = std::env::var_os("SESSION_MANAGER");
    let mut config = SessionConfig::default();
    config.features.xsmp = true;
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    f.state()
        .lock()
        .unwrap()
        .values
        .insert("/security/EnableTcp".into(), V::Bool(true));
    let mut service = f.service();
    assert!(service.prepare_services(startup_environment(&f)).is_err());
    drop(service);
    f.state()
        .lock()
        .unwrap()
        .values
        .insert("/security/EnableTcp".into(), V::Bool(false));
    let mut service = f.service();
    let environment = service.prepare_services(startup_environment(&f)).unwrap();
    assert_eq!(
        environment.activation_values().unwrap()["SESSION_MANAGER"],
        environment
            .get("SESSION_MANAGER")
            .unwrap()
            .to_str()
            .unwrap()
    );
    assert!(
        environment
            .activation_values()
            .unwrap()
            .contains_key("ICEAUTHORITY")
    );
    assert_eq!(std::env::var_os("SESSION_MANAGER"), original);
    let again = service.prepare_services(startup_environment(&f)).unwrap();
    assert_eq!(
        environment.get("SESSION_MANAGER"),
        again.get("SESSION_MANAGER")
    );
}

#[test]
fn xsmp_interaction_cancel_drains_old_receipt_and_allows_a_new_checkpoint_without_disconnect() {
    let f = Fixture::new();
    let (service, environment) = xsmp_service(&f);
    let _manager = Running::new(service);
    let (mut process, root) = xsmp_process(&f, &environment, "cancel-drain", None);
    xsmp_wait(&root, |v| count_event(v, "complete") == 1);
    xsmp_command(
        &root,
        serde_json::json!({"action":"save","shutdown":true,"interaction":2,"global":true,"cancel":true}),
    );
    let cancelled = xsmp_wait(&root, |v| {
        count_event(v, "cancelled") == 1 && count_event(v, "complete") == 2
    });
    assert_eq!(count_event(&cancelled, "interact"), 1);
    assert!(process.0.try_wait().unwrap().is_none());
    let mut observer = f.connection();
    let after = status(&mut observer);
    assert_eq!(after["state"], 1);
    assert!(
        after["save_callbacks"]["draining"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(after["clients"].as_array().unwrap().len(), 1);
    xsmp_command(
        &root,
        serde_json::json!({"action":"save","global":true,"phase_two":true}),
    );
    xsmp_wait(&root, |v| count_event(v, "complete") == 3);
    assert!(process.0.try_wait().unwrap().is_none());
}

#[test]
fn real_cli_publishes_ice_endpoint_and_authority_to_child_and_activation_then_cleans_lease() {
    let f = Fixture::new();
    let (capture, record) = capture_child(&f, "ice-child.json", false);
    let mut config = SessionConfig::default();
    config.features.xsmp = true;
    config.children = vec![capture];
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let mut child = Process(
        f.command()
            .args(["--session-manager", "--session-manager-config"])
            .arg(f.config())
            .args(["--duration", "1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let record = wait_record(&record);
    let authority = PathBuf::from(record["env"]["ICEAUTHORITY"].as_str().unwrap());
    let endpoint = record["env"]["SESSION_MANAGER"].as_str().unwrap();
    assert!(endpoint.starts_with("unix/"));
    assert!(authority.is_file());
    let mut observer = f.connection();
    let live = status(&mut observer);
    assert_eq!(live["state"], 1);
    assert_eq!(live["ice"]["endpoint"], endpoint);
    let end = Instant::now() + WAIT;
    let exit = loop {
        if let Some(exit) = child.0.try_wait().unwrap() {
            break exit;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    };
    assert!(exit.success());
    assert!(!authority.exists());
    assert!(!std::path::Path::new(endpoint.split_once(':').unwrap().1).exists());
}

#[test]
fn independent_libsm_restores_an_admitted_previous_id_and_releases_owned_startup_barrier() {
    let f = Fixture::new();
    let root = f.directory.join("restored-xsmp");
    std::fs::create_dir(&root).unwrap();
    let helper = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/support/xsmp_client.py");
    let cache = f.directory.join("xsmp-saved-session");
    std::fs::write(&cache,format!("[Session: Default]\nCount=1\nClient0_ClientId=previous-xsmp\nClient0_Hostname=fixture\nClient0_Program=python3\nClient0_RestartCommand=/usr/bin/python3,{},{},previous-xsmp,\nClient0_Priority=10\n",helper.display(),root.display())).unwrap();
    let mut config = SessionConfig::default();
    config.features.xsmp = true;
    config.startup.enabled = true;
    config.startup.cache_file = Some(cache);
    config.startup.timeout = Duration::from_secs(3);
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let mut service = f.service();
    service
        .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
        .unwrap();
    let _manager = Running::new(service);
    let registered = xsmp_wait(&root, |v| {
        v["id"] == "previous-xsmp" && count_event(v, "properties") >= 1
    });
    assert_eq!(count_event(&registered, "complete"), 0);
    let mut observer = f.connection();
    let end = Instant::now() + WAIT;
    loop {
        let current = status(&mut observer);
        if current["state"] == 1 {
            assert_eq!(
                current["startup"]["scheduler"]["progress"][0]["phase"],
                "Registered"
            );
            assert_eq!(current["client_registry"][0]["id"], "previous-xsmp");
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
}

#[test]
fn independent_libsm_unknown_previous_id_receives_bad_value_and_retries_with_fresh_identity() {
    let f = Fixture::new();
    let (service, environment) = xsmp_service(&f);
    let _manager = Running::new(service);
    let (_process, root) = xsmp_process(
        &f,
        &environment,
        "unknown-prior",
        Some("unknown-previous-id"),
    );
    let value = xsmp_wait(&root, |v| {
        count_event(v, "complete") == 1 && v["properties"].get("Program").is_some()
    });
    assert_ne!(value["id"], "unknown-previous-id");
    let mut observer = f.connection();
    let current = status(&mut observer);
    assert_eq!(current["clients"].as_array().unwrap().len(), 1);
    assert_eq!(current["client_registry"][0]["restore"], Value::Null);
}

fn legacy_x(f: &Fixture) -> hexface::x11::X11Connection {
    use hexface::x11::*;
    X11Connection::connect(
        X11Display::parse(&f.display).unwrap(),
        None,
        Duration::from_secs(1),
    )
    .unwrap()
}
fn legacy_atom(x: &mut hexface::x11::X11Connection, name: &str) -> hexface::x11::X11Atom {
    use hexface::x11::*;
    x.intern_atom(&X11AtomName::new(name.as_bytes().to_vec()).unwrap(), false)
        .unwrap()
        .unwrap()
}
fn legacy_words(
    x: &mut hexface::x11::X11Connection,
    id: u32,
    name: &str,
    kind: &str,
    values: Vec<u32>,
) {
    use hexface::x11::*;
    let peer = x.peer_window(id).unwrap();
    let atom = legacy_atom(x, name);
    let kind = legacy_atom(x, kind);
    x.change_peer_property(
        peer,
        atom,
        kind,
        &X11PropertyData::from_words(values).unwrap(),
    )
    .unwrap();
}
fn legacy_text(x: &mut hexface::x11::X11Connection, id: u32, name: &str, values: &[u8]) {
    use hexface::x11::*;
    let peer = x.peer_window(id).unwrap();
    let atom = legacy_atom(x, name);
    let kind = legacy_atom(x, "STRING");
    x.change_peer_property(
        peer,
        atom,
        kind,
        &X11PropertyData::from_bytes(values.to_vec()).unwrap(),
    )
    .unwrap();
}
fn legacy_window(
    x: &mut hexface::x11::X11Connection,
    screen: usize,
    leader: Option<u32>,
    command: Option<&[u8]>,
    save: bool,
) -> hexface::x11::X11Window {
    use hexface::x11::*;
    let root = x.peer_window(x.setup().screens[screen].root).unwrap();
    let (window, _, _) = x
        .create_output_window(
            root,
            X11WindowGeometry {
                x: 10,
                y: 10,
                width: 100,
                height: 80,
            },
            X11EventMask::DEFAULT,
            false,
        )
        .unwrap();
    legacy_words(x, window.id(), "WM_STATE", "WM_STATE", vec![1, 0]);
    legacy_text(x, window.id(), "WM_CLASS", b"fixture\0LegacyFixture\0");
    legacy_words(
        x,
        window.id(),
        "WM_CLIENT_LEADER",
        "WINDOW",
        vec![leader.unwrap_or(window.id())],
    );
    if let Some(command) = command {
        legacy_text(x, window.id(), "WM_COMMAND", command);
    }
    if save {
        let protocol = legacy_atom(x, "WM_SAVE_YOURSELF").id();
        legacy_words(x, window.id(), "WM_PROTOCOLS", "ATOM", vec![protocol]);
    }
    x.map_window(window).unwrap();
    window
}
fn legacy_request(x: &mut hexface::x11::X11Connection) -> Option<u32> {
    use hexface::x11::*;
    let protocol = legacy_atom(x, "WM_PROTOCOLS").id();
    let save = legacy_atom(x, "WM_SAVE_YOURSELF").id();
    for _ in 0..64 {
        let Some(message) = x.poll_message(Duration::ZERO).unwrap() else {
            return None;
        };
        if let X11ServerMessage::Event(event) = message {
            if let X11EventKind::ClientMessage {
                window,
                message_type,
                data,
                ..
            } = event.kind
            {
                if message_type == protocol
                    && u32::from_le_bytes(data[..4].try_into().unwrap()) == save
                {
                    return Some(window);
                }
            }
        }
    }
    None
}

#[test]
fn legacy_multiscreen_leaders_are_captured_once_and_unchanged_command_notification_acknowledges() {
    let f = Fixture::with_screens(true);
    let mut x = legacy_x(&f);
    assert_eq!(x.setup().screens.len(), 2);
    let leader = legacy_window(&mut x, 0, None, Some(b"legacy\0literal ; $()\0"), true);
    let sibling = legacy_window(&mut x, 1, Some(leader.id()), None, false);
    let separate = legacy_window(&mut x, 1, None, Some(b"other\0one space\0"), false);
    let root0 = x.setup().screens[0].root;
    let root1 = x.setup().screens[1].root;
    legacy_words(
        &mut x,
        root0,
        "_NET_CLIENT_LIST",
        "WINDOW",
        vec![leader.id()],
    );
    legacy_words(
        &mut x,
        root1,
        "_NET_CLIENT_LIST",
        "WINDOW",
        vec![sibling.id(), separate.id()],
    );
    let mut capture = LegacyCapture::begin(&f.display, 1, 16, Instant::now()).unwrap();
    let end = Instant::now() + WAIT;
    let mut requests = 0;
    loop {
        let complete = capture.poll(Instant::now(), &[]).unwrap();
        if let Some(window) = legacy_request(&mut x) {
            assert_eq!(window, leader.id());
            requests += 1;
            legacy_text(&mut x, window, "WM_COMMAND", b"legacy\0literal ; $()\0");
        }
        if complete {
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    assert!(capture.success(), "{}", capture.value());
    assert_eq!(requests, 1);
    assert_eq!(capture.records().len(), 2);
    assert_eq!(
        capture
            .records()
            .iter()
            .find(|record| record.leader == leader.id())
            .unwrap()
            .command,
        vec!["legacy", "literal ; $()"]
    );
    assert_eq!(
        capture
            .records()
            .iter()
            .find(|record| record.leader == separate.id())
            .unwrap()
            .screen,
        1
    );
}

#[test]
fn legacy_timeout_disappearance_missing_command_and_late_sm_membership_never_create_restart_duplicates()
 {
    let f = Fixture::new();
    let mut x = legacy_x(&f);
    let silent = legacy_window(&mut x, 0, None, Some(b"stale\0"), true);
    let vanished = legacy_window(&mut x, 0, None, Some(b"gone\0"), true);
    let managed = legacy_window(&mut x, 0, None, Some(b"managed\0"), true);
    let missing = legacy_window(&mut x, 0, None, None, true);
    let mut capture = LegacyCapture::begin(&f.display, 2, 16, Instant::now()).unwrap();
    let end = Instant::now() + WAIT;
    let mut seen = std::collections::BTreeSet::new();
    while seen.len() < 4 {
        capture.poll(Instant::now(), &[]).unwrap();
        if let Some(window) = legacy_request(&mut x) {
            seen.insert(window);
            if window == vanished.id() {
                x.destroy_window(vanished).unwrap();
            } else if window == managed.id() {
                legacy_text(&mut x, window, "SM_CLIENT_ID", b"now-xsmp");
                legacy_text(&mut x, window, "WM_COMMAND", b"managed\0");
            } else if window == missing.id() {
                legacy_text(&mut x, window, "WM_COMMAND", b"");
            }
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    for _ in 0..3 {
        capture.poll(Instant::now(), &[]).unwrap();
        std::thread::sleep(STEP);
    }
    assert!(
        capture
            .poll(Instant::now() + LEGACY_SAVE_TIMEOUT, &[])
            .unwrap()
    );
    assert!(capture.records().is_empty(), "{}", capture.value());
    assert!(!capture.success());
    let value = capture.value();
    assert!(
        value["groups"]
            .as_array()
            .unwrap()
            .iter()
            .any(|group| group["leader"] == silent.id() && group["state"] == "TimedOut")
    );
    assert!(
        value["groups"]
            .as_array()
            .unwrap()
            .iter()
            .any(|group| group["leader"] == managed.id() && group["state"] == "Managed")
    );
}

#[test]
fn legacy_snapshot_revalidates_a_late_registered_dbus_pid_before_end_session_commit() {
    use std::os::unix::fs::MetadataExt;
    let f = Fixture::new();
    let mut x = legacy_x(&f);
    let window = legacy_window(&mut x, 0, None, Some(b"same-app\0"), false);
    legacy_words(
        &mut x,
        window.id(),
        "_NET_WM_PID",
        "CARDINAL",
        vec![std::process::id()],
    );
    let mut capture = LegacyCapture::begin(&f.display, 3, 16, Instant::now()).unwrap();
    let end = Instant::now() + WAIT;
    while !capture.poll(Instant::now(), &[]).unwrap() {
        assert!(Instant::now() < end);
    }
    assert_eq!(capture.records().len(), 1);
    let uid = std::fs::metadata("/proc/self").unwrap().uid();
    let identity = ProcessIdentity::read(std::process::id(), uid).unwrap();
    assert!(capture.revalidate(&[identity]).unwrap());
    assert!(capture.records().is_empty());
}

#[test]
fn enabled_legacy_capture_holds_shared_save_barrier_and_disabled_feature_sends_nothing() {
    for enabled in [false, true] {
        let f = Fixture::new();
        let mut config = SessionConfig::default();
        config.features.legacy_save = enabled;
        std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
        let mut x = legacy_x(&f);
        let window = legacy_window(&mut x, 0, None, Some(b"legacy\0before\0"), true);
        let manager = Running::new(f.service());
        assert!(manager.transition(ManagerState::Idle));
        let generation = manager.begin_save(false).unwrap();
        let mut observer = f.connection();
        let end = Instant::now() + WAIT;
        let mut requested = false;
        loop {
            if let Some(id) = legacy_request(&mut x) {
                assert!(enabled);
                assert_eq!(id, window.id());
                assert_eq!(state(&mut observer), 2);
                requested = true;
                legacy_text(&mut x, id, "WM_COMMAND", b"legacy\0saved literal\0");
            }
            let current = status(&mut observer);
            if current["state"] == 1 {
                if enabled {
                    assert_eq!(current["legacy_save"]["generation"], generation);
                    assert_eq!(
                        current["legacy_save"]["records"][0]["command"][1],
                        "saved literal"
                    );
                } else {
                    assert_eq!(current["legacy_save"], Value::Null);
                }
                break;
            }
            assert!(Instant::now() < end);
            std::thread::sleep(STEP);
        }
        assert_eq!(requested, enabled);
    }
}

fn session_signal(
    bus: &mut DesktopBusConnection,
    path: &str,
    member: &str,
    timeout: Duration,
) -> BusMessage {
    let end = Instant::now() + timeout;
    loop {
        if let Some(message) = bus.receive(STEP).unwrap() {
            if message.path.as_deref() == Some(path)
                && message.interface.as_deref() == Some(CLIENT_INTERFACE)
                && message.member.as_deref() == Some(member)
            {
                return message;
            }
        }
        assert!(Instant::now() < end, "missing {member}");
    }
}
fn watch_session(bus: &mut DesktopBusConnection) {
    bus.add_match(&format!("type='signal',interface='{CLIENT_INTERFACE}'"))
        .unwrap();
}
fn answer_end(
    bus: &mut DesktopBusConnection,
    path: &str,
    success: bool,
    reason: &str,
) -> BusMessage {
    client_call(
        bus,
        path,
        "EndSessionResponse",
        vec![B::Bool(success), B::String(reason.into())],
    )
}

#[test]
fn dbus_end_session_is_explicit_and_sends_stop_only_after_both_phases_are_accepted() {
    let f = Fixture::new();
    let manager = Running::new(f.service());
    assert!(manager.transition(ManagerState::Idle));
    let mut owner = f.connection();
    let path = register_client(&mut owner, "end.fixture", "");
    watch_session(&mut owner);
    let generation = manager.begin_save(true).unwrap();
    session_signal(&mut owner, &path, "QueryEndSession", WAIT);
    assert!(!manager.commit_end(generation));
    assert_eq!(
        answer_end(&mut owner, &path, true, "").kind,
        BusMessageKind::MethodReturn
    );
    error(
        answer_end(&mut owner, &path, true, "duplicate query"),
        "org.xfce.SessionManager.Error.Failed",
    );
    assert!(manager.commit_end(generation));
    assert_eq!(
        session_signal(&mut owner, &path, "EndSession", WAIT).body,
        vec![B::U32(1)]
    );
    assert_eq!(state(&mut owner), 4);
    let end = Instant::now() + Duration::from_millis(50);
    while Instant::now() < end {
        if let Some(message) = owner.receive(STEP).unwrap() {
            assert_ne!(message.member.as_deref(), Some("Stop"));
        }
    }
    assert_eq!(
        answer_end(&mut owner, &path, true, "saved").kind,
        BusMessageKind::MethodReturn
    );
    session_signal(&mut owner, &path, "Stop", WAIT);
    assert!(!manager.cancel_save(generation));
    error(
        answer_end(&mut owner, &path, true, "late"),
        "org.xfce.SessionManager.Error.Failed",
    );
    assert_eq!(
        call(
            &mut owner,
            INTERFACE,
            "UnregisterClient",
            vec![B::ObjectPath(path)]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
}

#[test]
fn refused_query_or_end_response_preserves_unsaved_clients_and_rejects_foreign_senders() {
    for end_phase in [false, true] {
        let f = Fixture::new();
        let manager = Running::new(f.service());
        assert!(manager.transition(ManagerState::Idle));
        let mut owner = f.connection();
        let path = register_client(&mut owner, "deny.fixture", "");
        watch_session(&mut owner);
        let mut foreign = f.connection();
        let generation = manager.begin_save(true).unwrap();
        session_signal(&mut owner, &path, "QueryEndSession", WAIT);
        error(
            answer_end(&mut foreign, &path, true, "forged"),
            "org.freedesktop.DBus.Error.AccessDenied",
        );
        if end_phase {
            answer_end(&mut owner, &path, true, "");
            assert!(manager.commit_end(generation));
            session_signal(&mut owner, &path, "EndSession", WAIT);
        }
        assert_eq!(
            answer_end(&mut owner, &path, false, "document not saved").kind,
            BusMessageKind::MethodReturn
        );
        session_signal(&mut owner, &path, "CancelEndSession", WAIT);
        let value = status(&mut owner);
        assert_eq!(value["state"], 1);
        assert_eq!(
            value["save_callbacks"]["last_failure"]["reason"],
            "document not saved"
        );
        assert_eq!(value["clients"].as_array().unwrap().len(), 1);
        assert!(!manager.commit_end(generation));
        let end = Instant::now() + Duration::from_millis(50);
        while Instant::now() < end {
            if let Some(message) = owner.receive(STEP).unwrap() {
                assert_ne!(message.member.as_deref(), Some("Stop"));
            }
        }
    }
}

#[test]
fn missing_dbus_query_response_times_out_without_end_session_stop_or_process_termination() {
    let f = Fixture::new();
    let manager = Running::new(f.service());
    assert!(manager.transition(ManagerState::Idle));
    let mut owner = f.connection();
    let path = register_client(&mut owner, "timeout.fixture", "");
    watch_session(&mut owner);
    let generation = manager.begin_save(true).unwrap();
    session_signal(&mut owner, &path, "QueryEndSession", WAIT);
    assert!(!manager.commit_end(generation));
    let end = Instant::now() + SAVE_TIMEOUT + WAIT;
    loop {
        if let Some(message) = owner.receive(STEP).unwrap() {
            assert!(!matches!(
                message.member.as_deref(),
                Some("EndSession" | "Stop")
            ));
            if message.member.as_deref() == Some("CancelEndSession") {
                break;
            }
        }
        assert!(Instant::now() < end);
    }
    let end = Instant::now() + WAIT;
    loop {
        let value = status(&mut owner);
        if value["clients"].as_array().unwrap().is_empty() {
            assert_eq!(
                value["save_callbacks"]["last_failure"]["reason"],
                "Response deadline expired"
            );
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    error(
        answer_end(&mut owner, &path, true, "late"),
        "org.freedesktop.DBus.Error.UnknownObject",
    );
}

#[test]
#[ignore = "subprocess fixture for installed SDK application session acceptance"]
fn installed_sdk_application_peer() {
    use hexface::application::{
        Application, ApplicationFlags, ApplicationRuntime, ApplicationSessionPolicy,
    };
    use std::cell::Cell;
    use std::rc::Rc;
    let root = PathBuf::from(std::env::var_os("HEXFACE_SDK_PEER").expect("private fixture root"));
    let runtime = ApplicationRuntime::default();
    let app = Application::with_flags(
        Some("org.hexface.SessionAcceptance"),
        ApplicationFlags::NON_UNIQUE,
        &runtime,
    )
    .unwrap();
    app.set_session_policy(ApplicationSessionPolicy::Desktop)
        .unwrap();
    app.set_register_session(true);
    let queries = Rc::new(Cell::new(0));
    let seen = queries.clone();
    let query_file = root.join("query.json");
    app.connect_query_end(move |_| {
        seen.set(seen.get() + 1);
        std::fs::write(
            &query_file,
            serde_json::to_vec(&serde_json::json!({"queries":seen.get()})).unwrap(),
        )
        .unwrap();
    });
    app.register().unwrap();
    std::fs::write(
        root.join("ready.json"),
        format!("{{\"pid\":{}}}", std::process::id()),
    )
    .unwrap();
    let end = Instant::now() + Duration::from_secs(90);
    while !app.quit_requested() {
        app.main_loop().main_iteration_do(false).unwrap();
        if let Some(error) = app.take_error() {
            std::fs::write(
                root.join("error.json"),
                serde_json::to_vec(&serde_json::json!({"error":error.to_string()})).unwrap(),
            )
            .unwrap();
            panic!("{error}");
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    assert!(app.take_error().is_none());
    std::fs::write(
        root.join("quit.json"),
        format!("{{\"queries\":{}}}", queries.get()),
    )
    .unwrap();
}

#[test]
fn actual_installed_sdk_application_queries_once_and_unregisters_after_end_session() {
    let f = Fixture::new();
    let manager = Running::new(f.service());
    assert!(manager.transition(ManagerState::Idle));
    let root = f.directory.join("sdk-application");
    std::fs::create_dir(&root).unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    startup_environment(&f).apply(&mut command);
    command
        .env("HEXFACE_SDK_PEER", &root)
        .args([
            "--exact",
            "installed_sdk_application_peer",
            "--ignored",
            "--nocapture",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut process = Process(command.spawn().unwrap());
    wait_record(&root.join("ready.json"));
    let mut observer = f.connection();
    let end = Instant::now() + WAIT;
    let path = loop {
        let value = status(&mut observer);
        if let Some(client) = value["clients"].as_array().unwrap().first() {
            break client.as_str().unwrap().to_owned();
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    };
    let generation = manager.begin_save(true).unwrap();
    let end = Instant::now() + WAIT;
    while !root.join("query.json").exists() {
        assert!(
            !root.join("error.json").exists(),
            "SDK error: {}",
            std::fs::read_to_string(root.join("error.json")).unwrap_or_default()
        );
        assert!(
            Instant::now() < end,
            "SDK query missing; manager {}",
            status(&mut observer)
        );
        std::thread::sleep(STEP);
    }
    assert_eq!(wait_record(&root.join("query.json"))["queries"], 1);
    let end = Instant::now() + WAIT;
    loop {
        if status(&mut observer)["save_callbacks"]["operations"][0]["prepared"] == true {
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    assert!(manager.commit_end(generation));
    assert_eq!(wait_record(&root.join("quit.json"))["queries"], 1);
    let end = Instant::now() + WAIT;
    let exit = loop {
        if let Some(exit) = process.0.try_wait().unwrap() {
            break exit;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    };
    let mut stderr = String::new();
    use std::io::Read;
    process
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(exit.success(), "{stderr}");
    error(
        client_call(&mut observer, &path, "GetState", vec![]),
        "org.freedesktop.DBus.Error.UnknownObject",
    );
    assert_eq!(state(&mut observer), 4);
}

#[test]
fn legacy_x11_transport_failure_cancels_save_without_losing_dbus_clients_or_manager_authority() {
    let mut f = Fixture::new();
    let mut config = SessionConfig::default();
    config.features.legacy_save = true;
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let mut x = legacy_x(&f);
    legacy_window(&mut x, 0, None, Some(b"legacy\0unsaved\0"), true);
    let manager = Running::new(f.service());
    assert!(manager.transition(ManagerState::Idle));
    let mut owner = f.connection();
    let path = register_client(&mut owner, "surviving.dbus", "");
    watch_session(&mut owner);
    let expected_owner = owner.get_name_owner(SERVICE).unwrap();
    manager.begin_save(true).unwrap();
    session_signal(&mut owner, &path, "QueryEndSession", WAIT);
    answer_end(&mut owner, &path, true, "");
    let end = Instant::now() + WAIT;
    while legacy_request(&mut x).is_none() {
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    f.server.0.kill().unwrap();
    f.server.0.wait().unwrap();
    session_signal(&mut owner, &path, "CancelEndSession", WAIT);
    assert_eq!(owner.get_name_owner(SERVICE).unwrap(), expected_owner);
    let current = status(&mut owner);
    assert_eq!(current["state"], 1);
    assert_eq!(current["clients"].as_array().unwrap().len(), 1);
    assert_eq!(current["legacy_save"]["success"], false);
}

fn wait_save_status(bus: &mut DesktopBusConnection, predicate: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + WAIT;
    loop {
        let value = status(bus);
        if predicate(&value) {
            return value;
        }
        assert!(Instant::now() < end, "save status timeout: {value}");
        std::thread::sleep(STEP);
    }
}

#[test]
fn public_checkpoint_freezes_name_and_membership_rejects_overlap_and_completes_once() {
    let f = Fixture::new();
    let (service, environment) = xsmp_service(&f);
    let manager = Running::new(service);
    let (_peer, root) = xsmp_process(&f, &environment, "named-checkpoint", None);
    xsmp_wait(&root, |v| count_event(v, "complete") == 1);
    xsmp_command(
        &root,
        serde_json::json!({"action":"configure","hold_save":true}),
    );
    xsmp_wait(&root, |v| count_event(v, "configured") == 1);
    let mut owner = f.connection();
    let dbus_path = register_client(&mut owner, "checkpoint.dbus", "");
    let mut observer = f.connection();
    observer
        .add_match(&format!(
            "type='signal',interface='{INTERFACE}',member='StateChanged'"
        ))
        .unwrap();
    assert_eq!(
        call(
            &mut owner,
            INTERFACE,
            "Checkpoint",
            vec![B::String("Named work".into())]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    xsmp_wait(&root, |v| count_event(v, "save:2:0:0:0") == 1);
    let admitted = status(&mut owner);
    let generation = admitted["checkpoint"]["generation"].as_u64().unwrap();
    assert_eq!(admitted["state"], 2);
    assert_eq!(admitted["checkpoint"]["name"], "Named work");
    for name in ["Replacement", ""] {
        error(
            call(
                &mut owner,
                INTERFACE,
                "Checkpoint",
                vec![B::String(name.into())],
            ),
            "org.xfce.SessionManager.Error.Failed",
        );
    }
    assert_eq!(status(&mut owner)["checkpoint"], admitted["checkpoint"]);
    f.state().lock().unwrap().values.insert(
        "/general/SessionName".into(),
        V::String("New current".into()),
    );
    let mut late_owner = f.connection();
    error(
        call(
            &mut late_owner,
            INTERFACE,
            "RegisterClient",
            vec![B::String("late.checkpoint".into()), B::String("".into())],
        ),
        "org.xfce.Session.Error.BadState",
    );
    xsmp_command(&root, serde_json::json!({"action":"done"}));
    xsmp_wait(&root, |v| count_event(v, "complete") == 2);
    wait_save_status(&mut owner, |v| v["state"] == 1);
    let result = manager.checkpoint_result().unwrap();
    let late = register_client(&mut late_owner, "late.checkpoint", "");
    assert_eq!(result.generation, generation);
    assert_eq!(result.target.name, "Named work");
    assert!(result.success && result.target.explicit);
    assert_eq!(result.clients.len(), 2);
    assert!(result.clients.iter().any(|c| c.path == dbus_path));
    assert!(!result.clients.iter().any(|c| c.path == late));
    assert!(
        result
            .clients
            .iter()
            .any(|c| c.properties.get("RestartCommand").is_some())
    );
    let mut states = Vec::new();
    let end = Instant::now() + Duration::from_millis(100);
    while Instant::now() < end {
        if let Some(message) = observer.receive(STEP).unwrap() {
            if message.member.as_deref() == Some("StateChanged") {
                states.push(message.body);
            }
        }
    }
    assert_eq!(
        states,
        vec![vec![B::U32(1), B::U32(2)], vec![B::U32(2), B::U32(1)]]
    );
    assert_eq!(
        call(
            &mut owner,
            INTERFACE,
            "Checkpoint",
            vec![B::String("".into())]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    let pending = status(&mut owner);
    assert_eq!(pending["checkpoint"]["name"], "New current");
    assert_eq!(pending["checkpoint"]["explicit"], false);
    xsmp_command(&root, serde_json::json!({"action":"done"}));
    xsmp_wait(&root, |v| count_event(v, "complete") == 3);
    assert_eq!(
        manager.checkpoint_result().unwrap().target.name,
        "New current"
    );
    assert_eq!(result.target.name, "Named work");
    assert_eq!(result.clients.len(), 2);
    assert_eq!(status(&mut owner)["last_checkpoint"]["persisted"], true);
}

#[test]
fn public_checkpoint_rejects_invalid_states_names_and_denied_policy_without_admission() {
    let f = Fixture::new();
    let manager = Running::new(f.service());
    let mut bus = f.connection();
    for state in [
        ManagerState::Startup,
        ManagerState::Shutdown,
        ManagerState::ShutdownPhase2,
    ] {
        if state != ManagerState::Startup {
            if state == ManagerState::Shutdown {
                assert!(manager.transition(ManagerState::Idle));
            }
            assert!(manager.transition(state));
        }
        error(
            call(
                &mut bus,
                INTERFACE,
                "Checkpoint",
                vec![B::String("Named".into())],
            ),
            "org.xfce.SessionManager.Error.Failed",
        );
        assert!(status(&mut bus)["checkpoint"].is_null());
    }
    assert!(manager.transition(ManagerState::Checkpoint));
    assert!(manager.transition(ManagerState::Idle));
    for name in ["bad\nname".to_string(), "x".repeat(MAX_NAME_BYTES + 1)] {
        error(
            call(&mut bus, INTERFACE, "Checkpoint", vec![B::String(name)]),
            "org.freedesktop.DBus.Error.InvalidArgs",
        );
    }
    std::fs::write(
        f.directory.join("policy/xfce4-session.kioskrc"),
        "SaveSession=NONE\n",
    )
    .unwrap();
    error(
        call(
            &mut bus,
            INTERFACE,
            "Checkpoint",
            vec![B::String("Denied".into())],
        ),
        "org.freedesktop.DBus.Error.AccessDenied",
    );
    assert_eq!(status(&mut bus)["save_callbacks"]["last_generation"], 0);
    assert!(manager.checkpoint_result().is_none());
    std::fs::write(
        f.directory.join("policy/xfce4-session.kioskrc"),
        "SaveSession=ALL\n",
    )
    .unwrap();
    assert_eq!(
        call(
            &mut bus,
            INTERFACE,
            "Checkpoint",
            vec![B::String("Empty".into())]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    let result = manager.checkpoint_result().unwrap();
    assert!(result.success);
    assert!(result.clients.is_empty());
    assert_eq!(result.target.name, "Empty");
    assert_eq!(state(&mut bus), 1);
}

#[test]
fn two_libsm_interactors_cancel_in_request_order_and_resume_each_transport_once() {
    let f = Fixture::new();
    let (service, environment) = xsmp_service(&f);
    let manager = Running::new(service);
    let (mut peer_a, a) = xsmp_process(&f, &environment, "interact-a", None);
    let (mut peer_b, b) = xsmp_process(&f, &environment, "interact-b", None);
    for root in [&a, &b] {
        xsmp_wait(root, |v| count_event(v, "complete") == 1);
        xsmp_command(
            root,
            serde_json::json!({"action":"configure","hold_save":true,"hold_interact":true}),
        );
        xsmp_wait(root, |v| count_event(v, "configured") == 1);
    }
    let mut owner = f.connection();
    let path = register_client(&mut owner, "interaction.dbus", "");
    watch_session(&mut owner);
    xsmp_command(
        &b,
        serde_json::json!({"action":"save","shutdown":true,"global":true,"interaction":2,"hold_save":true,"hold_interact":true}),
    );
    for root in [&a, &b] {
        xsmp_wait(root, |v| count_event(v, "save:2:1:2:0") == 1);
    }
    session_signal(&mut owner, &path, "QueryEndSession", WAIT);
    assert_eq!(
        answer_end(&mut owner, &path, true, "").kind,
        BusMessageKind::MethodReturn
    );
    xsmp_command(&b, serde_json::json!({"action":"interact"}));
    xsmp_wait(&b, |v| count_event(v, "interact") == 1);
    xsmp_command(&a, serde_json::json!({"action":"interact"}));
    wait_save_status(&mut owner, |v| {
        v["save_callbacks"]["interaction_queue"]
            .as_array()
            .is_some_and(|q| q.len() == 1)
    });
    xsmp_command(
        &b,
        serde_json::json!({"action":"finish-interaction","cancel":true}),
    );
    for root in [&a, &b] {
        let value = xsmp_wait(root, |v| {
            count_event(v, "cancelled") == 1 && count_event(v, "complete") == 2
        });
        assert_eq!(count_event(&value, "cancelled"), 1);
    }
    session_signal(&mut owner, &path, "CancelEndSession", WAIT);
    let value = wait_save_status(&mut owner, |v| {
        v["state"] == 1 && v["save_callbacks"]["draining"] == serde_json::json!([])
    });
    assert_eq!(value["save_callbacks"]["interaction_owner"], Value::Null);
    assert_eq!(
        value["save_callbacks"]["interaction_queue"],
        serde_json::json!([])
    );
    let a_events: Value =
        serde_json::from_slice(&std::fs::read(a.join("events.json")).unwrap()).unwrap();
    assert_eq!(count_event(&a_events, "interact"), 0);
    assert!(peer_a.0.try_wait().unwrap().is_none());
    assert!(peer_b.0.try_wait().unwrap().is_none());
    assert_eq!(
        call(
            &mut owner,
            INTERFACE,
            "Checkpoint",
            vec![B::String("After cancellation".into())]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    for root in [&a, &b] {
        xsmp_wait(root, |v| count_event(v, "save:2:0:0:0") == 1);
        xsmp_command(root, serde_json::json!({"action":"done"}));
    }
    wait_save_status(&mut owner, |v| {
        v["state"] == 1 && v["last_checkpoint"]["name"] == "After cancellation"
    });
    assert!(manager.checkpoint_result().unwrap().success);
}

#[test]
fn real_phase_two_checkpoint_preserves_successful_snapshot_when_another_peer_disconnects() {
    let f = Fixture::new();
    let (service, environment) = xsmp_service(&f);
    let manager = Running::new(service);
    let (_one, a) = xsmp_process(&f, &environment, "phase-a", None);
    let (_two, b) = xsmp_process(&f, &environment, "phase-b", None);
    let (_three, gone) = xsmp_process(&f, &environment, "phase-gone", None);
    for root in [&a, &b, &gone] {
        xsmp_wait(root, |v| count_event(v, "complete") == 1);
        xsmp_command(
            root,
            serde_json::json!({"action":"configure","hold_save":true,"hold_phase_two":true}),
        );
        xsmp_wait(root, |v| count_event(v, "configured") == 1);
    }
    let mut bus = f.connection();
    assert_eq!(
        call(
            &mut bus,
            INTERFACE,
            "Checkpoint",
            vec![B::String("Partial".into())]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    for root in [&a, &b, &gone] {
        xsmp_wait(root, |v| count_event(v, "save:2:0:0:0") == 1);
    }
    xsmp_command(&a, serde_json::json!({"action":"done"}));
    xsmp_command(&b, serde_json::json!({"action":"phase-two"}));
    wait_save_status(&mut bus, |v| {
        v["save_callbacks"]["operations"][0]["clients"]
            .as_array()
            .is_some_and(|clients| clients.iter().any(|c| c["state"] == 6))
    });
    assert_eq!(state(&mut bus), 2);
    xsmp_command(&gone, serde_json::json!({"action":"close"}));
    xsmp_wait(&b, |v| count_event(v, "phase-two") == 1);
    assert_eq!(state(&mut bus), 2);
    xsmp_command(&b, serde_json::json!({"action":"done"}));
    for root in [&a, &b] {
        xsmp_wait(root, |v| count_event(v, "complete") == 2);
    }
    wait_save_status(&mut bus, |v| v["state"] == 1);
    let result = manager.checkpoint_result().unwrap();
    assert!(!result.success);
    assert_eq!(result.clients.len(), 2);
    assert_eq!(status(&mut bus)["clients"].as_array().unwrap().len(), 2);
    assert!(
        result
            .clients
            .iter()
            .all(|c| c.properties.get("RestartCommand").is_some())
    );
}

fn native_saved_client(id: &str, command: Vec<String>, directory: Option<PathBuf>) -> SavedClient {
    let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .unwrap()
        .trim()
        .to_string();
    let mut properties = SmProperties::default();
    let mut values = vec![
        ("Program".into(), SmValue::String("fixture".into())),
        ("RestartCommand".into(), SmValue::Strings(command)),
        ("RestartStyleHint".into(), SmValue::Byte(0)),
    ];
    if let Some(path) = directory {
        values.push((
            "CurrentDirectory".into(),
            SmValue::String(path.to_str().unwrap().into()),
        ));
    }
    properties.set(values).unwrap();
    SavedClient {
        id: id.into(),
        hostname,
        properties,
    }
}
fn native_saved_session(name: &str, clients: Vec<SavedClient>) -> SavedSession {
    SavedSession {
        name: name.into(),
        revision: 0,
        last_access: 1,
        workspaces: vec![0],
        clients,
        legacy: vec![],
        preview: None,
        wm_layout: None,
    }
}
fn configure_native_restore(f: &Fixture, xsmp: bool) {
    let mut config = SessionConfig::default();
    config.startup.enabled = true;
    config.features.restore = true;
    config.features.xsmp = xsmp;
    config.startup.timeout = Duration::from_millis(150);
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    f.state()
        .lock()
        .unwrap()
        .values
        .insert("/chooser/AlwaysDisplay".into(), V::Bool(false));
}

#[test]
fn completed_checkpoints_are_durable_and_preserve_other_sessions_workspace_and_restart_metadata() {
    let f = Fixture::new();
    let manager = Running::new(f.service());
    assert!(manager.transition(ManagerState::Idle));
    let mut x = legacy_x(&f);
    let root = x.setup().screens[0].root;
    legacy_words(&mut x, root, "_NET_CURRENT_DESKTOP", "CARDINAL", vec![3]);
    let mut owner = f.connection();
    let path = register_client(&mut owner, "durable.fixture", "");
    let props = sm_dictionary(&[
        ("Program", B::String("fixture".into())),
        ("RestartCommand", sm_names(&["/bin/echo", "literal ; $()"])),
        ("DiscardCommand", sm_names(&["/bin/echo", "discard data"])),
        (
            "CurrentDirectory",
            B::String(f.directory.to_str().unwrap().into()),
        ),
    ]);
    assert_eq!(
        client_call(&mut owner, &path, "SetSmProperties", vec![props]).kind,
        BusMessageKind::MethodReturn
    );
    for name in ["One", "Two"] {
        assert_eq!(
            call(
                &mut owner,
                INTERFACE,
                "Checkpoint",
                vec![B::String(name.into())]
            )
            .kind,
            BusMessageKind::MethodReturn
        );
        let current = status(&mut owner);
        assert_eq!(current["last_checkpoint"]["persisted"], true, "{current}");
    }
    let store = SessionStore::open(&SessionStore::for_configuration(&f.config())).unwrap();
    let catalog = store.catalog().unwrap();
    assert_eq!(catalog.sessions.len(), 2);
    for session in &catalog.sessions {
        assert_eq!(session.workspaces, vec![3]);
        assert_eq!(session.clients.len(), 1);
        assert!(
            session.clients[0]
                .properties
                .get("DiscardCommand")
                .is_some()
        );
        assert!(session.clients[0].properties.get("ProcessID").is_none());
    }
    drop(manager);
    assert_eq!(store.catalog().unwrap(), catalog);
}

#[test]
fn checkpoint_store_failure_preserves_old_bytes_and_returns_idle_without_losing_manager_authority()
{
    let f = Fixture::new();
    let (service, environment) = xsmp_service(&f);
    let manager = Running::new(service);
    let (_peer, root) = xsmp_process(&f, &environment, "store-failure", None);
    xsmp_wait(&root, |v| count_event(v, "complete") == 1);
    let store = SessionStore::open(&SessionStore::for_configuration(&f.config())).unwrap();
    store.save(native_saved_session("Good", vec![])).unwrap();
    let file = store.path().join("sessions.json");
    let original = std::fs::read(&file).unwrap();
    std::fs::write(&file, b"broken preserved manifest").unwrap();
    let mut bus = f.connection();
    assert_eq!(
        call(
            &mut bus,
            INTERFACE,
            "Checkpoint",
            vec![B::String("No replacement".into())]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    xsmp_wait(&root, |v| count_event(v, "complete") == 2);
    let value = wait_save_status(&mut bus, |v| v["state"] == 1);
    assert_eq!(value["last_checkpoint"]["persisted"], false);
    assert!(value["last_checkpoint"]["storage_error"].is_string());
    assert_eq!(std::fs::read(&file).unwrap(), b"broken preserved manifest");
    std::fs::write(&file, &original).unwrap();
    assert_eq!(store.catalog().unwrap().sessions[0].name, "Good");
    assert!(manager.checkpoint_result().unwrap().success);
}

#[test]
fn native_store_restore_uses_owned_launch_tickets_and_matches_libsm_previous_id() {
    let f = Fixture::new();
    configure_native_restore(&f, true);
    let mut config = SessionConfig::load(&f.config()).unwrap();
    config.startup.timeout = Duration::from_secs(3);
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let root = f.directory.join("native-restored-xsmp");
    std::fs::create_dir(&root).unwrap();
    let helper = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/support/xsmp_client.py");
    let client = native_saved_client(
        "native-previous",
        vec![
            "/usr/bin/python3".into(),
            helper.to_str().unwrap().into(),
            root.to_str().unwrap().into(),
            "native-previous".into(),
        ],
        Some(f.directory.clone()),
    );
    let mut service = f.service();
    let observed = service
        .session_store()
        .unwrap()
        .save(native_saved_session("Native saved", vec![client]))
        .unwrap();
    service.select_saved_session(observed.clone()).unwrap();
    service
        .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
        .unwrap();
    let _manager = Running::new(service);
    xsmp_wait(&root, |v| {
        v["id"] == "native-previous" && count_event(v, "properties") >= 1
    });
    let mut bus = f.connection();
    let value = wait_save_status(&mut bus, |v| v["state"] == 1);
    assert_eq!(
        value["startup"]["scheduler"]["progress"][0]["phase"],
        "Registered"
    );
    assert_eq!(value["client_registry"][0]["id"], "native-previous");
    assert_eq!(value["restore_selection"]["name"], "Native saved");
    let saved = SessionStore::open(&SessionStore::for_configuration(&f.config()))
        .unwrap()
        .catalog()
        .unwrap();
    assert!(saved.sessions[0].revision > observed.revision);
}

#[test]
fn native_restore_keeps_literal_argv_cwd_fresh_environment_and_bounds_failed_or_missing_registration()
 {
    let f = Fixture::new();
    configure_native_restore(&f, false);
    let (capture, record) = capture_child(&f, "restored-launch.json", false);
    let mut command = vec![capture.program.to_str().unwrap().into()];
    command.extend(capture.arguments);
    let mut client = native_saved_client("expected-capture", command, Some(f.directory.clone()));
    client
        .properties
        .set(vec![(
            "Environment".into(),
            SmValue::Strings(vec![
                "DISPLAY=:stale".into(),
                "DBUS_SESSION_BUS_ADDRESS=stale".into(),
            ]),
        )])
        .unwrap();
    let missing = native_saved_client("missing", vec!["/not/an/executable".into()], None);
    let wrong_dir = native_saved_client(
        "wrong-dir",
        vec!["/bin/echo".into()],
        Some(f.directory.join("missing-directory")),
    );
    let mut service = f.service();
    let observed = service
        .session_store()
        .unwrap()
        .save(native_saved_session(
            "Failures",
            vec![client, missing, wrong_dir],
        ))
        .unwrap();
    service.select_saved_session(observed).unwrap();
    service
        .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
        .unwrap();
    let _manager = Running::new(service);
    let captured = wait_record(&record);
    assert_eq!(captured["cwd"], f.directory.to_str().unwrap());
    assert_eq!(
        captured["args"],
        serde_json::json!(["one space", "$HOME", "`literal`"])
    );
    assert_eq!(captured["env"]["DISPLAY"], f.display);
    assert_eq!(captured["env"]["DBUS_SESSION_BUS_ADDRESS"], f.address);
    let mut bus = f.connection();
    let value = wait_save_status(&mut bus, |v| v["state"] == 1);
    let progress = value["startup"]["scheduler"]["progress"]
        .as_array()
        .unwrap();
    assert_eq!(
        progress.iter().filter(|p| p["phase"] == "TimedOut").count(),
        1
    );
    assert_eq!(
        progress.iter().filter(|p| p["phase"] == "Failed").count(),
        2
    );
    assert!(!value["startup"]["errors"].as_array().unwrap().is_empty());
}

#[test]
fn stale_selected_record_cannot_launch_replaced_session_and_wrong_xsmp_id_cannot_claim_pending_record()
 {
    let f = Fixture::new();
    configure_native_restore(&f, true);
    let root = f.directory.join("wrong-restored-xsmp");
    std::fs::create_dir(&root).unwrap();
    let helper = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/support/xsmp_client.py");
    let client = native_saved_client(
        "expected-id",
        vec![
            "/usr/bin/python3".into(),
            helper.to_str().unwrap().into(),
            root.to_str().unwrap().into(),
            "wrong-id".into(),
        ],
        None,
    );
    let mut service = f.service();
    let store = service.session_store().unwrap();
    let observed = store
        .save(native_saved_session("Selected", vec![client]))
        .unwrap();
    service.select_saved_session(observed.clone()).unwrap();
    store
        .save(native_saved_session("Selected", vec![]))
        .unwrap();
    assert!(
        service
            .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
            .is_err()
    );
    assert!(!root.join("events.json").exists());
    let updated = store.save(observed).unwrap();
    service.select_saved_session(updated).unwrap();
    service
        .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
        .unwrap();
    let _manager = Running::new(service);
    let registered = xsmp_wait(&root, |v| count_event(v, "registered") == 1);
    assert_ne!(registered["id"], "expected-id");
    assert_ne!(registered["id"], "wrong-id");
    let mut bus = f.connection();
    let value = wait_save_status(&mut bus, |v| v["state"] == 1);
    assert_eq!(
        value["startup"]["scheduler"]["progress"][0]["phase"],
        "TimedOut"
    );
}

#[test]
fn installed_sdk_chooser_shows_private_sessions_and_keyboard_activation_retains_exact_observation()
{
    if isolated_session_ui(
        "installed_sdk_chooser_shows_private_sessions_and_keyboard_activation_retains_exact_observation",
    ) {
        return;
    }

    use hexface::application::ApplicationRuntime;
    use hexface::gdk_event::{GdkEvent, GdkEventPayload, GdkEventType};
    use hexface::toolkit_init::GtkInitialization;
    let f = Fixture::new();
    let store = SessionStore::open(&SessionStore::for_configuration(&f.config())).unwrap();
    let one = store.save(native_saved_session("Older", vec![])).unwrap();
    let mut two = native_saved_session("Recent", vec![]);
    two.last_access = 2;
    two.preview = Some(b"corrupt preview".to_vec());
    store.save(two).unwrap();
    let runtime = ApplicationRuntime::default();
    let initialization = GtkInitialization::new(&runtime);
    let mut args = vec![
        "chooser-fixture".into(),
        "--display".into(),
        f.display.clone(),
    ];
    assert!(
        runtime
            .context()
            .wait_future(initialization.init_check(&mut args), WAIT)
            .unwrap()
    );
    let chooser = SessionChooser::new(&runtime, &store.catalog().unwrap()).unwrap();
    chooser.show().unwrap();
    assert_eq!(chooser.list.rows().len(), 2);
    assert!(chooser.window.take_native_error().is_none());
    for keyval in [0xff54, 0xff0d] {
        let mut event = GdkEvent::new(GdkEventType::KeyPress);
        event
            .set_payload(GdkEventPayload::Key {
                time: 1,
                state: 0,
                keyval,
                hardware_keycode: 0,
                group: 0,
                is_modifier: false,
                text: vec![],
            })
            .unwrap();
        assert!(
            chooser
                .key_controller()
                .controller()
                .handle_event(&event)
                .unwrap()
        );
    }
    let Some(SessionChoice::Saved(selected)) = chooser.take_choice() else {
        panic!("no exact chooser selection")
    };
    assert_eq!(selected, one);
    store.save(native_saved_session("Older", vec![])).unwrap();
    assert!(store.select(&selected, 3).is_err());
    chooser.selection_error("changed").unwrap();
    assert!(chooser.take_choice().is_none());
    chooser.window.widget().destroy();
}

#[test]
fn native_cli_import_preserves_source_and_listing_is_read_only_without_launching_commands() {
    let f = Fixture::new();
    let source = f.directory.join("import.keyfile");
    let marker = f.directory.join("must-not-run");
    let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap();
    let raw = format!(
        "[Session: Imported CLI]\nCount=1\nClient0_ClientId=cli-id\nClient0_Hostname={}\nClient0_Program=touch\nClient0_RestartCommand=/usr/bin/touch,{},\nLastAccess=17\n",
        hostname.trim(),
        marker.display()
    );
    std::fs::write(&source, &raw).unwrap();
    let output = f
        .command()
        .args(["--session-manager", "--session-manager-config"])
        .arg(f.config())
        .arg("--import-session-file")
        .arg(&source)
        .args(["--duration", "0"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!marker.exists());
    assert_eq!(std::fs::read_to_string(&source).unwrap(), raw);
    let file = SessionStore::for_configuration(&f.config()).join("sessions.json");
    let original = std::fs::read(&file).unwrap();
    let output = f
        .command()
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .args([
            "--session-manager-list-sessions",
            "--session-manager-config",
        ])
        .arg(f.config())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["sessions"][0]["name"], "Imported CLI");
    assert_eq!(value["execution"], false);
    assert_eq!(std::fs::read(&file).unwrap(), original);
    assert!(!marker.exists());
}

#[test]
fn durable_checkpoint_retains_disconnected_restart_anyway_clients_but_not_ordinary_exited_clients()
{
    let f = Fixture::new();
    let manager = Running::new(f.service());
    assert!(manager.transition(ManagerState::Idle));
    let mut observer = f.connection();
    for (name, style) in [("retained", 1), ("ordinary", 0)] {
        let mut owner = f.connection();
        let path = register_client(&mut owner, name, "");
        let edit = sm_dictionary(&[
            ("Program", B::String("fixture".into())),
            ("RestartCommand", sm_names(&["/bin/echo", name])),
            ("RestartStyleHint", B::Byte(style)),
        ]);
        assert_eq!(
            client_call(&mut owner, &path, "SetSmProperties", vec![edit]).kind,
            BusMessageKind::MethodReturn
        );
        drop(owner);
        wait_save_status(&mut observer, |v| {
            !v["clients"].as_array().unwrap().iter().any(|p| p == &path)
        });
    }
    assert_eq!(
        call(
            &mut observer,
            INTERFACE,
            "Checkpoint",
            vec![B::String("Retained".into())]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    let saved = SessionStore::open(&SessionStore::for_configuration(&f.config()))
        .unwrap()
        .catalog()
        .unwrap();
    assert_eq!(saved.sessions[0].clients.len(), 1);
    assert_eq!(saved.sessions[0].clients[0].properties.restart_style(), 1);
    assert!(manager.checkpoint_result().unwrap().success);
}

#[test]
fn restore_selection_rechecks_canonical_name_lock_before_launching_saved_commands() {
    let f = Fixture::new();
    configure_native_restore(&f, false);
    let mut service = f.service();
    let selected = service
        .session_store()
        .unwrap()
        .save(native_saved_session("Selected", vec![]))
        .unwrap();
    service.select_saved_session(selected.clone()).unwrap();
    f.state()
        .lock()
        .unwrap()
        .locked
        .insert("/general/SessionName".into());
    f.state()
        .lock()
        .unwrap()
        .values
        .insert("/general/SessionName".into(), V::String("Locked".into()));
    assert!(service.select_saved_session(selected.clone()).is_err());
    assert!(
        service
            .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
            .is_err()
    );
    f.state().lock().unwrap().locked.clear();
    service.select_saved_session(selected).unwrap();
    service
        .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
        .unwrap();
    assert_eq!(service.state(), ManagerState::Idle);
}

fn inhibit_session(bus: &mut DesktopBusConnection, flags: u32) -> u32 {
    let reply = call(
        bus,
        INTERFACE,
        "Inhibit",
        vec![
            B::String("fixture.inhibit".into()),
            B::U32(123),
            B::String("Unsaved fixture work".into()),
            B::U32(flags),
        ],
    );
    assert_eq!(reply.kind, BusMessageKind::MethodReturn, "{reply:?}");
    let [B::U32(cookie)] = reply.body.as_slice() else {
        panic!("{reply:?}")
    };
    *cookie
}

#[test]
fn manager_inhibitors_are_caller_owned_cover_all_flags_and_cleanup_on_unique_owner_death() {
    let f = Fixture::new();
    let _manager = Running::new(f.service());
    let mut first = f.connection();
    let mut second = f.connection();
    for flags in 1..=INHIBIT_FLAGS {
        let cookie = inhibit_session(&mut first, flags);
        for query in 0..=INHIBIT_FLAGS {
            assert_eq!(
                call(&mut second, INTERFACE, "IsInhibited", vec![B::U32(query)]).body,
                vec![B::Bool(flags & query != 0)]
            );
        }
        error(
            call(&mut second, INTERFACE, "Uninhibit", vec![B::U32(cookie)]),
            "org.freedesktop.DBus.Error.AccessDenied",
        );
        assert_eq!(
            call(&mut first, INTERFACE, "Uninhibit", vec![B::U32(cookie)]).kind,
            BusMessageKind::MethodReturn
        );
        error(
            call(&mut first, INTERFACE, "Uninhibit", vec![B::U32(cookie)]),
            "org.freedesktop.DBus.Error.InvalidArgs",
        );
    }
    for flags in [0, INHIBIT_FLAGS + 1] {
        error(
            call(
                &mut first,
                INTERFACE,
                "Inhibit",
                vec![
                    B::String("invalid".into()),
                    B::U32(0),
                    B::String("invalid".into()),
                    B::U32(flags),
                ],
            ),
            "org.freedesktop.DBus.Error.InvalidArgs",
        );
    }
    let old = inhibit_session(&mut first, INHIBIT_LOGOUT);
    let other = inhibit_session(&mut second, INHIBIT_SUSPEND);
    drop(first);
    wait_save_status(&mut second, |value| value["inhibitors"]["count"] == 1);
    assert_eq!(
        call(
            &mut second,
            INTERFACE,
            "IsInhibited",
            vec![B::U32(INHIBIT_LOGOUT)]
        )
        .body,
        vec![B::Bool(false)]
    );
    assert_eq!(
        call(
            &mut second,
            INTERFACE,
            "IsInhibited",
            vec![B::U32(INHIBIT_SUSPEND)]
        )
        .body,
        vec![B::Bool(true)]
    );
    error(
        call(&mut second, INTERFACE, "Uninhibit", vec![B::U32(old)]),
        "org.freedesktop.DBus.Error.InvalidArgs",
    );
    assert_eq!(
        call(&mut second, INTERFACE, "Uninhibit", vec![B::U32(other)]).kind,
        BusMessageKind::MethodReturn
    );
}

#[test]
fn public_end_actions_serialize_exact_signatures_and_preserve_allow_save_without_claiming_os_execution()
 {
    for method in ["Logout", "Restart", "Shutdown"] {
        for allow in [false, true] {
            let f = Fixture::new();
            f.state()
                .lock()
                .unwrap()
                .values
                .insert("/general/SaveOnExit".into(), V::Bool(true));
            let manager = Running::new(f.service());
            assert!(manager.transition(ManagerState::Idle));
            let mut bus = f.connection();
            let arguments = if method == "Logout" {
                vec![B::Bool(false), B::Bool(allow)]
            } else {
                vec![B::Bool(allow)]
            };
            assert_eq!(
                call(&mut bus, INTERFACE, method, arguments.clone()).kind,
                BusMessageKind::MethodReturn
            );
            let value = status(&mut bus);
            assert_eq!(value["state"], 3);
            assert_eq!(
                value["end_session"]["current"]["action"],
                if method == "Logout" {
                    "Logout"
                } else if method == "Restart" {
                    "Restart"
                } else {
                    "Shutdown"
                }
            );
            assert_eq!(value["end_session"]["current"]["requested_save"], allow);
            assert_eq!(value["end_session"]["current"]["save_session"], allow);
            assert_eq!(value["end_session"]["current"]["phase"], "Prepared");
            assert_eq!(value["end_session"]["os_action_completed"], false);
            assert_eq!(value["system_actions"], false);
            let generation = value["end_session"]["current"]["save_generation"]
                .as_u64()
                .unwrap();
            error(
                call(&mut bus, INTERFACE, method, arguments),
                "org.xfce.SessionManager.Error.Failed",
            );
            assert_eq!(
                status(&mut bus)["end_session"]["current"]["save_generation"],
                generation
            );
            if allow {
                assert_eq!(value["last_checkpoint"]["persisted"], true, "{value}");
            } else {
                assert!(value["last_checkpoint"].is_null());
                assert!(!SessionStore::for_configuration(&f.config()).exists());
            }
            assert_eq!(
                call(&mut bus, INTERFACE, "CanRestart", vec![]).body,
                vec![B::Bool(false)]
            );
            assert_eq!(
                call(&mut bus, INTERFACE, "CanShutdown", vec![]).body,
                vec![B::Bool(false)]
            );
            assert!(manager.cancel_save(generation));
            let cancelled = status(&mut bus);
            assert_eq!(cancelled["state"], 1);
            assert!(cancelled["end_session"]["current"].is_null());
        }
    }
}

#[test]
fn end_dialog_cancel_stale_confirmation_and_changed_save_policy_cannot_start_another_operation() {
    let f = Fixture::new();
    f.state()
        .lock()
        .unwrap()
        .values
        .insert("/general/SaveOnExit".into(), V::Bool(true));
    let manager = Running::new(f.service());
    assert!(manager.transition(ManagerState::Idle));
    let mut bus = f.connection();
    assert_eq!(
        call(
            &mut bus,
            INTERFACE,
            "Logout",
            vec![B::Bool(true), B::Bool(true)]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    let first = status(&mut bus);
    let id = first["end_session"]["current"]["id"].as_u64().unwrap();
    assert_eq!(first["end_session"]["current"]["phase"], "AwaitingDialog");
    assert_eq!(first["save_callbacks"]["last_generation"], 0);
    assert_eq!(first["state"], 1);
    error(
        call(
            &mut bus,
            INTERFACE,
            "Checkpoint",
            vec![B::String("Must not steal prompt".into())],
        ),
        "org.xfce.SessionManager.Error.Failed",
    );
    error(
        call(&mut bus, INTERFACE, "Restart", vec![B::Bool(false)]),
        "org.xfce.SessionManager.Error.Failed",
    );
    assert!(manager.resolve_end_dialog(id, false, false));
    assert!(!SessionStore::for_configuration(&f.config()).exists());
    assert_eq!(
        call(
            &mut bus,
            INTERFACE,
            "Logout",
            vec![B::Bool(true), B::Bool(true)]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    let second = status(&mut bus);
    let next = second["end_session"]["current"]["id"].as_u64().unwrap();
    assert!(next > id);
    assert!(!manager.resolve_end_dialog(id, true, true));
    assert_eq!(status(&mut bus)["end_session"]["current"]["id"], next);
    {
        let state = f.state();
        let mut state = state.lock().unwrap();
        state
            .values
            .insert("/general/SaveOnExit".into(), V::Bool(false));
        state.values.insert(
            "/general/SessionName".into(),
            V::String("Fresh session".into()),
        );
    }
    assert!(manager.resolve_end_dialog(next, true, true));
    let value = status(&mut bus);
    assert_eq!(value["end_session"]["current"]["phase"], "Prepared");
    assert_eq!(value["end_session"]["current"]["save_session"], false);
    assert_eq!(
        value["end_session"]["current"]["session_name"],
        "Fresh session"
    );
    assert!(!SessionStore::for_configuration(&f.config()).exists());
}

#[test]
fn end_action_checks_new_inhibitors_before_friendly_commit_and_commits_only_once() {
    let f = Fixture::new();
    let manager = Running::new(f.service());
    assert!(manager.transition(ManagerState::Idle));
    let mut owner = f.connection();
    let path = register_client(&mut owner, "end-action.fixture", "");
    watch_session(&mut owner);
    let mut inhibitor = f.connection();
    assert_eq!(
        call(
            &mut owner,
            INTERFACE,
            "Logout",
            vec![B::Bool(false), B::Bool(false)]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    session_signal(&mut owner, &path, "QueryEndSession", WAIT);
    let generation = status(&mut owner)["end_session"]["current"]["save_generation"]
        .as_u64()
        .unwrap();
    assert_eq!(
        answer_end(&mut owner, &path, true, "").kind,
        BusMessageKind::MethodReturn
    );
    let cookie = inhibit_session(&mut inhibitor, INHIBIT_LOGOUT);
    assert!(!manager.commit_end(generation));
    let value = status(&mut owner);
    assert_eq!(value["state"], 3);
    assert_eq!(value["end_session"]["current"]["phase"], "Prepared");
    assert_eq!(
        call(&mut inhibitor, INTERFACE, "Uninhibit", vec![B::U32(cookie)]).kind,
        BusMessageKind::MethodReturn
    );
    assert!(manager.commit_end(generation));
    session_signal(&mut owner, &path, "EndSession", WAIT);
    assert!(!manager.commit_end(generation));
    assert_eq!(
        answer_end(&mut owner, &path, true, "").kind,
        BusMessageKind::MethodReturn
    );
    session_signal(&mut owner, &path, "Stop", WAIT);
    let value = status(&mut owner);
    assert_eq!(value["end_session"]["current"]["phase"], "Committed");
    assert_eq!(
        value["end_session"]["last_result"]["final_action_pending"],
        true
    );
    assert_eq!(value["system_actions"], false);
}

#[test]
fn inhibited_and_refused_end_requests_leave_existing_clients_alive_and_allow_fresh_retry() {
    let f = Fixture::new();
    let manager = Running::new(f.service());
    assert!(manager.transition(ManagerState::Idle));
    let mut owner = f.connection();
    let path = register_client(&mut owner, "refusing-action.fixture", "");
    watch_session(&mut owner);
    let mut blocker = f.connection();
    let cookie = inhibit_session(&mut blocker, INHIBIT_LOGOUT);
    for (method, args) in [
        ("Logout", vec![B::Bool(false), B::Bool(false)]),
        ("Restart", vec![B::Bool(false)]),
        ("Shutdown", vec![B::Bool(false)]),
    ] {
        error(
            call(&mut owner, INTERFACE, method, args),
            "org.freedesktop.DBus.Error.AccessDenied",
        );
    }
    assert_eq!(status(&mut owner)["save_callbacks"]["last_generation"], 0);
    assert_eq!(
        call(&mut blocker, INTERFACE, "Uninhibit", vec![B::U32(cookie)]).kind,
        BusMessageKind::MethodReturn
    );
    assert_eq!(
        call(&mut owner, INTERFACE, "Restart", vec![B::Bool(false)]).kind,
        BusMessageKind::MethodReturn
    );
    session_signal(&mut owner, &path, "QueryEndSession", WAIT);
    assert_eq!(
        answer_end(&mut owner, &path, false, "Unsaved work").kind,
        BusMessageKind::MethodReturn
    );
    session_signal(&mut owner, &path, "CancelEndSession", WAIT);
    let value = status(&mut owner);
    assert_eq!(value["state"], 1);
    assert!(value["end_session"]["current"].is_null());
    assert_eq!(
        client_call(&mut owner, &path, "GetState", vec![]).body,
        vec![B::U32(0)]
    );
    assert_eq!(
        call(&mut owner, INTERFACE, "Shutdown", vec![B::Bool(false)]).kind,
        BusMessageKind::MethodReturn
    );
    session_signal(&mut owner, &path, "QueryEndSession", WAIT);
    let value = status(&mut owner);
    assert_eq!(value["end_session"]["current"]["action"], "Shutdown");
    assert_eq!(
        answer_end(&mut owner, &path, true, "").kind,
        BusMessageKind::MethodReturn
    );
}

fn lifecycle_service(f: &Fixture, enabled: bool) -> ManagerService {
    let mut config = SessionConfig::default();
    config.features.xsmp = true;
    config.features.command_lifecycle = enabled;
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let mut service = f.service();
    service.prepare_services(startup_environment(f)).unwrap();
    service.transition(ManagerState::Idle).unwrap();
    service
}
fn cleanup_argv(f: &Fixture, label: &str) -> Vec<String> {
    vec![
        "/usr/bin/python3".into(),
        "-c".into(),
        "import sys;open(sys.argv[1],'a').write(sys.argv[2]+'\\n')".into(),
        f.directory.join("cleanup.log").to_str().unwrap().into(),
        label.into(),
    ]
}
fn cleanup_dictionary(f: &Fixture, label: &str) -> B {
    sm_dictionary(&[
        (
            "DiscardCommand",
            B::Array {
                element_signature: "s".into(),
                values: cleanup_argv(f, label).into_iter().map(B::String).collect(),
            },
        ),
        (
            "CurrentDirectory",
            B::String(f.directory.to_str().unwrap().into()),
        ),
    ])
}
fn wait_cleanup(f: &Fixture, count: usize) -> String {
    let end = Instant::now() + WAIT;
    loop {
        let text = std::fs::read_to_string(f.directory.join("cleanup.log")).unwrap_or_default();
        if text.lines().count() >= count {
            return text;
        }
        assert!(Instant::now() < end, "cleanup deadline");
        std::thread::sleep(STEP);
    }
}

#[test]
fn admitted_discard_replacement_runs_old_literal_command_once_and_failed_or_disabled_edits_run_nothing()
 {
    for enabled in [false, true] {
        let f = Fixture::new();
        let manager = Running::new(lifecycle_service(&f, enabled));
        let mut owner = f.connection();
        let path = register_client(&mut owner, "cleanup.fixture", "");
        assert_eq!(
            client_call(
                &mut owner,
                &path,
                "SetSmProperties",
                vec![cleanup_dictionary(&f, "old ; $() `literal`")]
            )
            .kind,
            BusMessageKind::MethodReturn
        );
        assert_eq!(
            client_call(
                &mut owner,
                &path,
                "SetSmProperties",
                vec![cleanup_dictionary(&f, "new")]
            )
            .kind,
            BusMessageKind::MethodReturn
        );
        if enabled {
            assert_eq!(wait_cleanup(&f, 1), "old ; $() `literal`\n");
        } else {
            assert!(!f.directory.join("cleanup.log").exists());
        }
        assert_eq!(
            client_call(
                &mut owner,
                &path,
                "SetSmProperties",
                vec![cleanup_dictionary(&f, "new")]
            )
            .kind,
            BusMessageKind::MethodReturn
        );
        error(
            client_call(
                &mut owner,
                &path,
                "SetSmProperties",
                vec![sm_dictionary(&[("DiscardCommand", B::Byte(1))])],
            ),
            "org.freedesktop.DBus.Error.InvalidArgs",
        );
        assert_eq!(
            status(&mut owner)["command_lifecycle"]["runner"]["observations"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|v| v["state"] == "started")
                .count(),
            usize::from(enabled)
        );
        drop(manager);
    }
}

#[test]
fn cancelled_save_does_not_execute_staged_discard_and_committed_named_replacement_releases_old_resource()
 {
    let f = Fixture::new();
    let mut service = lifecycle_service(&f, true);
    let environment = service.prepare_services(startup_environment(&f)).unwrap();
    let manager = Running::new(service);
    let (_peer, root) = xsmp_process(&f, &environment, "cleanup-barrier", None);
    xsmp_wait(&root, |v| count_event(v, "complete") == 1);
    xsmp_command(
        &root,
        serde_json::json!({"action":"configure","hold_save":true}),
    );
    xsmp_wait(&root, |v| count_event(v, "configured") == 1);
    let mut owner = f.connection();
    let path = register_client(&mut owner, "cleanup.saved", "");
    let mut properties = vec![
        ("Program", B::String("fixture".into())),
        ("RestartCommand", sm_names(&["/bin/echo", "data"])),
    ];
    let mut edit = match cleanup_dictionary(&f, "old saved") {
        B::Array { values, .. } => values,
        _ => unreachable!(),
    };
    if let B::Array { values, .. } = sm_dictionary(&properties) {
        edit.extend(values);
    }
    assert_eq!(
        client_call(
            &mut owner,
            &path,
            "SetSmProperties",
            vec![B::Array {
                element_signature: "{sv}".into(),
                values: edit
            }]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    properties.clear();
    assert_eq!(
        call(
            &mut owner,
            INTERFACE,
            "Checkpoint",
            vec![B::String("Work".into())]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    xsmp_wait(&root, |v| count_event(v, "save:2:0:0:0") == 1);
    let generation = status(&mut owner)["checkpoint"]["generation"]
        .as_u64()
        .unwrap();
    assert_eq!(
        client_call(
            &mut owner,
            &path,
            "SetSmProperties",
            vec![cleanup_dictionary(&f, "new saved")]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    assert!(manager.cancel_save(generation));
    xsmp_command(&root, serde_json::json!({"action":"done"}));
    xsmp_wait(&root, |v| count_event(v, "complete") == 2);
    assert!(!f.directory.join("cleanup.log").exists());
    // A fresh idle edit admits cleanup only after the cancelled operation has fully drained.
    assert_eq!(
        client_call(
            &mut owner,
            &path,
            "SetSmProperties",
            vec![cleanup_dictionary(&f, "final saved")]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    assert_eq!(wait_cleanup(&f, 1), "new saved\n");
}

#[test]
fn resign_is_explicit_and_shutdown_cleanup_waits_for_committed_generation_not_cancelled_preparation()
 {
    for resign in [true, false] {
        let f = Fixture::new();
        let manager = Running::new(lifecycle_service(&f, true));
        let mut owner = f.connection();
        let path = register_client(&mut owner, "retained.effects", "");
        let vector = |label: &str| B::Array {
            element_signature: "s".into(),
            values: cleanup_argv(&f, label).into_iter().map(B::String).collect(),
        };
        let edit = sm_dictionary(&[
            ("RestartStyleHint", B::Byte(1)),
            ("ResignCommand", vector("resign")),
            ("ShutdownCommand", vector("shutdown")),
        ]);
        assert_eq!(
            client_call(&mut owner, &path, "SetSmProperties", vec![edit]).kind,
            BusMessageKind::MethodReturn
        );
        drop(owner);
        let mut observer = f.connection();
        wait_save_status(&mut observer, |v| {
            v["clients"].as_array().unwrap().is_empty()
        });
        assert!(!f.directory.join("cleanup.log").exists());
        if resign {
            assert!(manager.resign(&path));
            assert_eq!(wait_cleanup(&f, 1), "resign\n");
            assert!(!manager.resign(&path));
            assert_eq!(
                status(&mut observer)["client_registry"][0]["restart_style"],
                3
            );
        } else {
            let cancelled = manager.begin_save(true).unwrap();
            assert!(manager.cancel_save(cancelled));
            assert!(!f.directory.join("cleanup.log").exists());
            let committed = manager.begin_save(true).unwrap();
            assert!(manager.commit_end(committed));
            assert_eq!(wait_cleanup(&f, 1), "shutdown\n");
            assert!(!manager.commit_end(committed));
        }
    }
}

#[test]
fn lifecycle_queue_resumes_after_owned_jobs_finish_without_another_metadata_event() {
    let f = Fixture::new();
    let _manager = Running::new(lifecycle_service(&f, true));
    let mut owner = f.connection();
    let path = register_client(&mut owner, "queued.cleanup", "");
    for index in 0..21 {
        let argv = vec![
            "/usr/bin/python3".to_string(),
            "-c".into(),
            "import sys,time;time.sleep(0.6);open(sys.argv[1],'a').write(sys.argv[2]+'\\n')".into(),
            f.directory.join("cleanup.log").to_str().unwrap().into(),
            index.to_string(),
        ];
        let edit = sm_dictionary(&[(
            "DiscardCommand",
            B::Array {
                element_signature: "s".into(),
                values: argv.into_iter().map(B::String).collect(),
            },
        )]);
        assert_eq!(
            client_call(&mut owner, &path, "SetSmProperties", vec![edit]).kind,
            BusMessageKind::MethodReturn
        );
    }
    let text = wait_cleanup(&f, 20);
    let labels = text
        .lines()
        .map(|s| s.parse::<usize>().unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(labels, (0..20).collect());
    assert_eq!(text.lines().count(), 20);
}

fn system_config(f: &Fixture, xsmp: bool) -> SessionConfig {
    let mut config = SessionConfig::default();
    config.startup.enabled = true;
    config.features.system_actions = true;
    config.features.xsmp = xsmp;
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    config
}
fn system_service(f: &Fixture, xsmp: bool) -> (ManagerService, SessionEnvironment) {
    system_config(f, xsmp);
    let mut service = f.service();
    let environment = service.prepare_services(startup_environment(f)).unwrap();
    service
        .set_system_backend(SystemBackend::new(f.connection()).unwrap())
        .unwrap();
    service.transition(ManagerState::Idle).unwrap();
    (service, environment)
}
fn wait_termination(bus: &mut DesktopBusConnection, duration: Duration) -> Value {
    let end = Instant::now() + duration;
    loop {
        let value = status(bus);
        if value["termination"]["cleanup_ready"] == true {
            return value;
        }
        assert!(Instant::now() < end, "termination deadline: {value}");
        std::thread::sleep(STEP);
    }
}
fn request_logout(bus: &mut DesktopBusConnection) {
    let reply = call(
        bus,
        INTERFACE,
        "Logout",
        vec![B::Bool(false), B::Bool(false)],
    );
    assert_eq!(reply.kind, BusMessageKind::MethodReturn, "{reply:?}");
}

#[test]
fn non_restartable_window_does_not_veto_logout_or_power_off() {
    use hexface::session_actions::{ActionPolicy, SessionAction, discover, dispatch};
    for (action, save) in [(SessionAction::Logout, false), (SessionAction::Shutdown, true)] {
        let f = Fixture::new();
        let services = system_fixture::SystemServices::on(&f.address);
        f.state().lock().unwrap().values.insert("/general/SaveOnExit".into(), V::Bool(save));
        let mut config = system_config(&f, true);
        config.features.legacy_save = true;
        std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
        let mut x = legacy_x(&f);
        let _window = legacy_window(&mut x, 0, None, None, false);
        x.synchronize().unwrap();
        let mut service = f.service();
        let _environment = service.prepare_services(startup_environment(&f)).unwrap();
        service.set_system_backend(SystemBackend::new(f.connection()).unwrap()).unwrap();
        service.transition(ManagerState::Idle).unwrap();
        let manager = Running::new(service);
        let mut bus = f.connection();
        let initial = discover(&mut bus, None);
        dispatch(&mut bus, &initial, action, &ActionPolicy::default(), true).unwrap();
        let status = wait_termination(&mut bus, WAIT);
        assert_eq!(status["legacy_save"].is_object(), save);
        if save {
            assert_eq!(status["legacy_save"]["groups"][0]["state"], "NotRestartable");
            assert_eq!(status["last_checkpoint"]["persisted"], true);
        }
        let pending = discover(&mut bus, None);
        assert!(pending.busy && !pending.permits(action));
        assert!(manager.finalize());
        let calls = &services.state.lock().unwrap().calls;
        assert_eq!(calls.iter().filter(|m| *m == "PowerOff").count(),
                   usize::from(action == SessionAction::Shutdown));
    }
}

#[test]
fn system_logout_sends_friendly_stop_waits_for_unregister_and_finalizes_once() {
    let f = Fixture::new();
    let (service, _) = system_service(&f, false);
    let manager = Running::new(service);
    let mut client = f.connection();
    let path = register_client(&mut client, "graceful.fixture", "");
    watch_session(&mut client);
    request_logout(&mut client);
    session_signal(&mut client, &path, "QueryEndSession", WAIT);
    answer_end(&mut client, &path, true, "");
    session_signal(&mut client, &path, "EndSession", WAIT);
    answer_end(&mut client, &path, true, "");
    session_signal(&mut client, &path, "Stop", WAIT);
    assert_eq!(status(&mut client)["termination"]["cleanup_ready"], false);
    assert_eq!(
        call(
            &mut client,
            INTERFACE,
            "UnregisterClient",
            vec![B::ObjectPath(path)]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    wait_termination(&mut client, WAIT);
    assert!(manager.finalize());
    let value = status(&mut client);
    assert_eq!(value["exit_requested"], true);
    assert_eq!(value["termination"]["result"], "completed");
    assert!(value["end_session"]["current"].is_null());
    assert!(!manager.finalize());
}

#[test]
fn system_shutdown_refusal_preserves_clients_and_never_reaches_termination_or_power() {
    let f = Fixture::new();
    let services = system_fixture::SystemServices::on(&f.address);
    let (service, _) = system_service(&f, false);
    let manager = Running::new(service);
    let mut client = f.connection();
    let path = register_client(&mut client, "refusal.fixture", "");
    watch_session(&mut client);
    call(&mut client, INTERFACE, "Shutdown", vec![B::Bool(false)]);
    session_signal(&mut client, &path, "QueryEndSession", WAIT);
    answer_end(&mut client, &path, false, "unsaved document");
    session_signal(&mut client, &path, "CancelEndSession", WAIT);
    let value = status(&mut client);
    assert_eq!(value["state"], 1);
    assert!(value["termination"].is_null());
    assert_eq!(value["exit_requested"], false);
    assert_eq!(value["clients"].as_array().unwrap().len(), 1);
    assert!(!manager.finalize());
    assert!(
        !services
            .state
            .lock()
            .unwrap()
            .calls
            .contains(&"PowerOff".into())
    );
}

#[test]
fn xsmp_global_shutdown_receives_die_and_graceful_disconnect_completes_logout() {
    let f = Fixture::new();
    let (service, environment) = system_service(&f, true);
    let manager = Running::new(service);
    let (_child, root) = xsmp_process(&f, &environment, "graceful-xsmp", None);
    xsmp_wait(&root, |v| count_event(v, "complete") == 1);
    xsmp_command(
        &root,
        serde_json::json!({"action":"save","global":true,"shutdown":true,"exit_on_die":true}),
    );
    xsmp_wait(&root, |v| count_event(v, "closed") == 1);
    let mut bus = f.connection();
    let value = wait_termination(&mut bus, WAIT);
    assert_eq!(value["end_session"]["current"]["action"], "Logout");
    let events: Value =
        serde_json::from_slice(&std::fs::read(root.join("events.json")).unwrap()).unwrap();
    assert_eq!(count_event(&events, "die"), 1);
    assert!(manager.finalize());
}

#[test]
fn hung_xsmp_and_owned_child_cleanup_waits_grace_and_preserves_foreign_process() {
    let f = Fixture::new();
    let (command, record) = capture_child(&f, "owned-shutdown.json", false);
    let mut config = startup_config(&f, vec![(command, 10)], Duration::from_millis(150));
    config.features.system_actions = true;
    config.features.xsmp = true;
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let mut service = f.service();
    let environment = service.prepare_services(startup_environment(&f)).unwrap();
    service
        .begin_startup(environment.clone(), &f.directory.join("scales.json"))
        .unwrap();
    let owned_pid = wait_record(&record)["pid"].as_u64().unwrap() as u32;
    let manager = Running::new(service);
    let mut bus = f.connection();
    wait_save_status(&mut bus, |v| v["state"] == 1);
    let (mut peer, root) = xsmp_process(&f, &environment, "hung-xsmp", None);
    xsmp_wait(&root, |v| count_event(v, "complete") == 1);
    let mut foreign = Process(Command::new("/bin/sleep").arg("60").spawn().unwrap());
    let started = Instant::now();
    request_logout(&mut bus);
    xsmp_wait(&root, |v| count_event(v, "die") == 1);
    assert!(std::path::Path::new(&format!("/proc/{owned_pid}")).exists());
    let value = wait_termination(&mut bus, CLIENT_EXIT_TIMEOUT + WAIT);
    assert!(started.elapsed() >= CLIENT_EXIT_TIMEOUT);
    assert_eq!(value["clients"].as_array().unwrap().len(), 0);
    assert!(!std::path::Path::new(&format!("/proc/{owned_pid}")).exists());
    assert!(foreign.0.try_wait().unwrap().is_none());
    let end = Instant::now() + WAIT;
    while peer.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    assert!(manager.finalize());
    assert!(foreign.0.try_wait().unwrap().is_none());
}

#[test]
fn power_finalization_rechecks_capability_backend_denial_and_new_inhibitors_without_retry() {
    for mode in [
        "restart",
        "shutdown",
        "denied",
        "changed-capability",
        "new-inhibitor",
        "new-kiosk",
        "lost-owner",
    ] {
        let f = Fixture::new();
        let services = system_fixture::SystemServices::on(&f.address);
        let (service, _) = system_service(&f, false);
        let manager = Running::new(service);
        let mut bus = f.connection();
        let action = if mode == "restart" {
            "Restart"
        } else {
            "Shutdown"
        };
        assert_eq!(
            call(&mut bus, INTERFACE, action, vec![B::Bool(false)]).kind,
            BusMessageKind::MethodReturn
        );
        wait_termination(&mut bus, WAIT);
        if mode == "denied" {
            services.state.lock().unwrap().deny_action = true;
        }
        if mode == "changed-capability" {
            services.state.lock().unwrap().capability = "no".into();
        }
        let mut blocker = f.connection();
        if mode == "new-inhibitor" {
            inhibit_session(&mut blocker, INHIBIT_LOGOUT);
        }
        if mode == "new-kiosk" {
            std::fs::write(
                f.directory.join("policy/xfce4-session.kioskrc"),
                "Shutdown=NONE\n",
            )
            .unwrap();
        }
        if mode == "lost-owner" {
            services.drop_logind();
        }
        let succeeds = ["restart", "shutdown"].contains(&mode);
        assert_eq!(manager.finalize(), succeeds, "{mode}");
        let value = status(&mut bus);
        assert_eq!(value["exit_requested"], succeeds, "{mode}");
        assert!(!manager.finalize());
        let calls = &services.state.lock().unwrap().calls;
        let count = calls
            .iter()
            .filter(|c| ["PowerOff", "Reboot"].contains(&c.as_str()))
            .count();
        assert_eq!(count, usize::from(succeeds || mode == "denied"), "{mode}");
    }
}

#[test]
fn public_power_and_sleep_capabilities_honor_backend_kiosk_inhibitors_and_missing_service() {
    let f = Fixture::new();
    let services = system_fixture::SystemServices::on(&f.address);
    let (service, _) = system_service(&f, false);
    let _manager = Running::new(service);
    let mut bus = f.connection();
    for capability in ["yes", "challenge", "no", "na"] {
        services.state.lock().unwrap().capability = capability.into();
        for method in [
            "CanShutdown",
            "CanRestart",
            "CanSuspend",
            "CanHibernate",
            "CanHybridSleep",
        ] {
            assert_eq!(
                call(&mut bus, INTERFACE, method, vec![]).body,
                vec![B::Bool(["yes", "challenge"].contains(&capability))]
            );
        }
    }
    services.state.lock().unwrap().capability = "yes".into();
    let mut blocker = f.connection();
    let cookie = inhibit_session(&mut blocker, INHIBIT_LOGOUT | INHIBIT_SUSPEND);
    assert_eq!(
        call(&mut bus, INTERFACE, "Suspend", vec![]).kind,
        BusMessageKind::Error
    );
    assert_eq!(
        call(&mut bus, INTERFACE, "Shutdown", vec![B::Bool(false)]).kind,
        BusMessageKind::Error
    );
    assert_eq!(
        call(&mut bus, INTERFACE, "CanShutdown", vec![]).body,
        vec![B::Bool(false)]
    );
    assert_eq!(
        call(&mut bus, INTERFACE, "CanSuspend", vec![]).body,
        vec![B::Bool(false)]
    );
    call(&mut blocker, INTERFACE, "Uninhibit", vec![B::U32(cookie)]);
    std::fs::write(
        f.directory.join("policy/xfce4-session.kioskrc"),
        "Shutdown=NONE\n",
    )
    .unwrap();
    assert_eq!(
        call(&mut bus, INTERFACE, "CanShutdown", vec![]).body,
        vec![B::Bool(false)]
    );
    assert_eq!(
        call(&mut bus, INTERFACE, "CanSuspend", vec![]).body,
        vec![B::Bool(false)]
    );
    std::fs::remove_file(f.directory.join("policy/xfce4-session.kioskrc")).unwrap();
    services.drop_logind();
    assert_eq!(
        call(&mut bus, INTERFACE, "CanShutdown", vec![]).body,
        vec![B::Bool(false)]
    );
    assert_eq!(
        call(&mut bus, INTERFACE, "Shutdown", vec![B::Bool(false)]).kind,
        BusMessageKind::Error
    );
    assert_eq!(status(&mut bus)["state"], 1);
    assert_eq!(status(&mut bus)["save_callbacks"]["last_generation"], 0);
}

#[test]
fn all_sleep_methods_lock_first_observe_resume_and_keep_client_session_live() {
    let f = Fixture::new();
    let services = system_fixture::SystemServices::on(&f.address);
    f.state()
        .lock()
        .unwrap()
        .values
        .insert("/shutdown/LockScreen".into(), V::Bool(true));
    let (service, _) = system_service(&f, false);
    let _manager = Running::new(service);
    let mut bus = f.connection();
    let path = register_client(&mut bus, "sleep.fixture", "");
    for method in ["Suspend", "Hibernate", "HybridSleep"] {
        assert_eq!(
            call(&mut bus, INTERFACE, method, vec![]).kind,
            BusMessageKind::MethodReturn
        );
        services.signals(vec![true, false]);
        let value = wait_save_status(&mut bus, |v| v["sleep"]["result"] == "resumed");
        assert_eq!(value["state"], 1);
        assert_eq!(value["clients"].as_array().unwrap().len(), 1);
        assert!(value["end_session"]["current"].is_null());
        assert_eq!(
            client_call(&mut bus, &path, "GetState", vec![]).body,
            vec![B::U32(0)]
        );
    }
    let calls = &services.state.lock().unwrap().calls;
    assert_eq!(calls.iter().filter(|c| c.as_str() == "Lock").count(), 3);
    for method in ["Suspend", "Hibernate", "HybridSleep"] {
        let at = calls.iter().position(|c| c == method).unwrap();
        assert_eq!(
            calls[..at]
                .iter()
                .rev()
                .find(|c| ["Lock", "GetActive"].contains(&c.as_str()))
                .unwrap(),
            "GetActive"
        );
    }
}

#[test]
fn failed_locker_backend_and_owner_loss_during_sleep_preserve_live_clients() {
    for mode in [
        "lock-denied",
        "inactive-lock",
        "lock-replaced",
        "backend-denied",
        "owner-lost",
    ] {
        let f = Fixture::new();
        let services = system_fixture::SystemServices::on(&f.address);
        f.state()
            .lock()
            .unwrap()
            .values
            .insert("/shutdown/LockScreen".into(), V::Bool(true));
        {
            let mut state = services.state.lock().unwrap();
            state.lock_error = mode == "lock-denied";
            state.lock_active = mode != "inactive-lock";
            state.replace_on_lock = mode == "lock-replaced";
            state.deny_action = mode == "backend-denied";
        }
        let (service, _) = system_service(&f, false);
        let _manager = Running::new(service);
        let mut bus = f.connection();
        register_client(&mut bus, "sleep-failure.fixture", "");
        let reply = call(&mut bus, INTERFACE, "Suspend", vec![]);
        if mode == "owner-lost" {
            assert_eq!(reply.kind, BusMessageKind::MethodReturn);
            assert_eq!(
                call(
                    &mut bus,
                    INTERFACE,
                    "Checkpoint",
                    vec![B::String("during-sleep".into())]
                )
                .kind,
                BusMessageKind::Error
            );
            assert_eq!(
                call(
                    &mut bus,
                    INTERFACE,
                    "Logout",
                    vec![B::Bool(false), B::Bool(false)]
                )
                .kind,
                BusMessageKind::Error
            );
            services.drop_logind();
            wait_save_status(&mut bus, |v| {
                v["sleep"]["result"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("backend-lost"))
            });
        } else {
            assert_eq!(reply.kind, BusMessageKind::Error, "{mode}");
        }
        let value = status(&mut bus);
        assert_eq!(value["state"], 1);
        assert_eq!(value["clients"].as_array().unwrap().len(), 1);
        assert_eq!(value["exit_requested"], false);
        let calls = &services.state.lock().unwrap().calls;
        assert_eq!(
            calls.iter().filter(|c| c.as_str() == "Suspend").count(),
            usize::from(["backend-denied", "owner-lost"].contains(&mode))
        );
    }
}

#[test]
fn real_cli_logout_exits_cleanly_and_releases_manager_authority() {
    let f = Fixture::new();
    configure_native_restore(&f, false);
    let mut config = SessionConfig::load(&f.config()).unwrap();
    config.features.system_actions = true;
    let (bootstrap, record) = capture_child(&f, "bootstrap-shutdown.json", true);
    config.children = vec![bootstrap];
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let store = SessionStore::open(&SessionStore::for_configuration(&f.config())).unwrap();
    store.save(native_saved_session("Default", vec![])).unwrap();
    let mut child = Process(
        f.command()
            .args([
                "--session-manager",
                "--session-manager-config",
                f.config().to_str().unwrap(),
                "--display",
                &f.display,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::from(
                std::fs::File::create(f.directory.join("cli-system.log")).unwrap(),
            ))
            .spawn()
            .unwrap(),
    );
    let mut bus = f.connection();
    let end = Instant::now() + WAIT;
    while bus.get_name_owner(SERVICE).is_err() {
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    wait_save_status(&mut bus, |v| v["state"] == 1);
    let owned_pid = wait_record(&record)["pid"].as_u64().unwrap() as u32;
    let mut foreign = Process(Command::new("/bin/sleep").arg("60").spawn().unwrap());
    let started = Instant::now();
    request_logout(&mut bus);
    let end = Instant::now() + CLIENT_EXIT_TIMEOUT + WAIT;
    loop {
        if let Some(result) = child.0.try_wait().unwrap() {
            assert!(
                result.success(),
                "{}",
                std::fs::read_to_string(f.directory.join("cli-system.log")).unwrap()
            );
            break;
        }
        assert!(
            Instant::now() < end,
            "{}",
            std::fs::read_to_string(f.directory.join("cli-system.log")).unwrap()
        );
        std::thread::sleep(STEP);
    }
    absent(&mut bus);
    assert!(started.elapsed() >= CLIENT_EXIT_TIMEOUT);
    assert!(!std::path::Path::new(&format!("/proc/{owned_pid}")).exists());
    assert!(foreign.0.try_wait().unwrap().is_none());
}

fn selected_seat_service(f: &Fixture, hooks: bool) -> ManagerService {
    let mut config = startup_config(
        f,
        vec![(
            ChildSpec {
                program: "/bin/true".into(),
                arguments: vec![],
                required: false,
            },
            10,
        )],
        Duration::from_millis(20),
    );
    config.features.system_actions = true;
    config.features.autostart = hooks;
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let mut environment = startup_environment(f);
    environment
        .set("XDG_SEAT_PATH", "/org/freedesktop/DisplayManager/Seat0")
        .unwrap();
    let mut service = f.service();
    let environment = service.prepare_services(environment).unwrap();
    service
        .set_system_backend(SystemBackend::new(f.connection()).unwrap())
        .unwrap();
    if hooks {
        service
            .begin_startup(environment, &f.directory.join("scales.json"))
            .unwrap();
        let end = Instant::now() + WAIT;
        while service.state() != ManagerState::Idle {
            service.poll().unwrap();
            assert!(Instant::now() < end);
        }
    } else {
        service.transition(ManagerState::Idle).unwrap();
    }
    service
}
fn action_caps(bus: &mut DesktopBusConnection) -> Value {
    let reply = call(bus, NATIVE_INTERFACE, "GetActionCapabilities", vec![]);
    let [B::String(value)] = reply.body.as_slice() else {
        panic!("{reply:?}")
    };
    serde_json::from_str(value).unwrap()
}
fn hook_logs(f: &Fixture) -> Vec<String> {
    std::fs::read_to_string(f.directory.join("action-hooks.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}
fn wait_hooks(f: &Fixture, count: usize) -> Vec<String> {
    let end = Instant::now() + WAIT;
    loop {
        let lines = hook_logs(f);
        if lines.len() >= count {
            return lines;
        }
        assert!(Instant::now() < end, "hook log {lines:?}");
        std::thread::sleep(STEP);
    }
}
fn action_hook_entries(f: &Fixture) {
    let script = f.directory.join("action-hook.py");
    std::fs::write(
        &script,
        "import sys\nwith open(sys.argv[1],'a') as f: f.write(sys.argv[2]+'\\n')\n",
    )
    .unwrap();
    for hook in [
        RunHook::Logout,
        RunHook::Shutdown,
        RunHook::Restart,
        RunHook::Suspend,
        RunHook::Hibernate,
        RunHook::HybridSleep,
        RunHook::SwitchUser,
    ] {
        write_autostart(
            f,
            &format!("action-{}.desktop", hook as u8),
            &[
                "/usr/bin/python3".into(),
                script.to_str().unwrap().into(),
                f.directory
                    .join("action-hooks.log")
                    .to_str()
                    .unwrap()
                    .into(),
                format!("{hook:?}"),
            ],
            &format!("RunHook={}\n", hook as u8),
        );
    }
}

#[test]
fn manager_lock_and_switch_use_selected_endpoints_preserve_clients_and_honor_switch_inhibition() {
    let f = Fixture::new();
    let services = system_fixture::SystemServices::on(&f.address);
    let _manager = Running::new(selected_seat_service(&f, false));
    let mut bus = f.connection();
    let path = register_client(&mut bus, "manual-actions.fixture", "");
    let caps = action_caps(&mut bus);
    assert_eq!(caps["lock"]["available"], true);
    assert_eq!(caps["switch_user"]["available"], true);
    assert_eq!(
        call(&mut bus, INTERFACE, "Lock", vec![]).body,
        vec![B::Bool(true)]
    );
    assert_eq!(
        call(&mut bus, INTERFACE, "SwitchUser", vec![]).kind,
        BusMessageKind::MethodReturn
    );
    let mut blocker = f.connection();
    inhibit_session(&mut blocker, INHIBIT_SWITCH | INHIBIT_IDLE);
    assert_eq!(action_caps(&mut bus)["switch_user"]["available"], false);
    assert_eq!(
        call(&mut bus, INTERFACE, "SwitchUser", vec![]).kind,
        BusMessageKind::Error
    );
    assert_eq!(
        call(&mut bus, INTERFACE, "Lock", vec![]).body,
        vec![B::Bool(true)]
    );
    assert_eq!(state(&mut bus), 1);
    assert_eq!(
        client_call(&mut bus, &path, "GetState", vec![]).body,
        vec![B::U32(0)]
    );
    let calls = &services.state.lock().unwrap().calls;
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.as_str() == "SwitchToGreeter")
            .count(),
        1
    );
    assert_eq!(calls.iter().filter(|c| c.as_str() == "Lock").count(), 2);
}

#[test]
fn missing_failed_and_replaced_lock_or_switch_services_report_failure_without_ending_clients() {
    for mode in [
        "lock-missing",
        "lock-denied",
        "lock-inactive",
        "lock-replaced",
        "switch-missing",
        "switch-denied",
        "switch-replaced",
        "switch-error",
        "seat-missing",
    ] {
        let f = Fixture::new();
        let services = system_fixture::SystemServices::on(&f.address);
        {
            let mut s = services.state.lock().unwrap();
            s.lock_error = mode == "lock-denied";
            s.lock_active = mode != "lock-inactive";
            s.replace_on_lock = mode == "lock-replaced";
            s.can_switch = mode != "switch-denied";
            s.switch_error = mode == "switch-error";
            s.replace_on_switch = mode == "switch-replaced";
        }
        if mode == "lock-missing" {
            services.drop_service(LOCK_SERVICE);
        }
        if mode == "switch-missing" {
            services.drop_service(DISPLAY_MANAGER_SERVICE);
        }
        let service = if mode == "seat-missing" {
            system_service(&f, false).0
        } else {
            selected_seat_service(&f, false)
        };
        let _manager = Running::new(service);
        let mut bus = f.connection();
        register_client(&mut bus, "continued.fixture", "");
        if mode.starts_with("lock") {
            assert_eq!(
                call(&mut bus, INTERFACE, "Lock", vec![]).body,
                vec![B::Bool(false)],
                "{mode}"
            );
        } else {
            assert_eq!(
                call(&mut bus, INTERFACE, "SwitchUser", vec![]).kind,
                BusMessageKind::Error,
                "{mode}"
            );
        }
        let value = status(&mut bus);
        assert_eq!(value["state"], 1);
        assert_eq!(value["clients"].as_array().unwrap().len(), 1);
        assert_eq!(value["exit_requested"], false);
    }
}

#[test]
fn prepared_updates_expose_labels_queue_matching_action_and_reboot_before_power_off_after_update() {
    for (action, trigger, label) in [
        ("Restart", "reboot", "Restart and update"),
        ("Shutdown", "power-off", "Update and shut down"),
    ] {
        let f = Fixture::new();
        let services = system_fixture::SystemServices::on(&f.address);
        services.state.lock().unwrap().prepared = true;
        let manager = Running::new(selected_seat_service(&f, false));
        let mut bus = f.connection();
        let caps = action_caps(&mut bus);
        assert_eq!(caps[&action.to_lowercase()]["label"], label);
        assert_eq!(caps["offline_prepared"], true);
        assert_eq!(
            call(&mut bus, INTERFACE, action, vec![B::Bool(false)]).kind,
            BusMessageKind::MethodReturn
        );
        wait_termination(&mut bus, WAIT);
        assert!(manager.finalize());
        assert_eq!(status(&mut bus)["offline_updates"]["queued"], true);
        assert!(!manager.finalize());
        let state = services.state.lock().unwrap();
        assert_eq!(state.trigger_actions, vec![trigger]);
        assert_eq!(
            state
                .calls
                .iter()
                .filter(|c| c.as_str() == "Reboot")
                .count(),
            1
        );
        assert!(!state.calls.contains(&"PowerOff".into()));
        assert!(
            state.calls.iter().position(|c| c == "Trigger").unwrap()
                < state.calls.iter().position(|c| c == "Reboot").unwrap()
        );
    }
}

#[test]
fn update_state_changes_before_confirmation_cancel_without_saving_hooks_or_power() {
    let f = Fixture::new();
    let services = system_fixture::SystemServices::on(&f.address);
    services.state.lock().unwrap().prepared = true;
    action_hook_entries(&f);
    let mut service = selected_seat_service(&f, true);
    let mut bus = f.connection();
    let id = service
        .request_end_session(EndSessionAction::Shutdown, true, false, bus.unique_name())
        .unwrap();
    assert_eq!(
        service.pending_end_dialog().unwrap().caption,
        "Update and shut down"
    );
    let manager = Running::new(service);
    services.state.lock().unwrap().prepared = false;
    assert!(!manager.resolve_end_dialog(id, true, false));
    let value = status(&mut bus);
    assert_eq!(value["state"], 1);
    assert!(value["end_session"]["current"].is_null());
    assert_eq!(value["save_callbacks"]["last_generation"], 0);
    assert!(hook_logs(&f).is_empty());
    assert!(services.state.lock().unwrap().trigger_actions.is_empty());
    assert_eq!(action_caps(&mut bus)["shutdown"]["label"], "Shut down");
}

#[test]
fn update_trigger_failures_and_late_state_changes_return_idle_without_power_or_automatic_retry() {
    for mode in [
        "trigger-denied",
        "prepared-changed",
        "owner-lost",
        "owner-replaced",
        "malformed",
        "power-denied",
    ] {
        let f = Fixture::new();
        let services = system_fixture::SystemServices::on(&f.address);
        services.state.lock().unwrap().prepared = true;
        let manager = Running::new(selected_seat_service(&f, false));
        let mut bus = f.connection();
        assert_eq!(
            call(&mut bus, INTERFACE, "Shutdown", vec![B::Bool(false)]).kind,
            BusMessageKind::MethodReturn
        );
        wait_termination(&mut bus, WAIT);
        match mode {
            "trigger-denied" => services.state.lock().unwrap().trigger_error = true,
            "prepared-changed" => services.state.lock().unwrap().prepared = false,
            "owner-lost" => services.drop_service(PACKAGEKIT_SERVICE),
            "owner-replaced" => services.state.lock().unwrap().replace_on_update = true,
            "malformed" => services.state.lock().unwrap().malformed_update = true,
            "power-denied" => services.state.lock().unwrap().deny_action = true,
            _ => unreachable!(),
        }
        assert!(!manager.finalize(), "{mode}");
        let value = status(&mut bus);
        assert_eq!(value["state"], 1, "{mode}");
        assert_eq!(value["exit_requested"], false);
        assert!(value["end_session"]["current"].is_null());
        assert!(!manager.finalize());
        if mode == "power-denied" {
            assert_eq!(value["offline_updates"]["queued"], true);
        } else {
            assert_ne!(value["offline_updates"]["queued"], true);
        }
        let calls = &services.state.lock().unwrap().calls;
        assert_eq!(
            calls.iter().filter(|c| c.as_str() == "Reboot").count(),
            usize::from(mode == "power-denied")
        );
        assert!(!calls.contains(&"PowerOff".into()));
    }
}

#[test]
fn action_hooks_follow_accepted_sleep_switch_resume_and_failure_once_per_request() {
    let f = Fixture::new();
    let services = system_fixture::SystemServices::on(&f.address);
    action_hook_entries(&f);
    let manager = Running::new(selected_seat_service(&f, true));
    let mut bus = f.connection();
    let path = register_client(&mut bus, "hook-client.fixture", "");
    let mut blocker = f.connection();
    let cookie = inhibit_session(&mut blocker, INHIBIT_SUSPEND | INHIBIT_SWITCH);
    for method in ["Suspend", "SwitchUser"] {
        assert_eq!(
            call(&mut bus, INTERFACE, method, vec![]).kind,
            BusMessageKind::Error
        );
    }
    assert!(hook_logs(&f).is_empty());
    call(&mut blocker, INTERFACE, "Uninhibit", vec![B::U32(cookie)]);
    for (index, method) in ["Suspend", "Hibernate", "HybridSleep"].iter().enumerate() {
        assert_eq!(
            call(&mut bus, INTERFACE, method, vec![]).kind,
            BusMessageKind::MethodReturn
        );
        assert_eq!(
            call(&mut bus, INTERFACE, method, vec![]).kind,
            BusMessageKind::Error
        );
        services.signals(vec![true, false]);
        wait_save_status(&mut bus, |v| v["sleep"]["result"] == "resumed");
        wait_hooks(&f, index + 1);
    }
    assert_eq!(
        call(&mut bus, INTERFACE, "SwitchUser", vec![]).kind,
        BusMessageKind::MethodReturn
    );
    wait_hooks(&f, 4);
    services.state.lock().unwrap().switch_error = true;
    assert_eq!(
        call(&mut bus, INTERFACE, "SwitchUser", vec![]).kind,
        BusMessageKind::Error
    );
    wait_hooks(&f, 5);
    services.state.lock().unwrap().deny_action = true;
    assert_eq!(
        call(&mut bus, INTERFACE, "Suspend", vec![]).kind,
        BusMessageKind::Error
    );
    wait_hooks(&f, 6);
    assert_eq!(
        hook_logs(&f),
        vec![
            "Suspend",
            "Hibernate",
            "HybridSleep",
            "SwitchUser",
            "SwitchUser",
            "Suspend"
        ]
    );
    assert_eq!(state(&mut bus), 1);
    assert_eq!(
        client_call(&mut bus, &path, "GetState", vec![]).body,
        vec![B::U32(0)]
    );
    assert!(!manager.finalize());
}

#[test]
fn end_hooks_wait_for_confirmation_survive_client_cancel_and_are_not_replayed_on_final_failure() {
    let f = Fixture::new();
    let services = system_fixture::SystemServices::on(&f.address);
    action_hook_entries(&f);
    let mut service = selected_seat_service(&f, true);
    let mut bus = f.connection();
    let id = service
        .request_end_session(EndSessionAction::Shutdown, true, false, bus.unique_name())
        .unwrap();
    let manager = Running::new(service);
    assert!(manager.resolve_end_dialog(id, false, false));
    assert!(hook_logs(&f).is_empty());
    let path = register_client(&mut bus, "hook-refusal.fixture", "");
    watch_session(&mut bus);
    request_logout(&mut bus);
    session_signal(&mut bus, &path, "QueryEndSession", WAIT);
    answer_end(&mut bus, &path, false, "unsaved");
    session_signal(&mut bus, &path, "CancelEndSession", WAIT);
    wait_hooks(&f, 1);
    assert_eq!(status(&mut bus)["action_hooks"]["result"], "cancelled");
    assert_eq!(state(&mut bus), 1);
    call(
        &mut bus,
        INTERFACE,
        "UnregisterClient",
        vec![B::ObjectPath(path)],
    );
    call(&mut bus, INTERFACE, "Restart", vec![B::Bool(false)]);
    wait_hooks(&f, 2);
    wait_termination(&mut bus, WAIT);
    services.state.lock().unwrap().deny_action = true;
    assert!(!manager.finalize());
    assert_eq!(state(&mut bus), 1);
    assert!(!manager.finalize());
    assert_eq!(hook_logs(&f), vec!["Logout", "Restart"]);
    assert_eq!(
        status(&mut bus)["action_hooks"]["result"],
        "failed-or-uncertain"
    );
}

#[test]
fn real_cli_failed_update_trigger_returns_idle_keeps_authority_and_accepts_fresh_logout() {
    let f = Fixture::new();
    let services = system_fixture::SystemServices::on(&f.address);
    {
        let mut state = services.state.lock().unwrap();
        state.prepared = true;
        state.trigger_error = true;
    }
    configure_native_restore(&f, false);
    let mut config = SessionConfig::load(&f.config()).unwrap();
    config.features.system_actions = true;
    let (bootstrap, record) = capture_child(&f, "failed-power-bootstrap.json", true);
    config.children = vec![bootstrap];
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    SessionStore::open(&SessionStore::for_configuration(&f.config()))
        .unwrap()
        .save(native_saved_session("Default", vec![]))
        .unwrap();
    let mut child = Process(
        f.command()
            .args([
                "--session-manager",
                "--session-manager-config",
                f.config().to_str().unwrap(),
                "--display",
                &f.display,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::from(
                std::fs::File::create(f.directory.join("failed-power-cli.log")).unwrap(),
            ))
            .spawn()
            .unwrap(),
    );
    let mut bus = f.connection();
    let end = Instant::now() + WAIT;
    while bus.get_name_owner(SERVICE).is_err() {
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    wait_save_status(&mut bus, |v| v["state"] == 1);
    let original = bus.get_name_owner(SERVICE).unwrap();
    let pid = wait_record(&record)["pid"].as_u64().unwrap();
    let mut foreign = Process(Command::new("/bin/sleep").arg("60").spawn().unwrap());
    assert_eq!(
        call(&mut bus, INTERFACE, "Shutdown", vec![B::Bool(false)]).kind,
        BusMessageKind::MethodReturn
    );
    let end = Instant::now() + CLIENT_EXIT_TIMEOUT + WAIT;
    loop {
        let value = status(&mut bus);
        if value["state"] == 1 && value["system_backend"]["state"] == "failed-or-uncertain" {
            assert_ne!(value["offline_updates"]["queued"], true);
            break;
        }
        assert!(Instant::now() < end, "{value}");
        std::thread::sleep(STEP);
    }
    assert!(child.0.try_wait().unwrap().is_none());
    assert_eq!(bus.get_name_owner(SERVICE).unwrap(), original);
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    assert!(foreign.0.try_wait().unwrap().is_none());
    request_logout(&mut bus);
    let end = Instant::now() + WAIT;
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    absent(&mut bus);
    let state = services.state.lock().unwrap();
    assert_eq!(state.trigger_actions, vec!["power-off"]);
    assert!(
        !state
            .calls
            .iter()
            .any(|c| ["Reboot", "PowerOff"].contains(&c.as_str()))
    );
}

#[test]
fn panel_frontend_uses_native_lock_switch_update_labels_and_rejects_changed_update_confirmation() {
    use hexface::session_actions::{ActionPolicy, SessionAction, discover, dispatch};
    let f = Fixture::new();
    let services = system_fixture::SystemServices::on(&f.address);
    let _manager = Running::new(selected_seat_service(&f, false));
    let mut bus = f.connection();
    let initial = discover(&mut bus, None);
    assert!(initial.native_manager);
    assert_eq!(initial.caption(SessionAction::Shutdown), "Shut down");
    assert!(initial.permits(SessionAction::Lock));
    assert!(initial.permits(SessionAction::SwitchUser));
    dispatch(
        &mut bus,
        &initial,
        SessionAction::Lock,
        &ActionPolicy::default(),
        true,
    )
    .unwrap();
    dispatch(
        &mut bus,
        &initial,
        SessionAction::SwitchUser,
        &ActionPolicy::default(),
        true,
    )
    .unwrap();
    services.state.lock().unwrap().prepared = true;
    assert!(
        dispatch(
            &mut bus,
            &initial,
            SessionAction::Shutdown,
            &ActionPolicy::default(),
            true
        )
        .is_err()
    );
    let updated = discover(&mut bus, None);
    assert_eq!(
        updated.caption(SessionAction::Shutdown),
        "Update and shut down"
    );
    assert_eq!(
        updated.caption(SessionAction::Restart),
        "Restart and update"
    );
    assert_eq!(status(&mut bus)["save_callbacks"]["last_generation"], 0);
    services.state.lock().unwrap().lock_error = true;
    assert!(
        dispatch(
            &mut bus,
            &updated,
            SessionAction::Lock,
            &ActionPolicy::default(),
            true
        )
        .is_err()
    );
    let _ = discover(&mut bus, None);
    assert_eq!(status(&mut bus)["system_backend"]["state"], "lock-failed");
    assert!(services.state.lock().unwrap().trigger_actions.is_empty());
}

const LOGOUT_PROGRAM: &str = env!("CARGO_BIN_EXE_hexface-session-logout");
fn logout_cli(f: &Fixture, args: &[&str]) -> std::process::Output {
    let mut command = f.command();
    command.arg("--session-logout").args(args).output().unwrap()
}

#[test]
fn logout_cli_all_long_short_fast_and_default_flags_use_exact_private_manager_methods() {
    for (flag, action) in [
        ("--logout", "Logout"),
        ("-l", "Logout"),
        ("--halt", "Shutdown"),
        ("-h", "Shutdown"),
        ("--reboot", "Restart"),
        ("-r", "Restart"),
        ("--suspend", "Suspend"),
        ("-s", "Suspend"),
        ("--hibernate", "Hibernate"),
        ("-i", "Hibernate"),
        ("--hybrid-sleep", "HybridSleep"),
        ("-b", "HybridSleep"),
        ("--switch-user", "SwitchUser"),
        ("-u", "SwitchUser"),
    ] {
        for fast in [false, true] {
            let f = Fixture::new();
            let services = system_fixture::SystemServices::on(&f.address);
            services.state.lock().unwrap().auto_resume = true;
            let _manager = Running::new(selected_seat_service(&f, false));
            let args = if fast {
                vec![flag, "--fast"]
            } else {
                vec![flag]
            };
            let output = logout_cli(&f, &args);
            assert!(
                output.status.success(),
                "{flag}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("request accepted"));
            let mut bus = f.connection();
            let value = status(&mut bus);
            if ["Logout", "Restart", "Shutdown"].contains(&action) {
                assert_eq!(value["end_session"]["current"]["action"], action);
                assert_eq!(value["end_session"]["current"]["requested_save"], !fast);
            } else {
                assert_eq!(value["state"], 1);
                assert!(value["end_session"]["current"].is_null());
                assert!(services.state.lock().unwrap().calls.contains(
                    &if action == "SwitchUser" {
                        "SwitchToGreeter".into()
                    } else {
                        action.into()
                    }
                ));
            }
        }
    }
    for fast in [false, true] {
        let f = Fixture::new();
        let _manager = Running::new(selected_seat_service(&f, false));
        let output = logout_cli(&f, if fast { &["-f"] } else { &[] });
        assert!(output.status.success());
        let mut bus = f.connection();
        let value = status(&mut bus);
        assert_eq!(value["end_session"]["current"]["phase"], "AwaitingDialog");
        assert_eq!(value["end_session"]["current"]["requested_save"], !fast);
        assert_eq!(value["save_callbacks"]["last_generation"], 0);
    }
}

#[test]
fn logout_cli_information_invalid_conflicts_and_backend_denial_never_dispatch_an_action() {
    for flag in ["--help", "--help-all", "--version", "-V", "-?"] {
        let output = Command::new(LOGOUT_PROGRAM)
            .arg(flag)
            .env_clear()
            .output()
            .unwrap();
        assert!(output.status.success(), "{flag}");
    }
    let f = Fixture::new();
    let services = system_fixture::SystemServices::on(&f.address);
    let _manager = Running::new(selected_seat_service(&f, false));
    for args in [
        vec!["--logout", "--halt"],
        vec!["--unknown"],
        vec!["--logout", "-l"],
        vec!["--version", "-r"],
        vec!["--display", ":1"],
    ] {
        assert!(!logout_cli(&f, &args).status.success());
    }
    let mut bus = f.connection();
    assert_eq!(status(&mut bus)["save_callbacks"]["last_generation"], 0);
    assert!(services.state.lock().unwrap().calls.is_empty());
    services.state.lock().unwrap().capability = "no".into();
    assert!(!logout_cli(&f, &["--halt"]).status.success());
    assert_eq!(status(&mut bus)["state"], 1);
    assert_eq!(status(&mut bus)["save_callbacks"]["last_generation"], 0);
}

#[test]
fn manager_logout_picker_serializes_fresh_choices_preserves_fast_and_cancels_stale_updates() {
    use hexface::session_actions::SessionAction;
    let f = Fixture::new();
    let services = system_fixture::SystemServices::on(&f.address);
    let mut service = selected_seat_service(&f, false);
    let mut bus = f.connection();
    let id = service
        .request_end_session(EndSessionAction::Logout, true, false, bus.unique_name())
        .unwrap();
    let caps = service.logout_capabilities(id).unwrap();
    assert_eq!(caps["switch_user"]["available"], true);
    assert!(
        service
            .request_end_session(EndSessionAction::Logout, true, true, bus.unique_name())
            .is_err()
    );
    let manager = Running::new(service);
    assert!(!manager.logout_choice(LogoutChoice {
        request_id: id + 1,
        action: None,
        allow_save: false,
        caption: String::new()
    }));
    services.state.lock().unwrap().prepared = true;
    assert!(!manager.logout_choice(LogoutChoice {
        request_id: id,
        action: Some(SessionAction::Shutdown),
        allow_save: true,
        caption: "Shut down".into()
    }));
    assert_eq!(status(&mut bus)["save_callbacks"]["last_generation"], 0);
    assert!(manager.logout_choice(LogoutChoice {
        request_id: id,
        action: Some(SessionAction::Shutdown),
        allow_save: true,
        caption: "Update and shut down".into()
    }));
    let value = status(&mut bus);
    assert_eq!(value["end_session"]["current"]["action"], "Shutdown");
    assert_eq!(value["end_session"]["current"]["requested_save"], false);
}

#[test]
fn manager_logout_picker_cancel_and_live_choice_keep_clients_and_worker_delegates_one_dialog() {
    use hexface::session_actions::{ActionPolicy, SessionAction, SessionActions};
    let f = Fixture::new();
    let services = system_fixture::SystemServices::on(&f.address);
    let mut service = selected_seat_service(&f, false);
    let mut bus = f.connection();
    let id = service
        .request_end_session(EndSessionAction::Logout, true, true, bus.unique_name())
        .unwrap();
    let manager = Running::new(service);
    let path = register_client(&mut bus, "dialog-kept.fixture", "");
    assert!(manager.logout_choice(LogoutChoice {
        request_id: id,
        action: None,
        allow_save: false,
        caption: String::new()
    }));
    assert_eq!(status(&mut bus)["save_callbacks"]["last_generation"], 0);
    let actions = SessionActions::connect(Some(f.address.clone()), None).unwrap();
    let end = Instant::now() + WAIT;
    while !actions.snapshot().native_manager {
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    actions
        .request_dialog(ActionPolicy {
            confirm: true,
            allow_save: false,
        })
        .unwrap();
    let end = Instant::now() + WAIT;
    while !actions.snapshot().dialog_accepted {
        assert!(Instant::now() < end, "{:?}", actions.snapshot());
        std::thread::sleep(STEP);
    }
    let id = status(&mut bus)["end_session"]["current"]["id"]
        .as_u64()
        .unwrap();
    assert!(manager.logout_choice(LogoutChoice {
        request_id: id,
        action: Some(SessionAction::SwitchUser),
        allow_save: false,
        caption: "Switch user".into()
    }));
    assert_eq!(state(&mut bus), 1);
    assert_eq!(
        client_call(&mut bus, &path, "GetState", vec![]).body,
        vec![B::U32(0)]
    );
    assert_eq!(
        services
            .state
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| c.as_str() == "SwitchToGreeter")
            .count(),
        1
    );
}

#[test]
fn running_client_editor_changes_only_selected_current_preferences_and_fences_owner_and_replacements()
 {
    let f = Fixture::new();
    let manager = Running::new(selected_seat_service(&f, false));
    let mut a = f.connection();
    let mut b = f.connection();
    let pa = register_client(&mut a, "editor-a", "");
    let pb = register_client(&mut b, "editor-b", "");
    let mut editor = RunningClientEditor::new(f.connection()).unwrap();
    let rows = editor.refresh().unwrap();
    assert_eq!(rows.len(), 2);
    let selected = rows.iter().find(|r| r.path == pa).unwrap();
    let edited = editor.edit(selected, 77, 2).unwrap();
    assert_eq!(edited.priority, 77);
    assert_eq!(edited.restart_style, 2);
    let props =
        SmProperties::from_bus(&client_call(&mut a, &pa, "GetAllSmProperties", vec![]).body[0])
            .unwrap();
    assert!(props.contains(&("_GSM_Priority".into(), SmValue::Byte(77))));
    assert_eq!(
        editor
            .refresh()
            .unwrap()
            .iter()
            .find(|r| r.path == pb)
            .unwrap()
            .priority,
        DEFAULT_PRIORITY
    );
    assert!(editor.edit(selected, 1, 0).is_err());
    call(
        &mut b,
        INTERFACE,
        "UnregisterClient",
        vec![B::ObjectPath(pb.clone())],
    );
    let replacement = register_client(&mut b, "editor-b", "");
    assert_ne!(replacement, pb);
    assert!(
        editor
            .terminate(rows.iter().find(|r| r.path == pb).unwrap(), false, true)
            .is_err()
    );
    assert!(editor.edit(&edited, 10, 4).is_err());
    drop(manager);
    let _successor = Running::new(f.service());
    assert!(editor.refresh().is_err());
}

#[test]
fn running_client_friendly_stop_requires_confirmation_never_forces_borrowed_process_and_preserves_restart_property()
 {
    let f = Fixture::new();
    let _manager = Running::new(selected_seat_service(&f, false));
    let mut client = f.connection();
    let path = register_client(&mut client, "friendly-editor", "");
    watch_session(&mut client);
    let mut editor = RunningClientEditor::new(f.connection()).unwrap();
    let row = editor.refresh().unwrap().remove(0);
    let row = editor.edit(&row, 40, 2).unwrap();
    assert!(editor.terminate(&row, false, false).is_err());
    assert!(editor.terminate(&row, true, true).is_err());
    let reply = call(&mut client, NATIVE_INTERFACE, "GetRunningClients", vec![]);
    let [B::String(text)] = reply.body.as_slice() else {
        panic!("{reply:?}")
    };
    let snapshot: Value = serde_json::from_str(text).unwrap();
    error(
        call(
            &mut client,
            NATIVE_INTERFACE,
            "TerminateClient",
            vec![
                B::String(snapshot["clients"][0]["receipt"].as_str().unwrap().into()),
                B::Bool(true),
            ],
        ),
        "org.freedesktop.DBus.Error.NotSupported",
    );
    let mut foreign = Process(Command::new("/bin/sleep").arg("60").spawn().unwrap());
    editor.terminate(&row, false, true).unwrap();
    session_signal(&mut client, &path, "Stop", WAIT);
    assert!(editor.terminate(&row, false, true).is_err());
    let props = SmProperties::from_bus(
        &client_call(&mut client, &path, "GetAllSmProperties", vec![]).body[0],
    )
    .unwrap();
    assert!(props.contains(&("RestartStyleHint".into(), SmValue::Byte(2))));
    let end = Instant::now() + CLIENT_EXIT_TIMEOUT + WAIT;
    while !editor.refresh().unwrap().is_empty() {
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    assert!(foreign.0.try_wait().unwrap().is_none());
    assert_eq!(state(&mut client), 1);
}

#[test]
fn running_client_force_uses_an_owned_restored_libsm_handle_and_never_a_borrowed_pid() {
    let f = Fixture::new();
    configure_native_restore(&f, true);
    let mut config = SessionConfig::load(&f.config()).unwrap();
    config.features.system_actions = true;
    config.startup.timeout = Duration::from_secs(3);
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    let root = f.directory.join("editor-owned-xsmp");
    std::fs::create_dir(&root).unwrap();
    let helper = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/support/xsmp_client.py");
    let client = native_saved_client(
        "editor-owned-previous",
        vec![
            "/usr/bin/python3".into(),
            helper.to_str().unwrap().into(),
            root.to_str().unwrap().into(),
            "editor-owned-previous".into(),
        ],
        None,
    );
    SessionStore::open(&SessionStore::for_configuration(&f.config()))
        .unwrap()
        .save(native_saved_session("Default", vec![client]))
        .unwrap();
    let mut service = f.service();
    service
        .begin_startup(startup_environment(&f), &f.directory.join("scales.json"))
        .unwrap();
    let _manager = Running::new(service);
    let mut bus = f.connection();
    wait_save_status(&mut bus, |v| v["state"] == 1);
    xsmp_wait(&root, |v| {
        v["id"] == "editor-owned-previous" && count_event(v, "properties") >= 1
    });
    let mut editor = RunningClientEditor::new(f.connection()).unwrap();
    let row = editor.refresh().unwrap().remove(0);
    assert!(row.force_supported);
    let row = editor.edit(&row, 12, 2).unwrap();
    let pid: Value =
        serde_json::from_slice(&std::fs::read(root.join("events.json")).unwrap()).unwrap();
    let pid = pid["pid"].as_u64().unwrap();
    let mut foreign = Process(Command::new("/bin/sleep").arg("60").spawn().unwrap());
    editor.terminate(&row, true, true).unwrap();
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    assert!(editor.refresh().unwrap().is_empty());
    assert!(foreign.0.try_wait().unwrap().is_none());
}

#[test]
fn installed_sdk_running_editor_keyboard_saves_current_client_and_rejects_removed_selection() {
    if isolated_session_ui(
        "installed_sdk_running_editor_keyboard_saves_current_client_and_rejects_removed_selection",
    ) {
        return;
    }

    use hexface::application::ApplicationRuntime;
    use hexface::gdk_event::{GdkEvent, GdkEventPayload, GdkEventType};
    use hexface::toolkit_init::GtkInitialization;
    let f = Fixture::new();
    let _manager = Running::new(selected_seat_service(&f, false));
    let mut a = f.connection();
    let mut b = f.connection();
    let pa = register_client(&mut a, "native-editor-a", "");
    let pb = register_client(&mut b, "native-editor-b", "");
    let runtime = ApplicationRuntime::default();
    let init = GtkInitialization::new(&runtime);
    let mut args = vec![
        "running-editor-test".into(),
        "--display".into(),
        f.display.clone(),
    ];
    assert!(
        runtime
            .context()
            .wait_future(init.init_check(&mut args), WAIT)
            .unwrap()
    );
    let view = RunningPreferences::new(&runtime, RunningClientEditor::new(f.connection()).unwrap())
        .unwrap();
    view.show().unwrap();
    view.list
        .select_row(view.list.row_at_index(0).as_ref())
        .unwrap();
    view.priority.set_value(91.0).unwrap();
    let mut third = f.connection();
    register_client(&mut third, "native-editor-late", "");
    let end = Instant::now() + WAIT;
    while view.list.row_at_index(2).is_none() {
        runtime.main_loop().main_iteration_do(false).unwrap();
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    assert_eq!(view.priority.value(), 91.0);

    view.restart.set_active_id(Some("1")).unwrap();
    let mut event = GdkEvent::new(GdkEventType::KeyPress);
    event
        .set_payload(GdkEventPayload::Key {
            time: 1,
            state: 4,
            keyval: u32::from('s'),
            hardware_keycode: 0,
            group: 0,
            is_modifier: false,
            text: vec![],
        })
        .unwrap();
    assert!(
        view.key_controller()
            .controller()
            .handle_event(&event)
            .unwrap()
    );
    let props =
        SmProperties::from_bus(&client_call(&mut a, &pa, "GetAllSmProperties", vec![]).body[0])
            .unwrap();
    assert!(props.contains(&("_GSM_Priority".into(), SmValue::Byte(91))));
    view.list
        .select_row(view.list.row_at_index(1).as_ref())
        .unwrap();
    call(
        &mut b,
        INTERFACE,
        "UnregisterClient",
        vec![B::ObjectPath(pb)],
    );
    view.confirm.set_active(true).unwrap();
    view.stop.clicked().unwrap();
    assert!(view.status().contains("rejected"));
    assert_eq!(
        client_call(&mut a, &pa, "GetState", vec![]).body,
        vec![B::U32(0)]
    );
    assert!(view.window.take_native_error().is_none());
}

#[test]
fn real_cli_manager_opens_one_native_logout_picker_and_escape_keeps_the_private_session_idle() {
    let f = Fixture::new();
    configure_native_restore(&f, false);
    let mut config = SessionConfig::load(&f.config()).unwrap();
    config.features.system_actions = true;
    std::fs::write(f.config(), serde_json::to_vec(&config.value()).unwrap()).unwrap();
    SessionStore::open(&SessionStore::for_configuration(&f.config()))
        .unwrap()
        .save(native_saved_session("Default", vec![]))
        .unwrap();
    let mut child = Process(
        f.command()
            .args([
                "--session-manager",
                "--session-manager-config",
                f.config().to_str().unwrap(),
                "--display",
                &f.display,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::from(
                std::fs::File::create(f.directory.join("picker-cli.log")).unwrap(),
            ))
            .spawn()
            .unwrap(),
    );
    let mut bus = f.connection();
    let end = Instant::now() + WAIT;
    while bus.get_name_owner(SERVICE).is_err() {
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    wait_save_status(&mut bus, |v| v["state"] == 1);
    let output = logout_cli(&f, &[]);
    assert!(output.status.success());
    let end = Instant::now() + WAIT;
    let window = loop {
        let output = Command::new("/usr/bin/xdotool")
            .args(["search", "--name", "^Hexface · End session$"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("DISPLAY", &f.display)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if output.status.success() && !text.is_empty() {
            assert_eq!(text.lines().count(), 1);
            break text;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    };
    assert!(!logout_cli(&f, &[]).status.success());
    let output = Command::new("/usr/bin/xdotool")
        .args(["windowfocus", "--sync", &window, "key", "Escape"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("DISPLAY", &f.display)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    wait_save_status(&mut bus, |v| v["end_session"]["current"].is_null());
    assert_eq!(state(&mut bus), 1);
    assert_eq!(status(&mut bus)["save_callbacks"]["last_generation"], 0);
    assert!(child.0.try_wait().unwrap().is_none());
    request_logout(&mut bus);
    let end = Instant::now() + WAIT;
    while child.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
}

#[test]
fn workspace_logout_alias_preserves_invocation_name_when_forwarding_to_the_installed_sdk_build() {
    let f = Fixture::new();
    let _manager = Running::new(selected_seat_service(&f, false));
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let wrapper = f.directory.join("xfce4-session-logout");
    let result = Command::new("/usr/bin/rustc")
        .args([
            "--edition=2024",
            root.join("src/bin/hextk-desktop-session.rs")
                .to_str()
                .unwrap(),
            "-o",
            wrapper.to_str().unwrap(),
        ])
        .env("CARGO_MANIFEST_DIR", &root)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let result = Command::new(wrapper)
        .args(["--logout", "--fast"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HEXFACE_BIN_DIR", PathBuf::from(PROGRAM).parent().unwrap())
        .env("DBUS_SESSION_BUS_ADDRESS", &f.address)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let mut bus = f.connection();
    let value = status(&mut bus);
    assert_eq!(value["end_session"]["current"]["action"], "Logout");
    assert_eq!(value["end_session"]["current"]["requested_save"], false);
}

#[test]
fn saved_editor_confirmed_selected_and_clear_operations_preserve_imports_and_reject_stale_receipts()
{
    let f = Fixture::new();
    let service = selected_seat_service(&f, false);
    let store = service.session_store().unwrap();
    store.save(native_saved_session("One", vec![])).unwrap();
    store.save(native_saved_session("Two", vec![])).unwrap();
    let original = store.path().join("xfce4-session-original");
    std::fs::write(&original, b"preserve original import").unwrap();
    std::fs::write(store.path().join("unrelated"), b"foreign").unwrap();
    let _manager = Running::new(service);
    let mut editor = SessionSettingsEditor::new(f.connection()).unwrap();
    let first = editor.saved().unwrap();
    assert!(editor.remove(&first, &["One".into()], false).is_err());
    assert_eq!(store.catalog().unwrap().sessions.len(), 2);
    store.save(native_saved_session("Late", vec![])).unwrap();
    assert!(editor.remove(&first, &["One".into()], true).is_err());
    assert_eq!(store.catalog().unwrap().sessions.len(), 3);
    let observed = editor.saved().unwrap();
    let remaining = editor.remove(&observed, &["One".into()], true).unwrap();
    assert_eq!(remaining.catalog.sessions.len(), 2);
    assert!(editor.remove(&observed, &["Two".into()], true).is_err());
    let names = remaining
        .catalog
        .sessions
        .iter()
        .map(|s| s.name.clone())
        .collect::<Vec<_>>();
    assert!(
        editor
            .remove(&remaining, &names, true)
            .unwrap()
            .catalog
            .sessions
            .is_empty()
    );
    assert_eq!(
        std::fs::read(&original).unwrap(),
        b"preserve original import"
    );
    assert_eq!(
        std::fs::read(store.path().join("unrelated")).unwrap(),
        b"foreign"
    );
}

#[test]
fn saved_editor_next_login_selection_honors_live_locks_and_store_changes() {
    let f = Fixture::new();
    f.state().lock().unwrap().allow_writes = true;
    let service = selected_seat_service(&f, false);
    let store = service.session_store().unwrap();
    store.save(native_saved_session("Next", vec![])).unwrap();
    let _manager = Running::new(service);
    let mut editor = SessionSettingsEditor::new(f.connection()).unwrap();
    let first = editor.saved().unwrap();
    f.state()
        .lock()
        .unwrap()
        .locked
        .insert("/general/SessionName".into());
    assert!(editor.choose(&first, "Next").is_err());
    assert_eq!(f.state().lock().unwrap().writes, 0);
    f.state().lock().unwrap().locked.clear();
    let first = editor.saved().unwrap();
    store.save(native_saved_session("Next", vec![])).unwrap();
    assert!(editor.choose(&first, "Next").is_err());
    let current = editor.saved().unwrap();
    assert_eq!(editor.choose(&current, "Next").unwrap().current, "Next");
    assert_eq!(
        f.state().lock().unwrap().values["/general/SessionName"],
        V::String("Next".into())
    );
}

#[test]
fn general_editor_typed_apply_reset_independent_readback_unknowns_and_fresh_locks() {
    let f = Fixture::new();
    {
        let state = f.state();
        let mut state = state.lock().unwrap();
        state.allow_writes = true;
        state
            .values
            .insert("/unrelated".into(), V::String("keep".into()));
    }
    let _manager = Running::new(selected_seat_service(&f, false));
    let mut editor = SessionSettingsEditor::new(f.connection()).unwrap();
    for (path, _, _) in GENERAL_PREFERENCES {
        let observed = editor.general().unwrap();
        let changed = editor.apply(&observed, path, Some(true)).unwrap();
        assert!(changed.rows.iter().find(|r| &r.path == path).unwrap().value);
        assert_eq!(f.state().lock().unwrap().values[*path], V::Bool(true));
        editor.apply(&changed, path, None).unwrap();
        assert!(!f.state().lock().unwrap().values.contains_key(*path));
    }
    let observed = editor.general().unwrap();
    let writes = f.state().lock().unwrap().writes;
    assert!(editor.apply(&observed, "/unknown", Some(true)).is_err());
    assert!(
        editor
            .apply(&observed, "/security/EnableTcp", Some(true))
            .is_err()
    );
    assert!(
        editor
            .apply(&observed, "/general/PromptOnLogout", Some(true))
            .is_err()
    );
    f.state()
        .lock()
        .unwrap()
        .locked
        .insert("/general/SaveOnExit".into());
    assert!(
        editor
            .apply(&observed, "/general/SaveOnExit", Some(true))
            .is_err()
    );
    assert_eq!(f.state().lock().unwrap().writes, writes);
    let current = editor.general().unwrap();
    assert!(
        current
            .rows
            .iter()
            .find(|r| r.path == "/general/SaveOnExit")
            .unwrap()
            .locked
    );
    f.state().lock().unwrap().locked.clear();
    let observed = editor.general().unwrap();
    f.state()
        .lock()
        .unwrap()
        .values
        .insert("/chooser/AlwaysDisplay".into(), V::Bool(true));
    assert!(
        editor
            .apply(&observed, "/general/SaveOnExit", Some(true))
            .is_err()
    );
    assert_eq!(f.state().lock().unwrap().writes, writes);
    assert_eq!(
        f.state().lock().unwrap().values["/unrelated"],
        V::String("keep".into())
    );
}

#[test]
fn session_settings_editors_fail_closed_on_kiosk_denial_and_manager_replacement() {
    let f = Fixture::new();
    f.state().lock().unwrap().allow_writes = true;
    let service = selected_seat_service(&f, false);
    let store = service.session_store().unwrap();
    store.save(native_saved_session("Kept", vec![])).unwrap();
    let manager = Running::new(service);
    let mut editor = SessionSettingsEditor::new(f.connection()).unwrap();
    let saved = editor.saved().unwrap();
    let general = editor.general().unwrap();
    std::fs::write(
        f.directory.join("policy/xfce4-session.kioskrc"),
        "SaveSession=NONE\n",
    )
    .unwrap();
    assert!(editor.remove(&saved, &["Kept".into()], true).is_err());
    assert!(
        editor
            .apply(&general, "/general/SaveOnExit", Some(true))
            .is_err()
    );
    assert_eq!(store.catalog().unwrap().sessions.len(), 1);
    drop(manager);
    let mut replacement = f.connection();
    assert_eq!(replacement.request_name(SERVICE, 4).unwrap(), 1);
    assert!(editor.saved().is_err());
    assert!(editor.general().is_err());
}

// Renderer drivers retain process-wide DMA descriptors. Native UI fixtures run in child
// processes so later process-supervision checks observe only their own admitted descriptors.
fn isolated_session_ui(name: &str) -> bool {
    const CHILD: &str = "HEXFACE_PRIVATE_SESSION_RENDER_CHILD";
    if std::env::var(CHILD).as_deref() == Ok(name) {
        return false;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--test-threads=1"])
        .env(CHILD, name)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    true
}
fn session_editor_runtime(f: &Fixture) -> hexface::application::ApplicationRuntime {
    use hexface::toolkit_init::GtkInitialization;
    let runtime = hexface::application::ApplicationRuntime::default();
    let mut args = vec![
        "session-settings-fixture".into(),
        "--display".into(),
        f.display.clone(),
    ];
    assert!(
        runtime
            .context()
            .wait_future(GtkInitialization::new(&runtime).init_check(&mut args), WAIT)
            .unwrap()
    );
    runtime
}
fn session_ui_pump(runtime: &hexface::application::ApplicationRuntime, duration: Duration) {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        runtime.main_loop().main_iteration_do(false).unwrap();
        std::thread::sleep(STEP);
    }
}
fn session_tab(window: &hexface::Window, backward: bool) {
    use hexface::gdk_event::{GdkEvent, GdkEventPayload, GdkEventType};
    let mut event = GdkEvent::new(GdkEventType::KeyPress);
    event
        .set_payload(GdkEventPayload::Key {
            time: 1,
            state: if backward { 1 } else { 0 },
            keyval: 0xff09,
            hardware_keycode: 0,
            group: 0,
            is_modifier: false,
            text: vec![],
        })
        .unwrap();
    assert!(window.widget().event(&event));
}

#[test]
fn native_saved_editor_cancels_changed_selection_and_reports_durable_current_save() {
    if isolated_session_ui(
        "native_saved_editor_cancels_changed_selection_and_reports_durable_current_save",
    ) {
        return;
    }

    let f = Fixture::new();
    let service = selected_seat_service(&f, false);
    let store = service.session_store().unwrap();
    store.save(native_saved_session("One", vec![])).unwrap();
    store.save(native_saved_session("Two", vec![])).unwrap();
    let _manager = Running::new(service);
    let runtime = session_editor_runtime(&f);
    let view = SavedPreferences::new(
        &runtime,
        SessionSettingsEditor::new(f.connection()).unwrap(),
    )
    .unwrap();
    view.show().unwrap();
    view.choices.set_active_id(Some("One")).unwrap();
    view.remove.clicked().unwrap();
    view.confirmation.set_active(true).unwrap();
    view.choices.set_active_id(Some("Two")).unwrap();
    assert!(!view.confirmation.is_active());
    view.confirm.clicked().unwrap();
    assert_eq!(store.catalog().unwrap().sessions.len(), 2);
    view.remove.clicked().unwrap();
    view.confirmation.set_active(true).unwrap();
    view.cancel.clicked().unwrap();
    view.confirm.clicked().unwrap();
    assert_eq!(store.catalog().unwrap().sessions.len(), 2);
    view.name.set_text("From native editor").unwrap();
    view.save.clicked().unwrap();
    let end = Instant::now() + WAIT;
    while !view.status.text().contains("saved durably") {
        session_ui_pump(&runtime, STEP);
        assert!(Instant::now() < end, "{}", view.status.text());
    }
    assert!(
        store
            .catalog()
            .unwrap()
            .sessions
            .iter()
            .any(|s| s.name == "From native editor")
    );
    view.clear.clicked().unwrap();
    view.confirmation.set_active(true).unwrap();
    view.confirm.clicked().unwrap();
    assert!(store.catalog().unwrap().sessions.is_empty());
}

fn session_native_key(
    runtime: &hexface::application::ApplicationRuntime,
    window: &hexface::Window,
) {
    use hexface::gdk_event::{GdkEvent, GdkEventPayload, GdkEventType};
    let focus = window.get_focus().expect("focused native action");
    for kind in [GdkEventType::KeyPress, GdkEventType::KeyRelease] {
        let mut event = GdkEvent::new(kind);
        event
            .set_payload(GdkEventPayload::Key {
                time: 1,
                state: 0,
                keyval: 0x20,
                hardware_keycode: 0,
                group: 0,
                is_modifier: false,
                text: vec![b' '],
            })
            .unwrap();
        assert!(focus.widget_state().event(&event));
    }
    session_ui_pump(runtime, Duration::from_millis(300));
}

#[test]
fn native_general_editor_keyboard_policy_change_and_reset_keep_unrelated_settings() {
    if isolated_session_ui(
        "native_general_editor_keyboard_policy_change_and_reset_keep_unrelated_settings",
    ) {
        return;
    }

    let f = Fixture::new();
    f.state().lock().unwrap().allow_writes = true;
    let _manager = Running::new(selected_seat_service(&f, false));
    let runtime = session_editor_runtime(&f);
    let view = GeneralPreferences::new(
        &runtime,
        SessionSettingsEditor::new(f.connection()).unwrap(),
    )
    .unwrap();
    view.show().unwrap();
    session_ui_pump(&runtime, Duration::from_millis(150));
    session_tab(&view.window, false);
    session_ui_pump(&runtime, Duration::from_millis(150));
    assert!(view.window.get_focus().is_some());
    view.choices
        .set_active_id(Some("/general/SaveOnExit"))
        .unwrap();
    view.value.set_active(true).unwrap();
    view.apply.widget().grab_focus().unwrap();
    session_native_key(&runtime, &view.window);
    assert_eq!(
        f.state().lock().unwrap().values.get("/general/SaveOnExit"),
        Some(&V::Bool(true)),
        "{}",
        view.status.text()
    );
    view.reset.widget().grab_focus().unwrap();
    session_native_key(&runtime, &view.window);
    assert!(
        !f.state()
            .lock()
            .unwrap()
            .values
            .contains_key("/general/SaveOnExit")
    );
    let writes = f.state().lock().unwrap().writes;
    f.state()
        .lock()
        .unwrap()
        .locked
        .insert("/general/SaveOnExit".into());
    session_ui_pump(&runtime, Duration::from_millis(650));
    assert!(!view.apply.widget().is_sensitive());
    assert!(view.status.text().contains("changed elsewhere"));
    view.choices
        .set_active_id(Some("/compat/LaunchKDE"))
        .unwrap();
    assert!(!view.apply.widget().is_sensitive());
    view.choices
        .set_active_id(Some("/general/SaveOnExit"))
        .unwrap();

    view.refresh.clicked().unwrap();
    assert!(view.detail.text().contains("Locked by policy"));
    view.choices
        .set_active_id(Some("/security/EnableTcp"))
        .unwrap();
    assert!(!view.value.widget().is_sensitive());
    assert!(!view.apply.widget().is_sensitive());
    assert!(view.detail.text().contains("Unavailable"));
    assert_eq!(f.state().lock().unwrap().writes, writes);
}

#[test]
fn session_forms_follow_five_native_densities_reveal_keyboard_focus_and_preserve_working_color_previews()
 {
    if isolated_session_ui(
        "session_forms_follow_five_native_densities_reveal_keyboard_focus_and_preserve_working_color_previews",
    ) {
        return;
    }

    use hexface::color::RgbProfile;
    use hexface::png::{PngEncodeOptions, encode_png_rgba};
    use hexface::surface::RgbaPixel;
    use hexface::x11::X11WindowGeometry;
    use hexface::{Image, OwnedWidget, ScaleFactor};
    let f = Fixture::new();
    f.state().lock().unwrap().allow_writes = true;
    let service = selected_seat_service(&f, false);
    let store = service.session_store().unwrap();
    let mut record = native_saved_session(
        "Long translated session name — sessão de trabalho acessível",
        vec![],
    );
    record.preview = Some(
        encode_png_rgba(
            hexface::PixelDimensions::new(2, 2).unwrap(),
            &[RgbaPixel::new(32, 96, 128, 255); 4],
            RgbProfile::Srgb,
            PngEncodeOptions::default(),
        )
        .unwrap()
        .into_bytes(),
    );
    store.save(record).unwrap();
    let _manager = Running::new(service);
    let runtime = session_editor_runtime(&f);
    let saved = SavedPreferences::new(
        &runtime,
        SessionSettingsEditor::new(f.connection()).unwrap(),
    )
    .unwrap();
    let general = GeneralPreferences::new(
        &runtime,
        SessionSettingsEditor::new(f.connection()).unwrap(),
    )
    .unwrap();
    let running =
        RunningPreferences::new(&runtime, RunningClientEditor::new(f.connection()).unwrap())
            .unwrap();
    let autostart = AutostartPreferences::new(
        &runtime,
        AutostartEditor::new(startup_environment(&f)).unwrap(),
    )
    .unwrap();
    let chooser = SessionChooser::new(&runtime, &store.catalog().unwrap()).unwrap();
    let mut coordinator = EndSessionCoordinator::default();
    coordinator
        .request(
            EndSessionAction::Logout,
            true,
            true,
            ":1.1",
            &PolicyDecision {
                revision: 1,
                session_name: "Fixture".into(),
                save_session: true,
                lock_before_sleep: false,
            },
            &InhibitorRegistry::new().unwrap(),
            Instant::now(),
        )
        .unwrap();
    let intent = coordinator.current().unwrap().clone();
    let prompt = EndSessionPrompt::new(&runtime, &intent).unwrap();
    let logout = LogoutDialog::new(
        &runtime,
        &intent,
        serde_json::json!({"Logout":{"available":true,"label":"Log out"}}),
    )
    .unwrap();
    let windows = [
        &saved.window,
        &general.window,
        &running.window,
        &autostart.window,
        &chooser.window,
        &prompt.window,
        &logout.window,
    ];
    for window in windows {
        window.widget().show_all().unwrap();
        session_ui_pump(&runtime, Duration::from_millis(350));
        for (n, d) in [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1)] {
            window
                .widget()
                .get_window()
                .unwrap()
                .set_scale_factor(ScaleFactor::new(n, d).unwrap())
                .unwrap();
            session_ui_pump(&runtime, Duration::from_millis(850));
            let native = window.widget().get_window().unwrap();
            let geometry = runtime
                .context()
                .wait_future(native.get_geometry(), WAIT)
                .unwrap()
                .unwrap()
                .native
                .geometry;
            let origin = runtime
                .context()
                .wait_future(native.get_origin(), WAIT)
                .unwrap()
                .unwrap();
            assert!(
                origin.native_x >= 0 && origin.native_y >= 0,
                "{} at {n}/{d}: {origin:?}",
                window.title().unwrap_or_default()
            );
            assert!(
                i32::from(geometry.width) + i32::from(origin.native_x) <= 640
                    && i32::from(geometry.height) + i32::from(origin.native_y) <= 480,
                "{} at {n}/{d}: {geometry:?} {origin:?}",
                window.title().unwrap_or_default()
            );
            session_tab(window, true);
            session_ui_pump(&runtime, Duration::from_millis(120));
            let focus = window
                .get_focus()
                .expect("session form has keyboard reachable actions");
            assert!(
                focus
                    .widget_state()
                    .get_accessible()
                    .unwrap()
                    .explicit_name()
                    .is_some(),
                "unnamed focus in {} at {n}/{d}",
                window.title().unwrap_or_default()
            );
            assert!(window.take_native_error().is_none());
        }
        window.widget().hide().unwrap();
    }
    // Force a reduced surviving workarea and an offscreen origin; the shared follower must
    // rescue each dialog without replacing user intent or relying on its original output.
    let mut observer = hexface::x11::X11Connection::connect(
        hexface::x11::X11Display::parse(&f.display).unwrap(),
        None,
        WAIT,
    )
    .unwrap();
    let root = observer.setup().screens[0].root;
    legacy_words(
        &mut observer,
        root,
        "_NET_SUPPORTING_WM_CHECK",
        "WINDOW",
        vec![root],
    );
    let workarea_atom = legacy_atom(&mut observer, "_NET_WORKAREA").id();
    legacy_words(
        &mut observer,
        root,
        "_NET_SUPPORTED",
        "ATOM",
        vec![workarea_atom],
    );

    legacy_words(
        &mut observer,
        root,
        "_NET_WORKAREA",
        "CARDINAL",
        vec![0, 0, 320, 240],
    );
    for window in windows {
        window.widget().show_all().unwrap();
        session_ui_pump(&runtime, Duration::from_millis(100));
        runtime
            .context()
            .wait_future(window.native_adapter().unwrap().present(), WAIT)
            .unwrap()
            .unwrap();

        session_tab(window, true);
        session_ui_pump(&runtime, Duration::from_millis(150));
        runtime
            .context()
            .wait_future(
                window.native_adapter().unwrap().move_window(900.0, 900.0),
                WAIT,
            )
            .unwrap()
            .unwrap();
        let deadline = Instant::now() + WAIT;
        loop {
            session_ui_pump(&runtime, Duration::from_millis(100));
            let native = window.widget().get_window().unwrap();
            let geometry = runtime
                .context()
                .wait_future(native.get_geometry(), WAIT)
                .unwrap()
                .unwrap()
                .native
                .geometry;
            let origin = runtime
                .context()
                .wait_future(native.get_origin(), WAIT)
                .unwrap()
                .unwrap();
            let fits = origin.native_x >= 0
                && origin.native_y >= 0
                && i32::from(origin.native_x) + i32::from(geometry.width) <= 320
                && i32::from(origin.native_y) + i32::from(geometry.height) <= 240;
            let visible = window.get_focus().is_some_and(|focus| {
                let Some((x, y)) = focus
                    .widget_state()
                    .translate_coordinates(&window.widget(), 0, 0)
                    .ok()
                    .flatten()
                else {
                    return false;
                };
                let scale = native.get_scale_factor();
                x >= 0
                    && y >= 0
                    && x < scale.physical_to_logical(i64::from(geometry.width)).ceil() as i32
                    && y < scale.physical_to_logical(i64::from(geometry.height)).ceil() as i32
            });
            if fits && visible {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "workarea/focus did not settle in {}: {geometry:?} {origin:?}",
                window.title().unwrap_or_default()
            );
        }
        window.widget().hide().unwrap();
    }
    let atom = legacy_atom(&mut observer, "_NET_WORKAREA");
    let peer = observer.peer_window(root).unwrap();
    observer.delete_property(peer, atom).unwrap();
    // Freshly opened dialogs retain sRGB working pixels across display-policy replacement.
    // Existing compositor acceptance qualifies the single output ICC stage independently.
    drop(saved);
    drop(chooser);
    let saved = SavedPreferences::new(
        &runtime,
        SessionSettingsEditor::new(f.connection()).unwrap(),
    )
    .unwrap();
    let chooser = SessionChooser::new(&runtime, &store.catalog().unwrap()).unwrap();
    fn preview_pixel(
        runtime: &hexface::application::ApplicationRuntime,
        window: &hexface::Window,
    ) -> RgbaPixel {
        let mut pending = vec![OwnedWidget::new(window.clone())];
        while let Some(object) = pending.pop() {
            if let Some(image) = object.downcast_ref::<Image>() {
                let expected = RgbaPixel::new(32, 96, 128, 255);
                assert_eq!(
                    image.pixels().unwrap().surface().pixel(0, 0),
                    Some(expected)
                );
                let native = window.widget().get_window().unwrap();
                let size = runtime
                    .context()
                    .wait_future(native.get_geometry(), WAIT)
                    .unwrap()
                    .unwrap()
                    .native
                    .geometry;
                let pixels = runtime
                    .context()
                    .wait_future(
                        native.read_image(X11WindowGeometry {
                            x: 0,
                            y: 0,
                            width: size.width,
                            height: size.height,
                        }),
                        WAIT,
                    )
                    .unwrap()
                    .unwrap();
                assert!(
                    pixels.pixels().contains(&expected),
                    "working-color preview is visible in {}",
                    window.title().unwrap_or_default()
                );
                return expected;
            }
            pending.extend(object.all_children().unwrap());
        }
        panic!("saved session preview exists");
    }
    let sample = |window: &hexface::Window| {
        window.widget().show_all().unwrap();
        session_ui_pump(&runtime, Duration::from_millis(100));
        runtime
            .context()
            .wait_future(window.native_adapter().unwrap().present(), WAIT)
            .unwrap()
            .unwrap();
        if window.title() == saved.window.title() {
            saved.choices.widget().grab_focus().unwrap();
        } else {
            chooser.list.widget().grab_focus().unwrap();
        }
        session_ui_pump(&runtime, Duration::from_millis(650));
        preview_pixel(&runtime, window)
    };
    let before = [sample(&saved.window), sample(&chooser.window)];
    assert_eq!(before, [RgbaPixel::new(32, 96, 128, 255); 2]);
    let config = f.directory.join("scales.json");
    std::fs::write(&config, b"{}").unwrap();
    let mut publisher =
        hexface::color_policy::ColorPublisher::connect(&f.display, &config).unwrap();
    publisher.reconcile().unwrap();
    let first = publisher.token.clone();
    drop(publisher);
    let mut replacement =
        hexface::color_policy::ColorPublisher::connect(&f.display, &config).unwrap();
    replacement.reconcile().unwrap();
    assert_ne!(first, replacement.token);
    session_ui_pump(&runtime, Duration::from_millis(250));
    assert_eq!([sample(&saved.window), sample(&chooser.window)], before);
}

#[test]
fn saved_and_general_cli_modes_open_native_forms_against_the_selected_private_manager() {
    let f = Fixture::new();
    let _manager = Running::new(selected_seat_service(&f, false));
    for (mode, title) in [
        ("--saved", "Hexface · Saved sessions"),
        ("--general", "Hexface · Session and Startup"),
    ] {
        let log = f.directory.join(format!("{mode}.log"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_hexface-session-settings"));
        command.env_clear();
        for (key, value) in f.command().get_envs() {
            if let Some(value) = value {
                command.env(key, value);
            }
        }
        let mut process = Process(
            command
                .arg(mode)
                .stdout(Stdio::null())
                .stderr(std::fs::File::create(&log).unwrap())
                .spawn()
                .unwrap(),
        );
        let end = Instant::now() + WAIT;
        loop {
            let output = Command::new("/usr/bin/xwininfo")
                .args(["-display", &f.display, "-root", "-tree"])
                .output()
                .unwrap();
            if String::from_utf8_lossy(&output.stdout).contains(title) {
                break;
            }
            assert!(
                process.0.try_wait().unwrap().is_none(),
                "{}",
                std::fs::read_to_string(&log).unwrap()
            );
            assert!(
                Instant::now() < end,
                "{}",
                std::fs::read_to_string(&log).unwrap()
            );
            std::thread::sleep(STEP);
        }
    }
}

#[test]
fn native_session_viewport_resize_keeps_existing_focused_action_visible() {
    if isolated_session_ui("native_session_viewport_resize_keeps_existing_focused_action_visible") {
        return;
    }
    let f = Fixture::new();
    let _manager = Running::new(selected_seat_service(&f, false));
    let runtime = session_editor_runtime(&f);
    let view = RunningPreferences::new(&runtime, RunningClientEditor::new(f.connection()).unwrap())
        .unwrap();
    view.show().unwrap();
    session_ui_pump(&runtime, Duration::from_millis(250));
    runtime
        .context()
        .wait_future(view.window.native_adapter().unwrap().present(), WAIT)
        .unwrap()
        .unwrap();
    let native = view.window.widget().get_window().unwrap();
    native
        .set_scale_factor(hexface::ScaleFactor::new(2, 1).unwrap())
        .unwrap();
    session_ui_pump(&runtime, Duration::from_millis(850));
    view.refresh.widget().grab_focus().unwrap();
    session_ui_pump(&runtime, Duration::from_millis(250));
    let mut x = hexface::x11::X11Connection::connect(
        hexface::x11::X11Display::parse(&f.display).unwrap(),
        None,
        WAIT,
    )
    .unwrap();
    let root = x.setup().screens[0].root;
    legacy_words(
        &mut x,
        root,
        "_NET_SUPPORTING_WM_CHECK",
        "WINDOW",
        vec![root],
    );
    let atom = legacy_atom(&mut x, "_NET_WORKAREA").id();
    legacy_words(&mut x, root, "_NET_SUPPORTED", "ATOM", vec![atom]);
    legacy_words(
        &mut x,
        root,
        "_NET_WORKAREA",
        "CARDINAL",
        vec![0, 0, 320, 240],
    );
    x.synchronize().unwrap();
    let deadline = Instant::now() + WAIT;
    let (fx, fy, geometry) = loop {
        session_ui_pump(&runtime, Duration::from_millis(100));
        let (fx, fy) = view
            .refresh
            .widget()
            .translate_coordinates(&view.window.widget(), 0, 0)
            .unwrap()
            .unwrap();
        let geometry = runtime
            .context()
            .wait_future(native.get_geometry(), WAIT)
            .unwrap()
            .unwrap()
            .native
            .geometry;
        if geometry.width <= 320 && geometry.height <= 240 && fx >= 0 && fy >= 0 && fy < 120 {
            break (fx, fy, geometry);
        }
        assert!(
            Instant::now() < deadline,
            "focus did not settle: {fx},{fy}, {geometry:?}, {:?}",
            view.window.widget().allocation()
        );
    };
    let mut pending = vec![hexface::OwnedWidget::new(view.window.clone())];
    let mut scrolls = vec![];
    while let Some(o) = pending.pop() {
        if let Some(sc) = o.downcast_ref::<hexface::ScrolledWindow>() {
            scrolls.push(format!(
                "{:?} {:?}",
                sc.widget().allocation(),
                sc.vadjustment().snapshot()
            ));
        }
        pending.extend(o.all_children().unwrap());
    }
    assert!(
        fx >= 0 && fy >= 0 && fy < 120,
        "focus {fx},{fy}; physical {geometry:?}; logical {:?}; viewports {scrolls:?}; selected {:?}; refresh focus {}",
        view.window.widget().allocation(),
        view.window.get_focus().map(|w| (
            w.widget_state().name(),
            w.widget_state().get_accessible().unwrap().explicit_name(),
            w.widget_state().allocation()
        )),
        view.refresh.widget().is_focus()
    );
}

fn manifest(bus: &mut DesktopBusConnection) -> SessionCapabilities {
    let reply = call(bus, NATIVE_INTERFACE, "GetCapabilities", vec![]);
    let [B::String(value)] = reply.body.as_slice() else {
        panic!("{reply:?}")
    };
    SessionCapabilities::from_value(&serde_json::from_str::<Value>(value).unwrap()).unwrap()
}

#[test]
fn native_capability_manifest_is_typed_side_effect_free_and_shared_with_settings() {
    let f = Fixture::new();
    let _manager = Running::new(f.service());
    let mut bus = f.connection();
    let capabilities = manifest(&mut bus);
    assert!(capabilities.runtime);
    assert_eq!(
        capabilities.feature(SessionCapability::Dbus).available,
        Some(true)
    );
    assert_eq!(
        capabilities.feature(SessionCapability::Xsmp).enabled,
        Some(false)
    );
    assert_eq!(
        capabilities.feature(SessionCapability::Store).available,
        None
    );
    assert!(capabilities.feature(SessionCapability::Wayland).implemented);
    assert_eq!(capabilities.feature(SessionCapability::Wayland).enabled, Some(false));
    for feature in [
        SessionCapability::BsdPower,
        SessionCapability::TcpIce,
        SessionCapability::GtkModules,
    ] {
        assert!(!capabilities.feature(feature).implemented);
        assert_eq!(capabilities.feature(feature).available, Some(false));
    }
    let mut editor = SessionSettingsEditor::new(f.connection()).unwrap();
    let settings = editor.general().unwrap();
    assert_eq!(settings.capabilities, capabilities);
    assert_eq!(f.state().lock().unwrap().writes, 0);
    assert!(!SessionStore::for_configuration(&f.config()).exists());
    let reply = call(
        &mut bus,
        NATIVE_INTERFACE,
        "GetCapabilities",
        vec![B::Bool(true)],
    );
    assert_eq!(reply.kind, BusMessageKind::Error);
    let output = f
        .command()
        .arg("--session-manager-capabilities")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cli =
        SessionCapabilities::from_value(&serde_json::from_slice(&output.stdout).unwrap()).unwrap();
    assert_eq!(cli, capabilities);
}

#[test]
fn runtime_manifest_rechecks_optional_services_and_current_policy_without_dispatching_actions() {
    let f = Fixture::new();
    let services = system_fixture::SystemServices::on(&f.address);
    let _manager = Running::new(selected_seat_service(&f, false));
    let mut bus = f.connection();
    let first = manifest(&mut bus);
    assert_eq!(
        first.feature(SessionCapability::Logind).available,
        Some(true)
    );
    assert_eq!(
        first.feature(SessionCapability::ScreenLock).available,
        Some(true)
    );
    assert_eq!(
        first.feature(SessionCapability::UserSwitch).available,
        Some(true)
    );
    assert_eq!(
        first.feature(SessionCapability::OfflineUpdates).available,
        Some(true)
    );
    {
        let mut state = services.state.lock().unwrap();
        state.capability = "no".into();
        state.can_switch = false;
    }
    let next = manifest(&mut bus);
    assert_eq!(
        next.feature(SessionCapability::Logind).available,
        Some(false)
    );
    assert_eq!(
        next.feature(SessionCapability::UserSwitch).available,
        Some(false)
    );
    std::fs::write(
        f.directory.join("policy/xfce4-session.kioskrc"),
        "Shutdown=NONE\n",
    )
    .unwrap();
    let next = manifest(&mut bus);
    assert_eq!(
        next.feature(SessionCapability::Logind).available,
        Some(false)
    );
    let calls = services.state.lock().unwrap().calls.clone();
    assert!(
        calls.iter().all(|c| !matches!(
            c.as_str(),
            "PowerOff"
                | "Reboot"
                | "Suspend"
                | "Hibernate"
                | "HybridSleep"
                | "Lock"
                | "SwitchToGreeter"
                | "Trigger"
        )),
        "{calls:?}"
    );
}

#[test]
fn managed_manager_alias_holds_its_lease_and_capability_queries_do_not_take_it() {
    use hexface::desktop_installation::DesktopComponentInstallation;
    let f = Fixture::new();
    let prefix = f.directory.join("installed");
    let config = f.directory.join("installed-config");
    let data = f.directory.join("installed-data");
    let prefs = config.join("scales.json");
    let managed = ManagedSessionInstallation::new(
        DesktopComponentInstallation::new(&prefix, &config, &data, &prefs).unwrap(),
    );
    managed
        .install(std::path::Path::new(PROGRAM), None)
        .unwrap();
    // When the separate U06 service binaries have been built, exercise
    // the real opt-in prefix and verify the manager owns their lifetime.
    let power_bin = std::path::Path::new(PROGRAM).with_file_name("hex-power-manager");
    let power_pair = power_bin.is_file() && power_bin.with_file_name("hex-screensaver").is_file();
    if power_pair {
        assert!(
            Command::new(power_bin)
                .arg("--stage")
                .arg(&prefix)
                .status()
                .unwrap()
                .success()
        );
    }
    let alias = prefix.join("bin/hexface-session-manager");
    let mut c = Command::new(&alias);
    c.env_clear();
    for (k, v) in f.command().get_envs() {
        if let Some(v) = v {
            c.env(k, v);
        }
    }
    let mut child = Process(
        c.args(["--duration", "3"])
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(f.directory.join("managed-alias.log")).unwrap())
            .spawn()
            .unwrap(),
    );
    let end = Instant::now() + WAIT;
    let mut bus = f.connection();
    loop {
        if bus.get_name_owner(SERVICE).is_ok() {
            break;
        }
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "{}",
            std::fs::read_to_string(f.directory.join("managed-alias.log")).unwrap()
        );
        assert!(Instant::now() < end);
        std::thread::sleep(STEP);
    }
    assert!(managed.select_backend(SessionBackend::Native).is_err());
    assert!(managed.uninstall().is_err());
    let roles = [
        "org.xfce.ScreenSaver",
        "org.xfce.PowerManager",
        "org.freedesktop.PowerManagement",
    ];
    if power_pair {
        while roles.iter().any(|role| bus.get_name_owner(role).is_err()) {
            assert!(
                Instant::now() < end,
                "{}",
                std::fs::read_to_string(f.directory.join("managed-alias.log")).unwrap()
            );
            std::thread::sleep(STEP);
        }
    }
    let before = manifest(&mut bus);
    assert!(before.runtime);
    let mut query = Command::new(alias);
    query.env_clear();
    for (k, v) in f.command().get_envs() {
        if let Some(v) = v {
            query.env(k, v);
        }
    }
    let result = query
        .arg("--session-manager-capabilities")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        SessionCapabilities::from_value(&serde_json::from_slice(&result.stdout).unwrap())
            .unwrap()
            .runtime
    );
    assert!(child.0.wait().unwrap().success());
    if power_pair {
        assert!(roles.iter().all(|role| bus.get_name_owner(role).is_err()));
    }
    managed.select_backend(SessionBackend::Retained).unwrap();
    managed.uninstall().unwrap();
}
