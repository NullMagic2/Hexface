//! Module: hexface.tests.support.media_fixture
//! Purpose: Model a private UDisks2 authority without mounting any filesystem.
//! Created: 2026-12-10
//! Architecture: Typed nested ObjectManager replies and controlled operation outcomes use
//! an explicit private bus; returned roots are ordinary disposable test directories.
use hexface::{
    desktop_bus::{BusMessage, BusMessageKind as K, BusValue as B, DesktopBusConnection},
    hex_desktop::devices as d,
};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
pub const BLOCK_PATH: &str = "/org/freedesktop/UDisks2/block_devices/fixture";
pub const DRIVE_PATH: &str = "/org/freedesktop/UDisks2/drives/fixture";
fn s(v: &str) -> B {
    B::String(v.into())
}
fn dict(sig: &str, entries: Vec<(B, B)>) -> B {
    B::Array {
        element_signature: sig.into(),
        values: entries
            .into_iter()
            .map(|(k, v)| B::DictEntry(Box::new(k), Box::new(v)))
            .collect(),
    }
}
fn props(v: Vec<(&str, B)>) -> B {
    dict(
        "{sv}",
        v.into_iter()
            .map(|(k, v)| (s(k), B::Variant(Box::new(v))))
            .collect(),
    )
}
#[derive(Clone)]
pub struct State {
    pub present: bool,
    pub mounted: bool,
    pub removable: bool,
    pub ejectable: bool,
    pub uuid: String,
    pub epoch: u64,
    pub label: String,
    pub ignored: bool,
    pub readonly: bool,
    pub sibling: bool,
}
impl Default for State {
    fn default() -> Self {
        Self {
            present: true,
            mounted: false,
            removable: true,
            ejectable: true,
            uuid: "fixture-uuid".into(),
            epoch: 1,
            label: "Fixture Media".into(),
            ignored: false,
            readonly: false,
            sibling: false,
        }
    }
}
pub fn objects(state: &State, root: &std::path::Path) -> Vec<B> {
    let mut objects = vec![];
    if state.present {
        let bytes = |p: &std::path::Path| {
            let mut bytes = p.to_str().unwrap().as_bytes().to_vec();
            bytes.push(0);
            B::ByteArray(bytes)
        };
        let mounts = B::Array {
            element_signature: "ay".into(),
            values: if state.mounted {
                vec![bytes(root)]
            } else {
                vec![]
            },
        };
        let block = props(vec![
            ("Device", B::ByteArray(b"/dev/fixture\0".to_vec())),
            ("DeviceNumber", B::U64(2049)),
            ("IdUsage", s("filesystem")),
            ("IdUUID", s(&state.uuid)),
            ("IdLabel", s(&state.label)),
            ("Drive", B::ObjectPath(DRIVE_PATH.into())),
            ("HintIgnore", B::Bool(state.ignored)),
            ("ReadOnly", B::Bool(state.readonly)),
        ]);
        objects.push((
            B::ObjectPath(BLOCK_PATH.into()),
            dict(
                "{sa{sv}}",
                vec![
                    (s(d::BLOCK), block),
                    (s(d::FS), props(vec![("MountPoints", mounts)])),
                ],
            ),
        ));
        objects.push((
            B::ObjectPath(DRIVE_PATH.into()),
            dict(
                "{sa{sv}}",
                vec![(
                    s(d::DRIVE),
                    props(vec![
                        ("Removable", B::Bool(state.removable)),
                        ("MediaRemovable", B::Bool(state.removable)),
                        ("Ejectable", B::Bool(state.ejectable)),
                        ("MediaAvailable", B::Bool(true)),
                        ("Serial", s("fixture-serial")),
                        ("TimeMediaDetected", B::U64(state.epoch)),
                    ]),
                )],
            ),
        ));
        if state.sibling {
            objects.push((
                B::ObjectPath(format!("{BLOCK_PATH}2")),
                dict(
                    "{sa{sv}}",
                    vec![
                        (
                            s(d::BLOCK),
                            props(vec![
                                ("Device", B::ByteArray(b"/dev/fixture2\0".to_vec())),
                                ("IdUsage", s("filesystem")),
                                ("IdUUID", s("sibling")),
                                ("Drive", B::ObjectPath(DRIVE_PATH.into())),
                            ]),
                        ),
                        (
                            s(d::FS),
                            props(vec![(
                                "MountPoints",
                                B::Array {
                                    element_signature: "ay".into(),
                                    values: vec![bytes(root)],
                                },
                            )]),
                        ),
                    ],
                ),
            ));
        }
    }
    vec![dict("{oa{sa{sv}}}", objects)]
}
pub struct Service {
    pub owner: String,
    pub state: Arc<Mutex<State>>,
    pub mode: Arc<AtomicUsize>,
    pub release: Arc<AtomicBool>,
    calls: Arc<Mutex<Vec<BusMessage>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Service {
    pub fn start(address: &str, root: PathBuf) -> Self {
        std::fs::create_dir_all(&root).unwrap();
        let mut bus = DesktopBusConnection::connect_address(address).unwrap();
        assert_eq!(bus.request_name(d::SERVICE, 4).unwrap(), 1);
        let owner = bus.unique_name().into();
        let state = Arc::new(Mutex::new(State::default()));
        let mode = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(Mutex::new(vec![]));
        let stop = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let (data, behavior, recorded, ending, unblock) = (
            state.clone(),
            mode.clone(),
            calls.clone(),
            stop.clone(),
            release.clone(),
        );
        let thread = std::thread::spawn(move || {
            while !ending.load(Ordering::SeqCst) {
                let Some(m) = bus.receive(Duration::from_millis(10)).unwrap() else {
                    continue;
                };
                if m.kind != K::MethodCall {
                    continue;
                }
                assert_eq!(m.destination.as_deref(), Some(bus.unique_name()));
                if m.member.as_deref() == Some("GetManagedObjects") {
                    bus.reply(&m, objects(&data.lock().unwrap(), &root))
                        .unwrap();
                    continue;
                }
                let method = m.member.as_deref().unwrap();
                assert!(matches!(method, "Mount" | "Unmount" | "Eject"));
                assert_eq!(
                    m.path.as_deref(),
                    Some(if method == "Eject" {
                        DRIVE_PATH
                    } else {
                        BLOCK_PATH
                    })
                );
                assert_eq!(
                    m.body,
                    vec![B::Array {
                        element_signature: "{sv}".into(),
                        values: vec![]
                    }]
                );
                let mode = behavior.load(Ordering::SeqCst);
                recorded.lock().unwrap().push(m.clone());
                match mode {
                    1 => {
                        bus.reply_error(&m, "org.freedesktop.UDisks2.Error.NotAuthorized", vec![])
                            .unwrap();
                        continue;
                    }
                    2 => {
                        bus.reply_error(&m, "org.freedesktop.UDisks2.Error.DeviceBusy", vec![])
                            .unwrap();
                        continue;
                    }
                    4 => {
                        bus.reply(&m, vec![B::Bool(true)]).unwrap();
                        continue;
                    }
                    5 => {
                        bus.call_timeout(
                            "org.freedesktop.DBus",
                            "/org/freedesktop/DBus",
                            "org.freedesktop.DBus",
                            "ReleaseName",
                            vec![s(d::SERVICE)],
                            Duration::from_secs(1),
                        )
                        .unwrap();
                    }
                    7 => {
                        let end = Instant::now() + Duration::from_secs(5);
                        while !unblock.load(Ordering::SeqCst)
                            && !ending.load(Ordering::SeqCst)
                            && Instant::now() < end
                        {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    }
                    _ => (),
                }
                let mut st = data.lock().unwrap();
                match method {
                    "Mount" => {
                        st.mounted = true;
                        if mode == 6 {
                            st.present = false;
                        }
                        if mode == 9 {
                            st.epoch += 1;
                        }
                    }
                    "Unmount" => {
                        if mode != 10 {
                            st.mounted = false;
                        }
                    }
                    _ => {
                        st.present = false;
                        st.mounted = false;
                    }
                }
                let body = if method == "Mount" {
                    vec![B::String(
                        if mode == 8 {
                            root.parent().unwrap().join("wrong-root")
                        } else {
                            root.clone()
                        }
                        .to_str()
                        .unwrap()
                        .into(),
                    )]
                } else {
                    vec![]
                };
                bus.reply(&m, body).unwrap();
            }
        });
        Self {
            owner,
            state,
            mode,
            release,
            calls,
            stop,
            thread: Some(thread),
        }
    }
    pub fn calls(&self) -> Vec<BusMessage> {
        self.calls.lock().unwrap().clone()
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.release.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}
