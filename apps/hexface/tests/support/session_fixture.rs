//! Module: hexface.tests.session_fixture
//! Purpose: Own private D-Bus and independent mock session/lock services.
//! Created: 2026-12-07
//! Architecture: Fixtures never connect to host services; method logs observe exact typed calls.

use hexface::desktop_bus::{BusMessageKind, BusValue, DesktopBusConnection};
use hexface::session_actions::{SERVICE, SessionAction};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
#[derive(Default)]
pub struct State {
    pub inhibited: u32,
    pub deny: Vec<String>,
    pub malformed: bool,
    pub fail: bool,
    pub calls: Vec<(String, Vec<BusValue>)>,
}
pub struct SessionFixture {
    pub state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl SessionFixture {
    pub fn new(address: &str) -> Self {
        Self::named(address, SERVICE)
    }
    pub fn named(address: &str, service: &str) -> Self {
        let mut bus = DesktopBusConnection::connect_address(address).unwrap();
        assert_eq!(bus.request_name(service, 4).unwrap(), 1);
        assert_eq!(
            bus.request_name("org.freedesktop.ScreenSaver", 4).unwrap(),
            1
        );
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                let Some(message) = bus.receive(Duration::from_millis(20)).unwrap() else {
                    continue;
                };
                if message.kind != BusMessageKind::MethodCall {
                    continue;
                }
                let member = message.member.as_deref().unwrap();
                let mut state = shared.lock().unwrap();
                if member == "IsInhibited" {
                    let [BusValue::U32(flags)] = message.body.as_slice() else {
                        panic!("inhibitor signature")
                    };
                    bus.reply(&message, vec![BusValue::Bool(state.inhibited & flags != 0)])
                        .unwrap();
                } else if member.starts_with("Can") {
                    if state.deny.iter().any(|m| m == member) {
                        bus.reply_error(
                            &message,
                            "org.freedesktop.DBus.Error.AccessDenied",
                            vec![],
                        )
                        .unwrap();
                    } else {
                        bus.reply(
                            &message,
                            vec![if state.malformed {
                                BusValue::String("yes".into())
                            } else {
                                BusValue::Bool(true)
                            }],
                        )
                        .unwrap();
                    }
                } else if SessionAction::ALL.iter().any(|a| a.method() == member) {
                    state.calls.push((member.into(), message.body.clone()));
                    if state.fail {
                        bus.reply_error(&message, "org.xfce.Session.Error.Failed", vec![])
                            .unwrap();
                    } else {
                        bus.reply(&message, vec![]).unwrap();
                    }
                } else {
                    bus.reply_error(&message, "org.freedesktop.DBus.Error.UnknownMethod", vec![])
                        .unwrap();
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
impl Drop for SessionFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}
