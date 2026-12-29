//! Module: hex_toolkit.tests.verify_native_desktop
//! Purpose: Verify the native desktop component port on private Xfce/X11 sessions.
//! Created: 2026-11-26
//! Architecture: A dummy dual-output Xorg and isolated D-Bus/filesystem host the real installed
//! application. Tests observe actual window geometry/pixels and send native pointer/key input.

#[path = "verify_gdk/fakes.rs"]
mod fakes;

use hex_toolkit::ScaleFactor;
use hex_toolkit::display_scaling::OutputScaleConfig;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const DESKTOP: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
const CONTROLLER: &str = env!("CARGO_BIN_EXE_hextk-display-scaling");
const MARKER: &str = "HEXTK_NATIVE_DESKTOP_PRIVATE_TEST";
const DEADLINE: Duration = Duration::from_secs(20);
const LOGIN_DEADLINE: Duration = Duration::from_secs(40);
const STEP: Duration = Duration::from_millis(50);

struct Directory(PathBuf);
impl Directory {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "hextk-native-desktop-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn success(output: Output) -> Output {
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}
fn tool(program: &str, args: &[&str]) -> Output {
    Command::new(program).args(args).output().unwrap()
}
fn spawn(program: &str, args: &[&str], name: &str) -> Process {
    let log = std::fs::File::create(format!("{name}.log")).unwrap();
    Process(
        Command::new(program)
            .args(args)
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    )
}

#[test]
fn native_components_render_on_mixed_outputs_and_follow_live_policy() {
    if std::env::var_os(MARKER).is_none() {
        isolated("native_components_render_on_mixed_outputs_and_follow_live_policy");
        return;
    }
    let _wm = spawn("./desktop-host", &["--window-manager"], "wm");
    let _settings = spawn("xfsettingsd", &["--disable-wm-check"], "settings");
    {
        let _observer = spawn(
            "stdbuf",
            &[
                "-oL",
                "xev",
                "-name",
                "Private input observer",
                "-geometry",
                "160x160+0+100",
                "-event",
                "button",
            ],
            "pointer-observer",
        );
        let start = Instant::now();
        let id = loop {
            let output = tool(
                "xdotool",
                &[
                    "search",
                    "--onlyvisible",
                    "--name",
                    "^Private input observer$",
                ],
            );
            if output.status.success() {
                break String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .next()
                    .unwrap()
                    .to_owned();
            }
            assert!(start.elapsed() < DEADLINE);
            std::thread::sleep(STEP);
        };
        success(tool("xdotool", &["mousemove", "--window", &id, "50", "50"]));
        success(tool("xdotool", &["click", "1"]));
        let start = Instant::now();
        while !std::fs::read_to_string("pointer-observer.log")
            .unwrap()
            .contains("ButtonPress")
        {
            assert!(
                start.elapsed() < DEADLINE,
                "private XTEST click not delivered: {}",
                std::fs::read_to_string("pointer-observer.log").unwrap()
            );
            std::thread::sleep(STEP);
        }
        println!("Private XTEST pointer delivers actual server button events.");
    }
    let directory = std::env::current_dir().unwrap();
    let config_path = directory.join("scales.json");
    let status = directory.join("status.json");
    let files = directory.join("desktop");
    std::fs::create_dir(&files).unwrap();
    std::fs::write(
        files.join("Native desktop.txt"),
        "native desktop file fixture",
    )
    .unwrap();
    std::fs::create_dir_all("data/applications").unwrap();
    std::fs::write(
        "record-file.py",
        "import sys,json\nopen('file-opened.json','w').write(json.dumps(sys.argv[1:]))\n",
    )
    .unwrap();
    std::fs::write("data/applications/native-file.desktop", format!("[Desktop Entry]\nType=Application\nName=Native file fixture\nExec=/usr/bin/python3 {}/record-file.py %F\nMimeType=text/plain;\n", directory.display())).unwrap();
    std::fs::write(
        "config/mimeapps.list",
        "[Default Applications]\ntext/plain=native-file.desktop;\n",
    )
    .unwrap();
    let mut config = OutputScaleConfig::default();
    config
        .set("DUMMY0", Some(ScaleFactor::new(5, 4).unwrap()))
        .unwrap();
    config
        .set("DUMMY1", Some(ScaleFactor::new(2, 1).unwrap()))
        .unwrap();
    config.save(&config_path).unwrap();
    let _controller = spawn(
        "./controller",
        &["--watch", "--config", config_path.to_str().unwrap()],
        "controller",
    );
    let mut app = spawn(
        "./desktop-host",
        &[
            "--session",
            "--config",
            config_path.to_str().unwrap(),
            "--desktop-dir",
            files.to_str().unwrap(),
            "--status-file",
            status.to_str().unwrap(),
        ],
        "desktop",
    );
    let mut initial_native_status = true;
    let mut wait = |n, d| -> serde_json::Value {
        let start = Instant::now();
        loop {
            assert!(
                app.0.try_wait().unwrap().is_none(),
                "native host exited: {}",
                std::fs::read_to_string("desktop.log").unwrap()
            );
            if let Ok(bytes) = std::fs::read(&status) {
                if let Ok(record) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if record["components"].as_array().is_some_and(|components| {
                        components.len() == 2
                            && components.iter().any(|component| {
                                component["output"] == "DUMMY0"
                                    && component["panel"]["scale"]["numerator"] == n
                                    && component["panel"]["scale"]["denominator"] == d
                            })
                    }) {
                        initial_native_status = false;
                        return record;
                    }
                }
            }
            // A software-rendered session starts the desktop and its independent panel in
            // sequence; use the existing login budget only for their initial readiness.
            let deadline = if initial_native_status {
                LOGIN_DEADLINE
            } else {
                DEADLINE
            };
            assert!(
                start.elapsed() < deadline,
                "no native status: {}",
                std::fs::read_to_string("desktop.log").unwrap()
            );
            std::thread::sleep(STEP);
        }
    };
    let record = wait(5, 4);
    println!("Initial native components: {record}");
    for component in record["components"].as_array().unwrap() {
        let id = component["desktop"]["id"].as_u64().unwrap().to_string();
        let geometry = success(tool("xwininfo", &["-id", &id]));
        println!("{}", String::from_utf8_lossy(&geometry.stdout));
        let start = Instant::now();
        loop {
            let color = pixel(&id, 30, 440);
            if start.elapsed() > DEADLINE {
                success(tool("xwd", &["-silent", "-root", "-out", "root.xwd"]));
                println!(
                    "{}",
                    String::from_utf8_lossy(&tool("xwininfo", &["-root", "-tree"]).stdout)
                );
                println!(
                    "{}",
                    String::from_utf8_lossy(
                        &tool(
                            "xprop",
                            &[
                                "-root",
                                "_NET_ACTIVE_WINDOW",
                                "_NET_CURRENT_DESKTOP",
                                "_NET_NUMBER_OF_DESKTOPS",
                                "_NET_SHOWING_DESKTOP"
                            ]
                        )
                        .stdout
                    )
                );
            }
            if color == [0x25, 0x3b, 0x53] {
                break;
            }
            assert!(
                start.elapsed() < DEADLINE,
                "desktop not painted {color:?}: {}\nstate={}",
                std::fs::read_to_string("desktop.log").unwrap(),
                std::fs::read_to_string(&status).unwrap_or_default()
            );
            std::thread::sleep(STEP);
        }
    }
    let desktop = record["components"][0]["desktop"]["id"]
        .as_u64()
        .unwrap()
        .to_string();
    let icon = ready_button_input(&desktop, 1);
    success(tool(
        "xdotool",
        &["mousemove", "--window", &icon, "30", "20", "click", "1"],
    ));
    let start = Instant::now();
    while !directory.join("file-opened.json").exists() {
        assert!(
            start.elapsed() < DEADLINE,
            "desktop file was not opened: {}",
            std::fs::read_to_string("desktop.log").unwrap()
        );
        std::thread::sleep(STEP);
    }
    let arguments: Vec<String> =
        serde_json::from_slice(&std::fs::read("file-opened.json").unwrap()).unwrap();
    assert_eq!(
        arguments,
        vec![
            files
                .join("Native desktop.txt")
                .to_string_lossy()
                .into_owned()
        ]
    );
    verify_task_actions(&config_path);
    config
        .set("DUMMY0", Some(ScaleFactor::new(3, 2).unwrap()))
        .unwrap();
    config.save(&config_path).unwrap();
    let updated = wait(3, 2);
    assert_eq!(
        record["components"][0]["panel"]["id"],
        updated["components"][0]["panel"]["id"]
    );
    assert_eq!(
        record["components"][0]["desktop"]["id"],
        updated["components"][0]["desktop"]["id"]
    );
    println!("Live native components: {updated}");
    for (n, d) in [(1, 1), (2, 1), (5, 4)] {
        config
            .set("DUMMY0", Some(ScaleFactor::new(n, d).unwrap()))
            .unwrap();
        config.save(&config_path).unwrap();
        let next = wait(n, d);
        assert_eq!(
            record["components"][0]["desktop"]["id"],
            next["components"][0]["desktop"]["id"]
        );
    }
    success(tool(
        "xrandr",
        &["--output", "DUMMY1", "--off", "--fb", "640x480"],
    ));
    let start = Instant::now();
    loop {
        let current: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&status).unwrap()).unwrap();
        if current["components"].as_array().unwrap().len() == 1 {
            break;
        }
        assert!(start.elapsed() < DEADLINE, "removed output was not retired");
        std::thread::sleep(STEP);
    }
    success(tool(
        "xrandr",
        &[
            "--output", "DUMMY1", "--mode", "640x480", "--pos", "640x0", "--fb", "1280x480",
        ],
    ));
    let reconnected = wait(5, 4);
    assert_ne!(
        record["components"][1]["desktop"]["id"],
        reconnected["components"][1]["desktop"]["id"]
    );
    assert_eq!(
        reconnected["components"][1]["desktop"]["scale"]["numerator"],
        2
    );
    verify_notifications();
    assert!(
        !std::fs::read_to_string("desktop.log")
            .unwrap()
            .contains("panicked")
    );
}

fn verify_task_actions(config: &std::path::Path) {
    use hex_toolkit::desktop_shell::{DesktopShell, DesktopTaskAction as A};
    let mut helper = spawn(
        "./desktop-host",
        &[
            "--appearance",
            "--config",
            config.to_str().unwrap(),
            "--duration",
            "120",
        ],
        "task-helper",
    );
    let start = Instant::now();
    let id = loop {
        let output = tool(
            "xdotool",
            &[
                "search",
                "--onlyvisible",
                "--name",
                "^Appearance — Hexface$",
            ],
        );
        if output.status.success() {
            break String::from_utf8_lossy(&output.stdout)
                .trim()
                .parse::<u32>()
                .unwrap();
        }
        assert!(
            helper.0.try_wait().unwrap().is_none(),
            "{}",
            std::fs::read_to_string("task-helper.log").unwrap()
        );
        assert!(start.elapsed() < DEADLINE);
        std::thread::sleep(STEP);
    };
    let native = fakes::FakeSession::open_name(&std::env::var("DISPLAY").unwrap());
    let backend = DesktopShell::new(&native.display);
    let until = |behavior: &str, condition: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !condition() {
            assert!(
                start.elapsed() < DEADLINE,
                "WM action {behavior} did not converge"
            );
            std::thread::sleep(STEP);
        }
    };
    until("snapshot", &|| {
        native
            .run(backend.snapshot())
            .unwrap()
            .tasks
            .iter()
            .any(|task| task.window == id)
    });
    native.run(backend.task_action(id, A::Minimize)).unwrap();
    until("minimize", &|| {
        native
            .run(backend.snapshot())
            .unwrap()
            .tasks
            .iter()
            .any(|task| task.window == id && task.minimized)
    });
    native.run(backend.task_action(id, A::Activate)).unwrap();
    until("activate", &|| {
        native.run(backend.snapshot()).unwrap().active == Some(id)
    });
    native
        .run(backend.task_action(id, A::ToggleMaximized))
        .unwrap();
    until("maximize", &|| {
        String::from_utf8_lossy(&tool("xprop", &["-id", &id.to_string(), "_NET_WM_STATE"]).stdout)
            .contains("_NET_WM_STATE_MAXIMIZED_VERT")
    });
    native
        .run(backend.task_action(id, A::ToggleMaximized))
        .unwrap();
    native.run(backend.switch_workspace(1)).unwrap();
    until("workspace", &|| {
        native.run(backend.snapshot()).unwrap().workspace == 1
    });
    native.run(backend.switch_workspace(0)).unwrap();
    native.run(backend.show_desktop(true)).unwrap();
    until("show desktop", &|| {
        native.run(backend.snapshot()).unwrap().showing_desktop
    });
    native.run(backend.show_desktop(false)).unwrap();
    assert!(
        String::from_utf8_lossy(&tool("xprop", &["-id", &id.to_string(), "WM_PROTOCOLS"]).stdout)
            .contains("WM_DELETE_WINDOW")
    );
    native.run(backend.task_action(id, A::Close)).unwrap();
    let start = Instant::now();
    while helper.0.try_wait().unwrap().is_none() {
        assert!(
            start.elapsed() < DEADLINE,
            "native settings task did not close: {:?}\n{:?}\n{}",
            tool(
                "xprop",
                &[
                    "-id",
                    &id.to_string(),
                    "WM_PROTOCOLS",
                    "WM_STATE",
                    "_NET_WM_STATE"
                ]
            ),
            tool("xwininfo", &["-id", &id.to_string()]),
            std::fs::read_to_string("task-helper.log").unwrap()
        );
        std::thread::sleep(STEP);
    }
    println!(
        "Actual desktop file input and native task activate/minimize/maximize/workspace/show-desktop/close verified."
    );
}

fn verify_notifications() {
    use hex_toolkit::desktop_bus::{BusMessageKind, BusValue as V, DesktopBusConnection};
    const SERVICE: &str = "org.freedesktop.Notifications";
    /// The longest time that a gauge stays.
    const GAUGE_MS: i32 = 10_000;
    const OBJECT: &str = "/org/freedesktop/Notifications";
    let mut bus = DesktopBusConnection::connect_session().unwrap();
    bus.add_match("type='signal',interface='org.freedesktop.Notifications'")
        .unwrap();
    let capabilities = bus
        .call(SERVICE, OBJECT, SERVICE, "GetCapabilities", vec![])
        .unwrap();
    assert_eq!(capabilities.kind, BusMessageKind::MethodReturn);
    let notify = |bus: &mut DesktopBusConnection, replaces: u32, level: Option<i32>, timeout: i32| {
        let hint = |name: &str, value| {
            V::DictEntry(
                Box::new(V::String(name.into())),
                Box::new(V::Variant(Box::new(value))),
            )
        };
        let reply = bus
            .call(
                SERVICE,
                OBJECT,
                SERVICE,
                "Notify",
                vec![
                    V::String("Native fixture".into()),
                    V::U32(replaces),
                    V::String(String::new()),
                    V::String(
                        if replaces == 0 {
                            "Native notification"
                        } else {
                            "Replaced notification"
                        }
                        .into(),
                    ),
                    V::String("Functional notification body".into()),
                    V::Array {
                        element_signature: "s".into(),
                        values: vec![V::String("open".into()), V::String("Open".into())],
                    },
                    V::Array {
                        element_signature: "{sv}".into(),
                        values: level.map_or(Vec::new(), |level| {
                            vec![
                                hint("transient", V::Bool(true)),
                                hint("value", V::I32(level)),
                            ]
                        }),
                    },
                    V::I32(timeout),
                ],
            )
            .unwrap();
        assert_eq!(reply.kind, BusMessageKind::MethodReturn, "{reply:?}");
        let [V::U32(id)] = reply.body.as_slice() else {
            panic!("{reply:?}")
        };
        *id
    };
    let id = notify(&mut bus, 0, Some(20), GAUGE_MS);
    let title = format!("Notification {id} — Hexface");
    let wait_window = || {
        let start = Instant::now();
        loop {
            let output = tool("xdotool", &["search", "--onlyvisible", "--name", &title]);
            if output.status.success() {
                return String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .next()
                    .unwrap()
                    .to_owned();
            }
            assert!(start.elapsed() < DEADLINE, "gauge did not map");
            std::thread::sleep(STEP);
        }
    };
    let window = wait_window();
    let start = Instant::now();
    loop {
        if pixel(&window, 4, 4) == [0xf8, 0xfa, 0xfc] {
            break;
        }
        assert!(start.elapsed() < DEADLINE, "gauge did not paint");
        std::thread::sleep(STEP);
    }
    let previous_pixels = std::fs::read("capture.xwd").unwrap();
    assert_eq!(notify(&mut bus, id, Some(80), GAUGE_MS), id);
    assert_eq!(
        wait_window(),
        window,
        "replacement preserves native window identity"
    );
    let start = Instant::now();
    loop {
        pixel(&window, 4, 4);
        if std::fs::read("capture.xwd").unwrap() != previous_pixels {
            break;
        }
        assert!(
            start.elapsed() < DEADLINE,
            "notification replacement was not painted"
        );
        std::thread::sleep(STEP);
    }
    let id = notify(&mut bus, 0, None, 250);
    std::thread::sleep(Duration::from_millis(500));
    let title = format!("Notification {id} — Hexface");
    let search = tool("xdotool", &["search", "--name", &title]);
    assert!(!search.status.success(), "a notice opened a window");
    let panel = "org.hexface.Notifications";
    let object = "/org/xfce/Notifyd";
    let rows = bus
        .call("org.xfce.Notifyd", object, panel, "LiveRows", vec![])
        .unwrap();
    let [V::Array { values, .. }] = rows.body.as_slice() else {
        panic!("{rows:?}")
    };
    let row = values.last().unwrap().clone();
    let action = V::String("open".into());
    bus.call("org.xfce.Notifyd", object, panel, "Invoke", vec![row, action])
        .unwrap();
    let wanted = [
        ("ActionInvoked", vec![V::U32(id), V::String("open".into())]),
        ("NotificationClosed", vec![V::U32(id), V::U32(2)]),
    ];
    for (member, body) in wanted {
        let start = Instant::now();
        loop {
            if let Some(message) = bus.receive(STEP).unwrap()
                && message.member.as_deref() == Some(member)
                && message.body == body
            {
                break;
            }
            assert!(start.elapsed() < DEADLINE, "{member} did not arrive");
        }
    }
    let expiring = notify(&mut bus, 0, Some(50), 250);
    let start = Instant::now();
    loop {
        if let Some(message) = bus.receive(STEP).unwrap() {
            if message.member.as_deref() == Some("NotificationClosed")
                && message.body == vec![V::U32(expiring), V::U32(1)]
            {
                break;
            }
        }
        assert!(start.elapsed() < DEADLINE, "gauge did not end");
    }
    println!("Native gauge pixels, replacement and time, and an answer from the list verified.");
}

#[test]
fn installed_xfce_session_starts_native_components_and_helpers() {
    if std::env::var_os(MARKER).is_none() {
        isolated("installed_xfce_session_starts_native_components_and_helpers");
        return;
    }
    let directory = std::env::current_dir().unwrap();
    let prefix = directory.join("prefix with space");
    let config = directory.join("config/hextk/display-scales.json");
    let mut policy = OutputScaleConfig::default();
    policy
        .set("DUMMY0", Some(ScaleFactor::new(5, 4).unwrap()))
        .unwrap();
    policy
        .set("DUMMY1", Some(ScaleFactor::new(2, 1).unwrap()))
        .unwrap();
    policy.save(&config).unwrap();
    success(
        Command::new("./desktop-host")
            .arg("--install")
            .arg("--prefix")
            .arg(&prefix)
            .arg("--config")
            .arg(&config)
            .output()
            .unwrap(),
    );
    let program = prefix.join("bin/hextk-desktop-session");
    // The installed selection must restore its roots even from an unrelated caller profile.
    let log = std::fs::File::create("login.log").unwrap();
    let mut session = Process(
        Command::new(&program)
            .arg("--start-session")
            .env("XDG_CONFIG_HOME", directory.join("unrelated-config"))
            .env("XDG_DATA_HOME", directory.join("unrelated-data"))
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let start = Instant::now();
    let panels = loop {
        assert!(
            session.0.try_wait().unwrap().is_none(),
            "session exited: {}",
            std::fs::read_to_string("login.log").unwrap()
        );
        let output = tool(
            "xdotool",
            &["search", "--onlyvisible", "--name", "Hexface Panel"],
        );
        let windows: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::to_owned)
            .collect();
        if windows.len() == 2 {
            break windows;
        }
        assert!(
            start.elapsed() < LOGIN_DEADLINE,
            "no native session panels: {}\n{}",
            std::fs::read_to_string("login.log").unwrap(),
            String::from_utf8_lossy(&tool("xwininfo", &["-root", "-tree"]).stdout)
        );
        std::thread::sleep(STEP);
    };
    for id in &panels {
        let output = success(tool(
            "xprop",
            &["-id", id, "_NET_WM_WINDOW_TYPE", "_NET_WM_STRUT_PARTIAL"],
        ));
        assert!(String::from_utf8_lossy(&output.stdout).contains("_NET_WM_WINDOW_TYPE_DOCK"));
    }
    let check = success(tool("xprop", &["-root", "_NET_SUPPORTING_WM_CHECK"]));
    let check = String::from_utf8_lossy(&check.stdout)
        .split_whitespace()
        .last()
        .unwrap()
        .to_owned();
    let name = success(tool("xprop", &["-id", &check, "_NET_WM_NAME"]));
    assert!(String::from_utf8_lossy(&name.stdout).contains("Hexface Window Manager"));
    let controller = prefix.join("bin/hextk-display-scaling");
    let policy_pid = || -> u32 {
        let output = success(
            Command::new(&controller)
                .arg("--config")
                .arg(&config)
                .arg("--policy-status")
                .output()
                .unwrap(),
        );
        let state: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let owner = state["owner"]
            .as_u64()
            .expect("selected session has a policy owner");
        let pid = success(tool("xprop", &["-id", &owner.to_string(), "_NET_WM_PID"]));
        String::from_utf8_lossy(&pid.stdout)
            .split_whitespace()
            .last()
            .unwrap()
            .parse()
            .unwrap()
    };
    let original_pid = policy_pid();
    success(tool("kill", &["-KILL", &original_pid.to_string()]));
    let start = Instant::now();
    loop {
        let output = success(
            Command::new(&controller)
                .arg("--config")
                .arg(&config)
                .arg("--policy-status")
                .output()
                .unwrap(),
        );
        let state: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        if state["owner"].is_number() && policy_pid() != original_pid {
            break;
        }
        assert!(
            start.elapsed() < DEADLINE,
            "session did not restart its controller"
        );
        std::thread::sleep(STEP);
    }
    let processes = success(tool("ps", &["-eo", "args"]));
    assert_eq!(
        String::from_utf8_lossy(&processes.stdout)
            .lines()
            .filter(|line| line.contains("hextk-display-scaling") && line.contains("--watch"))
            .count(),
        1,
        "selected session must suppress duplicate autostart controllers"
    );
    let active_pid = policy_pid();
    let nested = Command::new(&program)
        .arg("--start-session")
        .arg("--config")
        .arg(&config)
        .output()
        .unwrap();
    assert!(!nested.status.success());
    assert!(String::from_utf8_lossy(&nested.stderr).contains("already has a window manager"));
    assert_eq!(
        policy_pid(),
        active_pid,
        "rejected nested startup must preserve the active publisher"
    );
    let output = success(tool("ps", &["-eo", "comm"]));
    let processes = String::from_utf8_lossy(&output.stdout);
    for legacy in ["xfce4-panel", "xfdesktop", "xfce4-notifyd"] {
        assert!(
            !processes.lines().any(|name| name.trim() == legacy),
            "legacy component running: {processes}"
        );
    }
    let helper = prefix.join("bin/xfce4-appearance-settings");
    let mut appearance = spawn(helper.to_str().unwrap(), &["--duration", "3"], "helper");
    let start = Instant::now();
    while !tool(
        "xdotool",
        &["search", "--onlyvisible", "--name", "Appearance — Hexface"],
    )
    .status
    .success()
    {
        assert!(
            appearance.0.try_wait().unwrap().is_none(),
            "helper exited: {}",
            std::fs::read_to_string("helper.log").unwrap()
        );
        assert!(start.elapsed() < DEADLINE);
        std::thread::sleep(STEP);
    }
    // The real Xfconf daemon rewrites channel files without retaining comments.
    success(tool(
        "xfconf-query",
        &[
            "-c",
            "xfce4-session",
            "-p",
            "/general/SaveOnExit",
            "-s",
            "false",
        ],
    ));
    println!(
        "Installed Xfce session owns two native panels; native helper opens; no legacy UI hosts."
    );
}

fn ready_button_input(parent: &str, count: usize) -> String {
    let start = Instant::now();
    loop {
        let tree = tool("xwininfo", &["-id", parent, "-tree"]);
        let mut buttons = Vec::new();
        for line in String::from_utf8_lossy(&tree.stdout).lines() {
            let Some(id) = line
                .split_whitespace()
                .next()
                .filter(|value| value.starts_with("0x"))
            else {
                continue;
            };
            let observation = tool("xwininfo", &["-id", id]);
            let text = String::from_utf8_lossy(&observation.stdout);
            if !text.contains("Class: InputOnly") || !text.contains("Map State: IsViewable") {
                continue;
            }
            let number = |field: &str| {
                text.lines().find_map(|line| {
                    line.trim()
                        .strip_prefix(field)
                        .and_then(|value| value.trim().parse::<i32>().ok())
                })
            };
            if number("Width:").unwrap_or(0) >= 80 && number("Height:").unwrap_or(0) >= 60 {
                buttons.push((number("Absolute upper-left Y:").unwrap(), id.to_owned()));
            }
        }
        buttons.sort();
        if buttons.len() >= count {
            return buttons.remove(0).1;
        }
        assert!(
            start.elapsed() < DEADLINE,
            "notification input bounds did not settle"
        );
        std::thread::sleep(STEP);
    }
}

fn pixel(id: &str, x: usize, y: usize) -> [u8; 3] {
    const HEADER_BYTES: usize = 100;
    const COLOR_RECORD_BYTES: usize = 12;
    const HEADER_SIZE: usize = 0;
    const BYTE_ORDER: usize = 7;
    const BITS_PER_PIXEL: usize = 11;
    const BYTES_PER_LINE: usize = 12;
    const RED_MASK: usize = 14;
    const COLOR_COUNT: usize = 19;
    let path = "capture.xwd";
    success(tool(
        "xwd",
        &["-silent", "-screen", "-id", id, "-out", path],
    ));
    let bytes = std::fs::read(path).unwrap();
    assert!(bytes.len() >= HEADER_BYTES);
    let word = |index| u32::from_be_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap());
    assert_eq!(word(BITS_PER_PIXEL), 32);
    assert_eq!(word(BYTE_ORDER), 0);
    let start = word(HEADER_SIZE) as usize + word(COLOR_COUNT) as usize * COLOR_RECORD_BYTES;
    let offset = start + y * word(BYTES_PER_LINE) as usize + x * 4;
    if offset + 4 > bytes.len() {
        return [0; 3];
    }
    let pixel = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let channel = |index| {
        let mask = word(index);
        ((pixel & mask) >> mask.trailing_zeros()) as u8
    };
    [
        channel(RED_MASK),
        channel(RED_MASK + 1),
        channel(RED_MASK + 2),
    ]
}

fn isolated(test: &str) {
    let selected_test = module_path!().split_once("::").map_or_else(
        || test.to_owned(),
        |(_, module)| format!("{module}::{test}"),
    );
    let directory = Directory::new(test);
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &directory.0.join("xserver"),
    );
    server.tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output", "DUMMY0", "--mode", "640x480", "--pos", "0x0", "--output", "DUMMY1",
            "--mode", "640x480", "--pos", "640x0", "--fb", "1280x480",
        ],
    );
    for name in ["config", "cache", "data", "runtime", "empty-config"] {
        std::fs::create_dir(directory.0.join(name)).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            directory.0.join("runtime"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
    }
    std::fs::copy(
        std::env::current_exe().unwrap(),
        directory.0.join("native-tests"),
    )
    .unwrap();
    std::fs::copy(DESKTOP, directory.0.join("desktop-host")).unwrap();
    std::fs::copy(CONTROLLER, directory.0.join("controller")).unwrap();
    std::fs::copy(CONTROLLER, directory.0.join("hextk-display-scaling")).unwrap();
    let autostart = directory.0.join("config/autostart");
    std::fs::create_dir_all(&autostart).unwrap();
    for entry in std::fs::read_dir("/etc/xdg/autostart").unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name.to_string_lossy().ends_with(".desktop")
            && ![
                "xfce4-panel.desktop",
                "xfdesktop.desktop",
                "xfce4-notifyd.desktop",
            ]
            .contains(&name.to_string_lossy().as_ref())
        {
            std::fs::write(
                autostart.join(name),
                "[Desktop Entry]\nType=Application\nName=Private session fixture\nHidden=true\n",
            )
            .unwrap();
        }
    }
    let bus = directory.0.join("bus.conf");
    std::fs::write(&bus, r#"<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen><auth>EXTERNAL</auth><apparmor mode="disabled"/><standard_session_servicedirs/><policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>"#).unwrap();
    let display = server.name();
    let number = display.trim_start_matches(':').split('.').next().unwrap();
    let socket = format!("/tmp/.X11-unix/X{number}");
    let output = Command::new("bwrap")
        .args([
            "--unshare-pid",
            "--unshare-net",
            "--die-with-parent",
            "--ro-bind",
            "/",
            "/",
            "--tmpfs",
            "/tmp",
            "--bind",
        ])
        .arg(&directory.0)
        .arg(&directory.0)
        .args([
            "--dir",
            "/tmp/.X11-unix",
            "--ro-bind",
            &socket,
            &socket,
            "--tmpfs",
            "/run",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--chdir",
        ])
        .arg(&directory.0)
        .arg("dbus-run-session")
        .arg("--config-file")
        .arg(bus)
        .arg("--")
        .arg(directory.0.join("native-tests"))
        .args(["--exact", &selected_test, "--nocapture", "--test-threads=1"])
        .env(MARKER, "1")
        .env("DISPLAY", display)
        .env("GDK_BACKEND", "x11")
        .env("XDG_CURRENT_DESKTOP", "XFCE")
        .env("XDG_SESSION_TYPE", "x11")
        .env("XDG_CONFIG_HOME", directory.0.join("config"))
        .env("XDG_CONFIG_DIRS", directory.0.join("empty-config"))
        .env("XDG_DATA_HOME", directory.0.join("data"))
        .env("XDG_CACHE_HOME", directory.0.join("cache"))
        .env("XDG_RUNTIME_DIR", directory.0.join("runtime"))
        .env("ICEAUTHORITY", directory.0.join("ICEauthority"))
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env_remove("SESSION_MANAGER")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("GDK_SCALE")
        .env_remove("GDK_DPI_SCALE")
        .env_remove("XAUTHORITY")
        .env_remove("SSH_AUTH_SOCK")
        .env_remove("GPG_AGENT_INFO")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    println!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.status.success() {
        for name in [
            "capture.xwd",
            "root.xwd",
            "desktop.log",
            "login.log",
            "helper.log",
        ] {
            let _ = std::fs::copy(
                directory.0.join(name),
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("work/hidpi-validation/d03-port")
                    .join(name),
            );
        }
    }
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("running 1 test"),
        "private test selection did not execute its scenario"
    );
    success(output);
}
