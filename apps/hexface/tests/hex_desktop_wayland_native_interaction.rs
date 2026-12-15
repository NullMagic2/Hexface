//! Module: hexface.tests.hex_desktop_wayland_native_interaction
//! Purpose: Independently exercise native menus, caption pixels, clipboard and completed drops.
//! Created: 2026-12-11
//! Architecture: An explicitly private Sway fixture, raw-protocol Python peer, Grim and a delayed
//! file-manager service observe the installed-SDK application. Only temporary fixture files move.
use hexface::{
    desktop_bus::{BusMessageKind as K, BusValue as B, DesktopBusConnection},
    desktop_shell::DesktopComponentPreferences,
    hex_desktop::policy::file_uri,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
const PROGRAM: &str = env!("CARGO_BIN_EXE_hex-desktop");
const WAIT: Duration = Duration::from_secs(12);
const COPIED: &str = "x-special/gnome-copied-files";
const URI_LIST: &str = "text/uri-list";

fn root() -> PathBuf {
    assert_eq!(std::env::var("HEXTK_WAYLAND_PRIVATE").as_deref(), Ok("1"));
    assert!(std::env::var_os("DISPLAY").is_none());
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap())
        .canonicalize()
        .unwrap();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(runtime.parent(), Some(home.as_path()));
    assert!(
        home.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("hextk-private-wayland-")
    );
    for name in [
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
    ] {
        let path = PathBuf::from(std::env::var_os(name).unwrap())
            .canonicalize()
            .unwrap();
        assert!(
            path.starts_with(&home) && path != home,
            "{name} is not an owned private fixture root"
        );
    }
    runtime
}

fn read(path: &Path) -> Value {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null)
}

struct Peer {
    root: PathBuf,
    child: Child,
    sequence: u64,
}
impl Peer {
    fn new() -> Self {
        let root = root().join("independent-desktop-peer");
        fs::create_dir_all(&root).unwrap();
        let mut child = Command::new("/usr/bin/python3")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../apps/hexface/tests/fixtures/wayland_input_peer.py"
            ))
            .arg(&root)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "ready");
        Self {
            root,
            child,
            sequence: 0,
        }
    }
    fn status(&self) -> Value {
        read(&self.root.join("status.json"))
    }
    fn until(&mut self, predicate: impl Fn(&Value) -> bool) -> Value {
        let until = Instant::now() + WAIT;
        loop {
            let value = self.status();
            if predicate(&value) {
                return value;
            }
            assert!(
                self.child.try_wait().unwrap().is_none(),
                "independent peer exited: {value}"
            );
            assert!(Instant::now() < until, "independent peer timeout: {value}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn command(&mut self, mut value: Value) -> u64 {
        self.sequence += 1;
        let sequence = self.sequence;
        value["sequence"] = json!(sequence);
        let path = self.root.join("command.tmp");
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        fs::rename(path, self.root.join("command.json")).unwrap();
        self.until(|v| v["command"] == sequence);
        sequence
    }
    fn key(&mut self, key: u32, mods: u32) {
        self.command(json!({"op":"key","key":key,"mods":mods}));
    }
    fn pointer(&mut self, op: &str, output: &str, point: [u32; 2], size: [u32; 2], button: u32) {
        self.command(json!({"op":op,"output":output,"x":point[0],"y":point[1],"width":size[0],"height":size[1],"button":button}));
    }
    fn focus(&mut self, hold: bool) {
        let before = self.status()["serial"].clone();
        self.pointer("press", "HEADLESS-2", [20, 20], [534, 400], 272);
        self.until(|v| v["serial"] != before);
        if !hold {
            self.command(json!({"op":"button","output":"HEADLESS-2","state":0}));
        }
    }
    fn finished(&self, source: u64) -> bool {
        self.status()["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["source"] == source && v["event"] == "finished")
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Ok(path) = std::env::var("HEXTK_WAYLAND_EVIDENCE") {
            let path = PathBuf::from(path);
            let _ = fs::create_dir_all(&path);
            let _ = fs::copy(
                self.root.join("status.json"),
                path.join("peer-final-status.json"),
            );
        }
    }
}

struct App {
    root: PathBuf,
    desktop: PathBuf,
    status: PathBuf,
    child: Child,
}
impl App {
    fn start() -> Self {
        let root = root().join("desktop-inventory");
        let desktop = root.join("Desktop");
        fs::create_dir_all(&desktop).unwrap();
        let config = root.join("scales.json");
        DesktopComponentPreferences {
            desktop_directory: Some(desktop.clone()),
            ..Default::default()
        }
        .save(&DesktopComponentPreferences::path_for(&config))
        .unwrap();
        fs::write(
            desktop.join("native $ literal.txt"),
            b"native clipboard preimage",
        )
        .unwrap();
        let uri = file_uri(&desktop.join("native $ literal.txt")).unwrap();
        use hexface::hex_desktop::{
            icon_grid::Cell,
            icon_positions::{Document, Monitor, Position},
        };
        let other = desktop.join("second.txt");
        fs::write(&other, b"selection fixture").unwrap();
        let second = file_uri(&other).unwrap();
        let dir = PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap()).join("xfce4/desktop");
        fs::create_dir_all(&dir).unwrap();
        let mut doc = Document::default();
        let index = doc
            .ensure(
                Monitor {
                    id: "HEADLESS-1".into(),
                    display_name: "HEADLESS-1".into(),
                    geometry: [0, 0, 640, 320],
                },
                true,
            )
            .unwrap();
        for (name, col) in [(&uri, 1), (&second, 2)] {
            doc.configs[index].icons.insert(
                name.clone(),
                Position {
                    cell: Cell { row: 0, col },
                    last_seen: 0,
                },
            );
        }
        fs::write(dir.join("icons.screen0.yaml"), doc.encode().unwrap()).unwrap();
        fs::write(
            config.with_extension("hex-desktop-metadata.json"),
            serde_json::to_vec(&json!({"version":1,"items":{(uri):{"monitor":"HEADLESS-1"},(second):{"monitor":"HEADLESS-1"}}}))
                .unwrap(),
        )
        .unwrap();
        let status = root.join("status.json");
        let log = fs::File::create(root.join("desktop.log")).unwrap();
        // Exercise the actual installed login path in the independent inventory.
        let session = env!("CARGO_BIN_EXE_hextk-desktop-session");
        let prefix = root.join("prefix");
        let base = hexface::desktop_installation::DesktopComponentInstallation::new(
            &prefix,
            &PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap()),
            &PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap()),
            &config,
        )
        .unwrap();
        let managed = hexface::session_manager::ManagedSessionInstallation::new(base);
        managed.install(Path::new(session), None).unwrap();
        managed
            .select_desktop_platform(
                hexface::hex_desktop::wayland_platform::DesktopPlatform::Wayland,
            )
            .unwrap();
        managed
            .select_backend(hexface::session_manager::SessionBackend::Native)
            .unwrap();
        let child = Command::new(prefix.join("bin/hextk-desktop-session"))
            .args(["--start-session", "--config"])
            .arg(&config)
            .arg("--status-file")
            .arg(&status)
            .args(["--duration", "120"])
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        Self {
            root,
            desktop,
            status,
            child,
        }
    }
    fn state(&self) -> Value {
        read(&self.status)
    }
    fn until(&mut self, predicate: impl Fn(&Value) -> bool) -> Value {
        let until = Instant::now() + WAIT;
        loop {
            let value = self.state();
            if predicate(&value) {
                return value;
            }
            assert!(
                self.child.try_wait().unwrap().is_none(),
                "desktop exited: {}",
                fs::read_to_string(self.root.join("desktop.log")).unwrap()
            );
            assert!(Instant::now() < until, "desktop timeout: {value}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn background(&mut self) -> (u64, [u32; 2]) {
        let state = self.until(|s| {
            s["surfaces"].as_array().is_some_and(|a| {
                a.iter().any(|t| {
                    t["output"]
                        == s["outputs"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|o| o["name"] == "HEADLESS-1")
                            .unwrap()["id"]
                })
            })
        });
        let output = state["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["name"] == "HEADLESS-1")
            .unwrap();
        let ticket = state["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["output"] == output["id"])
            .unwrap();
        (
            ticket["id"].as_u64().unwrap(),
            [
                ticket["logical_size"][0].as_u64().unwrap() as u32,
                ticket["logical_size"][1].as_u64().unwrap() as u32,
            ],
        )
    }
    fn click_blank(&mut self, peer: &mut Peer, button: u32) {
        let (_, size) = self.background();
        let point = [size[0] - 20, size[1] - 20];
        peer.pointer("press", "HEADLESS-1", point, size, button);
        peer.pointer("release", "HEADLESS-1", point, size, button);
    }
    fn quit(&mut self) {
        let result = Command::new(PROGRAM)
            .args(["--backend", "wayland", "--quit"])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let until = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Ok(path) = std::env::var("HEXTK_WAYLAND_EVIDENCE") {
            let path = PathBuf::from(path);
            let _ = fs::create_dir_all(&path);
            for (from, to) in [
                ("desktop.log", "app.log"),
                ("status.json", "app-final-status.json"),
                ("caption.png", "caption-125.png"),
                ("desktop.png", "desktop-125.png"),
                ("selected.png", "selected-125.png"),
            ] {
                let _ = fs::copy(self.root.join(from), path.join(to));
            }
        }
    }
}

fn menu<'a>(value: &'a Value, depth: usize) -> &'a Value {
    &value["interaction"]["menus"].as_array().unwrap()[depth]
}
fn select_menu(app: &mut App, peer: &mut Peer, depth: usize, text: &str) {
    let state = app.until(|s| {
        s["interaction"]["menus"]
            .as_array()
            .is_some_and(|a| a.len() > depth)
    });
    let rows = menu(&state, depth)["rows"].as_array().unwrap();
    let target = rows
        .iter()
        .position(|r| {
            r["enabled"] == true
                && r["label"]
                    .as_str()
                    .is_some_and(|label| label.contains(text))
        })
        .unwrap_or_else(|| panic!("missing enabled menu row {text}: {rows:?}"));
    let count = rows[..target]
        .iter()
        .filter(|row| row["enabled"] == true)
        .count();
    peer.key(102, 0);
    for step in 0..count {
        let selected = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row["enabled"] == true)
            .nth(step)
            .unwrap()
            .0;
        app.until(|s| menu(s, depth)["selected"] == selected);
        peer.key(108, 0);
    }
    app.until(|s| menu(s, depth)["selected"] == target);
}

fn apps_fixture() {
    let _private_root = root();
    let config = PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap()).join("menus");
    let data = PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap()).join("applications");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&data).unwrap();
    let menu = "<Menu><Name>Applications</Name><DefaultAppDirs/><Menu><Name>Native tools</Name><Include><Filename>native-fixture.desktop</Filename></Include></Menu></Menu>";
    for name in ["xfce-applications.menu", "applications.menu"] {
        fs::write(config.join(name), menu).unwrap();
    }
    fs::write(data.join("native-fixture.desktop"),"[Desktop Entry]\nType=Application\nName=Native test utility\nExec=/usr/bin/true\nTerminal=false\n").unwrap();
}

fn capture(path: &Path, scale: f64) -> hexface::png::DecodedPng {
    let result = Command::new(std::env::var_os("HEXTK_GRIM").unwrap())
        .args(["-o", "HEADLESS-1", "-s", &scale.to_string()])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let image = hexface::png::decode_png_rgba(
        &fs::read(path).unwrap(),
        hexface::png::PngDecodeOptions::pixbuf(),
    )
    .unwrap();
    image
}

fn outlined_icon(path: &Path, bounds: &Value, scale: f64) {
    let image = capture(path, scale);
    let edge = |index: usize| bounds[index].as_f64().unwrap();
    // Below the 48px artwork, the white face and black edge must both
    // survive compositing. Neither the file artwork nor menus enter the crop.
    let mut white = 0;
    let mut black = 0;
    for y in ((edge(1) + 54.) * scale) as u32..((edge(1) + edge(3)) * scale) as u32 {
        for x in (edge(0) * scale) as u32..((edge(0) + edge(2)) * scale) as u32 {
            let p = image.pixels()[(y * image.dimensions().width() + x) as usize];
            if p.red.min(p.green).min(p.blue) > 225 {
                white += 1;
            }
            if p.red.max(p.green).max(p.blue) < 32 {
                black += 1;
            }
        }
    }
    assert!(
        white > 40 && black > 40,
        "desktop icon caption has {white} white and {black} black pixels"
    );
}

fn captions(state: &Value, path: &Path, scale: f64) {
    let image = capture(path, scale);
    let dimensions = image.dimensions();
    let rows = state["interaction"]["menus"].as_array().unwrap();
    let leaf = rows.last().unwrap();
    let mut origin = [0i64; 2];
    let mut surface = leaf["surface"].as_u64().unwrap();
    while let Some(menu) = rows.iter().find(|m| m["surface"] == surface) {
        origin[0] += menu["placement"]["position"][0].as_i64().unwrap();
        origin[1] += menu["placement"]["position"][1].as_i64().unwrap();
        surface = menu["parent"].as_u64().unwrap();
    }
    let x = ((origin[0] + 10).max(0) as f64 * scale) as u32;
    let y = ((origin[1] + 4).max(0) as f64 * scale) as u32;
    let width = (220.0 * scale) as u32;
    let height = (24.0 * scale) as u32;
    let mut dark = 0;
    let mut light = 0;
    let mut longest = 0;
    for py in y..(y + height).min(dimensions.height()) {
        let mut run = 0;
        for px in x..(x + width).min(dimensions.width()) {
            let p = image.pixels()[(py * dimensions.width() + px) as usize];
            if p.red < 160 && p.green < 160 && p.blue < 160 {
                dark += 1;
                run += 1;
                longest = longest.max(run);
            } else {
                run = 0;
                if p.red > 200 && p.green > 200 && p.blue > 200 {
                    light += 1;
                }
            }
        }
    }
    assert!(
        dark > 30 && light > 200 && longest < (60.0 * scale) as usize,
        "Unreadable/solid caption crop: dark={dark}, light={light}, longest={longest}"
    );
}

struct FileManager {
    calls: Arc<Mutex<Vec<Value>>>,
    permit: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl FileManager {
    fn new() -> Self {
        let mut bus = DesktopBusConnection::connect_session().unwrap();
        assert_eq!(bus.request_name("org.xfce.FileManager", 4).unwrap(), 1);
        let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let recorded = calls.clone();
        let permit = Arc::new(AtomicBool::new(true));
        let allowed = permit.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let ending = stop.clone();
        let private_root = root();
        let thread = std::thread::spawn(move || {
            let mut pending: Vec<(usize, String, Vec<PathBuf>, Vec<PathBuf>)> = vec![];
            while !ending.load(Ordering::SeqCst) {
                if allowed.load(Ordering::SeqCst) {
                    for (index, method, sources, targets) in pending.drain(..) {
                        for (source, target) in sources.iter().zip(&targets) {
                            assert!(source.canonicalize().unwrap().starts_with(&private_root));
                            assert!(
                                target
                                    .parent()
                                    .unwrap()
                                    .canonicalize()
                                    .unwrap()
                                    .starts_with(&private_root)
                            );
                            assert!(
                                matches!(fs::symlink_metadata(target),Err(error) if error.kind()==std::io::ErrorKind::NotFound)
                            );
                            if method == "CopyTo" {
                                fs::copy(source, target).unwrap();
                            } else {
                                fs::rename(source, target).unwrap();
                            }
                        }
                        recorded.lock().unwrap()[index]["completed"] = json!(true);
                    }
                }
                let Some(message) = bus.receive(Duration::from_millis(10)).unwrap() else {
                    continue;
                };
                if message.kind != K::MethodCall {
                    continue;
                }
                let method = message.member.as_deref().unwrap_or("");
                if !["CopyTo", "MoveInto"].contains(&method) {
                    bus.reply_error(&message, "org.freedesktop.DBus.Error.UnknownMethod", vec![])
                        .unwrap();
                    continue;
                }
                let strings = |value: &B| -> Vec<String> {
                    if let B::Array {
                        element_signature,
                        values,
                    } = value
                    {
                        assert_eq!(element_signature, "s");
                        values
                            .iter()
                            .map(|v| {
                                if let B::String(s) = v {
                                    s.clone()
                                } else {
                                    panic!("fixture URI array")
                                }
                            })
                            .collect()
                    } else {
                        panic!("fixture URI list")
                    }
                };
                let sources = strings(&message.body[1])
                    .iter()
                    .map(|s| hexface::uri_launcher::file_uri_path(s).unwrap())
                    .collect::<Vec<_>>();
                let targets = if method == "CopyTo" {
                    strings(&message.body[2])
                        .iter()
                        .map(|s| hexface::uri_launcher::file_uri_path(s).unwrap())
                        .collect::<Vec<_>>()
                } else {
                    let B::String(uri) = &message.body[2] else {
                        panic!("fixture destination")
                    };
                    let folder = hexface::uri_launcher::file_uri_path(uri).unwrap();
                    sources
                        .iter()
                        .map(|p| folder.join(p.file_name().unwrap()))
                        .collect()
                };
                let mut entries = recorded.lock().unwrap();
                let index = entries.len();
                entries.push(
                    json!({"method":method,"sources":sources,"targets":targets,"completed":false}),
                );
                drop(entries);
                bus.reply(&message, vec![]).unwrap();
                pending.push((index, method.into(), sources, targets));
            }
        });
        Self {
            calls,
            permit,
            stop,
            thread: Some(thread),
        }
    }
    fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
    fn until(&self, count: usize, completed: bool) {
        let until = Instant::now() + WAIT;
        loop {
            let calls = self.calls.lock().unwrap().clone();
            if calls.len() == count && (!completed || calls.last().unwrap()["completed"] == true) {
                return;
            }
            assert!(Instant::now() < until, "FileManager timeout: {calls:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
impl Drop for FileManager {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

#[test]
#[ignore = "requires private headless Sway, virtual-input protocols and Grim; never a host session"]
fn native_inventory_has_readable_nested_menus_clipboard_and_postcondition_fenced_drops() {
    apps_fixture();
    let backend = FileManager::new();
    let mut peer = Peer::new();
    let mut app = App::start();
    let interactive = |s: &Value| {
        s["managed_session"]["ready"] == true
            && s["interaction"]["file_count"].as_u64().unwrap_or(0) >= 1
            && s["interaction"]["views"]
                .as_array()
                .is_some_and(|a| a.len() == 2)
            && s["capability_manifest"]["features"]
                .as_array()
                .is_some_and(|a| {
                    a.iter()
                        .any(|r| r["id"] == "applications-menu" && r["available"] == true)
                })
    };
    let initial = app.until(interactive);
    assert_eq!(initial["managed_session"]["compositor"], "external");
    let pid = initial["process_id"].as_u64().unwrap();
    let children =
        fs::read_to_string(format!("/proc/{0}/task/{0}/children", app.child.id())).unwrap();
    assert!(
        children
            .split_whitespace()
            .any(|p| p.parse::<u64>().ok() == Some(pid))
    );
    assert!(
        Command::new("/usr/bin/kill")
            .args(["-KILL", &pid.to_string()])
            .status()
            .unwrap()
            .success()
    );
    let fresh = app.until(|s| s["managed_session"]["generation"] == 1 && interactive(s));
    assert_ne!(fresh["process_id"], pid);
    assert_eq!(fresh["managed_session"]["x11_roles_started"], false);
    let result = Command::new(std::env::var_os("HEXTK_SWAYMSG").unwrap())
        .args(["output", "HEADLESS-1", "scale", "1.25"])
        .output()
        .unwrap();
    assert!(result.status.success());
    app.until(|s| {
        s["surfaces"]
            .as_array()
            .is_some_and(|a| a.iter().any(|t| t["scale_120"] == 150))
    });
    let (_, size) = app.background();
    for point in [
        [2, 2],
        [size[0] - 2, 2],
        [2, size[1] - 2],
        [size[0] - 2, size[1] - 2],
    ] {
        peer.pointer("press", "HEADLESS-1", point, size, 273);
        peer.pointer("release", "HEADLESS-1", point, size, 273);
        app.until(|s| {
            s["interaction"]["menus"]
                .as_array()
                .is_some_and(|a| a.len() == 1)
                && s["pending_buffers"].as_array().is_some_and(Vec::is_empty)
        });
        peer.key(1, 0);
        app.until(|s| {
            s["interaction"]["menus"]
                .as_array()
                .is_some_and(Vec::is_empty)
        });
    }
    assert_eq!(backend.count(), 0);
    app.click_blank(&mut peer, 273);
    app.until(|s| {
        s["interaction"]["menus"]
            .as_array()
            .is_some_and(|a| a.len() == 1)
    });
    select_menu(&mut app, &mut peer, 0, "Applications");
    peer.key(106, 0);
    app.until(|s| {
        s["interaction"]["menus"]
            .as_array()
            .is_some_and(|a| a.len() == 2)
    });
    select_menu(&mut app, &mut peer, 1, "Native tools");
    peer.key(106, 0);
    let nested = app.until(|state| {
        let Some(menus) = state["interaction"]["menus"].as_array() else {
            return false;
        };
        menus.len() == 3
            && menus.iter().all(|menu| {
                state["surfaces"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|surface| surface["id"] == menu["surface"])
            })
            && state["pending_buffers"]
                .as_array()
                .is_some_and(Vec::is_empty)
    });
    assert!(
        menu(&nested, 2)["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["label"] == "Native test utility")
    );
    captions(&nested, &app.root.join("caption.png"), 1.25);
    peer.key(1, 0);
    app.until(|s| {
        s["interaction"]["menus"]
            .as_array()
            .is_some_and(Vec::is_empty)
    });
    app.click_blank(&mut peer, 273);
    select_menu(&mut app, &mut peer, 0, "Windows");
    peer.key(106, 0);
    let windows = app.until(|s| {
        s["interaction"]["menus"]
            .as_array()
            .is_some_and(|a| a.len() == 2)
    });
    if windows["native_workspaces"]["available"] == false {
        assert!(
            menu(&windows, 1)["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["enabled"] == false
                    && r["label"]
                        .as_str()
                        .unwrap()
                        .contains("Workspace controls unavailable"))
        );
    }
    for window in windows["native_windows"]["items"].as_array().unwrap() {
        assert!(window["geometry"].is_null() && window["workspace"].is_null());
    }
    peer.key(1, 0);
    app.until(|s| {
        s["interaction"]["menus"]
            .as_array()
            .is_some_and(Vec::is_empty)
    });
    let (surface, size) = app.background();
    let state = app.until(|state| {
        state["interaction"]["views"]
            .as_array()
            .unwrap()
            .iter()
            .any(|view| {
                view["surface"] == surface
                    && view["items"]
                        .as_array()
                        .is_some_and(|items| !items.is_empty())
            })
    });
    let view = state["interaction"]["views"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["surface"] == surface)
        .unwrap();
    let uri = file_uri(&app.desktop.join("native $ literal.txt")).unwrap();
    let second = file_uri(&app.desktop.join("second.txt")).unwrap();
    let item = view["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == uri)
        .unwrap();
    // Saved column one leaves a hole in column zero, even after a fractional scale change.
    assert!(
        (104.0..245.0).contains(&item["bounds"][0].as_f64().unwrap()),
        "{view}"
    );
    let bounds = &item["bounds"];
    outlined_icon(&app.root.join("desktop.png"), bounds, 1.25);
    let point = [
        (bounds[0].as_f64().unwrap() + bounds[2].as_f64().unwrap() / 2.0) as u32,
        (bounds[1].as_f64().unwrap() + 20.0) as u32,
    ];
    peer.pointer("press", "HEADLESS-1", point, size, 272);
    peer.pointer("release", "HEADLESS-1", point, size, 272);
    let painted = |s: &Value, id: &str, selected: bool, cursor: bool| {
        s["interaction"]["views"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| {
                v["surface"] == surface
                    && v["items"].as_array().unwrap().iter().any(|i| {
                        i["id"] == id
                            && i["native_selected"] == selected
                            && i["native_cursor"] == cursor
                    })
            })
    };
    app.until(|s| {
        painted(s, &uri, true, true) && s["pending_buffers"].as_array().is_some_and(Vec::is_empty)
    });
    outlined_icon(&app.root.join("selected.png"), bounds, 1.25);
    peer.key(106, 1); // Shift+Right
    app.until(|s| painted(s, &uri, true, false) && painted(s, &second, true, true));
    app.click_blank(&mut peer, 272);
    app.until(|s| painted(s, &uri, false, false) && painted(s, &second, false, true));
    peer.key(105, 0); // Left
    app.until(|s| painted(s, &uri, true, true) && painted(s, &second, false, false));
    peer.key(46, 4);
    app.until(|s| s["interaction"]["transfer"]["state"] == "copied");
    peer.focus(false);
    peer.until(|s| s["selection"].as_u64().unwrap_or(0) != 0);
    let sequence = peer.command(json!({"op":"receive","mime":COPIED}));
    let received = peer.until(|s| s["received_sequence"] == sequence);
    let expected = format!(
        "copy\n{}",
        file_uri(&app.desktop.join("native $ literal.txt")).unwrap()
    );
    assert_eq!(received["received_text"], expected);
    let incoming = app.root.join("incoming");
    fs::create_dir(&incoming).unwrap();
    let cut = incoming.join("clipboard $ cut.txt");
    fs::write(&cut, b"literal cut data").unwrap();
    peer.focus(false);
    let cut_uri = file_uri(&cut).unwrap();
    peer.command(json!({"op":"selection","representations":{(COPIED):format!("cut\n{cut_uri}\n"),(URI_LIST):format!("{cut_uri}\r\n")}}));
    app.click_blank(&mut peer, 272);
    peer.key(47, 4);
    backend.until(1, true);
    assert!(!cut.exists());
    assert_eq!(
        fs::read(app.desktop.join("clipboard $ cut.txt")).unwrap(),
        b"literal cut data"
    );
    for (action, name, method) in [
        (1, "drag $ copied.txt", "CopyTo"),
        (2, "drag $ moved.txt", "MoveInto"),
    ] {
        let source = incoming.join(name);
        fs::write(&source, b"independent native drop bytes").unwrap();
        let target = app.desktop.join(name);
        backend.permit.store(false, Ordering::SeqCst);
        let before = backend.count();
        peer.focus(true);
        peer.command(json!({"op":"drag","actions":action,"bytes":format!("{}\r\n",file_uri(&source).unwrap())}));
        let source_id = peer.status()["drag_source"].as_u64().unwrap();
        let (_, size) = app.background();
        peer.pointer(
            "move",
            "HEADLESS-1",
            [size[0] - 20, size[1] - 20],
            size,
            272,
        );
        peer.until(|s| s["drag_action"] == action);
        peer.command(json!({"op":"button","output":"HEADLESS-2","state":0}));
        backend.until(before + 1, false);
        std::thread::sleep(Duration::from_millis(250));
        assert!(!target.exists());
        assert!(
            !peer.finished(source_id),
            "drop finished at admission before filesystem completion"
        );
        assert_eq!(backend.count(), before + 1);
        backend.permit.store(true, Ordering::SeqCst);
        backend.until(before + 1, true);
        peer.until(|s| {
            s["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["source"] == source_id && e["event"] == "finished")
        });
        assert_eq!(fs::read(&target).unwrap(), b"independent native drop bytes");
        assert_eq!(source.exists(), action == 1);
        assert_eq!(
            backend.calls.lock().unwrap().last().unwrap()["method"],
            method
        );
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(backend.count(), before + 1);
    }
    // Removing a file while its popup is open must retire that popup.
    peer.focus(false);
    peer.pointer("press", "HEADLESS-1", point, size, 273);
    peer.pointer("release", "HEADLESS-1", point, size, 273);
    app.until(|s| {
        painted(s, &uri, true, true)
            && s["interaction"]["menus"]
                .as_array()
                .is_some_and(|a| a.len() == 1)
    });
    fs::remove_file(app.desktop.join("native $ literal.txt")).unwrap();
    app.until(|s| {
        s["interaction"]["menus"]
            .as_array()
            .is_some_and(Vec::is_empty)
    });
    if let Ok(path) = std::env::var("HEXTK_WAYLAND_EVIDENCE") {
        let path = PathBuf::from(path);
        fs::create_dir_all(&path).unwrap();
        fs::copy(app.root.join("caption.png"), path.join("caption-125.png")).unwrap();
        fs::write(
            path.join("native-inventory-status.json"),
            serde_json::to_vec_pretty(&nested).unwrap(),
        )
        .unwrap();
        fs::write(
            path.join("native-transfer-calls.json"),
            serde_json::to_vec_pretty(&*backend.calls.lock().unwrap()).unwrap(),
        )
        .unwrap();
        fs::write(
            path.join("native-peer-events.json"),
            serde_json::to_vec_pretty(&peer.status()).unwrap(),
        )
        .unwrap();
    }
    peer.command(json!({"op":"retire-layer"}));
    // Activate the actual desktop icon on whichever output owns special places.
    let desktop = app.until(|s| {
        s["interaction"]["views"].as_array().is_some_and(|views| {
            views.iter().any(|v| {
                v["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|i| i["id"] == "settings")
            })
        })
    });
    let (surface, bounds) = desktop["interaction"]["views"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|v| {
            v["items"]
                .as_array()?
                .iter()
                .find(|i| i["id"] == "settings")
                .map(|i| (&v["surface"], &i["bounds"]))
        })
        .unwrap();
    let ticket = desktop["surfaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == *surface)
        .unwrap();
    let output = desktop["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["id"] == ticket["output"])
        .unwrap()["name"]
        .as_str()
        .unwrap();
    let size = serde_json::from_value(ticket["logical_size"].clone()).unwrap();
    let point =
        [0, 1].map(|i| (bounds[i].as_f64().unwrap() + bounds[i + 2].as_f64().unwrap() / 2.) as u32);
    for _ in 0..2 {
        peer.pointer("press", output, point, size, 272);
        peer.pointer("release", output, point, size, 272);
    }
    app.until(|s| s["interaction"]["last_request"] == "settings-dashboard-requested");
    wait_window("org.hexface.Settings", true);
    // Escape clears a live search first. Only the second Escape should close it.
    peer.key(25, 0);
    peer.key(1, 0);
    std::thread::sleep(Duration::from_millis(350));
    assert!(compositor(&["-t", "get_tree"]).contains("org.hexface.Settings"));
    peer.key(1, 0);
    wait_window("org.hexface.Settings", false);
    app.quit();
    let stopped = app.state();
    assert_eq!(stopped["lifecycle"]["owned_shutdown"], true);
    // A new toplevel can reuse a destroyed clipboard offer's Wayland ID.
    // A managed restart would otherwise make the session appear healthy.
    assert_eq!(
        stopped["managed_session"]["generation"],
        desktop["managed_session"]["generation"],
        "desktop restarted while launching Settings: {}",
        fs::read_to_string(app.root.join("desktop.log")).unwrap()
    );
    assert_eq!(stopped["process_id"], desktop["process_id"]);
}

fn compositor(args: &[&str]) -> String {
    let result = Command::new(std::env::var_os("HEXTK_SWAYMSG").unwrap())
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}
fn wait_window(id: &str, visible: bool) {
    let until = Instant::now() + WAIT;
    while compositor(&["-t", "get_tree"]).contains(id) != visible {
        assert!(Instant::now() < until, "Expected {id} visible={visible}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "requires private headless Sway and virtual input with DISPLAY unset"]
fn settings_dashboard_filters_launches_and_rejects_retired_rows() {
    let runtime = root();
    let mut peer = Peer::new();
    let data = PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap()).join("applications");
    fs::create_dir_all(&data).unwrap();
    let path = data.join("probe.desktop");
    let receipt = runtime.join("launched");
    let probe = runtime.join("probe");
    fs::write(
        &probe,
        format!(
            "#!/bin/sh\ntest -z \"$DISPLAY\" || exit 2\necho ok >> '{}'\n",
            receipt.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&probe, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(&path,format!("[Desktop Entry]\nType=Application\nName=Probe\nCategories=Settings;X-XFCE-HardwareSettings;\nKeywords=zebra;\nExec={}\n",probe.display())).unwrap();
    fs::write(data.join("invalid.desktop"),"[Desktop Entry]\nType=Application\nName=Failed test\nCategories=Settings;\nExec=/usr/bin/false\nKeywords=quail;\n").unwrap();
    compositor(&["focus", "output", "HEADLESS-1"]);
    compositor(&["output", "HEADLESS-1", "scale", "1.25"]);
    let status = runtime.join("dashboard.json");
    let mut child = Command::new(env!("CARGO_BIN_EXE_hextk-desktop-session"))
        .args(["--settings-manager", "--duration", "55", "--status-file"])
        .arg(&status)
        .spawn()
        .unwrap();
    let until = |condition: fn(&Value) -> bool| {
        let end = Instant::now() + WAIT;
        loop {
            let s = read(&status);
            if s.is_object() && condition(&s) {
                return s;
            }
            assert!(Instant::now() < end, "settings timeout {s}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    until(|s| s["scale"] == 150 && s["focus"] == "Search");
    wait_window("org.hexface.Settings", true);
    if let Ok(path) = std::env::var("HEXTK_WAYLAND_EVIDENCE") {
        capture(&PathBuf::from(path).join("settings-125.png"), 1.25);
    }
    peer.key(15, 0);
    peer.key(108, 0);
    until(|s| s["category"] == "Desktop" && s["focus"] == "Category");
    peer.key(15, 0);
    peer.key(108, 0);
    peer.key(28, 0);
    until(|s| s["message"].as_str().is_some_and(|m| m.contains("X11")) && s["launches"] == 0);
    peer.key(15, 1);
    peer.key(102, 0);
    peer.key(15, 1);
    until(|s| s["focus"] == "Search" && s["category"] == "");
    // Search for a native module, open it and return to the same selected row.
    for code in [25, 24, 17, 18, 19] {
        peer.key(code, 0);
    }
    until(|s| s["selected"] == "hexface-native-power-settings");
    peer.key(28, 0);
    wait_window("org.hexface.PowerSettings", true);
    compositor(&["[app_id=\"org.hexface.PowerSettings\"]", "kill"]);
    wait_window("org.hexface.PowerSettings", false);
    until(|s| {
        s["focus"] == "Modules"
            && s["selected"] == "hexface-native-power-settings"
            && s["launches"] == 1
    });
    peer.key(1, 0);
    for code in [44, 18, 48, 19, 30] {
        peer.key(code, 0);
    }
    until(|s| s["selected"] == "probe.desktop" && s["count"] == 1);
    peer.key(28, 0);
    until(|s| s["launches"] == 2);
    let end = Instant::now() + WAIT;
    while !receipt.exists() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(15));
    }
    fs::remove_file(path).unwrap();
    peer.key(28, 0);
    until(|s| s["count"] == 0 && s["launches"] == 2 && s["selected"].is_null());
    assert_eq!(fs::read_to_string(receipt).unwrap(), "ok\n");
    peer.key(1, 0);
    for code in [16, 22, 30, 23, 38] {
        peer.key(code, 0);
    }
    until(|s| s["selected"] == "invalid.desktop");
    peer.key(28, 0);
    until(|s| s["message"].as_str().is_some_and(|m| m.contains("failed")));
    peer.key(1, 0);
    peer.key(107, 0);
    compositor(&["output", "HEADLESS-1", "scale", "1.5"]);
    until(|s| {
        s["scale"] == 180
            && s["focus_bounds"][1].as_u64().unwrap() + 36 <= s["size"][1].as_u64().unwrap()
    });
    peer.key(1, 0);
    assert!(child.wait().unwrap().success());
}
