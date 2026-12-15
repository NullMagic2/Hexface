//! Module: hex_toolkit.tests.verify_panel_control
//! Purpose: Verify native panel D-Bus signatures, UI acknowledgement and persistent items.
//! Created: 2026-12-06
//! Architecture: Private buses and temporary XDG roots host independent Rust clients; a private
//! dummy Xorg hosts the real component executable for launcher/dialog/restart behavior. Host session
//! buses, settings, display servers and user applications are never used.

#[path = "verify_gdk/fakes.rs"]
mod fakes;

use hex_toolkit::desktop_bus::{BusMessageKind, BusValue, DesktopBusConnection};
use hex_toolkit::desktop_panel::{
    PANEL_PATH, PANEL_SERVICE, PanelError, PanelItems, PanelRequest, PanelResponse, PanelService,
};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const DESKTOP: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
const TIMEOUT: Duration = Duration::from_secs(10);
const NATIVE_STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
const STEP: Duration = Duration::from_millis(20);
static NEXT_DIRECTORY: AtomicUsize = AtomicUsize::new(0);

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct PrivateBus {
    directory: PathBuf,
    address: String,
    process: Process,
}
impl PrivateBus {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!(
            "hexface-panel-{}-{}",
            std::process::id(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        for name in ["config", "data", "cache", "runtime", "empty"] {
            std::fs::create_dir(directory.join(name)).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                directory.join("runtime"),
                std::fs::Permissions::from_mode(0o700),
            )
            .unwrap();
        }
        let config = directory.join("bus.conf");
        std::fs::write(&config, format!(r#"<busconfig><type>session</type><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth><apparmor mode="disabled"/><policy context="default"><allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/></policy></busconfig>"#, directory.display())).unwrap();
        let mut child = Command::new("dbus-daemon")
            .args(["--nofork", "--print-address=1"])
            .arg(format!("--config-file={}", config.display()))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        assert!(!address.trim().is_empty());
        Self {
            directory,
            address: address.trim().into(),
            process: Process(child),
        }
    }
    fn connection(&self) -> DesktopBusConnection {
        DesktopBusConnection::connect_address(&self.address).unwrap()
    }
}
impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.process.0.kill();
        let _ = self.process.0.wait();
        if std::thread::panicking() {
            if let Ok(log) = std::fs::read_to_string(self.directory.join("host.log")) {
                eprintln!("native host log: {log}");
            }
            if let Ok(log) = std::fs::read_to_string(self.directory.join("wm.log")) {
                eprintln!("native WM log: {log}");
            }
        }
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn invoke(
    connection: &mut DesktopBusConnection,
    member: &str,
    body: Vec<BusValue>,
) -> hex_toolkit::desktop_bus::BusMessage {
    connection
        .call(PANEL_SERVICE, PANEL_PATH, PANEL_SERVICE, member, body)
        .unwrap()
}

#[test]
fn independent_clients_observe_exact_signatures_errors_exclusion_and_restart_intent() {
    let bus = PrivateBus::new();
    let service = PanelService::connect(bus.connection()).unwrap();
    assert!(PanelService::connect(bus.connection()).is_err());
    let mut client = bus.connection();
    let introspection = client
        .call(
            PANEL_SERVICE,
            PANEL_PATH,
            "org.freedesktop.DBus.Introspectable",
            "Introspect",
            vec![],
        )
        .unwrap();
    let [BusValue::String(xml)] = introspection.body.as_slice() else {
        panic!("introspection XML");
    };
    for name in [
        "DisplayPreferencesDialog",
        "DisplayItemsDialog",
        "Save",
        "AddNewItem",
        "PluginEvent",
        "Terminate",
    ] {
        assert!(xml.contains(&format!("name=\"{name}\"")));
    }
    for method in [
        "DisplayPreferencesDialog",
        "DisplayItemsDialog",
        "Save",
        "AddNewItem",
        "PluginEvent",
        "Terminate",
    ] {
        let rejected = invoke(
            &mut client,
            method,
            vec![BusValue::String("wrong signature".into())],
        );
        assert_eq!(
            rejected.error_name.as_deref(),
            Some("org.freedesktop.DBus.Error.InvalidArgs"),
            "{method}"
        );
    }
    assert!(service.try_next().unwrap().is_none());
    assert_eq!(
        invoke(&mut client, "Terminate", vec![BusValue::U32(1)])
            .error_name
            .as_deref(),
        Some("org.freedesktop.DBus.Error.InvalidArgs")
    );
    assert_eq!(
        invoke(&mut client, "NoSuchMethod", vec![])
            .error_name
            .as_deref(),
        Some("org.freedesktop.DBus.Error.UnknownMethod")
    );
    assert_eq!(
        client
            .call(PANEL_SERVICE, "/wrong", PANEL_SERVICE, "Save", vec![])
            .unwrap()
            .error_name
            .as_deref(),
        Some("org.freedesktop.DBus.Error.UnknownObject")
    );
    let cases = [
        (
            "DisplayPreferencesDialog",
            vec![BusValue::U32(0), BusValue::U32(0)],
            PanelRequest::DisplayPreferences {
                active: 0,
                socket_id: 0,
            },
            PanelResponse::Done,
        ),
        (
            "DisplayItemsDialog",
            vec![BusValue::U32(0)],
            PanelRequest::DisplayItems { active: 0 },
            PanelResponse::Done,
        ),
        ("Save", vec![], PanelRequest::Save, PanelResponse::Done),
        (
            "AddNewItem",
            vec![
                BusValue::String("launcher".into()),
                BusValue::Array {
                    element_signature: "s".into(),
                    values: vec![BusValue::String("fixture.desktop".into())],
                },
            ],
            PanelRequest::AddNewItem {
                plugin: "launcher".into(),
                arguments: vec!["fixture.desktop".into()],
            },
            PanelResponse::Done,
        ),
        (
            "PluginEvent",
            vec![
                BusValue::String("missing".into()),
                BusValue::String("popup".into()),
                BusValue::Variant(Box::new(BusValue::Bool(false))),
            ],
            PanelRequest::PluginEvent {
                plugin: "missing".into(),
                name: "popup".into(),
                value: BusValue::Bool(false),
            },
            PanelResponse::EventHandled(false),
        ),
        (
            "Terminate",
            vec![BusValue::Bool(true)],
            PanelRequest::Terminate { restart: true },
            PanelResponse::Done,
        ),
    ];
    for (member, body, expected, response) in cases {
        let address = bus.address.clone();
        let caller = std::thread::spawn(move || {
            invoke(
                &mut DesktopBusConnection::connect_address(&address).unwrap(),
                member,
                body,
            )
        });
        let deadline = Instant::now() + TIMEOUT;
        let call = loop {
            if let Some(call) = service.try_next().unwrap() {
                break call;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(STEP);
        };
        assert!(call.is_active());
        assert_eq!(call.request, expected);
        call.complete(Ok(response));
        let reply = caller.join().unwrap();
        assert_eq!(reply.kind, BusMessageKind::MethodReturn);
        if member == "PluginEvent" {
            assert_eq!(reply.body, vec![BusValue::Bool(false)]);
        } else {
            assert!(reply.body.is_empty());
        }
    }
    let address = bus.address.clone();
    let caller = std::thread::spawn(move || {
        invoke(
            &mut DesktopBusConnection::connect_address(&address).unwrap(),
            "DisplayPreferencesDialog",
            vec![BusValue::U32(0), BusValue::U32(3)],
        )
    });
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(call) = service.try_next().unwrap() {
            call.complete(Err(PanelError::unsupported("embedding unavailable")));
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(STEP);
    }
    assert_eq!(
        caller.join().unwrap().error_name.as_deref(),
        Some("org.freedesktop.DBus.Error.NotSupported")
    );
    drop(service);
    assert!(PanelService::connect(bus.connection()).is_ok());
}

#[test]
fn panel_item_record_budget_rejects_unloadable_updates_without_replacing_preferences() {
    let bus = PrivateBus::new();
    let path = bus.directory.join("items.json");
    let initial = PanelItems {
        launchers: vec!["fixture.desktop".into()],
        ..PanelItems::default()
    };
    initial.save(&path).unwrap();
    let original = std::fs::read(&path).unwrap();
    let oversized = PanelItems {
        launchers: vec![
            format!("{}.desktop", "a".repeat(3000));
            hex_toolkit::desktop_panel::MAX_PANEL_LAUNCHERS
        ],
        ..PanelItems::default()
    };
    assert!(oversized.validate().is_ok());
    assert!(oversized.save(&path).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(PanelItems::load(&path).unwrap(), initial);
    assert!(
        PanelItems {
            launchers: vec!["/tmp/not-an-id.desktop".into()],
            ..PanelItems::default()
        }
        .save(&path)
        .is_err()
    );
    assert_eq!(std::fs::read(&path).unwrap(), original);
}

#[test]
fn version_one_migrates_to_isolated_stable_panels_and_rejects_invalid_records() {
    let bus = PrivateBus::new();
    let path = bus.directory.join("panels.json");
    std::fs::write(&path, r#"{"version":1,"launchers":["fixture.desktop"]}"#).unwrap();
    let mut items = PanelItems::load(&path).unwrap();
    assert!(
        items
            .bind_panels(&["DP-1".into(), "HDMI-1".into()])
            .unwrap()
    );
    let first_id = items.for_panel("DP-1").unwrap().id;
    let second_id = items.for_panel("HDMI-1").unwrap().id;
    assert_ne!(first_id, second_id);
    items.panel_mut("DP-1").unwrap().height = Some(64);
    items
        .panel_mut("DP-1")
        .unwrap()
        .launchers
        .push("second.desktop".into());
    items.selected_panel = Some("HDMI-1".into());
    items.save(&path).unwrap();
    let mut loaded = PanelItems::load(&path).unwrap();
    assert_eq!(loaded, items);
    loaded.bind_panels(&["HDMI-1".into()]).unwrap();
    loaded
        .bind_panels(&["HDMI-1".into(), "DP-1".into(), "DP-2".into()])
        .unwrap();
    assert_eq!(loaded.for_panel("DP-1").unwrap().id, first_id);
    assert_eq!(loaded.for_panel("HDMI-1").unwrap().id, second_id);
    assert_eq!(loaded.for_panel("DP-1").unwrap().height, Some(64));
    assert_eq!(loaded.for_panel("HDMI-1").unwrap().height, None);
    assert_eq!(
        loaded.for_panel("HDMI-1").unwrap().launchers,
        vec!["fixture.desktop"]
    );
    assert_eq!(loaded.output_for_id(first_id), Some("DP-1"));
    assert_eq!(loaded.selected_panel.as_deref(), Some("HDMI-1"));
    loaded.save(&path).unwrap();
    let valid = std::fs::read(&path).unwrap();
    loaded.panel_mut("DP-2").unwrap().id = first_id;
    assert!(
        loaded.save(&path).is_err(),
        "duplicate stable IDs must fail"
    );
    assert_eq!(std::fs::read(&path).unwrap(), valid);
    for json in [
        r#"{"version":2,"launchers":[],"panels":{},"selected_panel":"absent","imports":{}}"#,
        r#"{"version":2,"launchers":[],"panels":{"DP-1":{"id":0,"height":129,"launchers":[]}},"selected_panel":null,"imports":{}}"#,
        r#"{"version":2,"launchers":[],"panels":{"DP-1":{"id":0,"height":null,"launchers":["../bad.desktop"]}},"selected_panel":null,"imports":{}}"#,
        r#"{"version":99,"launchers":[]}"#,
    ] {
        std::fs::write(&path, json).unwrap();
        assert!(PanelItems::load(&path).is_err(), "{json}");
    }
}

fn add_items(
    client: &mut DesktopBusConnection,
    values: &[String],
) -> hex_toolkit::desktop_bus::BusMessage {
    invoke(
        client,
        "AddNewItem",
        vec![
            BusValue::String("launcher".into()),
            BusValue::Array {
                element_signature: "s".into(),
                values: values.iter().cloned().map(BusValue::String).collect(),
            },
        ],
    )
}

fn desktop_operation(
    connection: &mut hex_toolkit::x11::X11Connection,
    operation: hex_toolkit::x11::X11DesktopOperation,
) -> hex_toolkit::x11::X11DesktopResult {
    connection.desktop_operation(operation).unwrap()
}

fn spawn_native_host(
    bus: &PrivateBus,
    display: &str,
    config: &std::path::Path,
    status: &std::path::Path,
    role: &str,
) -> Process {
    let log = std::fs::File::create(bus.directory.join("host.log")).unwrap();
    Process(
        Command::new(DESKTOP)
            .arg(format!("--{role}"))
            .arg("--config")
            .arg(&config)
            .arg("--display")
            .arg(&display)
            .arg("--status-file")
            .arg(&status)
            .args(["--duration", "60"])
            .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
            .env(
                "DBUS_SYSTEM_BUS_ADDRESS",
                "unix:path=/nonexistent-hexface-panel-system-bus",
            )
            .env("XDG_CONFIG_HOME", bus.directory.join("config"))
            .env("XDG_CONFIG_DIRS", bus.directory.join("empty"))
            .env("XDG_DATA_HOME", bus.directory.join("data"))
            .env("XDG_DATA_DIRS", bus.directory.join("empty"))
            .env("XDG_CACHE_HOME", bus.directory.join("cache"))
            .env("XDG_RUNTIME_DIR", bus.directory.join("runtime"))
            .env("DISPLAY", &display)
            .env("GDK_BACKEND", "x11")
            .env("XDG_SESSION_TYPE", "x11")
            .env("LP_NUM_THREADS", "2")
            .env("GIO_USE_VFS", "local")
            .env("NO_AT_BRIDGE", "1")
            .env("GTK_MODULES", "")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .env_remove("SESSION_MANAGER")
            .env_remove("XAUTHORITY")
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    )
}

fn await_condition(description: &str, condition: impl FnMut() -> bool) {
    await_condition_with_timeout(description, TIMEOUT, condition);
}

fn await_condition_with_timeout(
    description: &str,
    timeout: Duration,
    mut condition: impl FnMut() -> bool,
) {
    let deadline = Instant::now() + timeout;
    while !condition() {
        assert!(Instant::now() < deadline, "{description}");
        std::thread::sleep(STEP);
    }
}

#[test]
fn real_native_panel_persists_launchers_opens_dialogs_and_restarts_after_reply() {
    let bus = PrivateBus::new();
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &bus.directory.join("xserver"),
    );
    server.tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output", "DUMMY0", "--mode", "640x480", "--pos", "0x0", "--output", "DUMMY1",
            "--mode", "640x480", "--pos", "640x0", "--fb", "1280x480",
        ],
    );
    let display = server.name();
    let applications = bus.directory.join("data/applications");
    std::fs::create_dir_all(&applications).unwrap();
    let launched = bus.directory.join("launched");
    std::fs::write(
        applications.join("fixture.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=Panel Fixture\nExec=/usr/bin/touch {}\n",
            launched.display()
        ),
    )
    .unwrap();
    let source = bus.directory.join("Imported Launcher.desktop");
    let uri_source = bus.directory.join("URI Launcher.desktop");
    let imported_mark = bus.directory.join("import launched");
    for (source, name) in [(&source, "Imported"), (&uri_source, "URI")] {
        std::fs::write(
            source,
            format!(
                "[Desktop Entry]\nType=Application\nName={name}\nExec=/usr/bin/touch \"{}\"\n",
                imported_mark.display()
            ),
        )
        .unwrap();
    }
    let config = bus.directory.join("scales.json");
    let status = bus.directory.join("status.json");
    let mut host = spawn_native_host(&bus, &display, &config, &status, "panel");
    let mut client = bus.connection();
    await_condition("panel service startup", || {
        assert!(
            host.0.try_wait().unwrap().is_none(),
            "{}",
            std::fs::read_to_string(bus.directory.join("host.log")).unwrap()
        );
        status.is_file() && client.get_name_owner(PANEL_SERVICE).is_ok()
    });
    let owner = client.get_name_owner(PANEL_SERVICE).unwrap();
    assert_eq!(
        invoke(
            &mut client,
            "DisplayPreferencesDialog",
            vec![BusValue::U32(0), BusValue::U32(9)]
        )
        .error_name
        .as_deref(),
        Some("org.freedesktop.DBus.Error.InvalidArgs")
    );
    assert_eq!(
        invoke(
            &mut client,
            "DisplayItemsDialog",
            vec![BusValue::U32(u32::MAX)]
        )
        .error_name
        .as_deref(),
        Some("org.freedesktop.DBus.Error.InvalidArgs")
    );
    use hex_toolkit::x11::{
        X11AtomName, X11Connection, X11DesktopOperation, X11DesktopResult, X11Display,
        X11EventMask, X11WindowGeometry,
    };
    let mut socket_owner =
        X11Connection::connect(X11Display::parse(&display).unwrap(), None, TIMEOUT).unwrap();
    let (socket, _) = socket_owner
        .create_window(
            X11WindowGeometry {
                x: 20,
                y: 80,
                width: 440,
                height: 240,
            },
            X11EventMask::DEFAULT,
        )
        .unwrap();
    socket_owner.map_window(socket).unwrap();
    socket_owner.synchronize().unwrap();
    let embedded = invoke(
        &mut client,
        "DisplayPreferencesDialog",
        vec![BusValue::U32(0), BusValue::U32(socket.id())],
    );
    assert_eq!(embedded.kind, BusMessageKind::MethodReturn, "{embedded:?}");
    let socket_peer = socket_owner.peer_window(socket.id()).unwrap();
    let plug = match desktop_operation(
        &mut socket_owner,
        X11DesktopOperation::PeerTree {
            window: socket_peer,
        },
    ) {
        X11DesktopResult::Tree(tree) => {
            assert_eq!(
                tree.children.len(),
                1,
                "one embedded native preferences window"
            );
            tree.children[0]
        }
        other => panic!("socket child observation: {other:?}"),
    };
    match desktop_operation(
        &mut socket_owner,
        X11DesktopOperation::ReadProperty {
            window: Some(plug),
            name: X11AtomName::new(b"_XEMBED_INFO".to_vec()).unwrap(),
        },
    ) {
        X11DesktopResult::Property(Some(property)) => assert_eq!(property.format, 32),
        other => panic!("embedded preferences must publish XEMBED metadata: {other:?}"),
    }
    for (member, body) in [
        (
            "DisplayPreferencesDialog",
            vec![BusValue::U32(0), BusValue::U32(0)],
        ),
        ("DisplayItemsDialog", vec![BusValue::U32(0)]),
        (
            "AddNewItem",
            vec![
                BusValue::String("launcher".into()),
                BusValue::Array {
                    element_signature: "s".into(),
                    values: vec![BusValue::String("fixture.desktop".into())],
                },
            ],
        ),
        ("Save", vec![]),
    ] {
        let reply = invoke(&mut client, member, body);
        assert_eq!(
            reply.kind,
            BusMessageKind::MethodReturn,
            "{member}: {reply:?}\n{}",
            std::fs::read_to_string(bus.directory.join("host.log")).unwrap()
        );
    }
    assert_eq!(
        PanelItems::load(&PanelItems::path_for(&config))
            .unwrap()
            .panels
            .values()
            .next()
            .unwrap()
            .launchers,
        vec!["fixture.desktop"]
    );
    let imported = add_items(
        &mut client,
        &[
            source.to_string_lossy().into_owned(),
            format!(
                "file://{}",
                uri_source.to_string_lossy().replace(' ', "%20")
            ),
        ],
    );
    assert_eq!(imported.kind, BusMessageKind::MethodReturn, "{imported:?}");
    let second = invoke(&mut client, "DisplayItemsDialog", vec![BusValue::U32(1)]);
    assert_eq!(second.kind, BusMessageKind::MethodReturn, "{second:?}");
    assert_eq!(
        add_items(&mut client, &["fixture.desktop".into()]).kind,
        BusMessageKind::MethodReturn
    );
    let mut per_panel = PanelItems::load(&PanelItems::path_for(&config)).unwrap();
    assert_eq!(per_panel.for_panel("DUMMY0").unwrap().launchers.len(), 3);
    assert_eq!(
        per_panel.for_panel("DUMMY1").unwrap().launchers,
        vec!["fixture.desktop"]
    );
    per_panel.panel_mut("DUMMY0").unwrap().height = Some(48);
    per_panel.panel_mut("DUMMY1").unwrap().height = Some(64);
    per_panel.save(&PanelItems::path_for(&config)).unwrap();
    await_condition(
        "per-panel preferences update native geometry independently",
        || {
            let Some(state) = std::fs::read(&status)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            else {
                return false;
            };
            let Some(components) = state["components"].as_array() else {
                return false;
            };
            components.iter().all(|component| {
            let expected = if component["output"] == "DUMMY0" { 48 } else { 64 };
            let Some(id) = component["panel"]["id"].as_u64() else { return false; };
            let peer = socket_owner.peer_window(id as u32).unwrap();
            matches!(desktop_operation(&mut socket_owner, X11DesktopOperation::PeerGeometry { window:peer }), X11DesktopResult::Geometry(geometry) if i32::from(geometry.geometry.height) == expected)
        }) && components.len() == 2
        },
    );
    server.tool_ok(
        "xrandr",
        &["--output", "DUMMY1", "--off", "--fb", "640x480"],
    );
    await_condition("second panel disconnected", || {
        std::fs::read(&status)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .is_some_and(|state| {
                state["components"]
                    .as_array()
                    .is_some_and(|panels| panels.len() == 1)
            })
    });
    assert_eq!(
        invoke(&mut client, "DisplayItemsDialog", vec![BusValue::U32(1)])
            .error_name
            .as_deref(),
        Some("org.freedesktop.DBus.Error.InvalidArgs")
    );
    server.tool_ok(
        "xrandr",
        &[
            "--output", "DUMMY1", "--mode", "640x480", "--pos", "640x0", "--fb", "1280x480",
        ],
    );
    await_condition("second panel reconnected with stable ID", || {
        std::fs::read(&status)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .is_some_and(|state| {
                state["components"]
                    .as_array()
                    .is_some_and(|panels| panels.len() == 2)
            })
    });
    let reply = invoke(&mut client, "DisplayItemsDialog", vec![BusValue::U32(1)]);
    assert_eq!(reply.kind, BusMessageKind::MethodReturn, "{reply:?}");
    assert_eq!(
        invoke(&mut client, "DisplayItemsDialog", vec![BusValue::U32(0)]).kind,
        BusMessageKind::MethodReturn
    );
    let imported_items = PanelItems::load(&PanelItems::path_for(&config)).unwrap();
    assert_eq!(imported_items.imports.len(), 2);
    assert_eq!(
        imported_items
            .panels
            .values()
            .next()
            .unwrap()
            .launchers
            .len(),
        3
    );
    assert!(
        !imported_mark.exists(),
        "imports must never launch applications"
    );
    let valid_record = std::fs::read(PanelItems::path_for(&config)).unwrap();
    let malformed = bus.directory.join("malformed.desktop");
    std::fs::write(
        &malformed,
        "[Desktop Entry]\nType=Application\nName=Invalid\nExec=/usr/bin/touch \"unterminated\n",
    )
    .unwrap();
    for invalid in [
        "".into(),
        "missing.desktop".into(),
        "/nonexistent/hextk.desktop".into(),
        "file://remote/tmp/app.desktop".into(),
        "file:///tmp/bad%ZZ.desktop".into(),
        malformed.to_string_lossy().into_owned(),
        bus.directory.to_string_lossy().into_owned(),
    ] {
        let rejected = add_items(&mut client, &[invalid.clone()]);
        assert_eq!(
            rejected.error_name.as_deref(),
            Some("org.freedesktop.DBus.Error.InvalidArgs"),
            "{invalid}: {rejected:?}"
        );
        assert_eq!(
            std::fs::read(PanelItems::path_for(&config)).unwrap(),
            valid_record
        );
    }
    // A failed multi-item request rolls back its newly copied entry and leaves the old model.
    assert_eq!(
        add_items(
            &mut client,
            &[
                source.to_string_lossy().into_owned(),
                "missing.desktop".into()
            ]
        )
        .error_name
        .as_deref(),
        Some("org.freedesktop.DBus.Error.InvalidArgs")
    );
    assert_eq!(
        std::fs::read(PanelItems::path_for(&config)).unwrap(),
        valid_record
    );
    assert_eq!(
        std::fs::read_dir(PanelItems::imports_path_for(&config))
            .unwrap()
            .count(),
        2
    );
    std::fs::remove_file(source).unwrap();
    std::fs::remove_file(uri_source).unwrap();
    assert!(!launched.exists(), "adding a launcher must not launch it");
    let diagnostic: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&status).unwrap()).unwrap();
    let panel = diagnostic["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|component| component["output"] == "DUMMY0")
        .unwrap()["panel"]["id"]
        .as_u64()
        .unwrap()
        .to_string();
    server.tool_ok("xdotool", &["windowraise", &panel]);
    server.tool_ok(
        "xdotool",
        &["mousemove", "--window", &panel, "190", "24", "click", "1"],
    );
    await_condition(
        "native imported launcher button runs its copied desktop entry",
        || imported_mark.exists(),
    );
    std::fs::remove_file(&imported_mark).unwrap();
    for (id, original) in &imported_items.imports {
        let directories = hex_toolkit::uri_launcher::DesktopDirectories {
            data: vec![PanelItems::imports_path_for(&config).join(id)],
            ..Default::default()
        };
        let registry = hex_toolkit::uri_launcher::DesktopAppRegistry::new(&directories);
        assert_eq!(registry.applications()[0].id, *original);
        registry
            .launch_application(
                original,
                &hex_toolkit::uri_launcher::UriLaunchEnvironment {
                    display: Some(display.clone()),
                    parent: None,
                },
            )
            .unwrap();
    }
    await_condition(
        "copied desktop-entry Exec with quoted path remains launchable after source deletion",
        || imported_mark.exists(),
    );
    let reply = invoke(
        &mut client,
        "AddNewItem",
        vec![
            BusValue::String("missing-plugin".into()),
            BusValue::Array {
                element_signature: "s".into(),
                values: vec![],
            },
        ],
    );
    assert_eq!(
        reply.error_name.as_deref(),
        Some("org.freedesktop.DBus.Error.NotSupported")
    );
    let reply = invoke(
        &mut client,
        "PluginEvent",
        vec![
            BusValue::String("missing-plugin".into()),
            BusValue::String("popup".into()),
            BusValue::Variant(Box::new(BusValue::Bool(false))),
        ],
    );
    assert_eq!(reply.body, vec![BusValue::Bool(false)]);
    let popup = invoke(
        &mut client,
        "PluginEvent",
        vec![
            BusValue::String("applicationsmenu".into()),
            BusValue::String("popup".into()),
            BusValue::Variant(Box::new(BusValue::Bool(false))),
        ],
    );
    assert_eq!(popup.body, vec![BusValue::Bool(true)], "{popup:?}");
    assert_eq!(
        invoke(&mut client, "Terminate", vec![BusValue::Bool(true)]).kind,
        BusMessageKind::MethodReturn
    );
    await_condition("restarted panel generation and UI readiness", || {
        let ready = std::fs::read(&status)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|value| value["panel_owner"].as_str().map(str::to_owned))
            .is_some_and(|next| next != owner);
        ready
            && client
                .get_name_owner(PANEL_SERVICE)
                .is_ok_and(|next| next != owner)
    });
    assert_eq!(
        PanelItems::load(&PanelItems::path_for(&config)).unwrap(),
        imported_items
    );
    socket_owner.destroy_window(socket).unwrap();
    socket_owner.synchronize().unwrap();
    let stopped = invoke(&mut client, "Terminate", vec![BusValue::Bool(false)]);
    assert_eq!(stopped.kind, BusMessageKind::MethodReturn, "{stopped:?}");
    await_condition("panel shutdown", || {
        client.get_name_owner(PANEL_SERVICE).is_err()
    });
}

#[test]
fn stopping_panel_preserves_session_desktop_and_notification_owners() {
    let bus = PrivateBus::new();
    let mut server = Process(
        Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                "800x600x24",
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
    assert!(!number.trim().is_empty());
    let display = format!(":{}", number.trim());
    let config = bus.directory.join("scales.json");
    let status = bus.directory.join("status.json");
    let mut coordinator = spawn_native_host(&bus, &display, &config, &status, "session");
    let mut client = bus.connection();
    let notification_service = "org.freedesktop.Notifications";
    await_condition_with_timeout(
        "coordinator, panel and notifications ready",
        NATIVE_STARTUP_TIMEOUT,
        || {
            assert!(coordinator.0.try_wait().unwrap().is_none());
            client.get_name_owner(PANEL_SERVICE).is_ok()
                && client.get_name_owner(notification_service).is_ok()
                && std::fs::read(&status)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    .is_some_and(|state| {
                        state["components"].as_array().is_some_and(|components| {
                            !components.is_empty()
                                && components.iter().all(|component| {
                                    component["desktop"]["id"].is_u64()
                                        && component["panel"]["id"].is_u64()
                                })
                        })
                    })
        },
    );
    let notification_owner = client.get_name_owner(notification_service).unwrap();
    let before: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&status).unwrap()).unwrap();
    let desktop = before["components"][0]["desktop"]["id"].as_u64().unwrap();
    let reply = invoke(&mut client, "Terminate", vec![BusValue::Bool(false)]);
    assert_eq!(reply.kind, BusMessageKind::MethodReturn, "{reply:?}");
    await_condition("only panel lifecycle stops", || {
        assert!(coordinator.0.try_wait().unwrap().is_none());
        client.get_name_owner(PANEL_SERVICE).is_err()
            && std::fs::read(&status)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .is_some_and(|state| {
                    state["components"][0]["desktop"]["id"].as_u64() == Some(desktop)
                        && state["components"][0]["panel"].is_null()
                })
    });
    assert_eq!(
        client.get_name_owner(notification_service).unwrap(),
        notification_owner
    );
    let notification = client
        .call(
            notification_service,
            "/org/freedesktop/Notifications",
            notification_service,
            "GetServerInformation",
            vec![],
        )
        .unwrap();
    assert_eq!(
        notification.kind,
        BusMessageKind::MethodReturn,
        "{notification:?}"
    );
    assert_eq!(notification.body.len(), 4);
}

#[test]
fn native_extension_crash_recovers_without_replacing_panel_and_persists_selection() {
    let bus = PrivateBus::new();
    let mut server = Process(
        Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                "800x600x24",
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
    let display = format!(":{}", number.trim());
    let config = bus.directory.join("scales.json");
    let status = bus.directory.join("status.json");
    let mut host = spawn_native_host(&bus, &display, &config, &status, "panel");
    let mut client = bus.connection();
    let read = || {
        std::fs::read(&status)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    };
    await_condition("native clock child ready", || {
        assert!(host.0.try_wait().unwrap().is_none());
        read().is_some_and(|state| state["extensions"][0]["pid"].is_u64())
    });
    let owner = client.get_name_owner(PANEL_SERVICE).unwrap();
    let before = read().unwrap();
    let pid = before["extensions"][0]["pid"].as_u64().unwrap();
    let generation = before["extensions"][0]["generation"].as_u64().unwrap();
    let panel = before["components"][0]["panel"]["id"].clone();
    assert!(
        Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status()
            .unwrap()
            .success()
    );
    // A periodic UI report may skip the brief restart backoff. Retirement is retained by
    // generation; the direct IPC scenario separately observes the cleared transient view.
    await_condition("retired extension generation recorded", || {
        read().is_some_and(|state| {
            let extension = &state["extensions"][0];
            extension["retired_generation"].as_u64() == Some(generation)
                && if extension["pid"].is_null() {
                    extension["label"].is_null()
                } else {
                    extension["generation"]
                        .as_u64()
                        .is_some_and(|g| g > generation)
                }
        })
    });
    await_condition("replacement extension generation", || {
        read().is_some_and(|state| {
            state["extensions"][0]["generation"]
                .as_u64()
                .is_some_and(|value| value > generation)
                && state["extensions"][0]["pid"]
                    .as_u64()
                    .is_some_and(|value| value != pid)
        })
    });
    assert!(host.0.try_wait().unwrap().is_none());
    assert_eq!(client.get_name_owner(PANEL_SERVICE).unwrap(), owner);
    assert_eq!(read().unwrap()["components"][0]["panel"]["id"], panel);
    assert_eq!(
        invoke(
            &mut client,
            "PluginEvent",
            vec![
                BusValue::String("clock".into()),
                BusValue::String("refresh".into()),
                BusValue::Variant(Box::new(BusValue::Bool(false)))
            ]
        )
        .body,
        vec![BusValue::Bool(true)]
    );
    assert_eq!(
        invoke(
            &mut client,
            "AddNewItem",
            vec![
                BusValue::String("separator".into()),
                BusValue::Array {
                    element_signature: "s".into(),
                    values: vec![]
                }
            ]
        )
        .kind,
        BusMessageKind::MethodReturn
    );
    await_condition("persisted separator child", || {
        read().is_some_and(|state| {
            state["extensions"].as_array().unwrap().len() == 2
                && state["extensions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|item| item["pid"].is_u64())
        })
    });
    let selected = std::fs::read(config.with_extension("extensions.json")).unwrap();
    assert_eq!(
        invoke(&mut client, "Terminate", vec![BusValue::Bool(true)]).kind,
        BusMessageKind::MethodReturn
    );
    await_condition("panel reload retained native selection", || {
        client
            .get_name_owner(PANEL_SERVICE)
            .is_ok_and(|value| value != owner)
            && read().is_some_and(|state| {
                state["panel_owner"]
                    .as_str()
                    .is_some_and(|value| value != owner)
                    && state["extensions"].as_array().is_some_and(|items| {
                        items.len() == 2 && items.iter().all(|item| item["pid"].is_u64())
                    })
            })
    });
    assert_eq!(
        std::fs::read(config.with_extension("extensions.json")).unwrap(),
        selected
    );
    assert_eq!(
        invoke(&mut client, "Terminate", vec![BusValue::Bool(false)]).kind,
        BusMessageKind::MethodReturn
    );
}

#[test]
fn managed_plugins_configure_live_reorder_remove_and_open_native_calendar() {
    let bus = PrivateBus::new();
    let mut server = Process(
        Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                "800x600x24",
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
    let display = format!(":{}", number.trim());
    let config = bus.directory.join("scales.json");
    let status = bus.directory.join("status.json");
    let mut host = spawn_native_host(&bus, &display, &config, &status, "panel");
    let mut client = bus.connection();
    let read = || {
        std::fs::read(&status)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    };
    await_condition("default native plugin ready", || {
        assert!(host.0.try_wait().unwrap().is_none());
        read().is_some_and(|state| state["extensions"][0]["pid"].is_u64())
    });
    let default_id = read().unwrap()["extensions"][0]["instance_id"]
        .as_u64()
        .unwrap();
    for kind in ["clock", "separator"] {
        assert_eq!(
            invoke(
                &mut client,
                "AddNewItem",
                vec![
                    BusValue::String(kind.into()),
                    BusValue::Array {
                        element_signature: "s".into(),
                        values: vec![]
                    }
                ]
            )
            .kind,
            BusMessageKind::MethodReturn
        );
    }
    await_condition("three native providers ready", || {
        read().is_some_and(|state| {
            state["extensions"].as_array().is_some_and(|items| {
                items.len() == 3 && items.iter().all(|item| item["pid"].is_u64())
            })
        })
    });
    let state = read().unwrap();
    let clock = state["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["kind"] == "clock" && item["instance_id"] != default_id)
        .unwrap();
    let clock_id = clock["instance_id"].as_u64().unwrap();
    let clock_pid = clock["pid"].clone();
    let separator_id = state["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["kind"] == "separator")
        .unwrap()["instance_id"]
        .as_u64()
        .unwrap();
    let event = |client: &mut DesktopBusConnection, target: &str, event: &str| {
        invoke(
            client,
            "PluginEvent",
            vec![
                BusValue::String(target.into()),
                BusValue::String(event.into()),
                BusValue::Variant(Box::new(BusValue::Bool(false))),
            ],
        )
    };
    assert_eq!(
        event(&mut client, &format!("clock-{clock_id}"), "configure").body,
        vec![BusValue::Bool(true)]
    );
    let tool = |arguments: &[&str]| {
        let output = Command::new("xdotool")
            .env("DISPLAY", &display)
            .env_remove("XAUTHORITY")
            .args(arguments)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    };
    let wait_dialog = || {
        let mut dialog = String::new();
        await_condition("native clock settings visible", || {
            let output = Command::new("xdotool")
                .env("DISPLAY", &display)
                .env_remove("XAUTHORITY")
                .args([
                    "search",
                    "--onlyvisible",
                    "--name",
                    "^Clock Settings — Hexface$",
                ])
                .output()
                .unwrap();
            if output.status.success() {
                dialog = String::from_utf8(output.stdout)
                    .unwrap()
                    .lines()
                    .next()
                    .unwrap()
                    .into();
                true
            } else {
                false
            }
        });
        // The scale-one dialog includes the keyboard guide and Close above the fields.
        await_condition("native clock settings painted", || {
            let output = Command::new("xwd")
                .env("DISPLAY", &display)
                .env_remove("XAUTHORITY")
                .args(["-id", &dialog, "-silent"])
                .output()
                .unwrap();
            let bytes = output.stdout;
            if bytes.len() < 100 {
                return false;
            }
            let word = |index: usize| {
                u32::from_be_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap()) as usize
            };
            let pixel = word(0) + word(19) * 12 + 132 * word(12) + 150 * 4;
            bytes.get(pixel..pixel + 3) == Some(&[255, 255, 255])
        });
        dialog
    };
    let dialog = wait_dialog();
    tool(&["windowfocus", "--sync", &dialog]);
    tool(&[
        "mousemove",
        "--window",
        &dialog,
        "150",
        "132",
        "click",
        "1",
        "key",
        "ctrl+a",
        "type",
        "--clearmodifiers",
        "%F",
    ]);
    tool(&[
        "mousemove",
        "--window",
        &dialog,
        "150",
        "194",
        "click",
        "1",
        "key",
        "ctrl+a",
        "type",
        "--clearmodifiers",
        "UTC",
    ]);
    // Select LCD from the native mode list without touching the custom fields.
    tool(&["mousemove", "--window", &dialog, "450", "320", "click", "1"]);
    tool(&["key", "End", "Return"]);
    tool(&["mousemove", "--window", &dialog, "235", "256", "click", "1"]);
    await_condition("LCD mode preserves custom fields", || {
        read().is_some_and(|state| {
            state["extensions"].as_array().unwrap().iter().any(|item| {
                item["instance_id"] == clock_id
                    && item["settings"]["mode"] == "lcd"
                    && item["settings"]["format"] == "%F"
                    && item["settings"]["timezone"] == "UTC"
            })
        })
    });
    tool(&["mousemove", "--window", &dialog, "235", "70", "click", "1"]);
    await_condition("clock settings closed", || {
        !Command::new("xdotool")
            .env("DISPLAY", &display)
            .env_remove("XAUTHORITY")
            .args(["search", "--onlyvisible", "--name", "^Clock Settings — Hexface$"])
            .output().unwrap().status.success()
    });
    assert_eq!(
        event(&mut client, &format!("clock-{clock_id}"), "configure").body,
        vec![BusValue::Bool(true)]
    );
    let dialog = wait_dialog();
    tool(&["windowfocus", "--sync", &dialog]);
    // Two steps back from the restored LCD choice must select Digital.
    tool(&["mousemove", "--window", &dialog, "450", "320", "click", "1"]);
    tool(&["key", "Up", "Up", "Return"]);
    tool(&["mousemove", "--window", &dialog, "235", "256", "click", "1"]);
    await_condition("clock settings applied through native controls", || {
        read().is_some_and(|state| {
            state["extensions"].as_array().unwrap().iter().any(|item| {
                item["instance_id"] == clock_id
                    && item["settings"]["mode"] == "digital"
                    && item["settings"]["format"] == "%F"
                    && item["settings"]["timezone"] == "UTC"
                    && item["label"]
                        .as_str()
                        .is_some_and(|label| label.len() == 10)
            })
        })
    });
    let changed = read().unwrap();
    let changed_clock = changed["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["instance_id"] == clock_id)
        .unwrap();
    assert_eq!(
        changed_clock["pid"], clock_pid,
        "reconfiguration must not restart this provider"
    );
    assert_eq!(
        changed["extensions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["instance_id"] == default_id)
            .unwrap()["settings"]["format"],
        "%H:%M"
    );
    assert_eq!(
        event(&mut client, &format!("clock-{clock_id}"), "popup-calendar").body,
        vec![BusValue::Bool(true)]
    );
    await_condition("native calendar visible", || {
        Command::new("xdotool")
            .env("DISPLAY", &display)
            .env_remove("XAUTHORITY")
            .args(["search", "--onlyvisible", "--name", "^Calendar — Hexface$"])
            .output()
            .unwrap()
            .status
            .success()
    });
    assert_eq!(
        event(&mut client, "clock", "refresh").body,
        vec![BusValue::Bool(true)]
    );
    assert_eq!(
        event(&mut client, "clock-2147483647", "refresh").body,
        vec![BusValue::Bool(false)]
    );
    let path = config.with_extension("extensions.json");
    let mut record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let separator = record["items"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|item| item["id"] == separator_id)
        .unwrap();
    separator["settings"] = serde_json::json!({"style":"transparent","expand":true,"size":32});
    record["items"].as_array_mut().unwrap().swap(0, 2);
    std::fs::write(&path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    assert_eq!(
        invoke(&mut client, "Save", vec![]).kind,
        BusMessageKind::MethodReturn
    );
    await_condition("ordered expanding spacer allocated", || {
        read().is_some_and(|state| {
            state["components"][0]["plugins"]
                .as_array()
                .is_some_and(|items| {
                    items.first().is_some_and(|item| {
                        item["name"] == format!("plugin-separator-{separator_id}")
                    }) && items[0]["bounds"][2]
                        .as_i64()
                        .is_some_and(|width| width > 32)
                })
        })
    });
    record["items"]
        .as_array_mut()
        .unwrap()
        .retain(|item| item["id"] != default_id);
    std::fs::write(&path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    await_condition("removed default clock stays removed", || {
        read().is_some_and(|state| {
            state["extensions"].as_array().is_some_and(|items| {
                items.len() == 2 && items.iter().all(|item| item["instance_id"] != default_id)
            })
        })
    });
    assert_eq!(
        invoke(&mut client, "Save", vec![]).kind,
        BusMessageKind::MethodReturn
    );
    let saved = std::fs::read(&path).unwrap();
    let owner = client.get_name_owner(PANEL_SERVICE).unwrap();
    assert_eq!(
        invoke(&mut client, "Terminate", vec![BusValue::Bool(true)]).kind,
        BusMessageKind::MethodReturn
    );
    await_condition("plugin registry survives panel restart", || {
        client
            .get_name_owner(PANEL_SERVICE)
            .is_ok_and(|value| value != owner)
            && read().is_some_and(|state| {
                state["panel_owner"]
                    .as_str()
                    .is_some_and(|value| value != owner)
                    && state["extensions"].as_array().is_some_and(|items| {
                        items.len() == 2 && items.iter().all(|item| item["pid"].is_u64())
                    })
            })
    });
    assert_eq!(std::fs::read(&path).unwrap(), saved);
    assert_eq!(
        invoke(&mut client, "Terminate", vec![BusValue::Bool(false)]).kind,
        BusMessageKind::MethodReturn
    );
}

#[test]
fn native_panel_rebinds_edges_rows_spanning_and_length_across_hotplug_and_restart() {
    use hex_toolkit::desktop_panel::layout::{PanelEdge, PanelMode};
    let bus = PrivateBus::new();
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &bus.directory.join("xserver"),
    );
    server.tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output", "DUMMY0", "--mode", "640x480", "--pos", "0x0", "--output", "DUMMY1",
            "--mode", "640x480", "--pos", "640x120", "--fb", "1280x600",
        ],
    );
    let config = bus.directory.join("scales.json");
    let status = bus.directory.join("status.json");
    let mut host = spawn_native_host(&bus, &server.name(), &config, &status, "panel");
    let mut client = bus.connection();
    let read = || -> Option<serde_json::Value> {
        serde_json::from_slice(&std::fs::read(&status).ok()?).ok()
    };
    await_condition("two native panels ready", || {
        assert!(host.0.try_wait().unwrap().is_none());
        read().is_some_and(|s| s["components"].as_array().is_some_and(|c| c.len() == 2))
    });
    let path = PanelItems::path_for(&config);
    let mut items = PanelItems::load(&path).unwrap();
    let original_id = items.for_panel("DUMMY0").unwrap().id;
    let panel = items.panel_mut("DUMMY0").unwrap();
    panel.height = Some(24);
    panel.layout.output = Some("DUMMY1".into());
    panel.layout.edge = PanelEdge::Right;
    panel.layout.mode = PanelMode::Vertical;
    panel.layout.rows = 2;
    panel.layout.length = 5000;
    panel.layout.position = 10_000;
    panel.layout.locked = true;
    items.save(&path).unwrap();
    let component = |state: serde_json::Value| {
        state["components"]
            .as_array()?
            .iter()
            .find(|c| c["output"] == "DUMMY0")
            .cloned()
    };
    let expected = serde_json::json!([1232, 360, 48, 240]);
    await_condition(
        "right edge, rebound output and two columns allocated",
        || {
            read().and_then(component).is_some_and(|c| {
                c["bound_output"] == "DUMMY1"
                    && c["panel_bounds"] == expected
                    && c["sections"].as_array().is_some_and(|s| s[0][0] != s[1][0])
            })
        },
    );
    let mut x11 = hex_toolkit::x11::X11Connection::connect(
        hex_toolkit::x11::X11Display::parse(&server.name()).unwrap(),
        None,
        TIMEOUT,
    )
    .unwrap();
    let id = read().and_then(component).unwrap()["panel"]["id"]
        .as_u64()
        .unwrap() as u32;
    let peer = x11.peer_window(id).unwrap();
    let geometry = x11.query_window_geometry(peer).unwrap().geometry;
    assert_eq!(
        (geometry.x, geometry.y, geometry.width, geometry.height),
        (1232, 360, 48, 240)
    );
    let bytes = std::fs::read(&path).unwrap();
    server.tool_ok(
        "xrandr",
        &["--output", "DUMMY1", "--off", "--fb", "640x480"],
    );
    await_condition("bound disconnected panels hidden", || {
        read().is_some_and(|s| s["components"].as_array().is_some_and(|c| c.is_empty()))
    });
    assert_eq!(
        PanelItems::load(&path)
            .unwrap()
            .for_panel("DUMMY0")
            .unwrap()
            .id,
        original_id
    );
    server.tool_ok(
        "xrandr",
        &[
            "--output", "DUMMY1", "--mode", "640x480", "--pos", "640x120", "--fb", "1280x600",
        ],
    );
    await_condition("saved output and placement restored", || {
        read()
            .and_then(component)
            .is_some_and(|c| c["panel_bounds"] == expected)
    });
    let restored = PanelItems::load(&path).unwrap();
    assert_eq!(restored.for_panel("DUMMY0"), items.for_panel("DUMMY0"));
    assert!(std::fs::read(&path).unwrap().len() >= bytes.len());
    server.tool_ok(
        "xrandr",
        &["--output", "DUMMY1", "--pos", "640x0", "--fb", "1280x480"],
    );
    let mut items = PanelItems::load(&path).unwrap();
    let panel = items.panel_mut("DUMMY0").unwrap();
    panel.height = Some(32);
    panel.layout.output = Some("DUMMY0".into());
    panel.layout.edge = PanelEdge::Top;
    panel.layout.mode = PanelMode::Horizontal;
    panel.layout.rows = 1;
    panel.layout.length = 10_000;
    panel.layout.position = 0;
    panel.layout.span = true;
    items.save(&path).unwrap();
    await_condition("contiguous aligned outputs spanned", || {
        read()
            .and_then(component)
            .is_some_and(|c| c["panel_bounds"] == serde_json::json!([0, 0, 1280, 32]))
    });
    let mut items = PanelItems::load(&path).unwrap();
    let panel = items.panel_mut("DUMMY0").unwrap();
    panel.layout.auto_length = true;
    panel.layout.length = 1000;
    panel.layout.maximum_length = 3000;
    items.save(&path).unwrap();
    for _ in 0..5 {
        assert_eq!(
            invoke(
                &mut client,
                "AddNewItem",
                vec![
                    BusValue::String("clock".into()),
                    BusValue::Array {
                        element_signature: "s".into(),
                        values: vec![]
                    }
                ]
            )
            .kind,
            BusMessageKind::MethodReturn
        );
    }
    await_condition("automatic length capped despite oversized content", || {
        read()
            .and_then(component)
            .is_some_and(|c| c["panel_bounds"] == serde_json::json!([0, 0, 384, 32]))
    });
    await_condition("managed clocks allocated before scrolling", || {
        read().and_then(component).is_some_and(|c| {
            c["plugins"].as_array().is_some_and(|items| {
                items.len() == 6
                    && items
                        .iter()
                        .all(|i| i["bounds"][2].as_i64().is_some_and(|w| w > 1))
            })
        })
    });
    let id = read().and_then(component).unwrap()["panel"]["id"]
        .as_u64()
        .unwrap()
        .to_string();
    server.tool_ok("xdotool", &["windowraise", &id]);
    server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            "--window",
            &id,
            "10",
            "10",
            "keydown",
            "Shift_L",
            "click",
            "--repeat",
            "5",
            "--delay",
            "80",
            "5",
            "keyup",
            "Shift_L",
        ],
    );
    await_condition(
        "overflow remains reachable by horizontal wheel scrolling",
        || {
            read().and_then(component).is_some_and(|c| {
                c["sections"][0][0].as_i64().is_some_and(|x| x < 0) && c["panel_bounds"][2] == 384
            })
        },
    );
    let mut items = PanelItems::load(&path).unwrap();
    let panel = items.panel_mut("DUMMY0").unwrap();
    panel.height = Some(128);
    panel.layout.rows = 6;
    items.save(&path).unwrap();
    await_condition("oversized rows bounded by physical output", || {
        read()
            .and_then(component)
            .is_some_and(|c| c["panel_bounds"][3] == 480)
    });
    assert_eq!(
        invoke(&mut client, "Save", vec![]).kind,
        BusMessageKind::MethodReturn
    );
    let owner = client.get_name_owner(PANEL_SERVICE).unwrap();
    let saved = PanelItems::load(&path)
        .unwrap()
        .for_panel("DUMMY0")
        .cloned()
        .unwrap();
    let restarted = invoke(&mut client, "Terminate", vec![BusValue::Bool(true)]);
    assert_eq!(
        restarted.kind,
        BusMessageKind::MethodReturn,
        "{restarted:?}"
    );
    await_condition("layout restored after panel exec", || {
        client
            .get_name_owner(PANEL_SERVICE)
            .is_ok_and(|o| o != owner)
            && read().is_some_and(|state| {
                state["panel_owner"]
                    .as_str()
                    .is_some_and(|value| value != owner)
                    && component(state).is_some_and(|c| c["panel_bounds"][3] == 480)
            })
    });
    assert_eq!(
        PanelItems::load(&path).unwrap().for_panel("DUMMY0"),
        Some(&saved)
    );
    assert_eq!(
        invoke(&mut client, "Terminate", vec![BusValue::Bool(false)]).kind,
        BusMessageKind::MethodReturn
    );
}

#[test]
fn native_panel_drag_moves_to_bottom_and_lock_prevents_another_move() {
    let bus = PrivateBus::new();
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &bus.directory.join("xserver"),
    );
    server.tool_ok(
        "xrandr",
        &["--output", "DUMMY0", "--mode", "640x480", "--fb", "640x480"],
    );
    let config = bus.directory.join("scales.json");
    let status = bus.directory.join("status.json");
    let mut host = spawn_native_host(&bus, &server.name(), &config, &status, "panel");
    let mut client = bus.connection();
    let read = || -> Option<serde_json::Value> {
        serde_json::from_slice(&std::fs::read(&status).ok()?).ok()
    };
    await_condition("drag handle ready", || {
        assert!(host.0.try_wait().unwrap().is_none());
        read().is_some_and(|s| {
            s["components"][0]["sections"][7][2]
                .as_i64()
                .is_some_and(|w| w > 0)
        })
    });
    await_condition("native clock and handle allocated", || {
        read().is_some_and(|state| {
            state["components"][0]["plugins"][0]["bounds"][2]
                .as_i64()
                .is_some_and(|width| width > 1)
        })
    });
    let drag = |x: &str, y: &str| {
        let state = read().unwrap();
        let panel = &state["components"][0];
        let id = panel["panel"]["id"].as_u64().unwrap().to_string();
        let grip = &panel["sections"][7];
        let gx = (grip[0].as_i64().unwrap() + grip[2].as_i64().unwrap() / 2).to_string();
        let gy = (grip[1].as_i64().unwrap() + grip[3].as_i64().unwrap() / 2).to_string();
        server.tool_ok("xdotool", &["windowraise", &id]);
        server.tool_ok(
            "xdotool",
            &[
                "mousemove",
                "--window",
                &id,
                &gx,
                &gy,
                "mousedown",
                "1",
                "sleep",
                "0.2",
                "mousemove",
                x,
                y,
                "sleep",
                "0.2",
                "mouseup",
                "1",
            ],
        );
    };
    let path = PanelItems::path_for(&config);
    let original = std::fs::read(&path).unwrap();
    let state = read().unwrap();
    let panel = &state["components"][0];
    let grip = &panel["sections"][7];
    let id = panel["panel"]["id"].as_u64().unwrap().to_string();
    let x = (grip[0].as_i64().unwrap() + grip[2].as_i64().unwrap() / 2).to_string();
    let y = (grip[1].as_i64().unwrap() + grip[3].as_i64().unwrap() / 2).to_string();
    server.tool_ok(
        "xdotool",
        &["mousemove", "--window", &id, &x, &y, "click", "1"],
    );
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        assert_eq!(
            std::fs::read(&path).unwrap(),
            original,
            "clicking the grip alone must not move or rotate the panel"
        );
        std::thread::sleep(STEP);
    }
    drag("320", "479");
    await_condition("real pointer drag saved bottom placement", || {
        PanelItems::load(&path).ok().is_some_and(|i| {
            i.for_panel("DUMMY0").is_some_and(|p| {
                p.layout.edge == hex_toolkit::desktop_panel::layout::PanelEdge::Bottom
            })
        })
    });
    await_condition("bottom native geometry", || {
        read().is_some_and(|s| {
            s["components"][0]["panel_bounds"] == serde_json::json!([0, 444, 640, 36])
        })
    });
    let mut items = PanelItems::load(&path).unwrap();
    items.panel_mut("DUMMY0").unwrap().layout.locked = true;
    items.save(&path).unwrap();
    await_condition("drag lock observed", || {
        read().is_some_and(|s| s["components"][0]["layout"]["locked"] == true)
    });
    let saved = std::fs::read(&path).unwrap();
    drag("320", "0");
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        std::thread::sleep(STEP);
    }
    assert_eq!(
        invoke(&mut client, "Terminate", vec![BusValue::Bool(false)]).kind,
        BusMessageKind::MethodReturn
    );
}

#[test]
fn native_always_autohide_reveals_on_pointer_and_retires_old_surface_deadlines() {
    use hex_toolkit::desktop_panel::visibility::AutohideMode;
    use hex_toolkit::x11::*;
    let bus = PrivateBus::new();
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &bus.directory.join("xserver"),
    );
    server.tool_ok(
        "xrandr",
        &["--output", "DUMMY0", "--mode", "640x480", "--fb", "640x480"],
    );
    server.tool_ok("xdotool", &["mousemove", "320", "300"]);
    let config = bus.directory.join("scales.json");
    let status = bus.directory.join("status.json");
    let mut host = spawn_native_host(&bus, &server.name(), &config, &status, "panel");
    let mut bus_client = bus.connection();
    let read = || -> Option<serde_json::Value> {
        serde_json::from_slice(&std::fs::read(&status).ok()?).ok()
    };
    await_condition("native panel before autohide", || {
        assert!(host.0.try_wait().unwrap().is_none());
        read().is_some_and(|s| s["components"][0]["visibility"]["shown"] == true)
    });
    let path = PanelItems::path_for(&config);
    let mut items = PanelItems::load(&path).unwrap();
    let panel = items.panel_mut("DUMMY0").unwrap();
    panel.visibility.mode = AutohideMode::Always;
    panel.visibility.hide_delay_ms = 100;
    panel.visibility.show_delay_ms = 100;
    items.save(&path).unwrap();
    await_condition("always panel hides", || {
        read().is_some_and(|s| s["components"][0]["visibility"]["phase"] == "hidden")
    });
    let mut x =
        X11Connection::connect(X11Display::parse(&server.name()).unwrap(), None, TIMEOUT).unwrap();
    let state = read().unwrap();
    let id = state["components"][0]["panel"]["id"].as_u64().unwrap() as u32;
    let reveal = state["components"][0]["reveal"]["id"].as_u64().unwrap() as u32;
    await_condition("hidden native window and live reveal strip", || {
        let panel = x.peer_window(id).unwrap();
        let strip = x.peer_window(reveal).unwrap();
        x.query_window_attributes(panel).unwrap().map_state == X11WindowMapState::Unmapped
            && x.query_window_attributes(strip).unwrap().map_state == X11WindowMapState::Viewable
    });
    assert_eq!(
        state["components"][0]["reveal_bounds"],
        serde_json::json!([0, 0, 640, 3])
    );
    assert_eq!(
        state["components"][0]["reservation"],
        serde_json::json!([1, 0, 0, 0, 0, 0])
    );
    server.tool_ok("xdotool", &["mousemove", "500", "1"]);
    await_condition("pointer reveal", || {
        read().is_some_and(|s| s["components"][0]["visibility"]["phase"] == "visible")
    });
    assert_eq!(read().unwrap()["components"][0]["panel"]["id"], id);
    server.tool_ok("xdotool", &["mousemove", "500", "300"]);
    await_condition("panel hides again", || {
        read().is_some_and(|s| s["components"][0]["visibility"]["phase"] == "hidden")
    });
    let mut items = PanelItems::load(&path).unwrap();
    items.panel_mut("DUMMY0").unwrap().layout.output = Some("disconnected-fixture".into());
    items.save(&path).unwrap();
    await_condition("old panel and reveal retire together", || {
        read().is_some_and(|s| s["components"].as_array().is_some_and(|c| c.is_empty()))
    });
    let mut items = PanelItems::load(&path).unwrap();
    let panel = items.panel_mut("DUMMY0").unwrap();
    panel.layout.output = None;
    panel.visibility.mode = AutohideMode::Never;
    items.save(&path).unwrap();
    await_condition("replacement remains visible", || {
        read().is_some_and(|s| {
            s["components"][0]["visibility"]["shown"] == true
                && s["components"][0]["panel"]["id"]
                    .as_u64()
                    .is_some_and(|value| value != u64::from(id))
        })
    });
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        assert_eq!(
            read().unwrap()["components"][0]["visibility"]["shown"],
            true
        );
        std::thread::sleep(STEP);
    }
    assert_eq!(
        invoke(&mut bus_client, "Terminate", vec![BusValue::Bool(false)]).kind,
        BusMessageKind::MethodReturn
    );
}

fn spawn_panel_test_wm(bus: &PrivateBus, display: &str) -> Process {
    let log = std::fs::File::create(bus.directory.join("wm.log")).unwrap();
    Process(
        Command::new(DESKTOP)
            .args([
                "--window-manager",
                "--display",
                display,
                "--duration",
                "120",
                "--config",
            ])
            .arg(bus.directory.join("scales.json"))
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("DBUS_SYSTEM_BUS_ADDRESS")
            .env("XDG_CONFIG_HOME", bus.directory.join("config"))
            .env("XDG_CONFIG_DIRS", bus.directory.join("empty"))
            .env("XDG_DATA_HOME", bus.directory.join("data"))
            .env("XDG_DATA_DIRS", bus.directory.join("empty"))
            .env("XDG_CACHE_HOME", bus.directory.join("cache"))
            .env("XDG_RUNTIME_DIR", bus.directory.join("runtime"))
            .env("DISPLAY", display)
            .env_remove("XAUTHORITY")
            .env_remove("WAYLAND_DISPLAY")
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    )
}

fn panel_test_atom(
    c: &mut hex_toolkit::x11::X11Connection,
    name: &[u8],
) -> hex_toolkit::x11::X11Atom {
    c.intern_atom(
        &hex_toolkit::x11::X11AtomName::new(name.to_vec()).unwrap(),
        false,
    )
    .unwrap()
    .unwrap()
}

fn panel_test_words(c: &mut hex_toolkit::x11::X11Connection, id: u32, name: &[u8]) -> Vec<u32> {
    const PROPERTY_WORD_LIMIT: u32 = 4096;
    let window = c.peer_window(id).unwrap();
    let property = panel_test_atom(c, name);
    c.get_property(window, property, None, 0, PROPERTY_WORD_LIMIT, false)
        .unwrap()
        .data
        .map(|data| {
            data.encoded()
                .chunks_exact(size_of::<u32>())
                .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
                .collect()
        })
        .unwrap_or_default()
}

fn panel_test_maximize(c: &mut hex_toolkit::x11::X11Connection, id: u32) {
    use hex_toolkit::x11::*;
    let root = c.peer_window(c.screen().root).unwrap();
    let peer = c.peer_window(id).unwrap();
    let message_type = panel_test_atom(c, b"_NET_WM_STATE");
    let horizontal = panel_test_atom(c, b"_NET_WM_STATE_MAXIMIZED_HORZ").id();
    let vertical = panel_test_atom(c, b"_NET_WM_STATE_MAXIMIZED_VERT").id();
    c.desktop_operation(X11DesktopOperation::SelectedClientMessage {
        destination: root,
        window: peer,
        message_type,
        payload: [2, horizontal, vertical, 1, 0],
        event_mask: X11EventMask::from_bits(
            X11EventMask::SUBSTRUCTURE.bits() | X11EventMask::SUBSTRUCTURE_REDIRECT.bits(),
        )
        .unwrap(),
    })
    .unwrap();
}

fn panel_test_frame(
    c: &mut hex_toolkit::x11::X11Connection,
    id: u32,
) -> hex_toolkit::geometry::PixelRect {
    let peer = c.peer_window(id).unwrap();
    let parent = c.query_window_tree(peer).unwrap().parent.unwrap();
    let g = c.query_window_geometry(parent).unwrap().geometry;
    hex_toolkit::geometry::PixelRect::new(
        i64::from(g.x),
        i64::from(g.y),
        u32::from(g.width),
        u32::from(g.height),
    )
    .unwrap()
}

#[test]
fn native_internal_edge_reservations_reflow_maximized_clients_and_retire_on_panel_exit() {
    use hex_toolkit::desktop_panel::layout::{PanelEdge, PanelMode};
    use hex_toolkit::desktop_panel::reservation::RESERVATION_CAPABILITY;
    use hex_toolkit::desktop_panel::visibility::AutohideMode;
    use hex_toolkit::desktop_wm::published_workarea;
    const OUTPUT_WORKAREAS_PROPERTY: &[u8] = b"_HEXTK_OUTPUT_WORKAREAS";
    use hex_toolkit::geometry::PixelRect;
    use hex_toolkit::x11::*;
    let rect = |x, y, w, h| PixelRect::new(x, y, w, h).unwrap();
    let bus = PrivateBus::new();
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &bus.directory.join("xserver"),
    );
    server.tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output", "DUMMY0", "--mode", "640x480", "--pos", "0x0", "--output", "DUMMY1",
            "--mode", "640x480", "--pos", "640x120", "--fb", "1280x600",
        ],
    );
    let mut c =
        X11Connection::connect(X11Display::parse(&server.name()).unwrap(), None, TIMEOUT).unwrap();
    let root = c.screen().root;
    let mut wm = spawn_panel_test_wm(&bus, &server.name());
    await_condition("WM reservation capability", || {
        assert!(wm.0.try_wait().unwrap().is_none());
        panel_test_words(&mut c, root, RESERVATION_CAPABILITY) == [1]
    });
    let config = bus.directory.join("scales.json");
    let status = bus.directory.join("status.json");
    let mut host = spawn_native_host(&bus, &server.name(), &config, &status, "panel");
    let mut bus_client = bus.connection();
    let read = || -> Option<serde_json::Value> {
        serde_json::from_slice(&std::fs::read(&status).ok()?).ok()
    };
    await_condition("panel pair ready", || {
        assert!(host.0.try_wait().unwrap().is_none());
        read().is_some_and(|s| s["components"].as_array().is_some_and(|v| v.len() == 2))
    });
    let path = PanelItems::path_for(&config);
    let mut items = PanelItems::load(&path).unwrap();
    let left = items.panel_mut("DUMMY0").unwrap();
    left.height = Some(40);
    left.layout.edge = PanelEdge::Bottom;
    let right = items.panel_mut("DUMMY1").unwrap();
    right.height = Some(30);
    right.layout.edge = PanelEdge::Left;
    right.layout.mode = PanelMode::Vertical;
    items.save(&path).unwrap();
    let left_output = rect(0, 0, 640, 480);
    let right_output = rect(640, 120, 640, 480);
    await_condition("internal bottom and side workareas", || {
        let words = panel_test_words(&mut c, root, OUTPUT_WORKAREAS_PROPERTY);
        published_workarea(&words, left_output) == Some(rect(0, 0, 640, 440))
            && published_workarea(&words, right_output) == Some(rect(670, 120, 610, 480))
    });
    assert_eq!(
        &panel_test_words(&mut c, root, b"_NET_WORKAREA")[..4],
        &[0, 0, 1280, 600],
        "internal panels cannot reserve unrelated root rows/columns"
    );
    let mut clients = Vec::new();
    for (x, y, title) in [
        (80, 160, "Left reservation client"),
        (800, 260, "Right reservation client"),
    ] {
        let (window, _) = c
            .create_window(
                X11WindowGeometry {
                    x,
                    y,
                    width: 200,
                    height: 120,
                },
                X11EventMask::DEFAULT,
            )
            .unwrap();
        c.set_title(window, &X11WindowTitle::new(title.into()).unwrap())
            .unwrap();
        c.map_window(window).unwrap();
        clients.push(window);
    }
    for window in &clients {
        await_condition("client frame", || {
            panel_test_words(&mut c, window.id(), b"_NET_FRAME_EXTENTS").len() == 4
        });
        panel_test_maximize(&mut c, window.id());
    }
    await_condition("maximized frames use internal workareas", || {
        panel_test_frame(&mut c, clients[0].id()) == rect(0, 0, 640, 440)
            && panel_test_frame(&mut c, clients[1].id()) == rect(670, 120, 610, 480)
    });
    let mut items = PanelItems::load(&path).unwrap();
    let left = items.panel_mut("DUMMY0").unwrap();
    left.height = Some(24);
    left.layout.edge = PanelEdge::Right;
    left.layout.mode = PanelMode::Vertical;
    let right = items.panel_mut("DUMMY1").unwrap();
    right.height = Some(20);
    right.layout.edge = PanelEdge::Top;
    right.layout.mode = PanelMode::Horizontal;
    items.save(&path).unwrap();
    await_condition("reservation moves release old edges", || {
        panel_test_frame(&mut c, clients[0].id()) == rect(0, 0, 616, 480)
            && panel_test_frame(&mut c, clients[1].id()) == rect(640, 140, 640, 460)
    });
    let mut items = PanelItems::load(&path).unwrap();
    let left = items.panel_mut("DUMMY0").unwrap();
    left.layout.edge = PanelEdge::Top;
    left.layout.mode = PanelMode::Horizontal;
    left.layout.output = Some("DUMMY1".into());
    left.height = Some(50);
    items.save(&path).unwrap();
    await_condition("same-edge panels reserve their maximum extent once", || {
        panel_test_frame(&mut c, clients[0].id()) == left_output
            && panel_test_frame(&mut c, clients[1].id()) == rect(640, 170, 640, 430)
    });
    let mut items = PanelItems::load(&path).unwrap();
    items.panel_mut("DUMMY0").unwrap().visibility.reserve_space = false;
    items.save(&path).unwrap();
    await_condition("disabled reservation releases only its own extent", || {
        panel_test_frame(&mut c, clients[1].id()) == rect(640, 140, 640, 460)
    });
    let mut items = PanelItems::load(&path).unwrap();
    let right = items.panel_mut("DUMMY1").unwrap();
    right.visibility.mode = AutohideMode::Always;
    right.visibility.hide_delay_ms = 0;
    items.save(&path).unwrap();
    server.tool_ok("xdotool", &["mousemove", "100", "300"]);
    await_condition("autohide overlays release workarea", || {
        panel_test_frame(&mut c, clients[1].id()) == right_output
            && read().is_some_and(|s| {
                s["components"].as_array().is_some_and(|v| {
                    v.iter()
                        .find(|p| p["output"] == "DUMMY1")
                        .is_some_and(|p| p["visibility"]["shown"] == false)
                })
            })
    });
    let state = read().unwrap();
    let dock_id = state["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["output"] == "DUMMY0")
        .unwrap()["panel"]["id"]
        .as_u64()
        .unwrap() as u32;
    let dock = c.peer_window(dock_id).unwrap();
    let property = panel_test_atom(
        &mut c,
        hex_toolkit::desktop_panel::reservation::RESERVATION_PROPERTY,
    );
    let cardinal = panel_test_atom(&mut c, b"CARDINAL");
    let legacy = panel_test_atom(&mut c, hex_toolkit::desktop_wm::PANEL_RESERVATION_PROPERTY);
    c.change_peer_property(
        dock,
        legacy,
        cardinal,
        &X11PropertyData::from_words(vec![640, 120, 640, 80]).unwrap(),
    )
    .unwrap();
    c.change_peer_property(
        dock,
        property,
        cardinal,
        &X11PropertyData::from_words(vec![1, 3, 640, 120, 640, 80]).unwrap(),
    )
    .unwrap();
    await_condition(
        "native reservation observed before malformed replacement",
        || panel_test_frame(&mut c, clients[1].id()) == rect(640, 200, 640, 400),
    );
    let string_type = panel_test_atom(&mut c, b"STRING");
    c.change_peer_property(
        dock,
        property,
        string_type,
        &X11PropertyData::from_bytes(b"invalid reservation".to_vec()).unwrap(),
    )
    .unwrap();
    await_condition(
        "malformed native record cannot revive stale legacy reservations",
        || panel_test_frame(&mut c, clients[1].id()) == right_output,
    );
    c.desktop_operation(X11DesktopOperation::Native(
        X11NativeDesktopOperation::PropertyDelete {
            window: dock,
            property,
        },
    ))
    .unwrap();
    await_condition(
        "legacy reservation remains supported only when native record absent",
        || panel_test_frame(&mut c, clients[1].id()) == rect(640, 200, 640, 400),
    );
    c.change_peer_property(
        dock,
        property,
        cardinal,
        &X11PropertyData::from_words(vec![1, 0, 0, 0, 0, 0]).unwrap(),
    )
    .unwrap();
    await_condition(
        "explicit retirement suppresses stale legacy reservation",
        || panel_test_frame(&mut c, clients[1].id()) == right_output,
    );
    assert_eq!(
        invoke(&mut bus_client, "Terminate", vec![BusValue::Bool(false)]).kind,
        BusMessageKind::MethodReturn
    );
    await_condition(
        "panel destruction leaves full workareas and live maximized clients",
        || {
            let words = panel_test_words(&mut c, root, OUTPUT_WORKAREAS_PROPERTY);
            published_workarea(&words, left_output) == Some(left_output)
                && published_workarea(&words, right_output) == Some(right_output)
                && panel_test_frame(&mut c, clients[0].id()) == left_output
                && panel_test_frame(&mut c, clients[1].id()) == right_output
        },
    );
    assert!(wm.0.try_wait().unwrap().is_none());
}

#[test]
fn native_intelligent_autohide_observes_active_frames_and_freezes_for_menus_and_drags() {
    use hex_toolkit::desktop_panel::reservation::RESERVATION_CAPABILITY;
    use hex_toolkit::desktop_panel::visibility::AutohideMode;
    use hex_toolkit::x11::*;
    let bus = PrivateBus::new();
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &bus.directory.join("xserver"),
    );
    server.tool_ok(
        "xrandr",
        &["--output", "DUMMY0", "--mode", "640x480", "--fb", "640x480"],
    );
    server.tool_ok("xdotool", &["mousemove", "320", "300"]);
    let mut c =
        X11Connection::connect(X11Display::parse(&server.name()).unwrap(), None, TIMEOUT).unwrap();
    let root = c.screen().root;
    let mut wm = spawn_panel_test_wm(&bus, &server.name());
    await_condition("native WM ready", || {
        assert!(wm.0.try_wait().unwrap().is_none());
        panel_test_words(&mut c, root, RESERVATION_CAPABILITY) == [1]
    });
    let config = bus.directory.join("scales.json");
    let status = bus.directory.join("status.json");
    let mut host = spawn_native_host(&bus, &server.name(), &config, &status, "panel");
    let mut bus_client = bus.connection();
    let read = || -> Option<serde_json::Value> {
        serde_json::from_slice(&std::fs::read(&status).ok()?).ok()
    };
    await_condition("panel initial visibility", || {
        assert!(host.0.try_wait().unwrap().is_none());
        read().is_some_and(|s| s["components"][0]["visibility"]["shown"] == true)
    });
    let path = PanelItems::path_for(&config);
    let mut items = PanelItems::load(&path).unwrap();
    let panel = items.panel_mut("DUMMY0").unwrap();
    panel.visibility.mode = AutohideMode::Intelligent;
    panel.visibility.hide_delay_ms = 100;
    panel.visibility.show_delay_ms = 100;
    items.save(&path).unwrap();
    let (client, _) = c
        .create_window(
            X11WindowGeometry {
                x: 120,
                y: 180,
                width: 240,
                height: 160,
            },
            X11EventMask::DEFAULT,
        )
        .unwrap();
    c.set_title(
        client,
        &X11WindowTitle::new("Intelligent autohide client".into()).unwrap(),
    )
    .unwrap();
    c.map_window(client).unwrap();
    await_condition("active client framed", || {
        panel_test_words(&mut c, client.id(), b"_NET_FRAME_EXTENTS").len() == 4
            && panel_test_words(&mut c, root, b"_NET_ACTIVE_WINDOW") == [client.id()]
    });
    assert_eq!(
        read().unwrap()["components"][0]["visibility"]["shown"],
        true
    );
    panel_test_maximize(&mut c, client.id());
    await_condition("overlapping active frame hides intelligent panel", || {
        read().is_some_and(|s| s["components"][0]["visibility"]["phase"] == "hidden")
    });
    let reply = invoke(
        &mut bus_client,
        "PluginEvent",
        vec![
            BusValue::String("applicationsmenu".into()),
            BusValue::String("popup".into()),
            BusValue::Variant(Box::new(BusValue::Bool(true))),
        ],
    );
    assert_eq!(reply.body, vec![BusValue::Bool(true)], "{reply:?}");
    await_condition("menu interaction reveals panel", || {
        read().is_some_and(|s| s["components"][0]["visibility"]["shown"] == true)
    });
    server.tool_ok("xdotool", &["mousemove", "600", "440"]);
    let deadline = Instant::now() + Duration::from_millis(700);
    while Instant::now() < deadline {
        assert_eq!(
            read().unwrap()["components"][0]["visibility"]["shown"],
            true,
            "menu grab freezes hiding away from the panel"
        );
        std::thread::sleep(STEP);
    }
    server.tool_ok("xdotool", &["key", "Escape"]);
    await_condition("closing menu thaws intelligent autohide", || {
        read().is_some_and(|s| s["components"][0]["visibility"]["phase"] == "hidden")
    });
    panel_test_maximize(&mut c, client.id());
    await_condition("nonoverlapping restored frame reveals panel", || {
        read().is_some_and(|s| s["components"][0]["visibility"]["phase"] == "visible")
    });
    let mut items = PanelItems::load(&path).unwrap();
    items.panel_mut("DUMMY0").unwrap().visibility.mode = AutohideMode::Always;
    items.save(&path).unwrap();
    server.tool_ok("xdotool", &["mousemove", "600", "1"]);
    await_condition("drag setup pointer reveal", || {
        read().is_some_and(|s| s["components"][0]["visibility"]["shown"] == true)
    });
    let state = read().unwrap();
    let part = &state["components"][0];
    let id = part["panel"]["id"].as_u64().unwrap().to_string();
    let grip = &part["sections"][7];
    let x = (grip[0].as_i64().unwrap() + grip[2].as_i64().unwrap() / 2).to_string();
    let y = (grip[1].as_i64().unwrap() + grip[3].as_i64().unwrap() / 2).to_string();
    server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            "--window",
            &id,
            &x,
            &y,
            "mousedown",
            "1",
            "mousemove",
            "300",
            "300",
        ],
    );
    let deadline = Instant::now() + Duration::from_millis(700);
    while Instant::now() < deadline {
        assert_eq!(
            read().unwrap()["components"][0]["visibility"]["shown"],
            true,
            "drag grab freezes hiding outside the panel"
        );
        std::thread::sleep(STEP);
    }
    server.tool_ok(
        "xdotool",
        &["mousedown", "3", "mouseup", "3", "mouseup", "1"],
    );
    await_condition("cancelled drag releases autohide freeze", || {
        read().is_some_and(|s| s["components"][0]["visibility"]["phase"] == "hidden")
    });
    assert_eq!(
        PanelItems::load(&path)
            .unwrap()
            .for_panel("DUMMY0")
            .unwrap()
            .layout
            .edge,
        hex_toolkit::desktop_panel::layout::PanelEdge::Top
    );
    assert_eq!(
        invoke(&mut bus_client, "Terminate", vec![BusValue::Bool(false)]).kind,
        BusMessageKind::MethodReturn
    );
}
