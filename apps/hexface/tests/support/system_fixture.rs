//! Module: hexface.tests.system_fixture
//! Purpose: Own fake logind/locker authorities and an optional private D-Bus daemon.
//! Created: 2026-12-09
//! Architecture: Only private addresses are accepted from fixture callers; no host power service runs.
use hexface::desktop_bus::{BusMessageKind, BusValue as B, DesktopBusConnection};
use hexface::session_manager::{
    DISPLAY_MANAGER_SEAT, DISPLAY_MANAGER_SERVICE, LOCK_PATH, LOCK_SERVICE, LOGIND_INTERFACE,
    LOGIND_PATH, LOGIND_SERVICE, PACKAGEKIT_OFFLINE, PACKAGEKIT_PATH, PACKAGEKIT_SERVICE,
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;
const WAIT: Duration = Duration::from_secs(3);
const STEP: Duration = Duration::from_millis(5);
#[derive(Clone)]
pub struct SystemState {
    pub capability: String,
    pub deny_action: bool,
    pub malformed_capability: bool,
    pub malformed_action: bool,
    pub lock_error: bool,
    pub lock_active: bool,
    pub replace_on_capability: bool,
    pub replace_on_lock: bool,
    pub auto_resume: bool,
    pub calls: Vec<String>,
    pub can_switch: bool,
    pub switch_error: bool,
    pub replace_on_switch: bool,
    pub prepared: bool,
    pub update_error: bool,
    pub malformed_update: bool,
    pub replace_on_update: bool,
    pub trigger_error: bool,
    pub trigger_actions: Vec<String>,
}
impl Default for SystemState {
    fn default() -> Self {
        Self {
            capability: "yes".into(),
            deny_action: false,
            malformed_capability: false,
            malformed_action: false,
            lock_error: false,
            lock_active: true,
            replace_on_capability: false,
            replace_on_lock: false,
            auto_resume: false,
            calls: Vec::new(),
            can_switch: true,
            switch_error: false,
            replace_on_switch: false,
            prepared: false,
            update_error: false,
            malformed_update: false,
            replace_on_update: false,
            trigger_error: false,
            trigger_actions: Vec::new(),
        }
    }
}
enum Control {
    Signal(Vec<bool>, mpsc::Sender<()>),
    Release(String, mpsc::Sender<()>),
}
pub struct SystemServices {
    pub state: Arc<Mutex<SystemState>>,
    tx: mpsc::Sender<Control>,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}
fn release(bus: &mut DesktopBusConnection, name: &str) {
    bus.call_timeout(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "ReleaseName",
        vec![B::String(name.into())],
        WAIT,
    )
    .unwrap();
}
impl SystemServices {
    pub fn on(address: &str) -> Self {
        let mut bus = DesktopBusConnection::connect_address(address).unwrap();
        bus.request_name(LOGIND_SERVICE, 4).unwrap();
        bus.request_name(LOCK_SERVICE, 4).unwrap();
        bus.request_name(DISPLAY_MANAGER_SERVICE, 4).unwrap();
        bus.request_name(PACKAGEKIT_SERVICE, 4).unwrap();
        let address = address.to_owned();
        let state = Arc::new(Mutex::new(SystemState::default()));
        let shared = state.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (tx, rx) = mpsc::channel();
        let join = std::thread::spawn(move || {
            let mut replacement = None;
            while !stopping.load(Ordering::Relaxed) {
                while let Ok(control) = rx.try_recv() {
                    match control {
                        Control::Signal(values, reply) => {
                            for value in values {
                                bus.signal(
                                    LOGIND_PATH,
                                    LOGIND_INTERFACE,
                                    "PrepareForSleep",
                                    vec![B::Bool(value)],
                                )
                                .unwrap();
                            }
                            let _ = reply.send(());
                        }
                        Control::Release(name, reply) => {
                            release(&mut bus, &name);
                            replacement = None;
                            let _ = reply.send(());
                        }
                    }
                }
                let Some(request) = bus.receive(STEP).unwrap() else {
                    continue;
                };
                if request.kind != BusMessageKind::MethodCall {
                    continue;
                }
                let member = request.member.as_deref().unwrap_or("");
                let mut state = shared.lock().unwrap();
                state.calls.push(member.into());
                let snapshot = state.clone();
                drop(state);
                if request.interface.as_deref() == Some("org.freedesktop.DBus.Properties")
                    && member == "Get"
                {
                    let [B::String(interface), B::String(property)] = request.body.as_slice()
                    else {
                        panic!("property signature");
                    };
                    let package = interface == PACKAGEKIT_OFFLINE;
                    if package {
                        assert_eq!(request.path.as_deref(), Some(PACKAGEKIT_PATH));
                        assert_eq!(property, "UpdatePrepared");
                        shared.lock().unwrap().calls.push("UpdatePrepared".into());
                    } else {
                        assert_eq!(interface, DISPLAY_MANAGER_SEAT);
                        assert_eq!(property, "CanSwitch");
                    }
                    if package && snapshot.update_error {
                        bus.reply_error(
                            &request,
                            "org.freedesktop.DBus.Error.AccessDenied",
                            vec![],
                        )
                        .unwrap();
                        continue;
                    }
                    if package && snapshot.replace_on_update
                        || !package && snapshot.replace_on_switch
                    {
                        let name = if package {
                            PACKAGEKIT_SERVICE
                        } else {
                            DISPLAY_MANAGER_SERVICE
                        };
                        release(&mut bus, name);
                        let mut next = DesktopBusConnection::connect_address(&address).unwrap();
                        next.request_name(name, 4).unwrap();
                        replacement = Some(next);
                        if package {
                            shared.lock().unwrap().replace_on_update = false;
                        } else {
                            shared.lock().unwrap().replace_on_switch = false;
                        }
                    }
                    bus.reply(
                        &request,
                        if snapshot.malformed_update && package {
                            vec![B::Bool(true)]
                        } else {
                            vec![B::Variant(Box::new(B::Bool(if package {
                                snapshot.prepared
                            } else {
                                snapshot.can_switch
                            })))]
                        },
                    )
                    .unwrap();
                } else if request.interface.as_deref() == Some(PACKAGEKIT_OFFLINE)
                    && member == "Trigger"
                {
                    let [B::String(action)] = request.body.as_slice() else {
                        panic!("trigger signature");
                    };
                    shared.lock().unwrap().trigger_actions.push(action.clone());
                    if snapshot.trigger_error {
                        bus.reply_error(
                            &request,
                            "org.freedesktop.DBus.Error.AccessDenied",
                            vec![],
                        )
                        .unwrap();
                    } else {
                        bus.reply(&request, vec![]).unwrap();
                    }
                } else if request.interface.as_deref() == Some(DISPLAY_MANAGER_SEAT)
                    && member == "SwitchToGreeter"
                {
                    assert!(request.body.is_empty());
                    if snapshot.switch_error {
                        bus.reply_error(
                            &request,
                            "org.freedesktop.DisplayManager.Error.Failed",
                            vec![],
                        )
                        .unwrap();
                    } else {
                        bus.reply(&request, vec![]).unwrap();
                    }
                } else if request.path.as_deref() == Some(LOGIND_PATH) && member.starts_with("Can")
                {
                    if snapshot.replace_on_capability {
                        release(&mut bus, LOGIND_SERVICE);
                        let mut next = DesktopBusConnection::connect_address(&address).unwrap();
                        next.request_name(LOGIND_SERVICE, 4).unwrap();
                        replacement = Some(next);
                        shared.lock().unwrap().replace_on_capability = false;
                    }
                    bus.reply(
                        &request,
                        if snapshot.malformed_capability {
                            vec![B::Bool(true)]
                        } else {
                            vec![B::String(snapshot.capability)]
                        },
                    )
                    .unwrap();
                } else if request.path.as_deref() == Some(LOGIND_PATH)
                    && ["PowerOff", "Reboot", "Suspend", "Hibernate", "HybridSleep"]
                        .contains(&member)
                {
                    assert_eq!(request.body, vec![B::Bool(true)]);
                    if snapshot.deny_action {
                        bus.reply_error(
                            &request,
                            "org.freedesktop.DBus.Error.AccessDenied",
                            vec![],
                        )
                        .unwrap();
                    } else {
                        bus.reply(
                            &request,
                            if snapshot.malformed_action {
                                vec![B::Bool(true)]
                            } else {
                                vec![]
                            },
                        )
                        .unwrap();
                        if snapshot.auto_resume
                            && ["Suspend", "Hibernate", "HybridSleep"].contains(&member)
                        {
                            for value in [true, false] {
                                bus.signal(
                                    LOGIND_PATH,
                                    LOGIND_INTERFACE,
                                    "PrepareForSleep",
                                    vec![B::Bool(value)],
                                )
                                .unwrap();
                            }
                        }
                    }
                } else if request.path.as_deref() == Some(LOCK_PATH) && member == "Lock" {
                    if snapshot.replace_on_lock {
                        release(&mut bus, LOCK_SERVICE);
                        let mut next = DesktopBusConnection::connect_address(&address).unwrap();
                        next.request_name(LOCK_SERVICE, 4).unwrap();
                        replacement = Some(next);
                        shared.lock().unwrap().replace_on_lock = false;
                    }
                    if snapshot.lock_error {
                        bus.reply_error(
                            &request,
                            "org.freedesktop.ScreenSaver.Error.LockFailed",
                            vec![],
                        )
                        .unwrap();
                    } else {
                        bus.reply(&request, vec![]).unwrap();
                    }
                } else if request.path.as_deref() == Some(LOCK_PATH) && member == "GetActive" {
                    bus.reply(&request, vec![B::Bool(snapshot.lock_active)])
                        .unwrap();
                } else {
                    bus.reply_error(&request, "org.freedesktop.DBus.Error.UnknownMethod", vec![])
                        .unwrap();
                }
            }
            drop(replacement);
        });
        Self {
            state,
            tx,
            stop,
            join: Some(join),
        }
    }
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            join.join().unwrap();
        }
    }
    pub fn signals(&self, values: Vec<bool>) {
        let (tx, rx) = mpsc::channel();
        self.tx.send(Control::Signal(values, tx)).unwrap();
        rx.recv_timeout(WAIT).unwrap();
    }
    pub fn drop_service(&self, name: &str) {
        let (tx, rx) = mpsc::channel();
        self.tx.send(Control::Release(name.into(), tx)).unwrap();
        rx.recv_timeout(WAIT).unwrap();
    }

    pub fn drop_logind(&self) {
        self.drop_service(LOGIND_SERVICE);
    }
}
impl Drop for SystemServices {
    fn drop(&mut self) {
        self.stop();
    }
}
