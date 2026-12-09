//! Module: hexface.tests.settings_device_policy
//! Purpose: Verify typed settings edits and read-only device capability discovery.
//! Created: 2026-12-06
//! Architecture: Independent clients use private Xfconf/D-Bus/Xvfb and temporary XDG roots.
//! Virtual master-device hotplug stays inside that server; no host settings or devices are used.

use hexface::desktop_bus::{BusValue, DesktopBusConnection};
use hexface::device_policy::{DeviceInventory, DeviceRole};
use hexface::settings_editor::{ConfigurationEditor, EditorError, ValueKind, list_channels};
use hexface::xfconf::{XfconfError, XfconfValue as V};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const CHANNEL: &str = "hextk-editor-fixture";
const LOCKED_CHANNEL: &str = "hextk-editor-locked";
const DEADLINE: Duration = Duration::from_secs(15);
const STEP: Duration = Duration::from_millis(25);
const DESKTOP: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Session {
    directory: PathBuf,
    address: String,
    bus: Process,
    server: Option<Process>,
    display: Option<String>,
}

impl Session {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!(
            "hexface-settings-policy-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        for name in ["config", "data", "cache", "runtime", "system"] {
            std::fs::create_dir(directory.join(name)).unwrap();
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            directory.join("runtime"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let defaults = directory.join("system/xfce4/xfconf/xfce-perchannel-xml");
        std::fs::create_dir_all(&defaults).unwrap();
        std::fs::write(defaults.join(format!("{CHANNEL}.xml")),format!(r#"<?xml version="1.0"?><channel name="{CHANNEL}" version="1.0"><property name="defaults" type="empty"><property name="value" type="int" value="73"/></property></channel>"#)).unwrap();
        std::fs::write(defaults.join(format!("{LOCKED_CHANNEL}.xml")),format!(r#"<?xml version="1.0"?><channel name="{LOCKED_CHANNEL}" version="1.0" unlocked="root"><property name="immutable" type="int" value="9"/></channel>"#)).unwrap();
        let config = directory.join("bus.conf");
        std::fs::write(&config,format!(r#"<busconfig><type>session</type><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth><apparmor mode="disabled"/><standard_session_servicedirs/><policy context="default"><allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/></policy></busconfig>"#,directory.display())).unwrap();
        let mut command = Command::new("dbus-daemon");
        environment(&mut command, &directory);
        let mut bus = Process(
            command
                .args(["--nofork", "--print-address=1"])
                .arg(format!("--config-file={}", config.display()))
                .env_remove("DISPLAY")
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut address = String::new();
        BufReader::new(bus.0.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        assert!(!address.trim().is_empty());
        Self {
            directory,
            address: address.trim().into(),
            bus,
            server: None,
            display: None,
        }
    }
    fn connection(&self) -> DesktopBusConnection {
        DesktopBusConnection::connect_address(&self.address).unwrap()
    }
    fn editor(&self) -> ConfigurationEditor {
        ConfigurationEditor::connect(self.connection(), CHANNEL).unwrap()
    }
    fn start_x(&mut self) {
        let mut server = Process(
            Command::new("Xvfb")
                .args([
                    "-displayfd",
                    "1",
                    "-screen",
                    "0",
                    "1024x768x24",
                    "-nolisten",
                    "tcp",
                    "-noreset",
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let mut number = String::new();
        BufReader::new(server.0.stdout.take().unwrap())
            .read_line(&mut number)
            .unwrap();
        assert!(!number.trim().is_empty());
        self.display = Some(format!(":{}", number.trim()));
        self.server = Some(server);
    }
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        environment(&mut command, &self.directory);
        command.env("DBUS_SESSION_BUS_ADDRESS", &self.address);
        if let Some(display) = &self.display {
            command.env("DISPLAY", display);
        }
        command
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.bus.0.kill();
        let _ = self.bus.0.wait();
        self.server.take();
        if std::thread::panicking() {
            let _ = std::fs::copy(
                self.directory.join("capture.xwd"),
                "/tmp/hexface-settings-editor.xwd",
            );
            for name in ["editor.log", "devices.log", "editor-status.json"] {
                eprintln!(
                    "{name}: {}",
                    std::fs::read_to_string(self.directory.join(name)).unwrap_or_default()
                );
            }
        }
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn environment(command: &mut Command, directory: &std::path::Path) {
    command
        .env("XDG_CONFIG_HOME", directory.join("config"))
        .env("XDG_CONFIG_DIRS", directory.join("system"))
        .env("XDG_DATA_HOME", directory.join("data"))
        .env("XDG_CACHE_HOME", directory.join("cache"))
        .env("XDG_RUNTIME_DIR", directory.join("runtime"))
        .env("GIO_USE_VFS", "local")
        .env("NO_AT_BRIDGE", "1")
        .env(
            "DBUS_SYSTEM_BUS_ADDRESS",
            "unix:path=/nonexistent-hexface-policy-test-bus",
        )
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env_remove("DISPLAY")
        .env_remove("SESSION_MANAGER")
        .env("XAUTHORITY", directory.join("Xauthority"))
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("GDK_SCALE")
        .env_remove("GDK_DPI_SCALE");
}

fn until(description: &str, mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < DEADLINE, "{description}");
        std::thread::sleep(STEP);
    }
}
fn set(editor: &mut ConfigurationEditor, path: &str, value: V) {
    let current = editor.observe(path).unwrap();
    editor.publish(&current, value).unwrap();
}

#[test]
fn scalar_forms_validate_exact_types_ranges_and_nonfinite_values() {
    let values = [
        (ValueKind::Bool, "true", V::Bool(true)),
        (ValueKind::Byte, "255", V::Byte(u8::MAX)),
        (ValueKind::I16, "-32768", V::I16(i16::MIN)),
        (ValueKind::U16, "65535", V::U16(u16::MAX)),
        (ValueKind::I32, "-2147483648", V::I32(i32::MIN)),
        (ValueKind::U32, "4294967295", V::U32(u32::MAX)),
        (ValueKind::I64, "-9223372036854775808", V::I64(i64::MIN)),
        (ValueKind::U64, "18446744073709551615", V::U64(u64::MAX)),
        (ValueKind::Double, "1.25", V::Double(1.25)),
        (
            ValueKind::String,
            "  λ ' quoted  ",
            V::String("  λ ' quoted  ".into()),
        ),
    ];
    for (kind, text, expected) in values {
        assert_eq!(kind.parse(text).unwrap(), expected);
    }
    for (kind, text) in [
        (ValueKind::Bool, "1"),
        (ValueKind::Byte, "256"),
        (ValueKind::U16, "-1"),
        (ValueKind::I32, "2147483648"),
        (ValueKind::U64, "18446744073709551616"),
        (ValueKind::Double, "NaN"),
        (ValueKind::Double, "inf"),
        (ValueKind::String, "bad\0value"),
        (ValueKind::Array, "[]"),
    ] {
        assert!(
            kind.parse(text).is_err(),
            "{} accepted {text:?}",
            kind.name()
        );
    }
}

#[test]
fn independent_editors_create_typed_values_detect_conflicts_and_reset_only_selected_subtrees() {
    let session = Session::new();
    let mut editor = session.editor();
    let mut writer = session.editor();
    assert_eq!(
        editor.observe("/defaults/value").unwrap().value,
        Some(V::I32(73))
    );
    set(&mut editor, "/branch/one", V::I32(1));
    set(&mut editor, "/branch/two", V::Bool(true));
    set(&mut editor, "/branches/keep", V::String("neighbor".into()));
    set(&mut editor, "/other", V::String("preserved".into()));
    set(
        &mut editor,
        "/mixed",
        V::Array(vec![
            V::String("α".into()),
            V::Bool(true),
            V::I64(-17),
            V::U32(42),
        ]),
    );
    assert_eq!(
        writer.observe("/mixed").unwrap().value,
        Some(V::Array(vec![
            V::String("α".into()),
            V::Bool(true),
            V::I64(-17),
            V::U32(42)
        ]))
    );
    let nested = editor.observe("/nested").unwrap();
    assert!(matches!(
        editor.publish(&nested, V::Array(vec![V::Array(vec![V::I32(1)])])),
        Err(EditorError::Invalid(_))
    ));
    assert_eq!(writer.observe("/nested").unwrap().value, None);
    for value in [V::I16(1), V::U16(1), V::Array(vec![V::I16(1)])] {
        assert!(matches!(
            editor.publish(&nested, value),
            Err(EditorError::Invalid(_))
        ));
    }
    assert_eq!(writer.observe("/nested").unwrap().value, None);
    let old = editor.observe("/branch/one").unwrap();
    let before = editor.snapshot().unwrap();
    set(&mut writer, "/branch/one", V::I32(9));
    until("live configuration change", || {
        editor.poll(Duration::ZERO).unwrap()
    });
    assert!(matches!(
        editor.publish(&old, V::I32(3)),
        Err(EditorError::Conflict(_))
    ));
    assert!(matches!(
        editor.reset("/branch", true, &before),
        Err(EditorError::Conflict(_))
    ));
    let current = editor.snapshot().unwrap();
    set(
        &mut writer,
        "/other",
        V::String("unrelated concurrent edit".into()),
    );
    let reset = editor.reset("/branch", true, &current).unwrap();
    assert!(!reset.properties.contains_key("/branch/one"));
    assert!(!reset.properties.contains_key("/branch/two"));
    assert_eq!(
        reset.properties.get("/branches/keep"),
        Some(&V::String("neighbor".into()))
    );
    assert_eq!(
        reset.properties.get("/other"),
        Some(&V::String("unrelated concurrent edit".into()))
    );
    set(&mut editor, "/defaults/value", V::I32(99));
    let current = editor.snapshot().unwrap();
    let restored = editor.reset("/defaults/value", false, &current).unwrap();
    assert_eq!(
        restored.properties.get("/defaults/value"),
        Some(&V::I32(73))
    );
    let before = editor.snapshot().unwrap();
    assert!(editor.reset("/", false, &before).is_err());
    assert_eq!(editor.snapshot().unwrap().properties, before.properties);
    // The installed daemon delays XML persistence; a persisted root reset has a user file to remove.
    until("private channel XML is persisted", || {
        session
            .directory
            .join(format!(
                "config/xfce4/xfconf/xfce-perchannel-xml/{CHANNEL}.xml"
            ))
            .exists()
    });
    let reset = editor.reset("/", true, &before).unwrap();
    assert_eq!(reset.properties.len(), 1);
    assert_eq!(reset.properties.get("/defaults/value"), Some(&V::I32(73)));
    assert!(
        list_channels(session.connection())
            .unwrap()
            .contains(&CHANNEL.to_owned())
    );
}

#[test]
fn immediate_channel_reset_reports_uncertain_error_and_reobserves_applied_changes() {
    let session = Session::new();
    let mut editor = session.editor();
    set(
        &mut editor,
        "/immediate",
        V::String("unsaved override".into()),
    );
    let snapshot = editor.snapshot().unwrap();
    let error = editor.reset("/", true, &snapshot).unwrap_err();
    let EditorError::ResetUncertain {
        cause,
        observed: Some(observed),
        ..
    } = &error
    else {
        panic!("immediate reset must retain its server error and re-observation: {error}");
    };
    assert!(
        matches!(cause.as_ref(), XfconfError::Remote { name: Some(name), .. } if name == "org.xfce.Xfconf.Error.WriteFailure")
    );
    assert!(error.to_string().contains("Server values may have changed"));
    assert!(!observed.properties.contains_key("/immediate"));
    assert_eq!(
        observed.properties.get("/defaults/value"),
        Some(&V::I32(73))
    );
    assert_eq!(editor.snapshot().unwrap().properties, observed.properties);
}

#[test]
fn system_policy_locks_reject_create_write_and_recursive_reset_without_losing_defaults() {
    let session = Session::new();
    let mut editor = ConfigurationEditor::connect(session.connection(), LOCKED_CHANNEL).unwrap();
    let observed = editor.observe("/immutable").unwrap();
    assert!(observed.locked, "system channel policy lock was not loaded");
    assert_eq!(observed.value, Some(V::I32(9)));
    assert!(matches!(
        editor.publish(&observed, V::I32(10)),
        Err(EditorError::Configuration(XfconfError::Locked(_)))
    ));
    let absent = editor.observe("/new-property").unwrap();
    assert!(absent.locked);
    assert!(
        editor
            .publish(&absent, V::String("blocked".into()))
            .is_err()
    );
    let before = editor.snapshot().unwrap();
    assert!(editor.reset("/", true, &before).is_err());
    assert_eq!(editor.snapshot().unwrap().properties, before.properties);
}

#[test]
fn replacement_configuration_owner_rejects_stale_observations() {
    let session = Session::new();
    let mut editor = session.editor();
    let old = editor.observe("/defaults/value").unwrap();
    stop_private_owner(&session, &old.owner);
    until("private configuration owner exits", || {
        session
            .connection()
            .get_name_owner("org.xfce.Xfconf")
            .is_err()
    });
    assert!(editor.snapshot().is_err());
    let mut replacement = session.editor();
    assert_ne!(replacement.snapshot().unwrap().owner, old.owner);
    assert!(matches!(
        replacement.publish(&old, V::I32(74)),
        Err(EditorError::Conflict(_))
    ));
    assert_eq!(
        replacement.observe("/defaults/value").unwrap().value,
        Some(V::I32(73))
    );
}

fn stop_private_owner(session: &Session, owner: &str) {
    let reply = session
        .connection()
        .call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetConnectionUnixProcessID",
            vec![BusValue::String(owner.into())],
        )
        .unwrap();
    let [BusValue::U32(pid)] = reply.body.as_slice() else {
        panic!("private daemon PID");
    };
    let environment = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
    assert!(environment.split(|byte| *byte == 0).any(|value| {
        value
            == format!(
                "XDG_CONFIG_HOME={}",
                session.directory.join("config").display()
            )
            .as_bytes()
    }));
    assert!(
        Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn writable_scalar_and_flat_array_types_survive_private_daemon_restart() {
    let session = Session::new();
    let mut editor = session.editor();
    let values = [
        (
            "/types/string",
            V::String("  persisted λ & quoted  ".into()),
        ),
        ("/types/bool", V::Bool(true)),
        ("/types/byte", V::Byte(u8::MAX)),
        ("/types/i32", V::I32(i32::MIN)),
        ("/types/u32", V::U32(u32::MAX)),
        ("/types/i64", V::I64(i64::MIN)),
        ("/types/u64", V::U64(u64::MAX)),
        ("/types/double", V::Double(1.25)),
        (
            "/types/array",
            V::Array(vec![
                V::String("λ".into()),
                V::Bool(true),
                V::Byte(254),
                V::I32(-3),
                V::U32(3),
                V::I64(-4),
                V::U64(4),
                V::Double(0.5),
            ]),
        ),
    ];
    for (path, value) in &values {
        set(&mut editor, path, value.clone());
    }
    let owner = editor.snapshot().unwrap().owner;
    let persisted = session.directory.join(format!(
        "config/xfce4/xfconf/xfce-perchannel-xml/{CHANNEL}.xml"
    ));
    until("all writable types persist to private XML", || {
        std::fs::read_to_string(&persisted)
            .is_ok_and(|text| text.contains("name=\"array\"") && text.contains("name=\"u64\""))
    });
    stop_private_owner(&session, &owner);
    until("old private owner exits before restart", || {
        session
            .connection()
            .get_name_owner("org.xfce.Xfconf")
            .is_err()
    });
    let mut restored = session.editor();
    assert_ne!(restored.snapshot().unwrap().owner, owner);
    for (path, value) in values {
        assert_eq!(
            restored.observe(path).unwrap().value,
            Some(value),
            "{path} failed XML persistence"
        );
    }
}

#[test]
fn read_only_device_inventory_tracks_virtual_hotplug_and_reports_unavailable_mutation() {
    let mut session = Session::new();
    session.start_x();
    let display = session.display.as_ref().unwrap();
    let mut inventory = DeviceInventory::connect(display).unwrap();
    let before = inventory.refresh().unwrap();
    assert!(!before.devices.is_empty());
    assert!(!before.native_mutation_available);
    let pointer = before
        .devices
        .iter()
        .find(|device| device.role == DeviceRole::MasterPointer)
        .unwrap()
        .id;
    let keyboard = before
        .devices
        .iter()
        .find(|device| device.role == DeviceRole::MasterKeyboard)
        .unwrap()
        .id;
    assert!(
        session
            .command("xinput")
            .args(["create-master", "Hexface fixture"])
            .status()
            .unwrap()
            .success()
    );
    let added = inventory.refresh().unwrap();
    assert!(added.generation > before.generation);
    assert!(added.devices.len() > before.devices.len());
    assert!(!added.native_mutation_available);
    let master = added
        .devices
        .iter()
        .find(|device| {
            device.role == DeviceRole::MasterPointer && device.name.starts_with("Hexface fixture")
        })
        .unwrap();
    assert!(
        session
            .command("xinput")
            .args([
                "remove-master",
                &master.id.to_string(),
                "AttachToMaster",
                &pointer.to_string(),
                &keyboard.to_string()
            ])
            .status()
            .unwrap()
            .success()
    );
    let removed = inventory.refresh().unwrap();
    assert_eq!(removed.devices.len(), before.devices.len());
    assert!(
        !removed
            .devices
            .iter()
            .any(|device| device.name.starts_with("Hexface fixture"))
    );
    assert!(!removed.native_mutation_available);
    assert!(
        removed
            .devices
            .iter()
            .all(|device| device.capabilities.tapping.is_none()),
        "Xvfb fixture unexpectedly advertised touchpad mutation"
    );
}

#[test]
fn native_device_dialog_closes_while_inventory_is_loading() {
    let mut session = Session::new();
    session.start_x();
    let log = std::fs::File::create(session.directory.join("devices.log")).unwrap();
    let mut child = Process(
        session
            .command(DESKTOP)
            .args(["--input-devices", "--config"])
            .arg(session.directory.join("scales.json"))
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let id = window_id(&session, "^Input Devices — Hexface$");
    until("device dialog paints its background before closing", || {
        pixel(&session, &id, 4, 4) != [0; 3]
    });
    tool(&session, &["windowclose", &id]);
    until("native inventory close exits", || {
        child.0.try_wait().unwrap().is_some()
    });
}

const WORD_BYTES: usize = size_of::<u32>();
const XWD_HEADER_BYTES: usize = 100;
const XWD_COLOR_COUNT: usize = 19;
const XWD_STRIDE: usize = 12;
const XWD_COLOR_ENTRY_BYTES: usize = 12;
const PIXEL_BYTES: usize = 4;

fn window_id(session: &Session, title: &str) -> String {
    let mut id = String::new();
    until("native settings window maps", || {
        let output = session
            .command("xdotool")
            .args(["search", "--onlyvisible", "--name", title])
            .output()
            .unwrap();
        if !output.status.success() {
            return false;
        }
        id = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .into();
        true
    });
    id
}

fn pixel(session: &Session, id: &str, x: usize, y: usize) -> [u8; 3] {
    let capture = session
        .command("xwd")
        .args(["-id", id, "-silent"])
        .output()
        .unwrap()
        .stdout;
    std::fs::write(session.directory.join("capture.xwd"), &capture).unwrap();
    if capture.len() < XWD_HEADER_BYTES {
        return [0; 3];
    }
    let word = |index: usize| {
        u32::from_be_bytes(
            capture[index * WORD_BYTES..index * WORD_BYTES + WORD_BYTES]
                .try_into()
                .unwrap(),
        ) as usize
    };
    let offset = word(0)
        + word(XWD_COLOR_COUNT) * XWD_COLOR_ENTRY_BYTES
        + y * word(XWD_STRIDE)
        + x * PIXEL_BYTES;
    capture
        .get(offset..offset + 3)
        .and_then(|bytes| bytes.try_into().ok())
        .unwrap_or([0; 3])
}

fn tool(session: &Session, args: &[&str]) {
    let output = session.command("xdotool").args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn editor_status(session: &Session) -> Option<serde_json::Value> {
    serde_json::from_slice(&std::fs::read(session.directory.join("editor-status.json")).ok()?).ok()
}
fn editor_tab_to(session: &Session, name: &str) {
    let mut trace = Vec::new();
    for _ in 0..80 {
        trace.push(editor_status(session).map(|s| s["dialogs"][0]["focus"].clone()));
        if editor_status(session).is_some_and(|s| {
            s["dialogs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["focus"] == name || d["focus_owner"] == name)
        }) {
            return;
        }
        tool(session, &["key", "Tab"]);
        std::thread::sleep(Duration::from_millis(550));
    }
    panic!(
        "{name} was not keyboard reachable: trace={trace:?}, {:?}",
        editor_status(session)
    );
}

#[test]
fn native_editor_accepts_real_input_and_device_window_keeps_mutation_unavailable() {
    let mut session = Session::new();
    session.start_x();
    const UI_CHANNEL: &str = "hexface-ui-fixture";
    let mut reader = ConfigurationEditor::connect(session.connection(), UI_CHANNEL).unwrap();
    set(&mut reader, "/fixture", V::String("original".into()));
    let before = DeviceInventory::connect(session.display.as_ref().unwrap())
        .unwrap()
        .refresh()
        .unwrap();
    let log = std::fs::File::create(session.directory.join("editor.log")).unwrap();
    let mut editor = Process(
        session
            .command(DESKTOP)
            .args(["--configuration-editor", "--config"])
            .arg(session.directory.join("scales.json"))
            .arg("--status-file")
            .arg(session.directory.join("editor-status.json"))
            .args(["--duration", "60"])
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let id = window_id(&session, "^Configuration Editor — Hexface$");
    until("native editor paints", || {
        pixel(&session, &id, 4, 4) != [0; 3]
    });
    tool(&session, &["windowfocus", "--sync", &id]);
    std::thread::sleep(Duration::from_millis(550));
    editor_tab_to(&session, "configuration-channel");
    tool(&session, &["key", "ctrl+a"]);
    tool(&session, &["type", "--clearmodifiers", UI_CHANNEL]);
    until("typed channel entered", || {
        editor_status(&session).is_some_and(|s| {
            s["dialogs"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|d| d["widgets"].as_array().unwrap())
                .any(|w| w["name"] == "configuration-channel" && w["text"] == UI_CHANNEL)
        })
    });
    editor_tab_to(&session, "configuration-open-channel");
    tool(&session, &["key", "space"]);
    until("private channel displayed", || {
        editor_status(&session).is_some_and(|s| {
            s["dialogs"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|d| d["widgets"].as_array().unwrap())
                .any(|w| {
                    w["name"] == "configuration-status"
                        && w["text"]
                            .as_str()
                            .is_some_and(|s| s.contains("Select a property"))
                })
        })
    });
    editor_tab_to(&session, "configuration-path");
    tool(&session, &["key", "ctrl+a"]);
    tool(&session, &["type", "--clearmodifiers", "/fixture"]);
    editor_tab_to(&session, "configuration-load-property");
    tool(&session, &["key", "space"]);
    until("native property form loads", || {
        editor_status(&session).is_some_and(|s| {
            s["dialogs"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|d| d["widgets"].as_array().unwrap())
                .any(|w| w["name"] == "configuration-value" && w["visible"] == true)
        })
    });
    editor_tab_to(&session, "configuration-value");
    tool(&session, &["key", "ctrl+a"]);
    tool(&session, &["type", "--clearmodifiers", "native-editor"]);
    editor_tab_to(&session, "configuration-apply");
    tool(&session, &["key", "space"]);
    until("native typed edit reaches independent client", || {
        reader.observe("/fixture").unwrap().value == Some(V::String("native-editor".into()))
    });
    tool(&session, &["windowclose", &id]);
    until("editor worker retires with its window", || {
        editor.0.try_wait().unwrap().is_some()
    });
    let log = std::fs::File::create(session.directory.join("devices.log")).unwrap();
    let mut devices = Process(
        session
            .command(DESKTOP)
            .args(["--input-devices", "--config"])
            .arg(session.directory.join("scales.json"))
            .args(["--duration", "30"])
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let id = window_id(&session, "^Input Devices — Hexface$");
    until("device inventory window paints", || {
        pixel(&session, &id, 4, 4) != [0; 3]
    });
    until("native device inventory replaces loading controls", || {
        pixel(&session, &id, 12, 124) == [244, 245, 246]
    });
    assert!(devices.0.try_wait().unwrap().is_none());
    let after = DeviceInventory::connect(session.display.as_ref().unwrap())
        .unwrap()
        .refresh()
        .unwrap();
    assert_eq!(before.devices, after.devices);
    assert!(!after.native_mutation_available);
    tool(&session, &["windowclose", &id]);
    until("device inventory dialog closes", || {
        devices.0.try_wait().unwrap().is_some()
    });
}
