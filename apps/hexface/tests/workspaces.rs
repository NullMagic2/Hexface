//! Module: hexface.tests.workspaces
//! Purpose: Verify native workspace settings, WM relocation and independent pager observations.
//! Created: 2026-12-06
//! Architecture: Private Xvfb, D-Bus and XDG roots run real installed-SDK Hexface/xfconfd,
//! optionally alongside retained xfsettingsd. No host session, configuration or clients are used.

use hexface::desktop_bus::{BusMessageKind, BusValue, DesktopBusConnection};
use hexface::workspaces::*;
use hexface::x11::*;
use hexface::xfconf::{XfconfChannel, XfconfValue as V};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const DESKTOP: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
const TIMEOUT: Duration = Duration::from_secs(15);
const STEP: Duration = Duration::from_millis(25);
const STICKY: u32 = u32::MAX;
const WORD_BYTES: usize = size_of::<u32>();
const PROPERTY_QUERY_WORDS: u32 = (MAX_X11_PROPERTY_BYTES / WORD_BYTES) as u32;
const XWD_HEADER_BYTES: usize = 100;
const XWD_COLOR_ENTRY_BYTES: usize = 12;
const XWD_COLOR_COUNT_FIELD: usize = 19;
const XWD_STRIDE_FIELD: usize = 12;
const PIXEL_BYTES: usize = 4;
const STORED_COUNT_FIELD: usize = 2;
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
    display: String,
    wm: Option<Process>,
    settings: Option<Process>,
    bus: Process,
    _server: Process,
}

impl Session {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!(
            "hexface-workspaces-{}-{}",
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
        let bus_config = directory.join("bus.conf");
        std::fs::write(&bus_config,format!(r#"<busconfig><type>session</type><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth><apparmor mode="disabled"/><standard_session_servicedirs/><policy context="default"><allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/></policy></busconfig>"#,directory.display())).unwrap();
        let mut command = Command::new("dbus-daemon");
        environment(&mut command, &directory);
        let mut bus = Process(
            command
                .args(["--nofork", "--print-address=1"])
                .arg(format!("--config-file={}", bus_config.display()))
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
        Self {
            directory,
            address: address.trim().into(),
            display: format!(":{}", number.trim()),
            wm: None,
            settings: None,
            bus,
            _server: server,
        }
    }

    fn connection(&self) -> DesktopBusConnection {
        DesktopBusConnection::connect_address(&self.address).unwrap()
    }

    fn channel(&self, channel: &str) -> XfconfChannel {
        XfconfChannel::connect(self.connection(), channel).unwrap()
    }

    fn seed(&self) {
        let mut legacy = self.channel("xfwm4");
        legacy.set("/general/workspace_count", V::I32(4)).unwrap();
        legacy
            .set(
                "/general/workspace_names",
                strings(&["One", "二", "Three", "Fourth", "Remember fifth"]),
            )
            .unwrap();
        legacy
            .set("/untouched", V::String("preserve".into()))
            .unwrap();
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        environment(&mut command, &self.directory);
        command
            .env("DISPLAY", &self.display)
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address);
        command
    }

    fn start_wm(&mut self) -> WorkspaceClient {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.directory.join("wm.log"))
            .unwrap();
        let child = self
            .command(DESKTOP)
            .args([
                "--window-manager",
                "--display",
                &self.display,
                "--duration",
                "180",
                "--config",
            ])
            .arg(self.directory.join("scales.json"))
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        self.wm = Some(Process(child));
        until("workspace policy ready", || {
            assert!(
                self.wm.as_mut().unwrap().0.try_wait().unwrap().is_none(),
                "{}",
                std::fs::read_to_string(self.directory.join("wm.log")).unwrap()
            );
            WorkspaceClient::connect(self.connection(), &self.display)
                .and_then(|mut client| client.get())
                .is_ok()
        });
        WorkspaceClient::connect(self.connection(), &self.display).unwrap()
    }

    fn observer(&self) -> X11Connection {
        X11Connection::connect(X11Display::parse(&self.display).unwrap(), None, TIMEOUT).unwrap()
    }

    fn start_retained(&mut self) {
        let log = std::fs::File::create(self.directory.join("settings.log")).unwrap();
        self.settings = Some(Process(
            self.command("xfsettingsd")
                .arg("--disable-wm-check")
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .spawn()
                .unwrap(),
        ));
        until("retained settings ready", || {
            self.connection()
                .get_name_owner("org.xfce.SettingsDaemon")
                .is_ok()
        });
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.settings.take();
        self.wm.take();
        let _ = self.bus.0.kill();
        let _ = self.bus.0.wait();
        if std::thread::panicking() {
            for name in ["wm.log", "settings.log", "editor.log"] {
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
        .env(
            "DBUS_SYSTEM_BUS_ADDRESS",
            "unix:path=/nonexistent-hexface-test-bus",
        )
        .env("GIO_USE_VFS", "local")
        .env("NO_AT_BRIDGE", "1")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env_remove("SESSION_MANAGER")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("XAUTHORITY")
        .env_remove("GDK_SCALE")
        .env_remove("GDK_DPI_SCALE");
}

fn until(description: &str, mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < TIMEOUT, "{description}");
        std::thread::sleep(STEP);
    }
}

fn strings(values: &[&str]) -> V {
    V::Array(
        values
            .iter()
            .map(|name| V::String((*name).into()))
            .collect(),
    )
}

fn atom(connection: &mut X11Connection, name: &[u8]) -> X11Atom {
    connection
        .intern_atom(&X11AtomName::new(name.to_vec()).unwrap(), false)
        .unwrap()
        .unwrap()
}

fn words(connection: &mut X11Connection, id: u32, name: &[u8], kind: &[u8]) -> Vec<u32> {
    let window = connection.peer_window(id).unwrap();
    let property = atom(connection, name);
    let kind = atom(connection, kind);
    connection
        .get_property(window, property, Some(kind), 0, PROPERTY_QUERY_WORDS, false)
        .unwrap()
        .data
        .map(|data| {
            data.encoded()
                .chunks_exact(WORD_BYTES)
                .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
                .collect()
        })
        .unwrap_or_default()
}

fn root_words(connection: &mut X11Connection, name: &[u8]) -> Vec<u32> {
    words(connection, connection.screen().root, name, b"CARDINAL")
}

fn names(connection: &mut X11Connection) -> Vec<String> {
    let root = connection.peer_window(connection.screen().root).unwrap();
    let property = atom(connection, b"_NET_DESKTOP_NAMES");
    let utf8 = atom(connection, b"UTF8_STRING");
    let data = connection
        .get_property(root, property, Some(utf8), 0, PROPERTY_QUERY_WORDS, false)
        .unwrap()
        .data
        .unwrap();
    data.encoded()
        .split(|byte| *byte == 0)
        .filter(|bytes| !bytes.is_empty())
        .map(|bytes| String::from_utf8(bytes.to_vec()).unwrap())
        .collect()
}

fn send(connection: &mut X11Connection, id: u32, name: &[u8], payload: [u32; 5]) {
    let root = connection.peer_window(connection.screen().root).unwrap();
    let window = connection.peer_window(id).unwrap();
    let message_type = atom(connection, name);
    connection
        .desktop_operation(X11DesktopOperation::SelectedClientMessage {
            destination: root,
            window,
            message_type,
            payload,
            event_mask: X11EventMask::from_bits(
                X11EventMask::SUBSTRUCTURE.bits() | X11EventMask::SUBSTRUCTURE_REDIRECT.bits(),
            )
            .unwrap(),
        })
        .unwrap();
    connection.synchronize().unwrap();
}

fn window(connection: &mut X11Connection, desktop: u32) -> X11Window {
    let (window, _) = connection
        .create_window(
            X11WindowGeometry {
                x: 60,
                y: 70,
                width: 160,
                height: 100,
            },
            X11EventMask::DEFAULT,
        )
        .unwrap();
    let property = atom(connection, b"_NET_WM_DESKTOP");
    let cardinal = atom(connection, b"CARDINAL");
    connection
        .change_property(
            window,
            property,
            cardinal,
            &X11PropertyData::from_words(vec![desktop]).unwrap(),
        )
        .unwrap();
    connection.map_window(window).unwrap();
    connection.synchronize().unwrap();
    window
}

#[test]
fn typed_workspace_settings_validate_bounds_names_and_display_identity() {
    assert!(WorkspaceSettings::new(0, vec![]).is_err());
    assert!(WorkspaceSettings::new(MAX_WORKSPACES + 1, vec![]).is_err());
    for value in [
        "".into(),
        "bad\0name".into(),
        "x".repeat(MAX_WORKSPACE_NAME_BYTES + 1),
    ] {
        assert!(WorkspaceSettings::new(1, vec![value]).is_err());
    }
    assert!(WorkspaceSettings::new(1, vec!["many".into(); MAX_WORKSPACES as usize + 1]).is_err());
    assert_eq!(
        WorkspaceSettings::new(2, vec!["日本語".into()])
            .unwrap()
            .names,
        ["日本語", "Workspace 2"]
    );
    assert_eq!(
        workspace_service_name(":42.1").unwrap(),
        "org.hextk.Workspaces.D42.S1"
    );
    assert!(workspace_service_name("remote:42").is_err());
}

#[test]
fn native_policy_relocates_clients_tracks_both_editors_and_persists_across_wm_restart() {
    let mut session = Session::new();
    session.seed();
    let mut client = session.start_wm();
    let initial = client.get().unwrap();
    assert_eq!(initial.settings.count, 3);
    assert!(client.insert(initial.revision, 3, "Fourth").is_err());
    assert!(
        client
            .apply(initial.revision, WorkspaceSettings::new(4, vec![]).unwrap())
            .is_err()
    );
    assert_eq!(client.get().unwrap(), initial);
    assert_eq!(initial.settings.names[1], "二");
    let mut observer = session.observer();
    let root = observer.screen().root;
    let regular = window(&mut observer, 2);
    let sticky = window(&mut observer, STICKY);
    until("managed clients", || {
        words(&mut observer, root, b"_NET_CLIENT_LIST", b"WINDOW").contains(&regular.id())
    });
    send(
        &mut observer,
        root,
        b"_NET_CURRENT_DESKTOP",
        [2, 0, 0, 0, 0],
    );
    until("selected last workspace", || {
        root_words(&mut observer, b"_NET_CURRENT_DESKTOP") == [2]
    });
    let changed = client
        .apply(
            initial.revision,
            WorkspaceSettings::new(2, vec!["Main".into(), "二".into()]).unwrap(),
        )
        .unwrap();
    assert_eq!(changed.current, 1);
    assert_eq!(changed.settings.names[4], "Remember fifth");
    assert_eq!(root_words(&mut observer, b"_NET_NUMBER_OF_DESKTOPS"), [2]);
    assert_eq!(names(&mut observer), ["Main", "二"]);
    assert_eq!(
        words(&mut observer, regular.id(), b"_NET_WM_DESKTOP", b"CARDINAL"),
        [1]
    );
    assert_eq!(
        words(&mut observer, sticky.id(), b"_NET_WM_DESKTOP", b"CARDINAL"),
        [STICKY]
    );
    assert_eq!(root_words(&mut observer, b"_NET_WORKAREA").len(), 8);
    assert!(
        client
            .apply(
                initial.revision,
                WorkspaceSettings::new(2, vec!["stale".into()]).unwrap()
            )
            .unwrap_err()
            .to_string()
            .contains("Conflict")
    );
    // A new independent pager observes the same acknowledged state.
    let mut pager = session.observer();
    assert_eq!(names(&mut pager), ["Main", "二"]);
    assert_eq!(root_words(&mut pager, b"_NET_CURRENT_DESKTOP"), [1]);
    send(
        &mut observer,
        root,
        b"_NET_NUMBER_OF_DESKTOPS",
        [5, 0, 0, 0, 0],
    );
    observer.synchronize().unwrap();
    assert_eq!(root_words(&mut observer, b"_NET_NUMBER_OF_DESKTOPS"), [2]);
    send(
        &mut observer,
        root,
        b"_NET_NUMBER_OF_DESKTOPS",
        [3, 0, 0, 0, 0],
    );
    until("WM-side count reaches persistent policy", || {
        client.get().is_ok_and(|state| state.settings.count == 3)
    });
    until("saved inactive name restored", || {
        names(&mut observer)
            .get(2)
            .is_some_and(|name| name == "Three")
    });
    let property = atom(&mut observer, b"_NET_DESKTOP_NAMES");
    let utf8 = atom(&mut observer, b"UTF8_STRING");
    let peer = observer.peer_window(root).unwrap();
    observer
        .change_peer_property(
            peer,
            property,
            utf8,
            &X11PropertyData::from_bytes(b"WM Rename\0Two\0Three\0".to_vec()).unwrap(),
        )
        .unwrap();
    observer.synchronize().unwrap();
    until("WM-side names persisted", || {
        client
            .get()
            .is_ok_and(|state| state.settings.names[0] == "WM Rename")
    });
    let mut legacy = session.channel("xfwm4");
    legacy
        .set(
            "/general/workspace_names",
            strings(&[
                "Settings A",
                "Settings B",
                "Settings C",
                "Settings D",
                "Settings E",
            ]),
        )
        .unwrap();
    until("legacy settings rename reaches pagers", || {
        names(&mut observer)
            .first()
            .is_some_and(|name| name == "Settings A")
    });
    legacy.set("/general/workspace_count", V::I32(3)).unwrap();
    until("legacy settings count reaches WM", || {
        root_words(&mut observer, b"_NET_NUMBER_OF_DESKTOPS") == [3]
    });
    let saved = client.get().unwrap();
    assert_eq!(
        legacy.get("/untouched").unwrap(),
        Some(V::String("preserve".into()))
    );
    let check = words(&mut observer, root, b"_NET_SUPPORTING_WM_CHECK", b"WINDOW")[0];
    assert!(WorkspaceService::start_at(&session.address, &session.display, check).is_err());
    assert!(
        WorkspaceService::start_at(&session.address, ":65000", check).is_err(),
        "another display must not race the shared settings record on the same bus"
    );
    session.wm.take();
    let mut restarted = session.start_wm();
    let restored = restarted.get().unwrap();
    assert_eq!(restored.settings, saved.settings);
    assert_eq!(restored.revision, saved.revision);
    assert!(
        client.get().is_err(),
        "old client accepted a replacement service owner"
    );
    assert_eq!(names(&mut observer), saved.settings.names[..3]);
}

#[test]
fn retained_helper_coexists_invalid_edits_preserve_state_and_protocol_rejects_bad_calls() {
    let mut session = Session::new();
    session.seed();
    let mut client = session.start_wm();
    session.start_retained();
    let initial = client.get().unwrap();
    let changed = client
        .apply(
            initial.revision,
            WorkspaceSettings::new(2, vec!["Alpha".into(), "Beta".into()]).unwrap(),
        )
        .unwrap();
    let mut observer = session.observer();
    let stable = Instant::now();
    while stable.elapsed() < Duration::from_secs(2) {
        assert_eq!(client.get().unwrap().settings, changed.settings);
        assert_eq!(names(&mut observer), ["Alpha", "Beta"]);
        std::thread::sleep(STEP);
    }
    let mut canonical = session.channel(WORKSPACE_CHANNEL);
    let saved = canonical.get(WORKSPACE_STATE_PROPERTY).unwrap().unwrap();
    canonical
        .set(WORKSPACE_STATE_PROPERTY, V::Bool(true))
        .unwrap();
    assert!(client.get().is_err());
    assert_eq!(names(&mut observer), ["Alpha", "Beta"]);
    canonical.set(WORKSPACE_STATE_PROPERTY, saved).unwrap();
    until("valid configuration restored", || client.get().is_ok());
    let service = workspace_service_name(&session.display).unwrap();
    let mut wire = session.connection();
    let introspect = wire
        .call(
            &service,
            WORKSPACE_PATH,
            "org.freedesktop.DBus.Introspectable",
            "Introspect",
            vec![],
        )
        .unwrap();
    assert_eq!(introspect.kind, BusMessageKind::MethodReturn);
    for method in ["Apply", "GetState"] {
        let rejected = wire
            .call(
                &service,
                WORKSPACE_PATH,
                WORKSPACE_INTERFACE,
                method,
                vec![BusValue::String("wrong".into())],
            )
            .unwrap();
        assert_eq!(
            rejected.error_name.as_deref(),
            Some("org.freedesktop.DBus.Error.InvalidArgs")
        );
    }
    session.settings.take();
    let state = client.get().unwrap();
    let after = client
        .apply(
            state.revision,
            WorkspaceSettings::new(3, vec!["Native only".into(), "Two".into(), "Three".into()])
                .unwrap(),
        )
        .unwrap();
    assert_eq!(after.settings.count, 3);
    assert_eq!(names(&mut observer), ["Native only", "Two", "Three"]);
}

#[test]
fn native_workspace_editor_loads_and_applies_through_the_shared_policy() {
    let mut session = Session::new();
    session.seed();
    let mut client = session.start_wm();
    let log = std::fs::File::create(session.directory.join("editor.log")).unwrap();
    let mut editor = Process(
        session
            .command(DESKTOP)
            .args(["--workspace-preferences", "--duration", "60", "--config"])
            .arg(session.directory.join("scales.json"))
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let mut id = String::new();
    until("native workspace editor visible", || {
        assert!(editor.0.try_wait().unwrap().is_none());
        let output = session
            .command("xdotool")
            .args([
                "search",
                "--onlyvisible",
                "--name",
                "^Workspaces — Hexface$",
            ])
            .output()
            .unwrap();
        if output.status.success() {
            id = String::from_utf8(output.stdout)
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
    // Scale-one fixture: the second entry is white only after the initial three names load.
    let entry_pixel = |x: usize, y: usize| {
        let capture = session
            .command("xwd")
            .args(["-id", &id, "-silent"])
            .output()
            .unwrap()
            .stdout;
        if capture.len() < XWD_HEADER_BYTES {
            return [0, 0, 0];
        }
        let word = |index: usize| {
            u32::from_be_bytes(
                capture[index * WORD_BYTES..index * WORD_BYTES + WORD_BYTES]
                    .try_into()
                    .unwrap(),
            ) as usize
        };
        let offset = word(0)
            + word(XWD_COLOR_COUNT_FIELD) * XWD_COLOR_ENTRY_BYTES
            + y * word(XWD_STRIDE_FIELD)
            + x * PIXEL_BYTES;
        capture[offset..offset + 3].try_into().unwrap()
    };
    until("native workspace editor loaded", || {
        entry_pixel(300, 125) == [255, 255, 255]
    });
    let tool = |args: &[&str]| {
        let output = session.command("xdotool").args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    tool(&["windowactivate", "--sync", &id]);
    tool(&[
        "mousemove",
        "--window",
        &id,
        "150",
        "53",
        "click",
        "1",
        "key",
        "ctrl+a",
        "type",
        "--clearmodifiers",
        "2",
    ]);
    tool(&["key", "Tab"]);
    until("count edit hides third workspace row", || {
        entry_pixel(300, 160) != [255, 255, 255]
    });
    tool(&[
        "mousemove",
        "--window",
        &id,
        "150",
        "92",
        "click",
        "1",
        "key",
        "ctrl+a",
        "type",
        "--clearmodifiers",
        "Editor Desk",
    ]);
    tool(&["key", "Tab"]);
    tool(&["mousemove", "--window", &id, "90", "186", "click", "1"]);
    until(
        "native editor applies acknowledged workspace policy",
        || {
            client.get().is_ok_and(|state| {
                state.settings.count == 2 && state.settings.names[0] == "Editor Desk"
            })
        },
    );
    assert_eq!(names(&mut session.observer()), ["Editor Desk", "二"]);
}

#[test]
fn acknowledgement_timeout_keeps_saved_intent_pending_until_the_wm_catches_up() {
    let session = Session::new();
    session.seed();
    let mut wm = session.observer();
    let (support, _) = wm
        .create_window(
            X11WindowGeometry {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            X11EventMask::DEFAULT,
        )
        .unwrap();
    let root = wm.peer_window(wm.screen().root).unwrap();
    let check = atom(&mut wm, b"_NET_SUPPORTING_WM_CHECK");
    let window_type = atom(&mut wm, b"WINDOW");
    wm.change_peer_property(
        root,
        check,
        window_type,
        &X11PropertyData::from_words(vec![support.id()]).unwrap(),
    )
    .unwrap();
    let count_property = atom(&mut wm, b"_NET_NUMBER_OF_DESKTOPS");
    let cardinal = atom(&mut wm, b"CARDINAL");
    wm.change_peer_property(
        root,
        count_property,
        cardinal,
        &X11PropertyData::from_words(vec![3]).unwrap(),
    )
    .unwrap();
    let current = atom(&mut wm, b"_NET_CURRENT_DESKTOP");
    wm.change_peer_property(
        root,
        current,
        cardinal,
        &X11PropertyData::from_words(vec![0]).unwrap(),
    )
    .unwrap();
    let selection = atom(&mut wm, b"WM_S0");
    wm.set_selection_owner(selection, Some(support), 0).unwrap();
    wm.synchronize().unwrap();
    let _policy =
        WorkspaceService::start_at(&session.address, &session.display, support.id()).unwrap();
    let mut client = WorkspaceClient::connect(session.connection(), &session.display).unwrap();
    until("isolated policy ready", || client.get().is_ok());
    let initial = client.get().unwrap();
    let result = client.apply(
        initial.revision,
        WorkspaceSettings::new(2, vec!["Pending one".into(), "Pending two".into()]).unwrap(),
    );
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("acknowledgement expired")
    );
    let mut canonical = session.channel(WORKSPACE_CHANNEL);
    let V::Array(saved) = canonical.get(WORKSPACE_STATE_PROPERTY).unwrap().unwrap() else {
        panic!("atomic workspace state");
    };
    assert_eq!(saved[STORED_COUNT_FIELD], V::U32(2));
    assert_eq!(root_words(&mut wm, b"_NET_NUMBER_OF_DESKTOPS"), [3]);
    wm.change_peer_property(
        root,
        count_property,
        cardinal,
        &X11PropertyData::from_words(vec![2]).unwrap(),
    )
    .unwrap();
    wm.synchronize().unwrap();
    until("pending intent survives until acknowledgement", || {
        client.get().is_ok_and(|state| {
            state.settings.count == 2 && state.settings.names[0] == "Pending one"
        })
    });
    assert_eq!(names(&mut wm), ["Pending one", "Pending two"]);
    assert_eq!(
        session
            .channel("xfwm4")
            .get("/general/workspace_count")
            .unwrap(),
        Some(V::I32(2))
    );
}

#[test]
fn first_start_preserves_nondefault_legacy_settings_with_the_retained_helper_running() {
    let mut session = Session::new();
    session.seed();
    let mut legacy = session.channel("xfwm4");
    legacy.set("/general/workspace_count", V::I32(6)).unwrap();
    legacy
        .set(
            "/general/workspace_names",
            strings(&[
                "Migrate one",
                "Migrate two",
                "Migrate three",
                "Migrate four",
                "Migrate five",
                "Migrate six",
            ]),
        )
        .unwrap();
    session.start_retained();
    let mut client = session.start_wm();
    let state = client.get().unwrap();
    assert_eq!(state.settings.count, 3);
    assert_eq!(state.settings.names[5], "Migrate six");
    assert_eq!(
        root_words(&mut session.observer(), b"_NET_NUMBER_OF_DESKTOPS"),
        [3]
    );
    until(
        "legacy count reflects completed first-start migration",
        || legacy.get("/general/workspace_count").unwrap() == Some(V::I32(3)),
    );
    assert_eq!(
        names(&mut session.observer()),
        state.settings.names[..3]
    );
}
