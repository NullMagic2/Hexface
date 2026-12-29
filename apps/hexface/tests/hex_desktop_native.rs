//! Module: hexface.tests.hex_desktop_native
//! Purpose: Exercise real desktop-only startup, command ownership and GApplication wire clients.
//! Created: 2026-12-09
//! Architecture: Private Xvfb/D-Bus and temporary XDG roots isolate effects. Independent gdbus
//! and xprop observe service behavior and native desktop windows; no host desktop is changed.
extern crate hexface as hex_toolkit;
#[allow(dead_code)]
#[path = "../../../tests/verify_gdk/fakes.rs"]
mod fakes;
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
const PROGRAM: &str = env!("CARGO_BIN_EXE_hex-desktop");
const DEADLINE: Duration = Duration::from_secs(15);
static NEXT: AtomicUsize = AtomicUsize::new(0);
/// Position tests move icons freely, which the desktop allows only in manual mode.
fn manual_placement(scene: &Scene) {
    let path = scene.root.join("scales.hex-desktop.json");
    let mut policy = hexface::hex_desktop::policy::Policy::load(&path).unwrap();
    policy.manual_positions = true;
    policy.save(&path).unwrap();
}
struct Scene {
    root: PathBuf,
    server: Child,
    bus: Child,
    address: String,
    system_address: Option<String>,
    display: String,
    children: Vec<Child>,
}
impl Scene {
    fn new() -> Self {
        Self::with_screens(1)
    }
    fn with_screens(screens: usize) -> Self {
        let root = std::env::temp_dir().join(format!(
            "hex-desktop-native-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        for path in ["config", "data", "cache", "runtime", "state", "empty"] {
            std::fs::create_dir(root.join(path)).unwrap();
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root.join("runtime"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
        let mut server_command = Command::new("Xvfb");
        server_command.args(["-displayfd", "1", "-nolisten", "tcp"]);
        for screen in 0..screens {
            server_command.args(["-screen", &screen.to_string(), "800x600x24"]);
        }
        let mut server = server_command
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut number = String::new();
        BufReader::new(server.stdout.take().unwrap())
            .read_line(&mut number)
            .unwrap();
        let config = root.join("bus.conf");
        std::fs::write(&config,format!("<busconfig><type>session</type><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth><apparmor mode=\"disabled\"/><policy context=\"default\"><allow send_destination=\"*\"/><allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",root.display())).unwrap();
        let mut bus = Command::new("dbus-daemon")
            .args(["--nofork", "--print-address=1"])
            .arg(format!("--config-file={}", config.display()))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(bus.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Self {
            root,
            server,
            bus,
            address: address.trim().into(),
            system_address: None,
            display: format!(":{}", number.trim()),
            children: vec![],
        }
    }
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.root)
            .env("DISPLAY", &self.display)
            .env("XDG_SESSION_TYPE", "x11")
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            .env(
                "DBUS_SYSTEM_BUS_ADDRESS",
                self.system_address
                    .as_deref()
                    .unwrap_or("unix:path=/nonexistent-hex-desktop-test-system-bus"),
            )
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_CONFIG_DIRS", self.root.join("empty"))
            .env("XDG_DATA_HOME", self.root.join("data"))
            .env("XDG_DATA_DIRS", self.root.join("empty"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("XDG_RUNTIME_DIR", self.root.join("runtime"))
            .env("LP_NUM_THREADS", "2")
            .env("LIBGL_ALWAYS_SOFTWARE", "1");
        if self.root.join("editor.py").is_file() {
            command.env("HEX_DESKTOP_LAUNCHER_EDITOR", self.root.join("editor.py"));
        }
        command
    }
    fn run(&self, args: &[&str]) -> Output {
        self.command(PROGRAM).args(args).output().unwrap()
    }
    fn remote(&self, method: &str, args: &[&str]) -> Output {
        self.command("gdbus")
            .args([
                "call",
                "--session",
                "--dest",
                "org.xfce.xfdesktop",
                "--object-path",
                "/org/xfce/xfdesktop",
                "--method",
                method,
            ])
            .args(args)
            .output()
            .unwrap()
    }
    fn bus(&self, method: &str, args: &[&str]) -> Output {
        self.command("gdbus")
            .args([
                "call",
                "--session",
                "--dest",
                "org.freedesktop.DBus",
                "--object-path",
                "/org/freedesktop/DBus",
                "--method",
                method,
            ])
            .args(args)
            .output()
            .unwrap()
    }
    fn has_owner(&self, name: &str) -> bool {
        let output = self.bus("org.freedesktop.DBus.NameHasOwner", &[name]);
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().contains("true")
    }
    fn owner(&self) -> String {
        let output = self.bus("org.freedesktop.DBus.GetNameOwner", &["org.xfce.xfdesktop"]);
        assert!(output.status.success());
        String::from_utf8(output.stdout)
            .unwrap()
            .split('\'')
            .nth(1)
            .unwrap()
            .into()
    }
    fn start(&mut self, label: &str, skip_wm: bool) {
        let log = std::fs::File::create(self.root.join(format!("{label}.log"))).unwrap();
        let mut command = self.command(PROGRAM);
        command
            .args(["--display", &self.display, "--config"])
            .arg(self.root.join("scales.json"))
            .arg("--status-file")
            .arg(self.root.join(format!("{label}.json")))
            .args(["--duration", "60"])
            .stdout(log.try_clone().unwrap())
            .stderr(log);
        if skip_wm {
            command.arg("-D");
        }
        self.children.push(command.spawn().unwrap());
    }
    fn wait_exit(&mut self, index: usize) -> std::process::ExitStatus {
        let deadline = Instant::now() + DEADLINE;
        loop {
            if let Some(status) = self.children[index].try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "Desktop process {index} (PID {}) did not exit: {}",
                self.children[index].id(),
                std::fs::read_dir(&self.root)
                    .unwrap()
                    .filter_map(|p| p.ok())
                    .filter(|p| p.path().extension().is_some_and(|s| s == "log"))
                    .map(|p| std::fs::read_to_string(p.path()).unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn state(&self, label: &str) -> Option<Value> {
        serde_json::from_slice(&std::fs::read(self.root.join(format!("{label}.json"))).ok()?).ok()
    }
    fn until(&self, message: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + DEADLINE;
        while !condition() {
            assert!(
                Instant::now() < deadline,
                "{message}\n{}\nSnapshots: {}",
                std::fs::read_dir(&self.root)
                    .unwrap()
                    .filter_map(|p| p.ok())
                    .filter(|p| p.path().extension().is_some_and(|s| s == "log"))
                    .map(|p| std::fs::read_to_string(p.path()).unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join("\n"),
                std::fs::read_dir(&self.root).unwrap().filter_map(|p|p.ok()).filter(|p|p.path().extension().is_some_and(|e|e=="json"))
                    .filter_map(|p|std::fs::read(p.path()).ok().and_then(|b|serde_json::from_slice::<Value>(&b).ok()))
                    .map(|v|{
                        let pixels=v["surfaces"][0]["id"].as_u64().and_then(|w|self.samples(w,&[(0,70),(200,70),(400,70),(600,70),(799,70)]));
                        serde_json::json!({"active":v["active"],"warning":v["warning"],"settings_error":v["settings_error"],"apply_error":v["settings_apply_error"],"publication":v["wallpaper_publication"],"layouts":v["desktop_actions"]["layouts"],"positions":v["desktop_actions"]["positions"],"creation":v["desktop_actions"]["creation"],"drag_drop":v["desktop_actions"]["drag_drop"],"preferences":{ "section":v["section"],"property":v["property"],"error":v["error"],"result":v["result"],"catalog":v["catalog"],"preview":v["preview"],"folder":v["folder"],"focus":v["controls"].as_object().map(|m|m.iter().filter(|(_,v)|v["focus"]==true).map(|(k,_)|k).collect::<Vec<_>>())},"actions_error":v["desktop_actions"]["error"],"input":v["desktop_actions"]["input"],"activation":v["desktop_actions"]["activation"],"menu":v["desktop_actions"]["menu"],"icons":v["desktop_actions"]["icons"],"properties":v["settings"]["properties"],"samples":pixels}).to_string()
                    }).collect::<Vec<_>>().join("\n")
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn activate(&self, name: &str, parameter: &str) -> Output {
        self.remote("org.gtk.Actions.Activate", &[name, parameter, "{}"])
    }
    fn center_pixel(&self, window: u64) -> [u8; 3] {
        self.try_center_pixel(window)
            .expect("Native window could not be captured")
    }
    fn try_center_pixel(&self, window: u64) -> Option<[u8; 3]> {
        let capture = self
            .command("xwd")
            .args(["-silent", "-id", &window.to_string()])
            .output()
            .unwrap();
        if !capture.status.success() {
            return None;
        }
        let bytes = capture.stdout;
        let word = |i: usize| u32::from_be_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!(word(11), 32);
        let offset = word(0) as usize + word(19) as usize * 12;
        let center = offset + word(5) as usize / 2 * word(12) as usize + word(4) as usize / 2 * 4;
        let pixel = u32::from_le_bytes(bytes[center..center + 4].try_into().unwrap());
        Some([14, 15, 16].map(|i| {
            let mask = word(i);
            ((pixel & mask) >> mask.trailing_zeros()) as u8
        }))
    }
    fn last(&self, label: &str, action: &str, completed: bool) -> bool {
        self.state(label).is_some_and(|v| {
            v["commands"]
                .as_array()
                .and_then(|a| a.last())
                .is_some_and(|a| a["action"] == action && a["completed"] == completed)
        })
    }
    fn samples(&self, window: u64, points: &[(u32, u32)]) -> Option<Vec<[u8; 3]>> {
        let output = self
            .command("xwd")
            .args(["-silent", "-id", &window.to_string()])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let bytes = output.stdout;
        let word = |i: usize| u32::from_be_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        if word(11) != 32 {
            return None;
        }
        let offset = word(0) as usize + word(19) as usize * 12;
        let stride = word(12) as usize;
        points
            .iter()
            .map(|(x, y)| {
                if *x >= word(4) || *y >= word(5) {
                    return None;
                }
                let at = offset + *y as usize * stride + *x as usize * 4;
                let pixel = u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?);
                Some([14, 15, 16].map(|i| {
                    let mask = word(i);
                    ((pixel & mask) >> mask.trailing_zeros()) as u8
                }))
            })
            .collect()
    }
}
impl Drop for Scene {
    fn drop(&mut self) {
        for child in &mut self.children {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = self.bus.kill();
        let _ = self.bus.wait();
        let _ = self.server.kill();
        let _ = self.server.wait();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn output_text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}
fn good(output: Output) {
    assert!(output.status.success(), "{}", output_text(&output));
}
#[test]
fn startup_information_and_remote_only_failures_never_claim_a_desktop() {
    let scene = Scene::new();
    for flag in ["--help", "--version"] {
        let result = scene
            .command(PROGRAM)
            .env_remove("DISPLAY")
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/nonexistent-hex-desktop-test-bus",
            )
            .arg(flag)
            .output()
            .unwrap();
        assert!(result.status.success(), "{}", output_text(&result));
        assert!(output_text(&result).contains("Hex-desktop"));
    }
    for action in ["-Q", "-R", "-N", "-M", "-W", "-A"] {
        let result = scene.run(&[action]);
        assert!(!result.status.success());
        assert!(output_text(&result).contains("not running"));
        assert!(!scene.has_owner("org.xfce.xfdesktop"));
    }
    let wayland = scene
        .command(PROGRAM)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .arg("--backend=wayland")
        .output()
        .unwrap();
    assert!(!wayland.status.success());
    assert!(output_text(&wayland).contains("WAYLAND_DISPLAY"));
    let missing = scene
        .command(PROGRAM)
        .env_remove("DISPLAY")
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(output_text(&missing).contains("No X11 display"));
    let invalid = scene.root.join("invalid.json");
    std::fs::write(&invalid, "{").unwrap();
    let result = scene.run(&["--config", invalid.to_str().unwrap(), "-D"]);
    assert!(!result.status.success());
    assert_eq!(std::fs::read_to_string(invalid).unwrap(), "{");
    scene.until("Failed startup releases both service names", || {
        !scene.has_owner("org.xfce.xfdesktop") && !scene.has_owner("org.hextk.DesktopComponents")
    });
}
#[test]
fn desktop_surfaces_and_real_remote_actions_are_independent_of_panel_wm_and_session() {
    let mut scene = Scene::new();
    let mut native = hexface::x11::X11Connection::connect(
        hexface::x11::X11Display::parse(&scene.display).unwrap(),
        None,
        DEADLINE,
    )
    .unwrap();
    let output = native
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs[0]
        .id;
    native
        .set_output_scale(output, hexface::ScaleFactor::new(5, 4).unwrap())
        .unwrap();
    native.synchronize().unwrap();
    // Request a solid background explicitly. The default now uses Verano.
    hexface::desktop_shell::DesktopComponentPreferences {
        desktop_color: "#243b53".into(),
        ..Default::default()
    }
    .save(&scene.root.join("scales.desktop.json"))
    .unwrap();
    scene.start("first", true);
    scene.until("Desktop became active", || {
        scene.state("first").is_some_and(|v| v["active"] == true)
    });
    let initial = scene.state("first").unwrap();
    assert_eq!(initial["role"], "desktop-only");
    assert_eq!(initial["surfaces"].as_array().unwrap().len(), 1);
    assert_eq!(initial["surfaces"][0]["scale"]["numerator"], 5);
    assert_eq!(initial["surfaces"][0]["scale"]["denominator"], 4);
    let id = initial["surfaces"][0]["id"].as_u64().unwrap().to_string();
    scene.until("Native desktop background paints", || {
        scene.center_pixel(id.parse().unwrap()) == [0x24, 0x3b, 0x53]
    });
    let property = scene
        .command("xprop")
        .args(["-id", &id, "_NET_WM_WINDOW_TYPE"])
        .output()
        .unwrap();
    good(property.clone());
    assert!(output_text(&property).contains("_NET_WM_WINDOW_TYPE_DESKTOP"));
    for name in [
        "org.xfce.Panel",
        "org.xfce.SessionManager",
        "org.freedesktop.Notifications",
    ] {
        assert!(!scene.has_owner(name), "Desktop must not claim {name}");
    }
    let owner = scene.owner();
    let duplicate = scene.run(&["-D"]);
    assert!(!duplicate.status.success());
    assert!(output_text(&duplicate).contains("already running"));
    assert_eq!(scene.owner(), owner);
    good(scene.run(&["-e"]));
    scene.until("Debug enabled", || {
        scene.state("first").is_some_and(|v| v["debug"] == true)
    });
    let malformed = scene.activate("debug", "[<'bad'>]");
    assert!(!malformed.status.success());
    assert!(output_text(&malformed).contains("boolean"));
    let descriptions = scene.remote("org.gtk.Actions.DescribeAll", &[]);
    assert!(descriptions.status.success());
    for action in ["reload", "next", "quit", "menu", "arrange", "debug"] {
        assert!(output_text(&descriptions).contains(action));
    }
    let prefs = hexface::desktop_shell::DesktopComponentPreferences {
        desktop_color: "#305070".into(),
        ..Default::default()
    };
    prefs.save(&scene.root.join("scales.desktop.json")).unwrap();
    good(scene.run(&["--menu", "--disable-debug", "--reload"]));
    scene.until("Only reload ran", || scene.last("first", "reload", true));
    scene.until("Reload applies actual desktop pixels", || {
        scene.state("first").is_some_and(|state| {
            scene.center_pixel(state["surfaces"][0]["id"].as_u64().unwrap()) == [0x30, 0x50, 0x70]
        })
    });
    assert_eq!(scene.state("first").unwrap()["debug"], true);
    for (action, parameter) in [
        ("next", "[]"),
        ("menu", "[<true>]"),
        ("menu", "[<false>]"),
        ("arrange", "[]"),
    ] {
        good(scene.activate(action, parameter));
        scene.until("Desktop action executes", || {
            scene.last("first", action, true)
        });
        if action == "menu" {
            scene.until("Desktop menu is really mapped", || {
                scene
                    .state("first")
                    .is_some_and(|v| v["desktop_actions"]["menu"]["open"] == true)
            });
            good(
                scene
                    .command("xdotool")
                    .args(["key", "Escape"])
                    .output()
                    .unwrap(),
            );
            scene.until("Menu closes on Escape", || {
                scene
                    .state("first")
                    .is_some_and(|v| v["desktop_actions"]["menu"]["open"] == false)
            });
        }
    }
    // The D-Bus reply must mean keyboard-ready, not merely widget-mapped.
    // Send Escape immediately after each reply, without a diagnostic-state wait.
    for primary in [true, false, true, false, true, false] {
        let before = scene.state("first").unwrap()["commands"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["sequence"]
            .as_u64()
            .unwrap();
        good(scene.activate("menu", if primary { "[<true>]" } else { "[<false>]" }));
        good(
            scene
                .command("xdotool")
                .args(["key", "Escape"])
                .output()
                .unwrap(),
        );
        scene.until("First key after the menu reply closes the popup", || {
            scene.state("first").is_some_and(|v| {
                v["commands"]
                    .as_array()
                    .and_then(|a| a.last())
                    .is_some_and(|a| {
                        a["sequence"].as_u64().is_some_and(|n| n > before) && a["completed"] == true
                    })
                    && v["desktop_actions"]["menu"]["open"] == false
            })
        });
    }
    let arguments = ["hex-desktop", "--disable-debug"]
        .map(|s| {
            format!(
                "[{}]",
                s.as_bytes()
                    .iter()
                    .copied()
                    .chain([0])
                    .map(|b| b.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            )
        })
        .join(",");
    let output = scene.remote(
        "org.gtk.Application.CommandLine",
        &["/org/hexface/Test", &format!("[{arguments}]"), "{}"],
    );
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(output_text(&output).contains("0"));
    scene.until("Typed remote CommandLine disabled debug", || {
        scene.state("first").is_some_and(|v| v["debug"] == false)
    });
    good(scene.run(&["--reload", "--quit"]));
    scene.until("Quit releases authority", || {
        !scene.has_owner("org.xfce.xfdesktop")
    });
    assert!(scene.wait_exit(0).success());
    let no_owner = scene.run(&["-R"]);
    assert!(!no_owner.status.success());
    assert!(output_text(&no_owner).contains("not running"));
    scene.start("replacement", true);
    scene.until("Replacement active", || {
        scene
            .state("replacement")
            .is_some_and(|v| v["active"] == true)
    });
    assert_ne!(scene.owner(), owner);
    let stale = scene
        .command("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            &owner,
            "--object-path",
            "/org/xfce/xfdesktop",
            "--method",
            "org.gtk.Actions.Activate",
            "debug",
            "[<true>]",
            "{}",
        ])
        .output()
        .unwrap();
    assert!(!stale.status.success());
    assert_eq!(scene.state("replacement").unwrap()["debug"], false);
    good(scene.run(&["-Q"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn quit_cancels_wm_wait_and_simultaneous_startups_keep_one_owner() {
    let mut scene = Scene::new();
    scene.start("waiting", false);
    scene.until("Waiting owner is reachable", || {
        scene
            .state("waiting")
            .is_some_and(|v| v["phase"] == "waiting-for-wm")
    });
    assert!(
        scene.state("waiting").unwrap()["surfaces"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    for action in ["--menu", "--windowlist", "--next", "--arrange"] {
        good(scene.run(&[action]));
    }
    assert!(
        !scene.root.join("scales.hex-desktop.json").exists(),
        "Actions without an active desktop follow the source no-op path"
    );
    good(scene.run(&["-Q"]));
    scene.until("Quit during WM wait", || {
        !scene.has_owner("org.xfce.xfdesktop")
    });
    assert!(scene.wait_exit(0).success());
    scene.start("race-a", true);
    scene.start("race-b", true);
    scene.until("One racing startup became active", || {
        ["race-a", "race-b"]
            .iter()
            .any(|label| scene.state(label).is_some_and(|v| v["active"] == true))
    });
    let active = ["race-a", "race-b"]
        .iter()
        .filter(|label| scene.state(label).is_some_and(|v| v["active"] == true))
        .count();
    assert_eq!(active, 1);
    good(scene.run(&["-Q"]));
    scene.until("Racing owner released", || {
        !scene.has_owner("org.xfce.xfdesktop")
    });
}

#[test]
fn bounded_duration_ends_the_component_and_releases_its_surface() {
    let mut scene = Scene::new();
    let log = std::fs::File::create(scene.root.join("duration.log")).unwrap();
    let child = scene
        .command(PROGRAM)
        .args(["-D", "--duration=1", "--status-file"])
        .arg(scene.root.join("duration.json"))
        .arg("--config")
        .arg(scene.root.join("scales.json"))
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    scene.children.push(child);
    scene.until("Bounded desktop is active", || {
        scene.state("duration").is_some_and(|v| v["active"] == true)
    });
    let window = scene.state("duration").unwrap()["surfaces"][0]["id"]
        .as_u64()
        .unwrap()
        .to_string();
    assert!(scene.wait_exit(0).success());
    scene.until("Duration releases authority", || {
        !scene.has_owner("org.xfce.xfdesktop")
    });
    scene.until("Duration destroys its owned native surface", || {
        !scene
            .command("xwininfo")
            .args(["-id", &window])
            .output()
            .unwrap()
            .status
            .success()
    });
}

// These observers use the installed public X11 client, independently of the component's
// atomic wire adapter; all effects are confined to Scene's private server and processes.
use hexface::x11::*;
fn observe(scene: &Scene) -> X11Connection {
    X11Connection::connect(X11Display::parse(&scene.display).unwrap(), None, DEADLINE).unwrap()
}
fn atom(c: &mut X11Connection, name: &str) -> X11Atom {
    c.intern_atom(&X11AtomName::new(name.as_bytes().to_vec()).unwrap(), false)
        .unwrap()
        .unwrap()
}
fn selection(c: &mut X11Connection, name: &str) -> Option<u32> {
    let a = atom(c, name);
    c.get_selection_owner(a).unwrap().window.map(|w| w.id())
}
fn property(c: &mut X11Connection, name: &str) -> X11PropertyReply {
    let a = atom(c, name);
    let root = c.peer_window(c.screen().root).unwrap();
    c.get_property(root, a, None, 0, 16, false).unwrap()
}
fn root_window_property(c: &mut X11Connection, name: &str) -> Option<u32> {
    let window = atom(c, "WINDOW");
    let p = property(c, name);
    if p.property_type != Some(window) || p.format != 32 || p.bytes_after != 0 {
        return None;
    }
    let data = p.data?;
    (data.units() == 1).then(|| u32::from_le_bytes(data.encoded().try_into().unwrap()))
}
fn root_set(c: &mut X11Connection, name: &str, kind: &str, data: X11PropertyData) {
    let a = atom(c, name);
    let kind = atom(c, kind);
    let root = c.peer_window(c.screen().root).unwrap();
    c.change_peer_property(root, a, kind, &data).unwrap();
    c.synchronize().unwrap();
}
fn peer(c: &mut X11Connection) -> X11Window {
    c.create_window(
        X11WindowGeometry {
            x: -20,
            y: -20,
            width: 1,
            height: 1,
        },
        X11EventMask::from_bits(0).unwrap(),
    )
    .unwrap()
    .0
}
fn claim(c: &mut X11Connection, name: &str, window: X11Window) {
    let a = atom(c, name);
    c.set_selection_owner(a, Some(window), 0).unwrap();
    c.synchronize().unwrap();
    assert_eq!(selection(c, name), Some(window.id()));
}
#[test]
fn x11_selection_announcement_root_identity_reload_and_release_are_observable() {
    let mut scene = Scene::new();
    let mut c = observe(&scene);
    let root = c.peer_window(c.screen().root).unwrap();
    c.set_peer_event_mask(root, X11EventMask::from_bits(1 << 17).unwrap())
        .unwrap();
    c.synchronize().unwrap();
    let manager_atom = atom(&mut c, "MANAGER");
    let xfce_atom = atom(&mut c, "XFDESKTOP_SELECTION_0");
    scene.start("identity", true);
    scene.until("Desktop selection active", || {
        scene.state("identity").is_some_and(|v| v["active"] == true)
    });
    let state = scene.state("identity").unwrap();
    let owner = state["x11_ownership"]["selection_window"].as_u64().unwrap() as u32;
    let desktop = state["surfaces"][0]["id"].as_u64().unwrap() as u32;
    assert_ne!(owner, desktop);
    for name in ["_NET_DESKTOP_MANAGER_S0", "XFDESKTOP_SELECTION_0"] {
        assert_eq!(selection(&mut c, name), Some(owner));
    }
    for name in ["XFCE_DESKTOP_WINDOW", "NAUTILUS_DESKTOP_WINDOW_ID"] {
        assert_eq!(root_window_property(&mut c, name), Some(desktop));
    }
    let attrs = c
        .query_window_attributes(c.peer_window(owner).unwrap())
        .unwrap();
    assert!(attrs.override_redirect);
    assert_eq!(attrs.map_state, X11WindowMapState::Unmapped);
    let deadline = Instant::now() + DEADLINE;
    loop {
        assert!(Instant::now() < deadline, "Missing MANAGER announcement");
        if let Some(X11ServerMessage::Event(event)) =
            c.poll_message(Duration::from_millis(20)).unwrap()
        {
            if let X11EventKind::ClientMessage {
                window,
                message_type,
                format,
                data,
            } = event.kind
            {
                if message_type == manager_atom.id() {
                    assert_eq!(window, root.id());
                    assert_eq!(format, 32);
                    let values = data
                        .chunks_exact(4)
                        .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
                        .collect::<Vec<_>>();
                    assert_eq!(values, [0, xfce_atom.id(), owner, 0, 0]);
                    break;
                }
            }
        }
    }
    let xfce_property = atom(&mut c, "XFCE_DESKTOP_WINDOW");
    c.delete_property(root, xfce_property).unwrap();
    c.synchronize().unwrap();
    assert!(
        property(&mut c, "XFCE_DESKTOP_WINDOW")
            .property_type
            .is_none()
    );
    good(scene.run(&["-R"]));
    scene.until("Reload republishes current desktop", || {
        root_window_property(&mut c, "XFCE_DESKTOP_WINDOW") == Some(desktop)
    });
    assert_eq!(
        root_window_property(&mut c, "NAUTILUS_DESKTOP_WINDOW_ID"),
        Some(desktop)
    );
    assert_eq!(selection(&mut c, "XFDESKTOP_SELECTION_0"), Some(owner));
    good(scene.run(&["-Q"]));
    assert!(scene.wait_exit(0).success());
    for name in ["_NET_DESKTOP_MANAGER_S0", "XFDESKTOP_SELECTION_0"] {
        assert_eq!(selection(&mut c, name), None);
    }
    for name in ["XFCE_DESKTOP_WINDOW", "NAUTILUS_DESKTOP_WINDOW_ID"] {
        assert!(property(&mut c, name).property_type.is_none());
    }
}
#[test]
fn x11_competitors_are_refused_without_partial_claims_or_root_changes() {
    for name in ["_NET_DESKTOP_MANAGER_S0", "XFDESKTOP_SELECTION_0"] {
        let scene = Scene::new();
        let mut c = observe(&scene);
        let other = peer(&mut c);
        claim(&mut c, name, other);
        for property in ["XFCE_DESKTOP_WINDOW", "NAUTILUS_DESKTOP_WINDOW_ID"] {
            root_set(
                &mut c,
                property,
                "WINDOW",
                X11PropertyData::from_words(vec![other.id()]).unwrap(),
            );
        }
        let out = scene.run(&["-D"]);
        assert!(!out.status.success());
        assert!(
            output_text(&out).contains("desktop manager"),
            "{}",
            output_text(&out)
        );
        for selection_name in ["_NET_DESKTOP_MANAGER_S0", "XFDESKTOP_SELECTION_0"] {
            assert_eq!(
                selection(&mut c, selection_name),
                (selection_name == name).then_some(other.id())
            );
        }
        for property in ["XFCE_DESKTOP_WINDOW", "NAUTILUS_DESKTOP_WINDOW_ID"] {
            assert_eq!(root_window_property(&mut c, property), Some(other.id()));
        }
        assert!(!scene.has_owner("org.xfce.xfdesktop"));
    }
}
#[test]
fn x11_successor_selections_and_replaced_root_properties_survive_old_cleanup() {
    for stolen in ["_NET_DESKTOP_MANAGER_S0", "XFDESKTOP_SELECTION_0"] {
        let mut scene = Scene::new();
        let mut c = observe(&scene);
        scene.start("old", true);
        scene.until("Old desktop active", || {
            scene.state("old").is_some_and(|v| v["active"] == true)
        });
        let successor = peer(&mut c);
        // Pause the private old process so all successor state is published before it reacts.
        good(
            scene
                .command("kill")
                .args(["-STOP", &scene.children[0].id().to_string()])
                .output()
                .unwrap(),
        );
        claim(&mut c, stolen, successor);
        for property in ["XFCE_DESKTOP_WINDOW", "NAUTILUS_DESKTOP_WINDOW_ID"] {
            root_set(
                &mut c,
                property,
                "WINDOW",
                X11PropertyData::from_words(vec![successor.id()]).unwrap(),
            );
        }
        good(
            scene
                .command("kill")
                .args(["-CONT", &scene.children[0].id().to_string()])
                .output()
                .unwrap(),
        );
        assert!(!scene.wait_exit(0).success());
        assert_eq!(selection(&mut c, stolen), Some(successor.id()));
        let other = if stolen == "_NET_DESKTOP_MANAGER_S0" {
            "XFDESKTOP_SELECTION_0"
        } else {
            "_NET_DESKTOP_MANAGER_S0"
        };
        assert_eq!(selection(&mut c, other), None);
        for property in ["XFCE_DESKTOP_WINDOW", "NAUTILUS_DESKTOP_WINDOW_ID"] {
            assert_eq!(root_window_property(&mut c, property), Some(successor.id()));
        }
        assert!(!scene.has_owner("org.xfce.xfdesktop"));
    }
    // Each root property is individually compared, including type/format, on normal release.
    let mut scene = Scene::new();
    let mut c = observe(&scene);
    scene.start("normal", true);
    scene.until("Desktop active", || {
        scene.state("normal").is_some_and(|v| v["active"] == true)
    });
    let other = peer(&mut c);
    root_set(
        &mut c,
        "XFCE_DESKTOP_WINDOW",
        "WINDOW",
        X11PropertyData::from_words(vec![other.id()]).unwrap(),
    );
    root_set(
        &mut c,
        "NAUTILUS_DESKTOP_WINDOW_ID",
        "STRING",
        X11PropertyData::from_bytes(b"foreign".to_vec()).unwrap(),
    );
    good(scene.run(&["-Q"]));
    assert!(scene.wait_exit(0).success());
    assert_eq!(
        root_window_property(&mut c, "XFCE_DESKTOP_WINDOW"),
        Some(other.id())
    );
    let p = property(&mut c, "NAUTILUS_DESKTOP_WINDOW_ID");
    assert_eq!(p.format, 8);
    assert_eq!(p.data.unwrap().encoded(), b"foreign");
}
#[test]
fn x11_wait_checks_all_screens_and_cancellation_never_claims_the_desktop() {
    let mut scene = Scene::with_screens(2);
    let mut c = observe(&scene);
    let first = peer(&mut c);
    claim(&mut c, "WM_S0", first);
    scene.start("waiting", false);
    scene.until("WM readiness is pending", || {
        scene
            .state("waiting")
            .is_some_and(|v| v["phase"] == "waiting-for-wm")
    });
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(scene.state("waiting").unwrap()["active"], false);
    assert_eq!(selection(&mut c, "XFDESKTOP_SELECTION_0"), None);
    let second = peer(&mut c);
    claim(&mut c, "WM_S1", second);
    scene.until("All-screen WM readiness starts the desktop", || {
        scene.state("waiting").is_some_and(|v| v["active"] == true)
    });
    assert_eq!(selection(&mut c, "WM_S0"), Some(first.id()));
    assert_eq!(selection(&mut c, "WM_S1"), Some(second.id()));
    assert!(selection(&mut c, "XFDESKTOP_SELECTION_0").is_some());
    assert_eq!(selection(&mut c, "XFDESKTOP_SELECTION_1"), None);
    good(scene.run(&["-Q"]));
    assert!(scene.wait_exit(0).success());
    let mut cancelled = Scene::new();
    let mut observer = observe(&cancelled);
    cancelled.start("cancelled", false);
    cancelled.until("Cancellable WM wait reachable", || {
        cancelled
            .state("cancelled")
            .is_some_and(|v| v["phase"] == "waiting-for-wm")
    });
    good(cancelled.run(&["-Q"]));
    assert!(cancelled.wait_exit(0).success());
    assert_eq!(selection(&mut observer, "XFDESKTOP_SELECTION_0"), None);
    assert!(
        property(&mut observer, "XFCE_DESKTOP_WINDOW")
            .property_type
            .is_none()
    );
}
#[test]
fn x11_wm_timeout_falls_through_and_separate_buses_cannot_race_the_selections() {
    let mut scene = Scene::new();
    let start = Instant::now();
    scene.start("timeout", false);
    scene.until("Source WM timeout starts desktop", || {
        scene.state("timeout").is_some_and(|v| v["active"] == true)
    });
    assert!(start.elapsed() >= Duration::from_millis(4900));
    assert!(
        scene.state("timeout").unwrap()["warning"]
            .as_str()
            .unwrap()
            .contains("No window manager")
    );
    good(scene.run(&["-Q"]));
    assert!(scene.wait_exit(0).success());
    let mut other = Scene::new();
    other.display = scene.display.clone();
    scene.start("race-a", true);
    other.start("race-b", true);
    scene.until("Exactly one independent-bus desktop activates", || {
        let count = usize::from(scene.state("race-a").is_some_and(|v| v["active"] == true))
            + usize::from(other.state("race-b").is_some_and(|v| v["active"] == true));
        count == 1
    });
    let first_won = scene.state("race-a").is_some_and(|v| v["active"] == true);
    let mut c = observe(&scene);
    let owner = selection(&mut c, "XFDESKTOP_SELECTION_0").unwrap();
    assert_eq!(selection(&mut c, "_NET_DESKTOP_MANAGER_S0"), Some(owner));
    if first_won {
        assert!(!other.wait_exit(0).success());
        good(scene.run(&["-Q"]));
        assert!(scene.wait_exit(1).success());
    } else {
        assert!(!scene.wait_exit(1).success());
        good(other.run(&["-Q"]));
        assert!(other.wait_exit(0).success());
    }
    assert_eq!(selection(&mut c, "XFDESKTOP_SELECTION_0"), None);
}

#[test]
fn x11_selected_screen_identity_does_not_mutate_another_screen_root() {
    let mut scene = Scene::with_screens(2);
    let mut first_screen = observe(&scene);
    scene.display.push_str(".1");
    let mut selected = observe(&scene);
    scene.start("screen-one", true);
    scene.until("Selected-screen desktop activates", || {
        scene
            .state("screen-one")
            .is_some_and(|v| v["active"] == true)
    });
    let state = scene.state("screen-one").unwrap();
    assert_eq!(state["x11_ownership"]["screen"], 1);
    let desktop = state["surfaces"][0]["id"].as_u64().unwrap() as u32;
    assert!(selection(&mut selected, "XFDESKTOP_SELECTION_1").is_some());
    assert_eq!(
        root_window_property(&mut selected, "XFCE_DESKTOP_WINDOW"),
        Some(desktop)
    );
    assert_eq!(selection(&mut first_screen, "XFDESKTOP_SELECTION_0"), None);
    assert!(
        property(&mut first_screen, "XFCE_DESKTOP_WINDOW")
            .property_type
            .is_none()
    );
    good(scene.run(&["-Q"]));
    assert!(scene.wait_exit(0).success());
    assert!(
        property(&mut selected, "XFCE_DESKTOP_WINDOW")
            .property_type
            .is_none()
    );
}
#[test]
fn x11_duration_cancellation_during_wm_wait_leaves_no_late_identity() {
    let mut scene = Scene::new();
    let mut c = observe(&scene);
    let log = std::fs::File::create(scene.root.join("deadline.log")).unwrap();
    let child = scene
        .command(PROGRAM)
        .args(["--duration=1", "--status-file"])
        .arg(scene.root.join("deadline.json"))
        .arg("--config")
        .arg(scene.root.join("scales.json"))
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    scene.children.push(child);
    scene.until("Bounded WM wait starts", || {
        scene
            .state("deadline")
            .is_some_and(|v| v["phase"] == "waiting-for-wm")
    });
    assert_eq!(selection(&mut c, "XFDESKTOP_SELECTION_0"), None);
    assert!(scene.wait_exit(0).success());
    assert!(
        scene.state("deadline").unwrap()["surfaces"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(selection(&mut c, "XFDESKTOP_SELECTION_0"), None);
    assert_eq!(selection(&mut c, "_NET_DESKTOP_MANAGER_S0"), None);
    assert!(
        property(&mut c, "XFCE_DESKTOP_WINDOW")
            .property_type
            .is_none()
    );
}

fn png(path: &std::path::Path, rgb: [u8; 3]) {
    let pixels = vec![hexface::surface::RgbaPixel::new(rgb[0], rgb[1], rgb[2], 255); 4];
    let encoded = hexface::png::encode_png_rgba(
        hexface::geometry::PixelDimensions::new(2, 2).unwrap(),
        &pixels,
        hexface::color::RgbProfile::Srgb,
        Default::default(),
    )
    .unwrap();
    std::fs::write(path, encoded.bytes()).unwrap();
}
fn action_profile(scene: &Scene, value: Value) {
    let policy = hexface::hex_desktop::policy::Policy::parse(&value).unwrap();
    policy
        .save(&scene.root.join("scales.hex-desktop.json"))
        .unwrap();
}
fn key(scene: &Scene, sequence: &[&str]) {
    good(
        scene
            .command("xdotool")
            .arg("key")
            .args(sequence)
            .output()
            .unwrap(),
    );
}
fn menu_ready(scene: &Scene, label: &str) -> Value {
    scene.until("Menu maps as a real popup", || {
        scene
            .state(label)
            .is_some_and(|v| v["desktop_actions"]["menu"]["open"] == true)
    });
    let state = scene.state(label).unwrap();
    let id = state["desktop_actions"]["menu"]["window"]
        .as_u64()
        .unwrap()
        .to_string();
    good(
        scene
            .command("xwininfo")
            .args(["-id", &id])
            .output()
            .unwrap(),
    );
    state["desktop_actions"]["menu"].clone()
}
#[test]
fn manual_next_changes_wallpaper_pixels_wraps_persists_and_rejects_bad_images() {
    let mut scene = Scene::new();
    let red = scene.root.join("red fixture.png");
    let blue = scene.root.join("blue.png");
    png(&red, [200, 30, 40]);
    png(&blue, [20, 40, 190]);
    action_profile(
        &scene,
        serde_json::json!({"version":1,"backdrops":{"*":{"enabled":true,"images":[red,blue],"current":red}}}),
    );
    scene.start("cycle", true);
    scene.until("Wallpaper appears", || {
        scene.state("cycle").is_some_and(|v| {
            v["active"] == true
                && scene.center_pixel(v["surfaces"][0]["id"].as_u64().unwrap()) == [200, 30, 40]
        })
    });
    let desktop = scene.state("cycle").unwrap()["surfaces"][0]["id"]
        .as_u64()
        .unwrap();
    good(scene.run(&["--next"]));
    scene.until("Manual next paints next image", || {
        scene.center_pixel(desktop) == [20, 40, 190]
    });
    let profile =
        hexface::hex_desktop::policy::Policy::load(&scene.root.join("scales.hex-desktop.json"))
            .unwrap();
    assert_eq!(
        profile.backdrop("screen").unwrap().current.as_ref(),
        Some(&blue)
    );
    good(scene.activate("next", "[]"));
    scene.until("Manual next wraps", || {
        scene.center_pixel(desktop) == [200, 30, 40]
    });
    std::fs::write(&blue, b"invalid PNG").unwrap();
    let before = std::fs::read(scene.root.join("scales.hex-desktop.json")).unwrap();
    let failed = scene.run(&["--next"]);
    assert!(!failed.status.success());
    assert_eq!(
        std::fs::read(scene.root.join("scales.hex-desktop.json")).unwrap(),
        before
    );
    assert_eq!(scene.center_pixel(desktop), [200, 30, 40]);
    action_profile(
        &scene,
        serde_json::json!({"version":1,"backdrops":{"*":{"enabled":false,"images":[red],"current":red}}}),
    );
    good(scene.run(&["--reload"]));
    good(scene.run(&["--next"]));
    assert_eq!(scene.center_pixel(desktop), [200, 30, 40]);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(0).success());
}
#[test]
fn primary_menu_launches_current_application_and_rejects_a_stale_entry() {
    let mut scene = Scene::new();
    start_xfconf(&mut scene);
    good(xfconf_query(
        &scene,
        &["-p", "/desktop-icons/style", "-n", "-t", "int", "-s", "0"],
    ));
    std::fs::create_dir_all(scene.root.join("data/applications")).unwrap();
    std::fs::create_dir_all(scene.root.join("config/menus")).unwrap();
    let marker = scene.root.join("application activated");
    let other = scene.root.join("stale target");
    let entry = scene.root.join("data/applications/fixture.desktop");
    let desktop_entry = |path: &std::path::Path| {
        format!(
            "[Desktop Entry]\nType=Application\nName=Fixture application\nExec=/usr/bin/touch \"{}\"\n",
            path.display()
        )
    };
    std::fs::write(&entry, desktop_entry(&marker)).unwrap();
    std::fs::write(scene.root.join("config/menus/xfce-applications.menu"),"<Menu><Name>Applications</Name><Include><Filename>fixture.desktop</Filename></Include></Menu>").unwrap();
    scene.start("apps", true);
    scene.until("Desktop active", || {
        scene.state("apps").is_some_and(|v| {
            v["active"] == true && !v["desktop_actions"]["applications_menu"]["source"].is_null()
        })
    });
    scene.until("None icon manager and positions settled", || {
        scene.state("apps").is_some_and(|v| {
            v["settings"]["properties"]["/desktop-icons/style"]["value"] == 0
                && v["desktop_actions"]["positions"]["loaded"] == true
        })
    });
    std::thread::sleep(Duration::from_millis(800));
    good(scene.run(&["--menu"]));
    let menu = menu_ready(&scene, "apps");
    assert_eq!(menu["primary"], true);
    assert!(
        menu["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["caption"] == "Fixture application")
    );
    key(&scene, &["End", "Return"]);
    scene.until("Menu entry really launches the configured argv", || {
        marker.exists()
    });
    good(scene.run(&["--menu"]));
    menu_ready(&scene, "apps");
    std::fs::write(&entry, desktop_entry(&other)).unwrap();
    key(&scene, &["End", "Return"]);
    scene.until("Changed application is rejected", || {
        scene.state("apps").is_some_and(|v| {
            v["desktop_actions"]["menu"]["open"] == false
                || v["desktop_actions"]["error"]
                    .as_str()
                    .is_some_and(|s| s.contains("changed"))
        })
    });
    assert!(!other.exists());
    action_profile(
        &scene,
        serde_json::json!({"version":1,"menu":false,"windowlist":false}),
    );
    good(scene.run(&["--menu"]));
    scene.until("Disabled menu does not create a popup", || {
        scene
            .state("apps")
            .is_some_and(|v| v["desktop_actions"]["menu"]["open"] == false)
    });
    good(scene.run(&["--windowlist"]));
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn window_list_maps_current_clients_and_activation_sends_a_real_ewmh_request() {
    let mut scene = Scene::new();
    let mut c = observe(&scene);
    let _wm = menu_wm(&mut c, 1);
    let app = peer(&mut c);
    c.set_title(app, &X11WindowTitle::new("Fixture editor".into()).unwrap())
        .unwrap();
    c.map_window(app).unwrap();
    root_set(
        &mut c,
        "_NET_CLIENT_LIST",
        "WINDOW",
        X11PropertyData::from_words(vec![app.id()]).unwrap(),
    );
    let root = c.peer_window(c.screen().root).unwrap();
    c.set_peer_event_mask(root, X11EventMask::SUBSTRUCTURE)
        .unwrap();
    c.synchronize().unwrap();
    let active = atom(&mut c, "_NET_ACTIVE_WINDOW");
    scene.start("windows", true);
    scene.until("Desktop active", || {
        scene.state("windows").is_some_and(|v| {
            v["active"] == true && v["desktop_actions"]["window_list"]["windows"] == 1
        })
    });
    good(scene.run(&["--windowlist"]));
    let menu = menu_ready(&scene, "windows");
    assert_eq!(menu["primary"], false);
    assert!(
        menu["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["window"] == app.id())
    );
    key(&scene, &["Home", "Down", "Return"]);
    let deadline = Instant::now() + DEADLINE;
    loop {
        assert!(
            Instant::now() < deadline,
            "Window menu did not send activation"
        );
        if let Some(X11ServerMessage::Event(event)) =
            c.poll_message(Duration::from_millis(20)).unwrap()
        {
            if let X11EventKind::ClientMessage {
                window,
                message_type,
                ..
            } = event.kind
            {
                if message_type == active.id() {
                    assert_eq!(window, app.id());
                    break;
                }
            }
        }
    }
    good(scene.run(&["--windowlist"]));
    menu_ready(&scene, "windows");
    c.set_title(app, &X11WindowTitle::new("Changed editor".into()).unwrap())
        .unwrap();
    c.synchronize().unwrap();
    key(&scene, &["Home", "Down", "Return"]);
    scene.until("Stale window callback is rejected", || {
        scene.state("windows").is_some_and(|v| {
            v["desktop_actions"]["menu"]["open"] == false
                || v["desktop_actions"]["error"]
                    .as_str()
                    .is_some_and(|s| s.contains("Window changed"))
        })
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(0).success());
}
#[test]
fn arrange_reorders_actual_desktop_cells_and_persists_the_sorted_layout() {
    let mut scene = Scene::new();
    let folder = scene.root.join("Desktop");
    std::fs::create_dir_all(folder.join("Folder")).unwrap();
    std::fs::write(folder.join("zeta.txt"), b"z").unwrap();
    std::fs::write(folder.join("Alpha.txt"), b"a").unwrap();
    std::fs::write(folder.join("Beta.txt"), b"b").unwrap();
    std::fs::write(folder.join("alpha.txt"), b"a").unwrap();
    action_profile(
        &scene,
        serde_json::json!({"version":1,"icon_order":["zeta.txt","alpha.txt","Beta.txt","Alpha.txt","Folder"]}),
    );
    scene.start("icons", true);
    let order = |scene: &Scene, label: &str| {
        scene
            .state(label)
            .and_then(|v| {
                v["desktop_actions"]["icons"][0]["items"]
                    .as_array()
                    .cloned()
            })
            .map(|items| {
                items
                    .iter()
                    .filter(|i| i["regular"] == true)
                    .map(|i| i["name"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            })
    };
    scene.until("Configured icon order is rendered", || {
        order(&scene, "icons")
            == Some(vec![
                "zeta.txt".into(),
                "alpha.txt".into(),
                "Beta.txt".into(),
                "Alpha.txt".into(),
                "Folder".into(),
            ])
    });
    good(scene.run(&["--arrange"]));
    let expected = vec![
        "Folder".to_owned(),
        "Alpha.txt".to_owned(),
        "Beta.txt".to_owned(),
        "alpha.txt".to_owned(),
        "zeta.txt".to_owned(),
    ];
    scene.until("Arrange updates the actual cells", || {
        order(&scene, "icons") == Some(expected.clone())
    });
    scene.until("Arranged cells have current allocations", || {
        scene.state("icons").is_some_and(|v| {
            let all = v["desktop_actions"]["icons"][0]["items"]
                .as_array()
                .unwrap();
            let items = all
                .iter()
                .filter(|i| i["regular"] == true)
                .collect::<Vec<_>>();
            items.iter().all(|i| i["bounds"][2].as_i64().unwrap() > 0)
                && items.windows(2).all(|p| {
                    (
                        p[0]["cell"][1].as_u64().unwrap(),
                        p[0]["cell"][0].as_u64().unwrap(),
                    ) < (
                        p[1]["cell"][1].as_u64().unwrap(),
                        p[1]["cell"][0].as_u64().unwrap(),
                    )
                })
        })
    });
    assert_eq!(
        hexface::hex_desktop::policy::Policy::load(&scene.root.join("scales.hex-desktop.json"))
            .unwrap()
            .icon_order,
        expected
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(0).success());
    scene.start("restored-icons", true);
    scene.until("Sorted layout survives restart", || {
        order(&scene, "restored-icons") == Some(expected.clone())
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

#[test]
fn live_output_reconciliation_preserves_survivors_groups_clones_and_resumes_after_zero_outputs() {
    let mut scene = Scene::new();
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &scene.root.join("xorg"),
    );
    scene.display = server.name();
    server.tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY0",
            "--mode",
            "640x480",
            "--pos",
            "0x0",
            "--primary",
            "--output",
            "DUMMY1",
            "--mode",
            "640x480",
            "--pos",
            "640x0",
            "--fb",
            "1280x480",
        ],
    );
    scene.start("hotplug", true);
    scene.until("Two native desktops map", || {
        scene
            .state("hotplug")
            .is_some_and(|v| v["surfaces"].as_array().is_some_and(|a| a.len() == 2))
    });
    let original = scene.state("hotplug").unwrap();
    let identity = original["surfaces"][0]["id"].as_u64().unwrap();
    let owner = scene.owner();
    good(scene.run(&["--menu"]));
    server.tool_ok("xrandr", &["--output", "DUMMY1", "--pos", "0x0"]);
    scene.until("Clone grouping removes one desktop and its popup", || {
        scene.state("hotplug").is_some_and(|v| {
            v["surfaces"].as_array().is_some_and(|a| a.len() == 1)
                && v["outputs"][0]["name"] == "DUMMY0"
                && v["desktop_actions"]["menu"]["open"] == false
        })
    });
    assert_eq!(
        scene.state("hotplug").unwrap()["surfaces"][0]["id"],
        identity
    );
    server.tool_ok("xrandr", &["--output", "DUMMY1", "--primary"]);
    scene.until("New primary wins mirror group", || {
        scene
            .state("hotplug")
            .is_some_and(|v| v["outputs"][0]["name"] == "DUMMY1")
    });
    server.tool_ok(
        "xrandr",
        &["--output", "DUMMY0", "--off", "--output", "DUMMY1", "--off"],
    );
    scene.until(
        "All outputs off retains the live component with zero surfaces",
        || {
            scene.state("hotplug").is_some_and(|v| {
                v["active"] == true && v["surfaces"].as_array().is_some_and(|a| a.is_empty())
            })
        },
    );
    assert_eq!(scene.owner(), owner);
    let mut observer = observe(&scene);
    assert!(root_window_property(&mut observer, "XFCE_DESKTOP_WINDOW").is_none());
    assert!(selection(&mut observer, "_NET_DESKTOP_MANAGER_S0").is_some());
    good(scene.run(&["--menu"]));
    good(scene.run(&["--arrange"]));
    server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY1",
            "--mode",
            "640x480",
            "--pos",
            "0x0",
            "--primary",
        ],
    );
    scene.until(
        "Reconnect maps a new desktop under the same service owner",
        || {
            scene.state("hotplug").is_some_and(|v| {
                v["surfaces"].as_array().is_some_and(|a| a.len() == 1)
                    && v["outputs"][0]["name"] == "DUMMY1"
            })
        },
    );
    assert_eq!(scene.owner(), owner);
    assert_ne!(
        scene.state("hotplug").unwrap()["surfaces"][0]["id"],
        identity
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(0).success());
}

fn xfconf_query(scene: &Scene, args: &[&str]) -> Output {
    scene
        .command("xfconf-query")
        .args(["-c", "xfce4-desktop"])
        .args(args)
        .output()
        .unwrap()
}
fn start_xfconf(scene: &mut Scene) -> usize {
    let log = std::fs::File::create(
        scene
            .root
            .join(format!("xfconf-{}.log", scene.children.len())),
    )
    .unwrap();
    let index = scene.children.len();
    scene.children.push(
        scene
            .command("/usr/lib/x86_64-linux-gnu/xfce4/xfconf/xfconfd")
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    scene.until("Private Xfconf became available", || {
        scene.has_owner("org.xfce.Xfconf")
    });
    index
}
#[test]
fn real_xfconf_migrates_live_values_updates_native_views_and_reconnects_without_restarting_desktop()
{
    let mut scene = Scene::new();
    std::fs::create_dir_all(scene.root.join("Desktop")).unwrap();
    std::fs::write(scene.root.join("Desktop/visible.txt"), b"fixture").unwrap();
    std::fs::write(scene.root.join("Desktop/.hidden.txt"), b"fixture").unwrap();
    let wallpaper = scene.root.join("backdrop.png");
    png(&wallpaper, [90, 30, 160]);
    let next_wallpaper = scene.root.join("z-next.png");
    png(&next_wallpaper, [30, 160, 90]);
    let channel = scene.root.join("config/xfce4/xfconf/xfce-perchannel-xml");
    std::fs::create_dir_all(&channel).unwrap();
    std::fs::write(channel.join("xfce4-desktop.xml"),format!(r#"<?xml version="1.0"?><channel name="xfce4-desktop" version="1.0">
      <property name="desktop-menu" type="empty"><property name="show" type="bool" value="false"/></property>
      <property name="desktop-icons" type="empty"><property name="icon-size" type="uint" value="80"/></property>
      <property name="unrelated" type="string" value="keep user intent"/>
      <property name="backdrop" type="empty"><property name="screen0" type="empty"><property name="monitor0" type="empty"><property name="image-path" type="string" value="{}"/><property name="backdrop-cycle-enable" type="bool" value="true"/></property></property></property>
      </channel>"#,wallpaper.display())).unwrap();
    // An absent service is recoverable: the desktop starts before its configuration daemon.
    scene.start("settings", true);
    scene.until("Desktop remains active without Xfconf", || {
        scene.state("settings").is_some_and(|v| v["active"] == true)
    });
    let desktop_owner = scene.owner();
    let daemon = start_xfconf(&mut scene);
    let image = "/backdrop/screen0/monitorscreen/workspace0/last-image";
    scene.until(
        "Legacy settings migrate and paint through the native host",
        || {
            scene.state("settings").is_some_and(|v| {
                v["settings"]["properties"][image]["value"] == wallpaper.to_str().unwrap()
                    && v["settings"]["properties"]["/last-settings-migration-version"]["value"] == 1
                    && scene.center_pixel(v["surfaces"][0]["id"].as_u64().unwrap()) == [90, 30, 160]
            })
        },
    );
    assert!(
        !xfconf_query(&scene, &["-p", "/backdrop/screen0/monitor0/image-path"])
            .status
            .success()
    );
    assert!(output_text(&xfconf_query(&scene, &["-p", "/unrelated"])).contains("keep user intent"));
    good(scene.run(&["--next"]));
    scene.until("Next publishes and paints through Xfconf readback", || {
        scene.state("settings").is_some_and(|v| {
            v["settings"]["properties"][image]["value"] == next_wallpaper.to_str().unwrap()
                && scene.center_pixel(v["surfaces"][0]["id"].as_u64().unwrap()) == [30, 160, 90]
        })
    });
    assert!(
        output_text(&xfconf_query(&scene, &["-p", image]))
            .contains(next_wallpaper.to_str().unwrap())
    );
    good(xfconf_query(
        &scene,
        &[
            "-p",
            "/backdrop/screen0/monitorscreen/workspace0/image-style",
            "-n",
            "-t",
            "int",
            "-s",
            "999",
        ],
    ));
    scene.until("Malformed enum is visible and does not replace the last valid value",||scene.state("settings").is_some_and(|v|v["settings"]["errors"].as_array().is_some_and(|a|!a.is_empty()) && v["settings"]["properties"]["/backdrop/screen0/monitorscreen/workspace0/image-style"]["value"]==5));
    scene.until("Explicit icon size reaches actual cells", || {
        scene.state("settings").is_some_and(|v| {
            v["desktop_actions"]["icons"][0]["items"][0]["bounds"][2]
                .as_i64()
                .is_some_and(|n| n >= 112)
        })
    });
    good(scene.run(&["--menu"]));
    let menu = menu_ready(&scene, "settings");
    assert!(
        menu["popups"][0]["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["caption"] != "Applications")
    );
    key(&scene, &["Escape"]);
    good(xfconf_query(
        &scene,
        &["-p", "/desktop-menu/show", "-s", "true"],
    ));
    scene.until("Menu setting updates without reload", || {
        scene
            .state("settings")
            .is_some_and(|v| v["settings"]["properties"]["/desktop-menu/show"]["value"] == true)
    });
    good(scene.run(&["--menu"]));
    menu_ready(&scene, "settings");
    good(xfconf_query(
        &scene,
        &["-p", "/desktop-menu/show", "-s", "false"],
    ));
    scene.until("Live disable retires an open native popup", || {
        scene.state("settings").is_some_and(|v| {
            v["settings"]["properties"]["/desktop-menu/show"]["value"] == false
                && v["desktop_actions"]["menu"]["open"] == false
        })
    });
    good(xfconf_query(
        &scene,
        &[
            "-p",
            "/desktop-icons/show-hidden-files",
            "-n",
            "-t",
            "bool",
            "-s",
            "true",
        ],
    ));
    scene.until("Live file visibility reaches actual cells", || {
        scene.state("settings").is_some_and(|v| {
            v["desktop_actions"]["icons"][0]["items"]
                .as_array()
                .is_some_and(|a| a.iter().filter(|i| i["regular"] == true).count() == 2)
        })
    });
    good(xfconf_query(&scene, &["-p", "/desktop-menu/show", "-r"]));
    scene.until(
        "Reset restores default without an implicit override",
        || {
            scene.state("settings").is_some_and(|v| {
                v["settings"]["properties"]["/desktop-menu/show"]["default"] == true
            })
        },
    );
    let previous = scene.state("settings").unwrap()["settings"]["owner"].clone();
    scene.children[daemon].kill().unwrap();
    scene.children[daemon].wait().unwrap();
    scene.until("Configuration owner disappears", || {
        !scene.has_owner("org.xfce.Xfconf")
    });
    start_xfconf(&mut scene);
    scene.until("Worker adopts a replacement Xfconf owner", || {
        scene.state("settings").is_some_and(|v| {
            v["settings"]["owner"].is_string()
                && v["settings"]["owner"] != previous
                && v["settings_error"].is_null()
        })
    });
    assert_eq!(scene.owner(), desktop_owner);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(0).success());
}
#[test]
fn real_xfconf_kiosk_locks_prevent_wallpaper_publication_and_preserve_intent() {
    let mut scene = Scene::new();
    let red = scene.root.join("red.png");
    let blue = scene.root.join("blue.png");
    png(&red, [190, 20, 30]);
    png(&blue, [20, 30, 190]);
    action_profile(
        &scene,
        serde_json::json!({"version":1,"backdrops":{"*":{"enabled":true,"images":[red,blue],"current":red}}}),
    );
    let defaults = scene.root.join("empty/xfce4/xfconf/xfce-perchannel-xml");
    std::fs::create_dir_all(&defaults).unwrap();
    std::fs::write(defaults.join("xfce4-desktop.xml"),format!(r#"<?xml version="1.0"?><channel name="xfce4-desktop" version="1.0" unlocked="root"><property name="backdrop" type="empty"><property name="screen0" type="empty"><property name="monitorscreen" type="empty"><property name="workspace0" type="empty"><property name="last-image" type="string" value="{}"/><property name="backdrop-cycle-enable" type="bool" value="true"/></property></property></property></property></channel>"#,red.display())).unwrap();
    start_xfconf(&mut scene);
    scene.start("locked", true);
    let image = "/backdrop/screen0/monitorscreen/workspace0/last-image";
    scene.until("Native worker observes real kiosk locks", || {
        scene
            .state("locked")
            .is_some_and(|v| v["settings"]["properties"][image]["locked"] == true)
    });
    let before = std::fs::read(scene.root.join("scales.hex-desktop.json")).unwrap();
    let response = scene.run(&["--next"]);
    assert!(!response.status.success());
    assert!(output_text(&response).contains("locked"));
    assert_eq!(
        std::fs::read(scene.root.join("scales.hex-desktop.json")).unwrap(),
        before
    );
    let state = scene.state("locked").unwrap();
    assert_eq!(
        scene.center_pixel(state["surfaces"][0]["id"].as_u64().unwrap()),
        [190, 20, 30]
    );
    assert!(output_text(&xfconf_query(&scene, &["-p", image])).contains(red.to_str().unwrap()));
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

struct SessionPeer {
    state: std::sync::Arc<std::sync::Mutex<Value>>,
    commands: std::sync::mpsc::Sender<(String, Vec<hexface::desktop_bus::BusValue>, bool)>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl SessionPeer {
    fn start(scene: &Scene, native: bool, reject: bool) -> Self {
        use hexface::desktop_bus::{BusMessageKind as K, BusValue as B, DesktopBusConnection};
        use hexface::session_manager as sm;
        let mut bus = DesktopBusConnection::connect_address(&scene.address).unwrap();
        assert_eq!(bus.request_name(sm::SERVICE, 4).unwrap(), 1);
        let state = std::sync::Arc::new(std::sync::Mutex::new(
            serde_json::json!({"owner":bus.unique_name(),"registrations":0,"unregisters":0,"properties":{},"responses":0,"history":[]}),
        ));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (commands, rx) = std::sync::mpsc::channel::<(String, Vec<B>, bool)>();
        let (snapshot, ending) = (state.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            let mut properties = sm::SmProperties::default();
            let mut path = String::new();
            while !ending.load(Ordering::SeqCst) {
                while let Ok((member, body, wrong_path)) = rx.try_recv() {
                    let target = if wrong_path {
                        format!("{}/retired", sm::CLIENT_PREFIX.trim_end_matches('/'))
                    } else {
                        path.clone()
                    };
                    if !target.is_empty() {
                        bus.signal(&target, sm::CLIENT_INTERFACE, &member, body)
                            .unwrap();
                    }
                }
                let Some(request) = bus.receive(Duration::from_millis(10)).unwrap() else {
                    continue;
                };
                if request.kind != K::MethodCall {
                    continue;
                }
                let member = request.member.as_deref().unwrap_or("");
                let reply = match member {
                    "GetInfo" => vec![
                        B::String(
                            if native {
                                "Hexface Session Manager"
                            } else {
                                "Foreign Session Manager"
                            }
                            .into(),
                        ),
                        B::String("fixture".into()),
                        B::String(if native { "Hexface" } else { "Foreign" }.into()),
                    ],
                    "RegisterClient" => {
                        if reject {
                            bus.reply_error(
                                &request,
                                "org.freedesktop.DBus.Error.NotSupported",
                                vec![B::String("Rejected fixture registration".into())],
                            )
                            .unwrap();
                            continue;
                        }
                        let mut state = snapshot.lock().unwrap();
                        let generation = state["registrations"].as_u64().unwrap() + 1;
                        state["registrations"] = serde_json::json!(generation);
                        path = format!("{}desktop_{generation}", sm::CLIENT_PREFIX);
                        state["path"] = serde_json::json!(path);
                        properties = sm::SmProperties::default();
                        vec![B::ObjectPath(path.clone())]
                    }
                    "SetSmProperties" => {
                        let [value] = request.body.as_slice() else {
                            panic!("Invalid SM property call")
                        };
                        let changes = sm::SmProperties::from_bus(value).unwrap();
                        properties.set(changes.clone()).unwrap();
                        let mut state = snapshot.lock().unwrap();
                        state["properties"] = serde_json::json!(
                            changes
                                .iter()
                                .map(|(k, v)| (k.clone(), format!("{v:?}")))
                                .collect::<std::collections::BTreeMap<_, _>>()
                        );
                        if let Some(sm::SmValue::Byte(style)) = properties.get("RestartStyleHint") {
                            state["restart_style"] = serde_json::json!(*style);
                            state["history"]
                                .as_array_mut()
                                .unwrap()
                                .push(serde_json::json!(*style));
                        }
                        state["priority"] = serde_json::json!(properties.priority());
                        state["role"] =
                            serde_json::json!(format!("{:?}", properties.get("_Hexface_Role")));
                        vec![]
                    }
                    "GetAllSmProperties" => vec![properties.to_bus(None)],
                    "EndSessionResponse" => {
                        assert!(
                            matches!(request.body.as_slice(),[B::Bool(true),B::String(s)]if s.is_empty())
                        );
                        let mut state = snapshot.lock().unwrap();
                        let count = state["responses"].as_u64().unwrap() + 1;
                        state["responses"] = serde_json::json!(count);
                        vec![]
                    }
                    "UnregisterClient" => {
                        let mut state = snapshot.lock().unwrap();
                        let count = state["unregisters"].as_u64().unwrap() + 1;
                        state["unregisters"] = serde_json::json!(count);
                        vec![]
                    }
                    _ => {
                        bus.reply_error(
                            &request,
                            "org.freedesktop.DBus.Error.UnknownMethod",
                            vec![],
                        )
                        .unwrap();
                        continue;
                    }
                };
                bus.reply(&request, reply).unwrap();
            }
        });
        Self {
            state,
            commands,
            stop,
            thread: Some(thread),
        }
    }
    fn state(&self) -> Value {
        self.state.lock().unwrap().clone()
    }
    fn signal(&self, member: &str, body: Vec<hexface::desktop_bus::BusValue>, wrong_path: bool) {
        self.commands
            .send((member.into(), body, wrong_path))
            .unwrap();
    }
}
impl Drop for SessionPeer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}
#[test]
fn native_session_registration_survives_reload_and_explicit_quit_cleans_owned_work_once() {
    let mut scene = Scene::new();
    let manager = SessionPeer::start(&scene, true, false);
    scene.start("lifecycle", true);
    scene.until("Desktop publishes its native session registration", || {
        scene
            .state("lifecycle")
            .is_some_and(|v| v["session"]["registered"] == true)
    });
    assert_eq!(manager.state()["restart_style"], 2);
    assert_eq!(manager.state()["priority"], 35);
    assert!(
        manager.state()["role"]
            .as_str()
            .unwrap()
            .contains("desktop")
    );
    let initial = scene.state("lifecycle").unwrap();
    let path = initial["session"]["path"].clone();
    let desktop = initial["surfaces"][0]["id"].clone();
    good(scene.run(&["--menu"]));
    good(scene.run(&["--reload"]));
    scene.until("Reload advances only the desktop work generation", || {
        scene.state("lifecycle").is_some_and(|v| {
            v["lifecycle"]["reload_generation"] == 1
                && v["desktop_actions"]["menu"]["open"] == false
        })
    });
    let current = scene.state("lifecycle").unwrap();
    assert_eq!(current["session"]["path"], path);
    assert_eq!(current["surfaces"][0]["id"], desktop);
    assert_eq!(manager.state()["registrations"], 1);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(0).success());
    assert_eq!(manager.state()["restart_style"], 0);
    assert_eq!(manager.state()["unregisters"], 1);
    let final_state = scene.state("lifecycle").unwrap();
    assert_eq!(final_state["lifecycle"]["cleanup_runs"], 1);
    assert_eq!(final_state["lifecycle"]["stopped"], true);
    assert_eq!(final_state["lifecycle"]["reason"], "explicit-quit");
    assert_eq!(final_state["surfaces"].as_array().unwrap().len(), 0);
    let terminal = std::fs::read(scene.root.join("lifecycle.json")).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        std::fs::read(scene.root.join("lifecycle.json")).unwrap(),
        terminal
    );
    let mut observer = observe(&scene);
    assert!(root_window_property(&mut observer, "XFCE_DESKTOP_WINDOW").is_none());
    assert!(selection(&mut observer, "_NET_DESKTOP_MANAGER_S0").is_none());
}
#[test]
fn posix_quit_signals_cancel_wm_wait_with_immediate_restart_intent_retained() {
    for signal in ["HUP", "INT", "TERM"] {
        let mut scene = Scene::new();
        let manager = SessionPeer::start(&scene, true, false);
        scene.start("signal", false);
        scene.until("Session registers during cancellable WM wait", || {
            scene.state("signal").is_some_and(|v| {
                v["session"]["registered"] == true && v["phase"] == "waiting-for-wm"
            })
        });
        good(
            Command::new("kill")
                .args(["-s", signal, &scene.children[0].id().to_string()])
                .output()
                .unwrap(),
        );
        assert!(scene.wait_exit(0).success());
        assert_eq!(manager.state()["restart_style"], 2);
        let state = scene.state("signal").unwrap();
        assert_eq!(state["lifecycle"]["cleanup_runs"], 1);
        assert_eq!(state["active"], false);
        assert!(state["surfaces"].as_array().unwrap().is_empty());
        let mut observer = observe(&scene);
        assert!(selection(&mut observer, "_NET_DESKTOP_MANAGER_S0").is_none());
    }
}
#[test]
fn session_signals_require_current_owner_path_and_shape_and_acknowledge_query_cancellation() {
    use hexface::desktop_bus::{BusValue as B, DesktopBusConnection};
    let mut scene = Scene::new();
    let manager = SessionPeer::start(&scene, true, false);
    scene.start("session-stop", true);
    scene.until("Session registration is live", || {
        scene
            .state("session-stop")
            .is_some_and(|v| v["session"]["registered"] == true)
    });
    let path = scene.state("session-stop").unwrap()["session"]["path"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut foreign = DesktopBusConnection::connect_address(&scene.address).unwrap();
    foreign
        .signal(
            &path,
            hexface::session_manager::CLIENT_INTERFACE,
            "Stop",
            vec![],
        )
        .unwrap();
    manager.signal("Stop", vec![], true);
    manager.signal("Stop", vec![B::U32(1)], false);
    manager.signal("QueryEndSession", vec![B::U32(1)], false);
    scene.until("Native query response received", || {
        manager.state()["responses"] == 1
    });
    manager.signal("CancelEndSession", vec![], false);
    std::thread::sleep(Duration::from_millis(120));
    assert!(scene.children[0].try_wait().unwrap().is_none());
    manager.signal("Stop", vec![], false);
    assert!(scene.wait_exit(0).success());
    let state = scene.state("session-stop").unwrap();
    assert_eq!(state["lifecycle"]["reason"], "session-stop");
    assert_eq!(state["lifecycle"]["cleanup_runs"], 1);
    assert_eq!(manager.state()["restart_style"], 2);
}
#[test]
fn unavailable_or_foreign_session_registration_never_claims_a_second_manager_authority() {
    for (native, reject) in [(false, false), (true, true)] {
        let mut scene = Scene::new();
        let manager = SessionPeer::start(&scene, native, reject);
        let owner = manager.state()["owner"].clone();
        scene.start("unregistered", true);
        scene.until(
            "Registration failure is diagnostic while desktop remains active",
            || {
                scene.state("unregistered").is_some_and(|v| {
                    v["active"] == true
                        && v["session"]["registered"] == false
                        && v["session"]["error"].is_string()
                })
            },
        );
        assert_eq!(manager.state()["owner"], owner);
        assert_eq!(manager.state()["registrations"], 0);
        good(scene.run(&["--quit"]));
        assert!(scene.wait_exit(0).success());
    }
}
#[test]
fn an_unexpected_process_loss_does_not_rewrite_the_registered_restart_intent() {
    let mut scene = Scene::new();
    let manager = SessionPeer::start(&scene, true, false);
    scene.start("unexpected", true);
    scene.until("Session restart intent is registered", || {
        scene
            .state("unexpected")
            .is_some_and(|v| v["session"]["registered"] == true)
    });
    scene.children[0].kill().unwrap();
    scene.children[0].wait().unwrap();
    assert_eq!(manager.state()["restart_style"], 2);
    assert_eq!(manager.state()["unregisters"], 0);
}

#[test]
fn real_native_session_manager_accepts_the_desktop_role_and_readback_contract() {
    let mut scene = Scene::new();
    start_xfconf(&mut scene);
    std::fs::write(
        scene.root.join("scales.session-manager.json"),
        hexface::session_manager::SessionConfig::default()
            .value()
            .to_string(),
    )
    .unwrap();
    let log = std::fs::File::create(scene.root.join("real-manager.log")).unwrap();
    scene.children.push(
        scene
            .command(env!("CARGO_BIN_EXE_hextk-desktop-session"))
            .args(["--session-manager", "--duration", "60", "--config"])
            .arg(scene.root.join("scales.json"))
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    scene.until("Real private native manager owns its service", || {
        scene.has_owner("org.xfce.SessionManager")
    });
    scene.start("real-manager-client", true);
    scene.until("Real manager accepts properties and their readback", || {
        scene.state("real-manager-client").is_some_and(|v| {
            v["session"]["registered"] == true
                && v["session"]["restart_style"] == 2
                && v["session"]["priority"] == 35
        })
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(2).success());
    assert_eq!(
        scene.state("real-manager-client").unwrap()["session"]["restart_style"],
        0
    );
    assert!(scene.has_owner("org.xfce.SessionManager"));
}
#[test]
fn session_owner_replacement_retires_the_old_receipt_before_registering_a_new_generation() {
    let mut scene = Scene::new();
    let manager = SessionPeer::start(&scene, true, false);
    scene.start("manager-generation", true);
    scene.until("Initial session generation registered", || {
        scene
            .state("manager-generation")
            .is_some_and(|v| v["session"]["registered"] == true)
    });
    let old = scene.state("manager-generation").unwrap()["session"]["owner"].clone();
    drop(manager);
    scene.until("Old manager released its name", || {
        !scene.has_owner("org.xfce.SessionManager")
    });
    let manager = SessionPeer::start(&scene, true, false);
    scene.until(
        "Replacement manager has a distinct qualified registration",
        || {
            scene.state("manager-generation").is_some_and(|v| {
                v["session"]["registered"] == true
                    && v["session"]["owner"] != old
                    && v["session"]["generation"] == 2
            })
        },
    );
    assert_eq!(manager.state()["registrations"], 1);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(0).success());
    assert_eq!(manager.state()["restart_style"], 0);
}
fn output_pixels(scene: &Scene, label: &str) -> std::collections::BTreeMap<String, [u8; 3]> {
    let Some(state) = scene.state(label) else {
        return Default::default();
    };
    state["outputs"]
        .as_array()
        .into_iter()
        .flatten()
        .zip(state["surfaces"].as_array().into_iter().flatten())
        .filter_map(|(output, window)| {
            Some((
                output["name"].as_str()?.to_owned(),
                scene.try_center_pixel(window["id"].as_u64()?)?,
            ))
        })
        .collect()
}
#[test]
fn two_outputs_resolve_live_workspace_backgrounds_single_mode_and_removed_groups() {
    let mut scene = Scene::new();
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &scene.root.join("workspace-xorg"),
    );
    scene.display = server.name();
    server.tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY0",
            "--mode",
            "640x480",
            "--pos",
            "0x0",
            "--primary",
            "--output",
            "DUMMY1",
            "--mode",
            "640x480",
            "--pos",
            "640x0",
            "--fb",
            "1280x480",
        ],
    );
    let mut connection = observe(&scene);
    root_set(
        &mut connection,
        "_NET_NUMBER_OF_DESKTOPS",
        "CARDINAL",
        X11PropertyData::from_words(vec![2]).unwrap(),
    );
    root_set(
        &mut connection,
        "_NET_CURRENT_DESKTOP",
        "CARDINAL",
        X11PropertyData::from_words(vec![0]).unwrap(),
    );
    let colors = [[190, 20, 30], [20, 30, 190], [30, 170, 40], [180, 150, 20]];
    let paths = (0..4)
        .map(|i| {
            let p = scene.root.join(format!("workspace-{i}.png"));
            png(&p, colors[i]);
            p
        })
        .collect::<Vec<_>>();
    let channel = scene.root.join("config/xfce4/xfconf/xfce-perchannel-xml");
    std::fs::create_dir_all(&channel).unwrap();
    let mut xml = String::from(
        r#"<?xml version="1.0"?><channel name="xfce4-desktop" version="1.0"><property name="last-settings-migration-version" type="uint" value="1"/><property name="backdrop" type="empty"><property name="single-workspace-mode" type="bool" value="false"/><property name="single-workspace-number" type="int" value="0"/><property name="screen0" type="empty">"#,
    );
    for (monitor, base) in [("DUMMY0", 0), ("DUMMY1", 2)] {
        xml.push_str(&format!(
            r#"<property name="monitor{monitor}" type="empty">"#
        ));
        for workspace in 0..2 {
            xml.push_str(&format!(r#"<property name="workspace{workspace}" type="empty"><property name="last-image" type="string" value="{}"/></property>"#,paths[base+workspace].display()));
        }
        xml.push_str("</property>");
    }
    xml.push_str("</property></property></channel>");
    std::fs::write(channel.join("xfce4-desktop.xml"), xml).unwrap();
    start_xfconf(&mut scene);
    scene.start("workspaces", true);
    let expected = |workspace: usize| {
        std::collections::BTreeMap::from([
            ("DUMMY0".to_owned(), colors[workspace]),
            ("DUMMY1".to_owned(), colors[2 + workspace]),
        ])
    };
    scene.until("Distinct output/workspace-zero backgrounds paint", || {
        output_pixels(&scene, "workspaces") == expected(0)
    });
    let original = scene.state("workspaces").unwrap()["surfaces"].clone();
    good(scene.run(&["--menu"]));
    root_set(
        &mut connection,
        "_NET_CURRENT_DESKTOP",
        "CARDINAL",
        X11PropertyData::from_words(vec![1]).unwrap(),
    );
    scene.until(
        "Workspace switch paints both qualified backgrounds and retires the popup",
        || {
            output_pixels(&scene, "workspaces") == expected(1)
                && scene
                    .state("workspaces")
                    .is_some_and(|v| v["desktop_actions"]["menu"]["open"] == false)
        },
    );
    good(xfconf_query(
        &scene,
        &["-p", "/backdrop/single-workspace-mode", "-s", "true"],
    ));
    scene.until(
        "Single-workspace mode selects workspace zero on both monitors",
        || output_pixels(&scene, "workspaces") == expected(0),
    );
    good(xfconf_query(
        &scene,
        &["-p", "/backdrop/single-workspace-number", "-s", "1"],
    ));
    scene.until(
        "Configured single-workspace number changes the backdrop key",
        || output_pixels(&scene, "workspaces") == expected(1),
    );
    root_set(
        &mut connection,
        "_NET_NUMBER_OF_DESKTOPS",
        "CARDINAL",
        X11PropertyData::from_words(vec![1]).unwrap(),
    );
    scene.until(
        "Removed selected workspace falls back to the lowest live workspace",
        || output_pixels(&scene, "workspaces") == expected(0),
    );
    assert!(
        output_text(&xfconf_query(
            &scene,
            &["-p", "/backdrop/single-workspace-number"]
        ))
        .contains('1')
    );
    root_set(
        &mut connection,
        "_NET_NUMBER_OF_DESKTOPS",
        "CARDINAL",
        X11PropertyData::from_words(vec![2]).unwrap(),
    );
    scene.until(
        "Recreated single workspace restores its retained intent",
        || output_pixels(&scene, "workspaces") == expected(1),
    );
    root_set(
        &mut connection,
        "_NET_NUMBER_OF_DESKTOPS",
        "CARDINAL",
        X11PropertyData::from_words(vec![0]).unwrap(),
    );
    scene.until(
        "An empty group clears every stale backdrop identity and image",
        || {
            output_pixels(&scene, "workspaces")
                == std::collections::BTreeMap::from([
                    ("DUMMY0".into(), [0x25, 0x3b, 0x53]),
                    ("DUMMY1".into(), [0x25, 0x3b, 0x53]),
                ])
                && scene.state("workspaces").is_some_and(|v| {
                    v["desktop_actions"]["backdrop_keys"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|v| v["prefix"].is_null())
                })
        },
    );
    root_set(
        &mut connection,
        "_NET_NUMBER_OF_DESKTOPS",
        "CARDINAL",
        X11PropertyData::from_words(vec![2]).unwrap(),
    );
    scene.until(
        "A returning group restores its own configured image",
        || output_pixels(&scene, "workspaces") == expected(1),
    );
    assert_eq!(scene.state("workspaces").unwrap()["surfaces"], original);
    // A new monitor identity must not inherit another connector's last decoded image.
    server.tool_ok(
        "xrandr",
        &["--setmonitor", "Renamed", "640/100x480/100+640+0", "DUMMY1"],
    );
    scene.until(
        "Renamed output uses its own empty settings namespace",
        || {
            let pixels = output_pixels(&scene, "workspaces");
            pixels.get("DUMMY0") == Some(&colors[1])
                && pixels.get("Renamed") == Some(&[0x25, 0x3b, 0x53])
        },
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

fn backdrop_property(scene: &Scene, leaf: &str, kind: &str, value: &str) {
    good(xfconf_query(
        scene,
        &[
            "-p",
            &format!("/backdrop/screen0/monitorscreen/workspace0/{leaf}"),
            "-n",
            "-t",
            kind,
            "-s",
            value,
        ],
    ));
}
fn backdrop_colors_channel(scene: &Scene, image: Option<&std::path::Path>, image_style: i32) {
    let directory = scene.root.join("config/xfce4/xfconf/xfce-perchannel-xml");
    std::fs::create_dir_all(&directory).unwrap();
    let image = image
        .map(|p| {
            format!(
                r#"<property name="last-image" type="string" value="{}"/>"#,
                p.display()
            )
        })
        .unwrap_or_default();
    std::fs::write(directory.join("xfce4-desktop.xml"),format!(r#"<?xml version="1.0"?><channel name="xfce4-desktop" version="1.0"><property name="last-settings-migration-version" type="uint" value="1"/><property name="backdrop" type="empty"><property name="screen0" type="empty"><property name="monitorscreen" type="empty"><property name="workspace0" type="empty"><property name="image-style" type="int" value="{image_style}"/>{image}<property name="color-style" type="int" value="1"/><property name="rgba1" type="array"><value type="double" value="0"/><value type="double" value="0"/><value type="double" value="0"/><value type="double" value="0"/></property><property name="rgba2" type="array"><value type="double" value="1"/><value type="double" value="1"/><value type="double" value="1"/><value type="double" value="0"/></property></property></property></property></property></channel>"#)).unwrap();
}
#[test]
fn native_color_modes_preserve_linear_gradient_pixels_at_five_exact_scales() {
    let mut scene = Scene::new();
    backdrop_colors_channel(&scene, None, 0);
    start_xfconf(&mut scene);
    let mut profile =
        hexface::hex_desktop::policy::Policy::load(&scene.root.join("scales.hex-desktop.json"))
            .unwrap();
    profile.icons = false;
    profile
        .save(&scene.root.join("scales.hex-desktop.json"))
        .unwrap();
    scene.start("colors", true);
    let points = [(0, 70), (200, 70), (400, 70), (600, 70), (799, 70)];
    let expected = [0, 137, 188, 225, 255].map(|v| [v; 3]).to_vec();
    scene.until(
        "Horizontal linear-light gradient paints with source opaque alpha",
        || {
            scene.state("colors").is_some_and(|s| {
                s["surfaces"][0]["id"].as_u64().is_some_and(|w| {
                    scene.samples(w, &points).is_some_and(|pixels| {
                        pixels
                            .iter()
                            .zip(&expected)
                            .all(|(a, b)| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 1))
                    })
                })
            })
        },
    );
    let mut native = observe(&scene);
    let output = native
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs[0]
        .id;
    for (n, d) in [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1)] {
        native
            .set_output_scale(output, hexface::ScaleFactor::new(n, d).unwrap())
            .unwrap();
        native.synchronize().unwrap();
        scene.until(
            "Physical gradient positions remain exact at fractional DPI",
            || {
                scene.state("colors").is_some_and(|s| {
                    s["surfaces"][0]["scale"]["numerator"] == n
                        && s["surfaces"][0]["scale"]["denominator"] == d
                        && scene
                            .samples(s["surfaces"][0]["id"].as_u64().unwrap(), &points)
                            .is_some_and(|pixels| {
                                pixels
                                    .iter()
                                    .zip(&expected)
                                    .all(|(a, b)| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 1))
                            })
                })
            },
        );
    }
    backdrop_property(&scene, "color-style", "int", "2");
    scene.until("Vertical gradient uses the other physical axis", || {
        scene.state("colors").is_some_and(|s| {
            scene
                .samples(
                    s["surfaces"][0]["id"].as_u64().unwrap(),
                    &[(70, 0), (70, 150), (70, 300), (70, 450), (70, 599)],
                )
                .is_some_and(|pixels| {
                    pixels
                        .iter()
                        .zip(&expected)
                        .all(|(a, b)| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 1))
                })
        })
    });
    backdrop_property(&scene, "color-style", "int", "0");
    scene.until("Solid source retains the configured zero alpha", || {
        scene.state("colors").is_some_and(|s| {
            scene.center_pixel(s["surfaces"][0]["id"].as_u64().unwrap()) == [0, 0, 0]
        })
    });
    backdrop_property(&scene, "color-style", "int", "3");
    scene.until("Transparent mode removes the prior gradient",||scene.state("colors").is_some_and(|s|s["settings"]["properties"]["/backdrop/screen0/monitorscreen/workspace0/color-style"]["value"]==3 && scene.center_pixel(s["surfaces"][0]["id"].as_u64().unwrap())==[0,0,0]));
    backdrop_property(&scene, "color-style", "int", "999");
    scene.until("Malformed color enums remain diagnostic without replacing the last valid mode",||scene.state("colors").is_some_and(|s|s["settings"]["errors"].as_array().is_some_and(|a|!a.is_empty()) && s["settings"]["properties"]["/backdrop/screen0/monitorscreen/workspace0/color-style"]["value"]==3));
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_placement_modes_keep_physical_edges_tiles_and_embedded_orientation() {
    use hexface::surface::RgbaPixel;
    let mut scene = Scene::new();
    let image = scene.root.join("odd-source.png");
    let green = [40, 180, 90];
    let size = hexface::geometry::PixelDimensions::new(5, 3).unwrap();
    let pixels = vec![RgbaPixel::new(green[0], green[1], green[2], 255); 15];
    std::fs::write(
        &image,
        hexface::png::encode_png_rgba(
            size,
            &pixels,
            hexface::color::RgbProfile::Srgb,
            Default::default(),
        )
        .unwrap()
        .bytes(),
    )
    .unwrap();
    backdrop_colors_channel(&scene, Some(&image), 1);
    start_xfconf(&mut scene);
    let mut profile =
        hexface::hex_desktop::policy::Policy::load(&scene.root.join("scales.hex-desktop.json"))
            .unwrap();
    profile.icons = false;
    profile
        .save(&scene.root.join("scales.hex-desktop.json"))
        .unwrap();
    scene.start("placement", true);
    backdrop_property(&scene, "color-style", "int", "0");
    let edge_points = [(396, 298), (397, 298), (401, 300), (402, 300), (400, 301)];
    let centered = vec![[0, 0, 0], green, green, [0, 0, 0], [0, 0, 0]];
    scene.until(
        "Odd-sized centered images keep integer physical crop edges",
        || {
            scene.state("placement").is_some_and(|s| {
                scene.samples(s["surfaces"][0]["id"].as_u64().unwrap(), &edge_points)
                    == Some(centered.clone())
            })
        },
    );
    let mut native = observe(&scene);
    let output = native
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs[0]
        .id;
    for (n, d) in [(5, 4), (3, 2), (7, 4), (2, 1)] {
        native
            .set_output_scale(output, hexface::ScaleFactor::new(n, d).unwrap())
            .unwrap();
        native.synchronize().unwrap();
        scene.until(
            "Centered physical edges do not drift under fractional scale",
            || {
                scene.state("placement").is_some_and(|s| {
                    s["surfaces"][0]["scale"]["numerator"] == n
                        && s["surfaces"][0]["scale"]["denominator"] == d
                        && scene.samples(s["surfaces"][0]["id"].as_u64().unwrap(), &edge_points)
                            == Some(centered.clone())
                })
            },
        );
    }
    for mode in [3, 5] {
        backdrop_property(&scene, "image-style", "int", &mode.to_string());
        scene.until("Stretch and zoom cover the full physical output", || {
            scene.state("placement").is_some_and(|s| {
                scene.samples(
                    s["surfaces"][0]["id"].as_u64().unwrap(),
                    &[(0, 0), (799, 0), (0, 599), (799, 599), (400, 300)],
                ) == Some(vec![green; 5])
            })
        });
    }
    backdrop_property(&scene, "image-style", "int", "4");
    scene.until(
        "Fit keeps aspect ratio and background letterbox edges",
        || {
            scene.state("placement").is_some_and(|s| {
                scene.samples(
                    s["surfaces"][0]["id"].as_u64().unwrap(),
                    &[(400, 59), (400, 60), (400, 539), (400, 540)],
                ) == Some(vec![[0, 0, 0], green, green, [0, 0, 0]])
            })
        },
    );
    // A lossless dense tile pattern distinguishes repetition from stretch/zoom.
    let tiles = (0..15)
        .map(|i| RgbaPixel::new((i * 13) as u8, (200 - i * 7) as u8, (i * 9) as u8, 255))
        .collect::<Vec<_>>();
    std::fs::write(
        &image,
        hexface::png::encode_png_rgba(
            size,
            &tiles,
            hexface::color::RgbProfile::Srgb,
            Default::default(),
        )
        .unwrap()
        .bytes(),
    )
    .unwrap();
    backdrop_property(&scene, "image-style", "int", "2");
    let tile_points = [(0, 0), (4, 2), (5, 3), (799, 599), (401, 301)];
    let expected = tile_points
        .map(|(x, y)| {
            let p = tiles[(y % 3 * 5 + x % 5) as usize];
            [p.red, p.green, p.blue]
        })
        .to_vec();
    scene.until(
        "Tiles repeat at natural physical size through the right/bottom partial tile",
        || {
            scene.state("placement").is_some_and(|s| {
                scene.samples(s["surfaces"][0]["id"].as_u64().unwrap(), &tile_points)
                    == Some(expected.clone())
            })
        },
    );
    for (n, d) in [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1)] {
        native
            .set_output_scale(output, hexface::ScaleFactor::new(n, d).unwrap())
            .unwrap();
        native.synchronize().unwrap();
        scene.until(
            "Dense natural-size tiles remain pixel-exact at fractional DPI",
            || {
                scene.state("placement").is_some_and(|v| {
                    v["surfaces"][0]["scale"]["numerator"] == n
                        && v["surfaces"][0]["scale"]["denominator"] == d
                        && scene.samples(v["surfaces"][0]["id"].as_u64().unwrap(), &tile_points)
                            == Some(expected.clone())
                })
            },
        );
    }
    backdrop_property(&scene, "image-style", "int", "0");
    scene.until("None is observed before retiring its source file",||scene.state("placement").is_some_and(|s|s["settings"]["properties"]["/backdrop/screen0/monitorscreen/workspace0/image-style"]["value"]==0));
    std::fs::remove_file(&image).unwrap();
    good(scene.run(&["--reload"]));
    scene.until("None does not read a removed source image", || {
        scene.state("placement").is_some_and(|s| {
            s["settings_apply_error"].is_null()
                && scene.center_pixel(s["surfaces"][0]["id"].as_u64().unwrap()) == [0, 0, 0]
        })
    });
    let oriented = scene.root.join("oriented.jpg");
    std::fs::write(
        &oriented,
        include_bytes!("fixtures/hex-desktop-oriented-6.jpg"),
    )
    .unwrap();
    backdrop_property(&scene, "last-image", "string", oriented.to_str().unwrap());
    backdrop_property(&scene, "image-style", "int", "1");
    scene.until(
        "Embedded JPEG rotation changes both axes before centering",
        || {
            scene.state("placement").is_some_and(|s| {
                let Some(pixels) = scene.samples(
                    s["surfaces"][0]["id"].as_u64().unwrap(),
                    &[(394, 288), (405, 288), (394, 311), (405, 311)],
                ) else {
                    return false;
                };
                pixels
                    .iter()
                    .zip([[240, 220, 20], [240, 20, 30], [220, 20, 220], [20, 30, 240]])
                    .all(|(actual, expected)| {
                        actual
                            .iter()
                            .zip(expected)
                            .all(|(a, b)| i32::from(*a).abs_diff(b) <= 4)
                    })
            })
        },
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

#[test]
fn native_wallpaper_recomputes_physical_center_on_live_output_resize() {
    let mut scene = Scene::new();
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &scene.root.join("placement-xorg"),
    );
    scene.display = server.name();
    server.tool_ok(
        "xrandr",
        &[
            "--output", "DUMMY1", "--off", "--output", "DUMMY0", "--mode", "640x480", "--pos",
            "0x0", "--fb", "640x480",
        ],
    );
    let image = scene.root.join("resize.png");
    let size = hexface::geometry::PixelDimensions::new(5, 3).unwrap();
    let green = [40, 180, 90];
    let pixels = vec![hexface::surface::RgbaPixel::new(40, 180, 90, 255); 15];
    std::fs::write(
        &image,
        hexface::png::encode_png_rgba(
            size,
            &pixels,
            hexface::color::RgbProfile::Srgb,
            Default::default(),
        )
        .unwrap()
        .bytes(),
    )
    .unwrap();
    backdrop_colors_channel(&scene, Some(&image), 1);
    let channel = scene
        .root
        .join("config/xfce4/xfconf/xfce-perchannel-xml/xfce4-desktop.xml");
    let xml = std::fs::read_to_string(&channel)
        .unwrap()
        .replace("monitorscreen", "monitorDUMMY0")
        .replace(
            "name=\"color-style\" type=\"int\" value=\"1\"",
            "name=\"color-style\" type=\"int\" value=\"0\"",
        );
    std::fs::write(channel, xml).unwrap();
    start_xfconf(&mut scene);
    let mut profile =
        hexface::hex_desktop::policy::Policy::load(&scene.root.join("scales.hex-desktop.json"))
            .unwrap();
    profile.icons = false;
    profile
        .save(&scene.root.join("scales.hex-desktop.json"))
        .unwrap();
    scene.start("resize", true);
    let expected = Some(vec![[0, 0, 0], green, green, [0, 0, 0]]);
    scene.until(
        "Initial centered placement uses the physical output",
        || {
            scene.state("resize").is_some_and(|s| {
                scene.samples(
                    s["surfaces"][0]["id"].as_u64().unwrap(),
                    &[(316, 238), (317, 238), (321, 240), (322, 240)],
                ) == expected
            })
        },
    );
    let identity = scene.state("resize").unwrap()["surfaces"][0]["id"].clone();
    let mode = fakes::MODE_1024X768;
    let mut args = vec!["--newmode", mode.name];
    args.extend(mode.modeline.split_whitespace());
    server.tool_ok("xrandr", &args);
    server.tool_ok("xrandr", &["--addmode", "DUMMY0", mode.name]);
    server.tool_ok(
        "xrandr",
        &[
            "--output", "DUMMY0", "--mode", mode.name, "--fb", "1024x768",
        ],
    );
    scene.until(
        "Resize recalculates physical center while retaining the desktop window",
        || {
            scene.state("resize").is_some_and(|s| {
                s["surfaces"][0]["id"] == identity
                    && scene.samples(
                        s["surfaces"][0]["id"].as_u64().unwrap(),
                        &[(508, 382), (509, 382), (513, 384), (514, 384)],
                    ) == expected
            })
        },
    );
    server.tool_ok(
        "xrandr",
        &["--output", "DUMMY0", "--mode", "640x480", "--fb", "640x480"],
    );
    scene.until("Returning output size restores placement", || {
        scene.state("resize").is_some_and(|s| {
            s["surfaces"][0]["id"] == identity
                && scene.samples(
                    s["surfaces"][0]["id"].as_u64().unwrap(),
                    &[(316, 238), (317, 238), (321, 240), (322, 240)],
                ) == expected
        })
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

#[test]
fn native_large_wallpaper_sources_render_across_bounded_crop_seams() {
    let mut scene = Scene::new();
    let image = scene.root.join("large.png");
    let size = hexface::geometry::PixelDimensions::new(1537, 1025).unwrap();
    let pixels = (0..1025)
        .flat_map(|y| {
            (0..1537).map(move |x| {
                hexface::surface::RgbaPixel::new(
                    (30 + 50 * (x / 512)) as u8,
                    (30 + 60 * (y / 512)) as u8,
                    90,
                    255,
                )
            })
        })
        .collect::<Vec<_>>();
    std::fs::write(
        &image,
        hexface::png::encode_png_rgba(
            size,
            &pixels,
            hexface::color::RgbProfile::Srgb,
            Default::default(),
        )
        .unwrap()
        .bytes(),
    )
    .unwrap();
    backdrop_colors_channel(&scene, Some(&image), 1);
    start_xfconf(&mut scene);
    let mut profile =
        hexface::hex_desktop::policy::Policy::load(&scene.root.join("scales.hex-desktop.json"))
            .unwrap();
    profile.icons = false;
    profile
        .save(&scene.root.join("scales.hex-desktop.json"))
        .unwrap();
    scene.start("large", true);
    backdrop_property(&scene, "color-style", "int", "0");
    let points = [
        (0, 0),
        (143, 299),
        (144, 300),
        (655, 599),
        (656, 599),
        (799, 599),
    ];
    let center = points
        .map(|(x, y)| {
            [
                30 + 50 * ((x + 368) / 512) as u8,
                30 + 60 * ((y + 212) / 512) as u8,
                90,
            ]
        })
        .to_vec();
    scene.until(
        "Large centered source crosses both crop seams without losing source pixels",
        || {
            scene.state("large").is_some_and(|v| {
                scene.samples(v["surfaces"][0]["id"].as_u64().unwrap(), &points)
                    == Some(center.clone())
            })
        },
    );
    backdrop_property(&scene, "image-style", "int", "2");
    let tile_points = [(0, 0), (511, 511), (512, 512), (799, 599)];
    let tile = tile_points
        .map(|(x, y)| [30 + 50 * (x / 512) as u8, 30 + 60 * (y / 512) as u8, 90])
        .to_vec();
    scene.until(
        "Large tiled source uses bounded crops at the natural physical origin",
        || {
            scene.state("large").is_some_and(|v| {
                scene.samples(v["surfaces"][0]["id"].as_u64().unwrap(), &tile_points)
                    == Some(tile.clone())
            })
        },
    );
    backdrop_property(&scene, "image-style", "int", "3");
    scene.until("Scaled crop guards leave no dark seams", || {
        scene.state("large").is_some_and(|v| {
            scene
                .samples(
                    v["surfaces"][0]["id"].as_u64().unwrap(),
                    &[(266, 150), (267, 150), (532, 450), (533, 450)],
                )
                .is_some_and(|pixels| {
                    pixels
                        .iter()
                        .all(|p| p[0] >= 30 && p[1] >= 30 && p[2] == 90)
                })
        })
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

fn wallpaper_channel(scene: &Scene, entries: &[(&str, u32, &std::path::Path, i32, i32)]) {
    let channel = scene.root.join("config/xfce4/xfconf/xfce-perchannel-xml");
    std::fs::create_dir_all(&channel).unwrap();
    let mut xml = String::from(
        r#"<?xml version="1.0"?><channel name="xfce4-desktop" version="1.0"><property name="last-settings-migration-version" type="uint" value="1"/><property name="backdrop" type="empty"><property name="single-workspace-mode" type="bool" value="false"/><property name="screen0" type="empty">"#,
    );
    let mut grouped =
        std::collections::BTreeMap::<&str, Vec<(u32, &std::path::Path, i32, i32)>>::new();
    for &(monitor, workspace, image, mode, color) in entries {
        grouped
            .entry(monitor)
            .or_default()
            .push((workspace, image, mode, color));
    }
    for (monitor, workspaces) in grouped {
        xml.push_str(&format!(
            r#"<property name="monitor{monitor}" type="empty">"#
        ));
        for (workspace, image, mode, color) in workspaces {
            xml.push_str(&format!(r#"<property name="workspace{workspace}" type="empty"><property name="last-image" type="string" value="{}"/><property name="image-style" type="int" value="{mode}"/><property name="color-style" type="int" value="{color}"/><property name="rgba1" type="array"><value type="double" value="0"/><value type="double" value="0"/><value type="double" value="0"/><value type="double" value="1"/></property><property name="rgba2" type="array"><value type="double" value="1"/><value type="double" value="1"/><value type="double" value="1"/><value type="double" value="1"/></property></property>"#,image.display()));
        }
        xml.push_str("</property>");
    }
    xml.push_str("</property></property></channel>");
    std::fs::write(channel.join("xfce4-desktop.xml"), xml).unwrap();
}
fn output_window(scene: &Scene, label: &str, name: &str) -> Option<u64> {
    let s = scene.state(label)?;
    let i = s["outputs"]
        .as_array()?
        .iter()
        .position(|o| o["name"] == name)?;
    s["surfaces"][i]["id"].as_u64()
}
#[test]
fn native_spanning_uses_one_source_canvas_across_staggered_mixed_dpi_and_controller_removal() {
    let mut scene = Scene::new();
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &scene.root.join("span-xorg"),
    );
    scene.display = server.name();
    server.tool_ok(
        "xrandr",
        &[
            "--newmode",
            "fake640x400",
            "25.175",
            "640",
            "656",
            "752",
            "800",
            "400",
            "412",
            "414",
            "449",
            "-hsync",
            "+vsync",
        ],
    );
    server.tool_ok("xrandr", &["--addmode", "DUMMY1", "fake640x400"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY0",
            "--mode",
            "640x480",
            "--pos",
            "0x0",
            "--primary",
            "--output",
            "DUMMY1",
            "--mode",
            "fake640x400",
            "--pos",
            "640x120",
            "--fb",
            "1280x520",
        ],
    );
    let image = scene.root.join("span.png");
    let other = scene.root.join("other.png");
    let green = [20, 170, 40];
    png(&other, green);
    let colors = [[220, 30, 40], [30, 40, 220], [220, 180, 30], [180, 30, 180]];
    let pixels = (0..4)
        .flat_map(|y| {
            (0..8).map(move |x| {
                let c = colors[(y / 2 * 2 + x / 4) as usize];
                hexface::surface::RgbaPixel::new(c[0], c[1], c[2], 255)
            })
        })
        .collect::<Vec<_>>();
    std::fs::write(
        &image,
        hexface::png::encode_png_rgba(
            hexface::geometry::PixelDimensions::new(8, 4).unwrap(),
            &pixels,
            hexface::color::RgbProfile::Srgb,
            Default::default(),
        )
        .unwrap()
        .bytes(),
    )
    .unwrap();
    wallpaper_channel(
        &scene,
        &[("DUMMY0", 0, &image, 6, 1), ("DUMMY1", 0, &other, 5, 0)],
    );
    start_xfconf(&mut scene);
    let mut profile =
        hexface::hex_desktop::policy::Policy::load(&scene.root.join("scales.hex-desktop.json"))
            .unwrap();
    profile.icons = false;
    profile
        .save(&scene.root.join("scales.hex-desktop.json"))
        .unwrap();
    scene.start("spanning", true);
    let portions = || {
        let Some(left) = output_window(&scene, "spanning", "DUMMY0") else {
            return false;
        };
        let Some(right) = output_window(&scene, "spanning", "DUMMY1") else {
            return false;
        };
        scene.samples(left, &[(320, 100), (320, 400)]) == Some(vec![colors[0], colors[2]])
            && scene.samples(right, &[(320, 20), (320, 300)]) == Some(vec![colors[1], colors[3]])
    };
    scene.until(
        "Spanning paints distinct crops of the first monitor image",
        portions,
    );
    let original = scene.state("spanning").unwrap()["surfaces"].clone();
    let survivor = output_window(&scene, "spanning", "DUMMY1").unwrap();
    let mut wire = observe(&scene);
    let outputs = wire.discover_outputs(&Default::default()).unwrap().outputs;
    for o in outputs {
        let scale = if o.name == "DUMMY0" {
            hexface::ScaleFactor::new(5, 4).unwrap()
        } else {
            hexface::ScaleFactor::new(7, 4).unwrap()
        };
        wire.set_output_scale(o.id, scale).unwrap();
    }
    wire.synchronize().unwrap();
    scene.until(
        "Mixed DPI preserves the same physical spanning portions",
        || {
            portions()
                && scene.state("spanning").is_some_and(|v| {
                    v["surfaces"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|s| s["scale"]["denominator"] == 4)
                })
        },
    );
    server.tool_ok("xrandr", &["--output", "DUMMY1", "--primary"]);
    scene.until(
        "Primary/enumeration changes keep the qualified source controller",
        || {
            portions()
                && scene.state("spanning").is_some_and(|v| {
                    v["desktop_actions"]["spanning"]["prefix"]
                        == "/backdrop/screen0/monitorDUMMY0/workspace0"
                })
        },
    );
    server.tool_ok("xrandr", &["--output", "DUMMY1", "--pos", "0x0"]);
    scene.until(
        "A hidden mirror controller still owns one shared physical canvas",
        || {
            let Some(window) = output_window(&scene, "spanning", "DUMMY1") else {
                return false;
            };
            scene.state("spanning").is_some_and(|v| {
                v["surfaces"].as_array().unwrap().len() == 1
                    && v["desktop_actions"]["spanning"]["prefix"]
                        == "/backdrop/screen0/monitorDUMMY0/workspace0"
                    && v["desktop_actions"]["wallpaper"]["images"][0]["canvas"]
                        == serde_json::json!([640, 480])
            }) && window == survivor
                && scene.samples(window, &[(100, 20), (540, 300)])
                    == Some(vec![colors[0], colors[3]])
        },
    );
    server.tool_ok("xrandr", &["--output", "DUMMY1", "--pos", "640x120"]);
    scene.until("Unmirroring restores each spanning crop", portions);
    // Invalid source content returns one shared gradient canvas, with independently scaled crops.
    let replacement = scene.root.join("bad.png");
    std::fs::write(&replacement, b"\x89PNG\r\n\x1a\nbad").unwrap();
    std::fs::rename(replacement, &image).unwrap();
    scene.until(
        "A failed spanning decode paints shared color-canvas portions",
        || {
            let Some(left) = output_window(&scene, "spanning", "DUMMY0") else {
                return false;
            };
            let Some(right) = output_window(&scene, "spanning", "DUMMY1") else {
                return false;
            };
            let good = |pixel: Option<Vec<[u8; 3]>>, expected: u8| {
                pixel.is_some_and(|p| p[0].iter().all(|c| c.abs_diff(expected) <= 1))
            };
            good(scene.samples(left, &[(320, 100)]), 137)
                && good(scene.samples(right, &[(320, 100)]), 225)
                && scene.state("spanning").is_some_and(|v| {
                    v["desktop_actions"]["wallpaper"]["images"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|i| i["state"] == "color-canvas")
                })
        },
    );
    server.tool_ok("xrandr", &["--output", "DUMMY0", "--off"]);
    scene.until(
        "Removing the controller elects the survivor and retires stale spanning crops",
        || {
            output_window(&scene, "spanning", "DUMMY1") == Some(survivor)
                && scene.try_center_pixel(survivor) == Some(green)
                && scene.state("spanning").is_some_and(|v| {
                    v["surfaces"].as_array().unwrap().len() == 1
                        && v["desktop_actions"]["spanning"]["prefix"].is_null()
                })
        },
    );
    assert_eq!(original.as_array().unwrap().len(), 2);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_image_failures_keep_the_color_canvas_and_recover_on_disk_without_reload() {
    let mut scene = Scene::new();
    let image = scene.root.join("changing.png");
    wallpaper_channel(&scene, &[("screen", 0, &image, 5, 1)]);
    start_xfconf(&mut scene);
    let mut profile =
        hexface::hex_desktop::policy::Policy::load(&scene.root.join("scales.hex-desktop.json"))
            .unwrap();
    profile.icons = false;
    profile
        .save(&scene.root.join("scales.hex-desktop.json"))
        .unwrap();
    scene.start("failures", true);
    let failed = |kind: &str| {
        scene.state("failures").is_some_and(|v| {
            v["desktop_actions"]["wallpaper"]["images"]
                .as_array()
                .is_some_and(|images| {
                    images.len() == 1
                        && images[0]["state"] == "color-canvas"
                        && images[0]["kind"] == kind
                })
        })
    };
    scene.until(
        "A missing initial image still presents the configured gradient",
        || failed("Missing"),
    );
    let id = scene.state("failures").unwrap()["surfaces"][0]["id"]
        .as_u64()
        .unwrap();
    let points = [(200, 100), (400, 100), (600, 100)];
    let expected = [[137u8; 3], [188; 3], [225; 3]];
    scene.until("Failure canvas has actual gradient pixels", || {
        scene.samples(id, &points).is_some_and(|v| {
            v.iter()
                .zip(expected)
                .all(|(a, b)| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1))
        })
    });
    let green = [30, 170, 60];
    png(&image, green);
    scene.until("Creation is observed without a settings reload", || {
        scene.center_pixel(id) == green
            && scene.state("failures").is_some_and(|v| {
                v["desktop_actions"]["wallpaper"]["images"][0]["state"] == "loaded"
            })
    });
    let temporary = scene.root.join("replacement.png");
    std::fs::write(&temporary, b"\x89PNG\r\n\x1a\ntruncated").unwrap();
    std::fs::rename(&temporary, &image).unwrap();
    scene.until(
        "Malformed replacement clears only the wallpaper to its color canvas",
        || failed("Malformed") && scene.center_pixel(id) == [188, 188, 188],
    );
    std::fs::write(&temporary, b"RIFFxxxxxxxxWEBP").unwrap();
    std::fs::rename(&temporary, &image).unwrap();
    scene.until(
        "Unsupported codecs are a visible capability diagnostic",
        || failed("Unsupported"),
    );
    std::fs::remove_file(&image).unwrap();
    scene.until("Deletion has a distinct missing-image result", || {
        failed("Missing")
    });
    let blue = [40, 60, 190];
    png(&temporary, blue);
    std::fs::rename(&temporary, &image).unwrap();
    scene.until(
        "A later valid revision replaces the failure canvas on the same window",
        || {
            scene.center_pixel(id) == blue
                && scene.state("failures").is_some_and(|v| {
                    v["surfaces"][0]["id"] == id
                        && v["desktop_actions"]["wallpaper"]["images"][0]["error"].is_null()
                        && v["desktop_actions"]["wallpaper"]["file_invalidations"]
                            .as_u64()
                            .unwrap()
                            >= 5
                })
        },
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
    let stopped = std::fs::read(scene.root.join("failures.json")).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(
        std::fs::read(scene.root.join("failures.json")).unwrap(),
        stopped
    );
}

fn cycle_options(
    scene: &Scene,
    monitor: &str,
    enabled: bool,
    period: i32,
    timer: u32,
    random: bool,
) {
    let path = scene
        .root
        .join("config/xfce4/xfconf/xfce-perchannel-xml/xfce4-desktop.xml");
    let mut xml = std::fs::read_to_string(&path).unwrap();
    let start = xml.find(&format!("name=\"monitor{monitor}\"")).unwrap();
    let tag = "<property name=\"workspace0\" type=\"empty\">";
    let at = start + xml[start..].find(tag).unwrap() + tag.len();
    xml.insert_str(at,&format!(r#"<property name="backdrop-cycle-enable" type="bool" value="{enabled}"/><property name="backdrop-cycle-period" type="int" value="{period}"/><property name="backdrop-cycle-timer" type="uint" value="{timer}"/><property name="backdrop-cycle-random-order" type="bool" value="{random}"/>"#));
    std::fs::write(path, xml).unwrap();
}
fn cycle_current(scene: &Scene, label: &str) -> Option<String> {
    scene.state(label)?["desktop_actions"]["cycling"]["entries"][0]["current"]
        .as_str()
        .map(str::to_owned)
}
#[test]
fn native_directory_cycles_follow_live_catalog_order_and_random_rounds() {
    let mut scene = Scene::new();
    let directory = scene.root.join("wallpapers");
    std::fs::create_dir(&directory).unwrap();
    let a = directory.join("image1.png");
    let b = directory.join("image2.png");
    let c = directory.join("image10.png");
    let colors = [[200, 30, 40], [30, 180, 60], [30, 50, 190], [200, 180, 30]];
    png(&a, colors[0]);
    png(&b, colors[1]);
    png(&c, colors[2]);
    std::fs::write(directory.join("notes.txt"), b"not an image").unwrap();
    wallpaper_channel(&scene, &[("screen", 0, &a, 5, 0)]);
    cycle_options(&scene, "screen", true, 1, 0, false);
    start_xfconf(&mut scene);
    scene.start("catalog", true);
    scene.until(
        "Native catalog discovers three images in source filename order",
        || {
            scene.state("catalog").is_some_and(|v| {
                v["desktop_actions"]["cycling"]["entries"][0]["candidates"]
                    == serde_json::json!([a, b, c])
                    && v["surfaces"][0]["id"]
                        .as_u64()
                        .and_then(|w| scene.try_center_pixel(w))
                        == Some(colors[0])
            })
        },
    );
    let id = scene.state("catalog").unwrap()["surfaces"][0]["id"]
        .as_u64()
        .unwrap();
    for (path, color) in [(&b, colors[1]), (&c, colors[2]), (&a, colors[0])] {
        good(scene.run(&["--next"]));
        scene.until(
            "Manual next follows natural order and wraps with native pixels",
            || {
                cycle_current(&scene, "catalog").as_deref() == path.to_str()
                    && scene.try_center_pixel(id) == Some(color)
            },
        );
    }
    let renamed = directory.join("image3.png");
    let added = directory.join("image4.png");
    std::fs::rename(&b, &renamed).unwrap();
    std::fs::remove_file(&a).unwrap();
    png(&added, colors[3]);
    scene.until(
        "Directory add/remove/rename updates the native cycling generation",
        || {
            scene.state("catalog").is_some_and(|v| {
                v["desktop_actions"]["cycling"]["entries"][0]["candidates"]
                    == serde_json::json!([renamed, added, c])
            })
        },
    );
    good(scene.run(&["--next"]));
    scene.until(
        "A missing current file selects the first surviving candidate",
        || {
            cycle_current(&scene, "catalog").as_deref() == renamed.to_str()
                && scene.try_center_pixel(id) == Some(colors[1])
        },
    );
    backdrop_property(&scene, "backdrop-cycle-random-order", "bool", "true");
    scene.until("Random mode is admitted", || {
        scene
            .state("catalog")
            .is_some_and(|v| v["desktop_actions"]["cycling"]["entries"][0]["random"] == true)
    });
    let mut previous = renamed.to_str().unwrap().to_owned();
    let mut trace = vec![];
    for _ in 0..8 {
        good(scene.run(&["--next"]));
        scene.until("A random cycle publishes a different admitted file", || {
            cycle_current(&scene, "catalog").is_some_and(|p| p != previous)
        });
        let current = cycle_current(&scene, "catalog").unwrap();
        assert!(
            [&renamed, &added, &c]
                .iter()
                .any(|p| p.to_str() == Some(&current))
        );
        previous = current.clone();
        trace.push(current);
    }
    assert_eq!(
        trace[..2]
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        2
    );
    for round in trace[2..].chunks(3) {
        assert_eq!(
            round
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            3
        );
    }
    backdrop_property(&scene, "backdrop-cycle-enable", "bool", "false");
    scene.until("Disabling cycling retires its catalog and schedule", || {
        scene
            .state("catalog")
            .is_some_and(|v| v["desktop_actions"]["cycling"]["entries"][0]["enabled"] == false)
    });
    let before = cycle_current(&scene, "catalog");
    good(scene.run(&["--next"]));
    assert_eq!(cycle_current(&scene, "catalog"), before);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_startup_and_seconds_schedules_obey_zero_disabled_and_image_none() {
    let mut scene = Scene::new();
    let directory = scene.root.join("scheduled");
    std::fs::create_dir(&directory).unwrap();
    let a = directory.join("image1.png");
    let b = directory.join("image2.png");
    png(&a, [200, 30, 40]);
    png(&b, [30, 180, 60]);
    wallpaper_channel(&scene, &[("screen", 0, &a, 5, 0)]);
    cycle_options(&scene, "screen", true, 3, 1, false);
    start_xfconf(&mut scene);
    scene.start("schedules", true);
    scene.until("Startup cycles once after catalog readiness", || {
        cycle_current(&scene, "schedules").as_deref() == b.to_str()
            && scene.state("schedules").is_some_and(|v| {
                v["surfaces"][0]["id"]
                    .as_u64()
                    .and_then(|w| scene.try_center_pixel(w))
                    == Some([30, 180, 60])
            })
    });
    let id = scene.state("schedules").unwrap()["surfaces"][0]["id"]
        .as_u64()
        .unwrap();
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(cycle_current(&scene, "schedules").as_deref(), b.to_str());
    backdrop_property(&scene, "backdrop-cycle-period", "int", "0");
    scene.until(
        "A real seconds schedule advances the current native image",
        || {
            cycle_current(&scene, "schedules").as_deref() == a.to_str()
                && scene.try_center_pixel(id) == Some([200, 30, 40])
        },
    );
    backdrop_property(&scene, "backdrop-cycle-timer", "uint", "0");
    scene.until("Zero timer is admitted", || {
        scene
            .state("schedules")
            .is_some_and(|v| v["desktop_actions"]["cycling"]["entries"][0]["timer"] == 0)
    });
    let before = cycle_current(&scene, "schedules");
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(cycle_current(&scene, "schedules"), before);
    good(scene.run(&["--next"]));
    scene.until("Manual next remains enabled with a zero timer", || {
        cycle_current(&scene, "schedules") != before
    });
    backdrop_property(&scene, "backdrop-cycle-timer", "uint", "1");
    backdrop_property(&scene, "backdrop-cycle-enable", "bool", "false");
    scene.until("Disabling cancels a newly armed schedule", || {
        scene
            .state("schedules")
            .is_some_and(|v| v["desktop_actions"]["cycling"]["entries"][0]["enabled"] == false)
    });
    let before = cycle_current(&scene, "schedules");
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(cycle_current(&scene, "schedules"), before);
    good(scene.run(&["--next"]));
    assert_eq!(cycle_current(&scene, "schedules"), before);
    backdrop_property(&scene, "image-style", "int", "0");
    backdrop_property(&scene, "backdrop-cycle-enable", "bool", "true");
    scene.until("Image none suppresses timers and manual cycling", || {
        scene
            .state("schedules")
            .is_some_and(|v| v["desktop_actions"]["cycling"]["entries"][0]["enabled"] == false)
            && scene.try_center_pixel(id) == Some([0, 0, 0])
    });
    good(scene.run(&["--next"]));
    assert_eq!(cycle_current(&scene, "schedules"), before);
    backdrop_property(&scene, "backdrop-cycle-period", "uint", "6");
    backdrop_property(&scene, "backdrop-cycle-random-order", "bool", "true");
    backdrop_property(&scene, "image-style", "int", "5");
    let wall = hexface::local_time::unix_now();
    let zone = hexface::local_time::LocalTimeZone::local();
    let hour = hexface::panel_clock::ClockTime::at(wall, zone.offset_at(wall), true).hour;
    let (mapped, opposite, color) = if hour < 12 {
        (&a, &b, [200, 30, 40])
    } else {
        (&b, &a, [30, 180, 60])
    };
    backdrop_property(&scene, "last-image", "string", opposite.to_str().unwrap());
    scene.until(
        "Chronological accepts the source unsigned binding and overrides random",
        || {
            scene.state("schedules").is_some_and(|v| {
                v["desktop_actions"]["cycling"]["entries"][0]["period"] == "Chronological"
                    && v["desktop_actions"]["cycling"]["entries"][0]["random"] == true
            })
        },
    );
    good(scene.run(&["--next"]));
    scene.until(
        "Manual chronological selection uses the current local hour",
        || {
            cycle_current(&scene, "schedules").as_deref() == mapped.to_str()
                && scene.try_center_pixel(id) == Some(color)
        },
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
    let terminal = std::fs::read(scene.root.join("schedules.json")).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(
        std::fs::read(scene.root.join("schedules.json")).unwrap(),
        terminal
    );
}
#[test]
fn native_spanning_cycle_commits_one_shared_source_without_rewriting_other_outputs() {
    let mut scene = Scene::new();
    manual_placement(&scene);
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &scene.root.join("cycle-xorg"),
    );
    scene.display = server.name();
    server.tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY0",
            "--mode",
            "640x480",
            "--pos",
            "0x0",
            "--primary",
            "--output",
            "DUMMY1",
            "--mode",
            "640x480",
            "--pos",
            "640x0",
            "--fb",
            "1280x480",
        ],
    );
    let folder = scene.root.join("shared");
    std::fs::create_dir(&folder).unwrap();
    let a = folder.join("image1.png");
    let b = folder.join("image2.png");
    let other = scene.root.join("unrelated.png");
    png(&a, [200, 30, 40]);
    png(&b, [30, 180, 60]);
    png(&other, [30, 50, 190]);
    wallpaper_channel(
        &scene,
        &[("DUMMY0", 0, &a, 6, 0), ("DUMMY1", 0, &other, 5, 0)],
    );
    cycle_options(&scene, "DUMMY0", true, 1, 0, false);
    start_xfconf(&mut scene);
    scene.start("shared-cycle", true);
    scene.until(
        "Spanning creates one cycling group for both viewports",
        || {
            scene.state("shared-cycle").is_some_and(|v| {
                v["desktop_actions"]["cycling"]["entries"]
                    .as_array()
                    .is_some_and(|e| {
                        e.len() == 1 && e[0]["outputs"].as_array().is_some_and(|o| o.len() == 2)
                    })
                    && v["desktop_actions"]["cycling"]["entries"][0]["candidates"]
                        .as_array()
                        .is_some_and(|a| a.len() == 2)
            }) && output_pixels(&scene, "shared-cycle")
                .values()
                .copied()
                .collect::<Vec<_>>()
                == vec![[200, 30, 40]; 2]
        },
    );
    let mut scales = observe(&scene);
    let outputs = scales
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs;
    for output in outputs {
        let scale = if output.name == "DUMMY0" {
            hexface::ScaleFactor::new(5, 4).unwrap()
        } else {
            hexface::ScaleFactor::new(7, 4).unwrap()
        };
        scales.set_output_scale(output.id, scale).unwrap();
    }
    scales.synchronize().unwrap();
    scene.until(
        "Spanning cycling adopts both exact fractional output scales",
        || {
            scene.state("shared-cycle").is_some_and(|v| {
                v["surfaces"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|s| s["scale"]["denominator"] == 4)
            })
        },
    );
    good(scene.run(&["--next"]));
    scene.until("One source next paints both outputs exactly once", || {
        output_pixels(&scene, "shared-cycle")
            .values()
            .copied()
            .collect::<Vec<_>>()
            == vec![[30, 180, 60]; 2]
            && cycle_current(&scene, "shared-cycle").as_deref() == b.to_str()
    });
    let untouched = xfconf_query(
        &scene,
        &[
            "-p",
            "/backdrop/screen0/monitorDUMMY1/workspace0/last-image",
        ],
    );
    good(untouched.clone());
    assert!(output_text(&untouched).contains(other.to_str().unwrap()));
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

// Independent system-bus peer; the tested child redirects its system bus to this private bus.
struct AccountsPeer {
    mode: std::sync::Arc<AtomicUsize>,
    state: std::sync::Arc<std::sync::Mutex<Value>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl AccountsPeer {
    fn start(scene: &Scene, mode: usize) -> Self {
        use hexface::desktop_bus::{
            BusMessage, BusMessageKind as K, BusValue as B, DesktopBusConnection,
        };
        let mut bus = DesktopBusConnection::connect_address(&scene.address).unwrap();
        assert_eq!(bus.request_name("org.freedesktop.Accounts", 4).unwrap(), 1);
        let mode = std::sync::Arc::new(AtomicUsize::new(mode));
        let state = std::sync::Arc::new(std::sync::Mutex::new(
            serde_json::json!({"finds":0,"sets":[],"owner":bus.unique_name()}),
        ));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (control, observed, ending) = (mode.clone(), state.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            let user = "/org/freedesktop/Accounts/User42";
            let mut held: Vec<BusMessage> = vec![];
            while !ending.load(Ordering::SeqCst) {
                if control.load(Ordering::SeqCst) != 3 {
                    for m in held.drain(..) {
                        let _ = bus.reply(&m, vec![B::ObjectPath(user.into())]);
                    }
                }
                let Some(m) = bus.receive(Duration::from_millis(10)).unwrap() else {
                    continue;
                };
                if m.kind != K::MethodCall {
                    continue;
                }
                match (
                    m.path.as_deref(),
                    m.interface.as_deref(),
                    m.member.as_deref(),
                ) {
                    (
                        Some("/org/freedesktop/Accounts"),
                        Some("org.freedesktop.Accounts"),
                        Some("FindUserById"),
                    ) => {
                        use std::os::unix::fs::MetadataExt;
                        assert_eq!(
                            m.body,
                            vec![B::I64(i64::from(
                                std::fs::metadata("/proc/self").unwrap().uid()
                            ))]
                        );
                        let mut state = observed.lock().unwrap();
                        state["finds"] = serde_json::json!(state["finds"].as_u64().unwrap() + 1);
                        drop(state);
                        match control.load(Ordering::SeqCst) {
                            2 => {
                                bus.reply(&m, vec![B::String("invalid object".into())])
                                    .unwrap();
                            }
                            3 => held.push(m),
                            _ => {
                                bus.reply(&m, vec![B::ObjectPath(user.into())]).unwrap();
                            }
                        }
                    }
                    (Some(path), Some("org.freedesktop.DBus.Properties"), Some("Set"))
                        if path == user =>
                    {
                        let [B::String(interface), B::String(property), B::Variant(value)] =
                            m.body.as_slice()
                        else {
                            panic!("wrong property wire signature: {:?}", m.body)
                        };
                        assert_eq!(interface, "org.freedesktop.DisplayManager.AccountsService");
                        assert_eq!(property, "BackgroundFile");
                        let B::String(file) = value.as_ref() else {
                            panic!("wrong BackgroundFile type")
                        };
                        observed.lock().unwrap()["sets"]
                            .as_array_mut()
                            .unwrap()
                            .push(serde_json::json!(file));
                        if control.load(Ordering::SeqCst) == 1 {
                            bus.reply_error(
                                &m,
                                "org.freedesktop.DBus.Error.AccessDenied",
                                vec![B::String("fixture denial".into())],
                            )
                            .unwrap();
                        } else {
                            bus.reply(&m, vec![]).unwrap();
                        }
                    }
                    _ => {
                        bus.reply_error(
                            &m,
                            "org.freedesktop.DBus.Error.UnknownMethod",
                            vec![B::String("fixture method".into())],
                        )
                        .unwrap();
                    }
                }
            }
        });
        Self {
            mode,
            state,
            stop,
            thread: Some(thread),
        }
    }
    fn files(&self) -> Vec<String> {
        self.state.lock().unwrap()["sets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().into())
            .collect()
    }
}
impl Drop for AccountsPeer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}
fn root_pixmap(c: &mut X11Connection) -> Option<u32> {
    let pixmap = atom(c, "PIXMAP");
    let p = property(c, "_XROOTPMAP_ID");
    if p.property_type != Some(pixmap) || p.format != 32 || p.bytes_after != 0 {
        return None;
    }
    let data = p.data?;
    (data.units() == 1).then(|| u32::from_le_bytes(data.encoded().try_into().unwrap()))
}
fn root_file(c: &mut X11Connection, index: i32) -> Option<String> {
    let string = atom(c, "STRING");
    let p = property(c, &format!("XFDESKTOP_IMAGE_FILE_{index}"));
    // Use a full property length (the generic helper intentionally reads only 64 bytes).
    let a = atom(c, &format!("XFDESKTOP_IMAGE_FILE_{index}"));
    let root = c.peer_window(c.screen().root).unwrap();
    let p = if p.bytes_after > 0 {
        c.get_property(root, a, None, 0, 4096, false).unwrap()
    } else {
        p
    };
    if p.property_type != Some(string) || p.format != 8 || p.bytes_after != 0 {
        return None;
    }
    String::from_utf8(p.data?.encoded().strip_suffix(&[0])?.to_vec()).ok()
}
fn pixmap_pixel(scene: &Scene, pixmap: u32, x: u16, y: u16) -> Option<[u8; 3]> {
    use std::io::{Read, Write};
    let native = X11Display::parse(&scene.display).unwrap();
    let mut stream = std::os::unix::net::UnixStream::connect(native.socket_path()).unwrap();
    let sdk = X11Connection::from_stream(
        stream.try_clone().unwrap(),
        native.screen,
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    let masks = [
        sdk.screen().visual.red_mask,
        sdk.screen().visual.green_mask,
        sdk.screen().visual.blue_mask,
    ];
    let little = sdk.setup().image_little_endian;
    drop(sdk);
    let mut request = vec![73, 2, 5, 0];
    request.extend(pixmap.to_le_bytes());
    request.extend(x.to_le_bytes());
    request.extend(y.to_le_bytes());
    request.extend(1u16.to_le_bytes());
    request.extend(1u16.to_le_bytes());
    request.extend(u32::MAX.to_le_bytes());
    stream.write_all(&request).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut header = [0; 32];
    stream.read_exact(&mut header).unwrap();
    if header[0] != 1 {
        return None;
    }
    let len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize * 4;
    assert!(len <= 16);
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes).unwrap();
    let mut raw = [0; 4];
    if little {
        raw[..len.min(4)].copy_from_slice(&bytes[..len.min(4)]);
    } else {
        raw[4 - len.min(4)..].copy_from_slice(&bytes[..len.min(4)]);
    }
    let value = if little {
        u32::from_le_bytes(raw)
    } else {
        u32::from_be_bytes(raw)
    };
    Some(masks.map(|m| {
        let max = m >> m.trailing_zeros();
        ((((value & m) >> m.trailing_zeros()) as u64 * 255 + u64::from(max) / 2) / u64::from(max))
            as u8
    }))
}
#[test]
fn primary_root_pixmap_filename_removal_and_missing_accounts_are_independently_observable() {
    let mut scene = Scene::new();
    let image = scene.root.join("primary.png");
    png(&image, [185, 25, 45]);
    backdrop_colors_channel(&scene, Some(&image), 3);
    start_xfconf(&mut scene);
    scene.start("publication", true);
    let mut c = observe(&scene);
    scene.until("Primary root pixmap and STRING filename publish", || {
        root_file(&mut c, -1).as_deref() == image.to_str()
            && root_pixmap(&mut c)
                .is_some_and(|p| pixmap_pixel(&scene, p, 300, 200) == Some([185, 25, 45]))
    });
    scene.until("Missing AccountsService remains optional", || {
        scene.state("publication").is_some_and(|s| {
            s["wallpaper_publication"]["accounts"]["state"] == "unavailable" && s["active"] == true
        })
    });
    assert!(root_file(&mut c, 0).is_none());
    backdrop_property(&scene, "image-style", "int", "0");
    scene.until(
        "Removing the image removes filename but retains gradient pixmap",
        || {
            root_file(&mut c, -1).is_none()
                && root_pixmap(&mut c)
                    .is_some_and(|p| pixmap_pixel(&scene, p, 400, 200) == Some([188; 3]))
        },
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
    assert!(root_pixmap(&mut c).is_none());
    assert!(
        property(&mut c, "_HEX_DESKTOP_ROOT_WALLPAPER")
            .data
            .is_none()
    );
}
#[test]
fn accounts_typed_success_denial_malformed_lookup_and_empty_background_never_block_rendering() {
    let mut scene = Scene::new();
    scene.system_address = Some(scene.address.clone());
    let peer = AccountsPeer::start(&scene, 0);
    let a = scene.root.join("red.png");
    let b = scene.root.join("blue.png");
    png(&a, [180, 25, 40]);
    png(&b, [20, 40, 180]);
    backdrop_colors_channel(&scene, Some(&a), 3);
    start_xfconf(&mut scene);
    scene.start("accounts", true);
    scene.until(
        "Successful typed BackgroundFile request acknowledged",
        || {
            peer.files()
                .last()
                .is_some_and(|s| s == a.to_str().unwrap())
                && scene
                    .state("accounts")
                    .is_some_and(|s| s["wallpaper_publication"]["accounts"]["state"] == "requested")
        },
    );
    peer.mode.store(1, Ordering::SeqCst);
    backdrop_property(&scene, "last-image", "string", b.to_str().unwrap());
    scene.until(
        "Denied AccountsService request preserves successful blue rendering",
        || {
            scene.state("accounts").is_some_and(|s| {
                s["wallpaper_publication"]["accounts"]["error"]
                    .as_str()
                    .is_some_and(|e| e.contains("AccessDenied"))
                    && scene.try_center_pixel(s["surfaces"][0]["id"].as_u64().unwrap())
                        == Some([20, 40, 180])
            })
        },
    );
    let sets = peer.files().len();
    peer.mode.store(2, Ordering::SeqCst);
    backdrop_property(&scene, "last-image", "string", a.to_str().unwrap());
    scene.until("Malformed lookup is diagnostic and never writes", || {
        scene.state("accounts").is_some_and(|s| {
            s["wallpaper_publication"]["accounts"]["error"]
                .as_str()
                .is_some_and(|e| e.contains("user object reply"))
        })
    });
    assert_eq!(peer.files().len(), sets);
    peer.mode.store(0, Ordering::SeqCst);
    backdrop_property(&scene, "image-style", "int", "0");
    scene.until("Image removal sends empty BackgroundFile", || {
        peer.files().last().is_some_and(String::is_empty)
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
    let terminal = std::fs::read(scene.root.join("accounts.json")).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        std::fs::read(scene.root.join("accounts.json")).unwrap(),
        terminal
    );
}
#[test]
fn stale_and_timed_out_accounts_lookups_cannot_write_a_retired_wallpaper() {
    let mut scene = Scene::new();
    scene.system_address = Some(scene.address.clone());
    let peer = AccountsPeer::start(&scene, 3);
    let a = scene.root.join("old.png");
    let b = scene.root.join("new.png");
    png(&a, [180, 20, 30]);
    png(&b, [20, 30, 180]);
    backdrop_colors_channel(&scene, Some(&a), 3);
    start_xfconf(&mut scene);
    scene.start("stale-accounts", true);
    scene.until("Fake lookup is in flight", || {
        peer.state.lock().unwrap()["finds"].as_u64().unwrap() > 0
    });
    backdrop_property(&scene, "last-image", "string", b.to_str().unwrap());
    scene.until(
        "New source is visibly installed despite blocked AccountsService",
        || {
            scene.state("stale-accounts").is_some_and(|s| {
                scene.try_center_pixel(s["surfaces"][0]["id"].as_u64().unwrap())
                    == Some([20, 30, 180])
            })
        },
    );
    peer.mode.store(0, Ordering::SeqCst);
    scene.until("Only newest background can be requested", || {
        peer.files() == vec![b.to_str().unwrap()]
    });
    // A second blocked lookup times out rather than stalling desktop commands or quit.
    peer.mode.store(3, Ordering::SeqCst);
    backdrop_property(&scene, "last-image", "string", a.to_str().unwrap());
    scene.until("Bounded lookup timeout is reported", || {
        scene.state("stale-accounts").is_some_and(|s| {
            s["wallpaper_publication"]["accounts"]["state"] == "unavailable"
                && s["wallpaper_publication"]["accounts"]["generation"]
                    == s["wallpaper_publication"]["root"]["generation"]
        })
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
    peer.mode.store(0, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(peer.files(), vec![b.to_str().unwrap()]);
}
#[test]
fn successor_root_wallpaper_and_filename_survive_old_owner_cleanup() {
    let mut scene = Scene::new();
    let image = scene.root.join("old.png");
    png(&image, [180, 20, 30]);
    backdrop_colors_channel(&scene, Some(&image), 3);
    start_xfconf(&mut scene);
    scene.start("old-wallpaper", true);
    let mut c = observe(&scene);
    scene.until("Old root publication is ready", || {
        root_file(&mut c, -1).as_deref() == image.to_str()
    });
    let old = root_pixmap(&mut c).unwrap();
    let successor = peer(&mut c);
    claim(&mut c, "_NET_DESKTOP_MANAGER_S0", successor);
    claim(&mut c, "XFDESKTOP_SELECTION_0", successor);
    root_set(
        &mut c,
        "_XROOTPMAP_ID",
        "PIXMAP",
        X11PropertyData::from_words(vec![0x12345678]).unwrap(),
    );
    root_set(
        &mut c,
        "XFDESKTOP_IMAGE_FILE_-1",
        "STRING",
        X11PropertyData::from_bytes(b"successor.png\0".to_vec()).unwrap(),
    );
    root_set(
        &mut c,
        "_HEX_DESKTOP_ROOT_WALLPAPER",
        "CARDINAL",
        X11PropertyData::from_words(vec![successor.id(), 99, 0, 0x12345678]).unwrap(),
    );
    assert!(!scene.wait_exit(1).success());
    assert_eq!(root_pixmap(&mut c), Some(0x12345678));
    assert_ne!(root_pixmap(&mut c), Some(old));
    assert_eq!(root_file(&mut c, -1).as_deref(), Some("successor.png"));
    assert_eq!(
        selection(&mut c, "_NET_DESKTOP_MANAGER_S0"),
        Some(successor.id())
    );
}
#[test]
fn only_primary_changes_publish_accounts_and_monitor_indexed_root_files() {
    let mut scene = Scene::new();
    scene.system_address = Some(scene.address.clone());
    let peer = AccountsPeer::start(&scene, 0);
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &scene.root.join("publication-xorg"),
    );
    scene.display = server.name();
    server.tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY0",
            "--mode",
            "640x480",
            "--pos",
            "0x0",
            "--primary",
            "--output",
            "DUMMY1",
            "--mode",
            "640x480",
            "--pos",
            "640x0",
            "--fb",
            "1280x480",
        ],
    );
    let a = scene.root.join("primary.png");
    let b = scene.root.join("secondary.png");
    let d = scene.root.join("new-secondary.png");
    png(&a, [180, 20, 30]);
    png(&b, [20, 180, 30]);
    png(&d, [20, 30, 180]);
    let directory = scene.root.join("config/xfce4/xfconf/xfce-perchannel-xml");
    std::fs::create_dir_all(&directory).unwrap();
    let mut xml = String::from(
        r#"<channel name="xfce4-desktop" version="1.0"><property name="last-settings-migration-version" type="uint" value="1"/><property name="backdrop" type="empty"><property name="screen0" type="empty">"#,
    );
    for (name, image) in [("DUMMY0", &a), ("DUMMY1", &b)] {
        xml.push_str(&format!(r#"<property name="monitor{name}" type="empty"><property name="workspace0" type="empty"><property name="image-style" type="int" value="3"/><property name="last-image" type="string" value="{}"/></property></property>"#,image.display()));
    }
    xml.push_str("</property></property></channel>");
    std::fs::write(directory.join("xfce4-desktop.xml"), xml).unwrap();
    start_xfconf(&mut scene);
    scene.start("primary-only", true);
    let mut c = observe(&scene);
    scene.until("Only primary file is published initially", || {
        peer.files()
            .last()
            .is_some_and(|s| s == a.to_str().unwrap())
            && root_file(&mut c, -1).as_deref() == a.to_str()
    });
    let pixmap = root_pixmap(&mut c);
    let initial_files = peer.files();
    good(xfconf_query(
        &scene,
        &[
            "-p",
            "/backdrop/screen0/monitorDUMMY1/workspace0/last-image",
            "-s",
            d.to_str().unwrap(),
        ],
    ));
    scene.until("Secondary image changes independently", || {
        output_pixels(&scene, "primary-only").get("DUMMY1") == Some(&[20, 30, 180])
    });
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(peer.files(), initial_files);
    assert_eq!(root_pixmap(&mut c), pixmap);
    server.tool_ok("xrandr", &["--output", "DUMMY1", "--primary"]);
    scene.until(
        "Primary replacement moves the indexed filename and background request",
        || {
            peer.files()
                .last()
                .is_some_and(|s| s == d.to_str().unwrap())
                && root_file(&mut c, 0).as_deref() == d.to_str()
                && root_file(&mut c, -1).is_none()
        },
    );
    let p = root_pixmap(&mut c).unwrap();
    assert_eq!(pixmap_pixel(&scene, p, 300, 200), Some([20, 30, 180]));
    server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY0",
            "--noprimary",
            "--output",
            "DUMMY1",
            "--noprimary",
        ],
    );
    scene.until(
        "The installed SDK uses its first-monitor primary fallback",
        || {
            root_file(&mut c, -1).as_deref() == a.to_str()
                && root_file(&mut c, 0).is_none()
                && peer
                    .files()
                    .last()
                    .is_some_and(|p| p == a.to_str().unwrap())
        },
    );
    server.tool_ok(
        "xrandr",
        &["--output", "DUMMY0", "--off", "--output", "DUMMY1", "--off"],
    );
    scene.until("No desktops clears owned compatibility state", || {
        root_pixmap(&mut c).is_none() && root_file(&mut c, -1).is_none()
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

#[test]
fn replacement_accounts_owner_requires_a_fresh_user_lookup() {
    let mut scene = Scene::new();
    scene.system_address = Some(scene.address.clone());
    let old = AccountsPeer::start(&scene, 3);
    let a = scene.root.join("old.png");
    let b = scene.root.join("new.png");
    png(&a, [180, 20, 30]);
    png(&b, [20, 30, 180]);
    backdrop_colors_channel(&scene, Some(&a), 3);
    start_xfconf(&mut scene);
    scene.start("account-owner", true);
    scene.until("Old user lookup has started", || {
        old.state.lock().unwrap()["finds"].as_u64().unwrap() > 0
    });
    let old_owner = old.state.lock().unwrap()["owner"].clone();
    drop(old);
    let replacement = AccountsPeer::start(&scene, 0);
    assert_ne!(replacement.state.lock().unwrap()["owner"], old_owner);
    backdrop_property(&scene, "last-image", "string", b.to_str().unwrap());
    scene.until(
        "New owner receives its own qualified lookup and filename",
        || {
            let snapshot = replacement.state.lock().unwrap().clone();
            replacement
                .files()
                .last()
                .is_some_and(|file| file == b.to_str().unwrap())
                && snapshot["finds"].as_u64().unwrap() >= replacement.files().len() as u64
                && !replacement.files().is_empty()
                && scene.state("account-owner").is_some_and(|s| {
                    s["wallpaper_publication"]["accounts"]["owner"] == snapshot["owner"]
                })
        },
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn foreign_root_properties_survive_normal_release_with_unchanged_desktop_selections() {
    let mut scene = Scene::new();
    scene.start("replaced-root", true);
    let mut c = observe(&scene);
    scene.until("Owned root image exists", || root_pixmap(&mut c).is_some());
    root_set(
        &mut c,
        "_XROOTPMAP_ID",
        "PIXMAP",
        X11PropertyData::from_words(vec![0x12345678]).unwrap(),
    );
    root_set(
        &mut c,
        "XFDESKTOP_IMAGE_FILE_-1",
        "STRING",
        X11PropertyData::from_bytes(b"foreign.png\0".to_vec()).unwrap(),
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(0).success());
    assert_eq!(root_pixmap(&mut c), Some(0x12345678));
    assert_eq!(root_file(&mut c, -1).as_deref(), Some("foreign.png"));
}
#[test]
fn root_compatibility_samples_follow_image_placement_alpha_and_fractional_output_scale() {
    let mut scene = Scene::new();
    let image = scene.root.join("two-pixel.png");
    use hexface::{
        color::RgbProfile,
        geometry::PixelDimensions,
        png::{PngEncodeOptions, encode_png_rgba},
        surface::RgbaPixel,
    };
    std::fs::write(
        &image,
        encode_png_rgba(
            PixelDimensions::new(2, 1).unwrap(),
            &[
                RgbaPixel::new(200, 0, 0, 128),
                RgbaPixel::new(0, 0, 200, 255),
            ],
            RgbProfile::Srgb,
            PngEncodeOptions::default(),
        )
        .unwrap()
        .into_bytes(),
    )
    .unwrap();
    backdrop_colors_channel(&scene, Some(&image), 1);
    start_xfconf(&mut scene);
    scene.start("root-placement", true);
    backdrop_property(&scene, "color-style", "int", "3");
    let mut c = observe(&scene);
    scene.until(
        "Centered alpha pixels compose on the opaque root compatibility canvas",
        || {
            root_pixmap(&mut c).is_some_and(|p| {
                pixmap_pixel(&scene, p, 399, 299) == Some([100, 0, 0])
                    && pixmap_pixel(&scene, p, 400, 299) == Some([0, 0, 200])
                    && pixmap_pixel(&scene, p, 0, 0) == Some([0, 0, 0])
            })
        },
    );
    backdrop_property(&scene, "image-style", "int", "2");
    scene.until("Tiled pixels repeat at native size", || {
        root_pixmap(&mut c).is_some_and(|p| {
            pixmap_pixel(&scene, p, 0, 70) == Some([100, 0, 0])
                && pixmap_pixel(&scene, p, 799, 70) == Some([0, 0, 200])
        })
    });
    for mode in [3, 4, 5, 6] {
        backdrop_property(&scene, "image-style", "int", &mode.to_string());
        scene.until(
            "Scaled source endpoints remain correctly composited",
            || {
                root_pixmap(&mut c).is_some_and(|p| {
                    pixmap_pixel(&scene, p, 0, 300) == Some([100, 0, 0])
                        && pixmap_pixel(&scene, p, 799, 300) == Some([0, 0, 200])
                })
            },
        );
    }
    let output = c.discover_outputs(&Default::default()).unwrap().outputs[0].id;
    c.set_output_scale(output, hexface::ScaleFactor::new(7, 4).unwrap())
        .unwrap();
    c.synchronize().unwrap();
    scene.until(
        "Fractional scaling preserves physical root compatibility samples",
        || {
            scene
                .state("root-placement")
                .is_some_and(|s| s["surfaces"][0]["scale"]["numerator"] == 7)
                && root_pixmap(&mut c).is_some_and(|p| {
                    pixmap_pixel(&scene, p, 0, 300) == Some([100, 0, 0])
                        && pixmap_pixel(&scene, p, 799, 300) == Some([0, 0, 200])
                })
        },
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

fn file_records(scene: &Scene, label: &str) -> Vec<Value> {
    scene
        .state(label)
        .and_then(|v| {
            v["desktop_actions"]["file_model"]["records"]
                .as_array()
                .cloned()
        })
        .unwrap_or_default()
}
fn visible_files(scene: &Scene, label: &str) -> Vec<(String, Value)> {
    let Some(state) = scene.state(label) else {
        return vec![];
    };
    state["desktop_actions"]["icons"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|v| {
            v["items"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|i| i["regular"] == true)
                .map(|i| (v["output"].as_str().unwrap().to_owned(), i.clone()))
        })
        .collect()
}
#[test]
fn live_file_model_updates_bursts_rename_overwrite_attributes_directory_errors_and_xdg_relocation()
{
    use std::os::unix::fs::PermissionsExt;
    let mut scene = Scene::new();
    scene.start("live-files", true);
    scene.until("Desktop directory is created asynchronously", || {
        scene.root.join("Desktop").is_dir()
    });
    let desktop = scene.root.join("Desktop");
    std::fs::write(desktop.join("a.txt"), b"a").unwrap();
    std::fs::write(desktop.join("b.txt"), b"b").unwrap();
    scene.until("Live files appear without reload", || {
        visible_files(&scene, "live-files").len() == 2
    });
    let old = visible_files(&scene, "live-files")
        .into_iter()
        .find(|(_, i)| i["name"] == "a.txt")
        .unwrap()
        .1["id"]
        .clone();
    std::fs::rename(desktop.join("a.txt"), desktop.join("renamed.txt")).unwrap();
    scene.until("Rename retains file model identity", || {
        visible_files(&scene, "live-files")
            .iter()
            .any(|(_, i)| i["name"] == "renamed.txt" && i["id"] == old)
    });
    std::fs::rename(desktop.join("renamed.txt"), desktop.join("b.txt")).unwrap();
    scene.until("Rename overwrite never duplicates an icon", || {
        let files = visible_files(&scene, "live-files");
        files.len() == 1 && files[0].1["name"] == "b.txt"
    });
    std::fs::set_permissions(
        desktop.join("b.txt"),
        std::fs::Permissions::from_mode(0o444),
    )
    .unwrap();
    scene.until(
        "Attribute events change decorative read-only emblems",
        || {
            visible_files(&scene, "live-files").iter().any(|(_, i)| {
                i["emblems"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|e| e == "emblem-readonly")
            })
        },
    );
    for n in 0..15 {
        std::fs::write(desktop.join(format!("burst-{n}")), b"x").unwrap();
    }
    std::fs::remove_file(desktop.join("b.txt")).unwrap();
    scene.until("Burst reconciles to one complete current inventory", || {
        visible_files(&scene, "live-files").len() == 15
    });
    // Pause only the private fixture so replacement cannot race automatic recreation.
    good(
        scene
            .command("kill")
            .args(["-STOP", &scene.children[0].id().to_string()])
            .output()
            .unwrap(),
    );
    std::fs::rename(&desktop, scene.root.join("old-desktop")).unwrap();
    std::fs::write(&desktop, b"existing data").unwrap();
    good(
        scene
            .command("kill")
            .args(["-CONT", &scene.children[0].id().to_string()])
            .output()
            .unwrap(),
    );
    scene.until(
        "Regular file at desktop path reports error and retires stale icons",
        || {
            scene.state("live-files").is_some_and(|s| {
                s["desktop_actions"]["file_model"]["error"]
                    .as_str()
                    .is_some_and(|e| e.contains("not a directory"))
            }) && visible_files(&scene, "live-files").is_empty()
        },
    );
    assert_eq!(std::fs::read(&desktop).unwrap(), b"existing data");
    std::fs::write(
        scene.root.join("config/user-dirs.dirs"),
        "XDG_DESKTOP_DIR=\"$HOME/New Desktop\"\n",
    )
    .unwrap();
    scene.until("XDG directory change recovers without restarting", || {
        scene.root.join("New Desktop").is_dir()
    });
    std::fs::write(scene.root.join("New Desktop/current.txt"), b"new").unwrap();
    scene.until("New directory owns the file inventory", || {
        let files = visible_files(&scene, "live-files");
        files.len() == 1 && files[0].1["name"] == "current.txt"
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(0).success());
    let bytes = std::fs::read(scene.root.join("live-files.json")).unwrap();
    std::fs::write(scene.root.join("New Desktop/late"), b"").unwrap();
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(
        std::fs::read(scene.root.join("live-files.json")).unwrap(),
        bytes
    );
}
#[test]
fn visibility_preferences_keep_hidden_identity_and_monitor_hints_across_primary_replacement() {
    let mut scene = Scene::new();
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &scene.root.join("files-xorg"),
    );
    scene.display = server.name();
    server.tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY0",
            "--mode",
            "640x480",
            "--pos",
            "0x0",
            "--primary",
            "--output",
            "DUMMY1",
            "--mode",
            "640x480",
            "--pos",
            "640x0",
            "--fb",
            "1280x480",
        ],
    );
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    std::fs::write(desktop.join("visible.txt"), b"x").unwrap();
    std::fs::write(desktop.join(".hidden"), b"").unwrap();
    std::fs::write(desktop.join("backup~"), b"x").unwrap();
    std::fs::write(
        desktop.join("foreign.desktop"),
        b"[Desktop Entry]\nName=Foreign\nOnlyShowIn=GNOME;\n",
    )
    .unwrap();
    let uri = hexface::hex_desktop::policy::file_uri(&desktop.join("visible.txt")).unwrap();
    std::fs::write(scene.root.join("scales.hex-desktop.metadata.json"),serde_json::to_vec(&serde_json::json!({"version":1,"items":{uri:{"monitor":"DUMMY1","emblems":["emblem-favorite"]}}})).unwrap()).unwrap();
    start_xfconf(&mut scene);
    scene.start("file-visibility", true);
    scene.until(
        "Assigned file appears once on the secondary monitor",
        || {
            let items = visible_files(&scene, "file-visibility");
            items.len() == 1 && items[0].0 == "DUMMY1"
        },
    );
    let hidden = file_records(&scene, "file-visibility")
        .iter()
        .find(|i| i["name"] == ".hidden")
        .unwrap()["id"]
        .clone();
    for (key, kind) in [
        ("show-home", "Home"),
        ("show-filesystem", "Filesystem"),
        ("show-trash", "Trash"),
    ] {
        good(xfconf_query(
            &scene,
            &[
                "-p",
                &format!("/desktop-icons/file-icons/{key}"),
                "-n",
                "-t",
                "bool",
                "-s",
                "false",
            ],
        ));
        scene.until("Special visibility toggles consume live settings", || {
            scene.state("file-visibility").is_some_and(|s| {
                s["desktop_actions"]["icons"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|v| {
                        v["items"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .all(|i| i["kind"] != kind)
                    })
            })
        });
    }
    good(xfconf_query(
        &scene,
        &[
            "-p",
            "/desktop-icons/show-hidden-files",
            "-n",
            "-t",
            "bool",
            "-s",
            "true",
        ],
    ));
    scene.until(
        "Hidden, backup and excluded launchers retain their identities when shown",
        || {
            let files = visible_files(&scene, "file-visibility");
            files.len() == 4
                && files
                    .iter()
                    .any(|(_, i)| i["name"] == ".hidden" && i["id"] == hidden)
        },
    );
    good(xfconf_query(
        &scene,
        &[
            "-p",
            "/desktop-icons/primary",
            "-n",
            "-t",
            "bool",
            "-s",
            "true",
        ],
    ));
    scene.until(
        "Primary-only overrides assigned monitor without deleting its hint",
        || {
            visible_files(&scene, "file-visibility")
                .iter()
                .all(|(o, _)| o == "DUMMY0")
        },
    );
    server.tool_ok("xrandr", &["--output", "DUMMY1", "--primary"]);
    scene.until(
        "New primary gets exactly one copy of each visible file",
        || {
            let files = visible_files(&scene, "file-visibility");
            files.len() == 4 && files.iter().all(|(o, _)| o == "DUMMY1")
        },
    );
    good(xfconf_query(
        &scene,
        &["-p", "/desktop-icons/show-hidden-files", "-s", "false"],
    ));
    good(scene.run(&["--arrange"]));
    assert!(
        file_records(&scene, "file-visibility")
            .iter()
            .any(|i| i["id"] == hidden)
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_metadata_icons_labels_emblems_custom_pixels_and_live_themes_keep_literal_file_targets() {
    use hexface::{settings_publication::SettingsPublisher, x11::xsettings::X11SettingValue as V};
    let mut scene = Scene::new();
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let path = desktop.join("literal.desktop");
    let icon = scene.root.join("custom.png");
    png(&icon, [180, 20, 40]);
    std::fs::write(&path,format!("[Desktop Entry]\nName=Fallback\nName[C]=Decorative title\nComment[C]=Decorative comment\nIcon={}\nExec=/not/executed\n",icon.display())).unwrap();
    let uri = hexface::hex_desktop::policy::file_uri(&path).unwrap();
    std::fs::write(
        scene.root.join("scales.hex-desktop.metadata.json"),
        serde_json::to_vec(
            &serde_json::json!({"version":1,"items":{uri.clone():{"emblems":["emblem-favorite"]}}}),
        )
        .unwrap(),
    )
    .unwrap();
    let mut publisher = SettingsPublisher::connect(&scene.display).unwrap();
    for (theme, color) in [("HexRed", [180, 20, 40]), ("HexBlue", [20, 40, 180])] {
        let root = scene.root.join("data/icons").join(theme);
        std::fs::create_dir_all(root.join("32x32/apps")).unwrap();
        std::fs::write(root.join("index.theme"),format!("[Icon Theme]\nName={theme}\nDirectories=32x32/apps\n[32x32/apps]\nSize=32\nType=Fixed\nContext=Applications\n")).unwrap();
        png(&root.join("32x32/apps/hexface-test.png"), color);
    }
    publisher
        .publish(&std::collections::BTreeMap::from([(
            "Net/IconThemeName".into(),
            V::String(b"HexRed".as_slice().into()),
        )]))
        .unwrap();
    scene.start("file-metadata", true);
    scene.until(
        "Localized caption and custom icon do not replace operational identity",
        || {
            visible_files(&scene, "file-metadata").iter().any(|(_, i)| {
                i["label"] == "Decorative title"
                    && i["uri"] == uri
                    && i["name"] == "literal.desktop"
                    && i["resolved_icon"] == "file-content"
                    && i["emblems"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|e| e == "emblem-favorite")
            })
        },
    );
    let art_visible = |color: [u8; 3]| {
        let Some(state) = scene.state("file-metadata") else {
            return false;
        };
        let Some(window) = state["surfaces"][0]["id"].as_u64() else {
            return false;
        };
        let Some((_, item)) = visible_files(&scene, "file-metadata")
            .into_iter()
            .find(|(_, i)| i["name"] == "literal.desktop")
        else {
            return false;
        };
        let x = item["bounds"][0].as_i64().unwrap().max(0) as u32;
        let y = item["bounds"][1].as_i64().unwrap().max(0) as u32;
        let points = (0..5)
            .flat_map(|dy| (0..5).map(move |dx| (x + dx * 8, y + dy * 8)))
            .collect::<Vec<_>>();
        scene
            .samples(window, &points)
            .is_some_and(|samples| samples.contains(&color))
    };
    scene.until("Custom source pixels reach the native icon surface", || {
        art_visible([180, 20, 40])
    });
    let id = visible_files(&scene, "file-metadata")[0].1["id"].clone();
    std::fs::write(
        &path,
        "[Desktop Entry]\nName[C]=Changed caption\nIcon=hexface-test\n",
    )
    .unwrap();
    scene.until("Updated metadata uses installed theme resolution", || {
        visible_files(&scene, "file-metadata").iter().any(|(_, i)| {
            i["id"] == id && i["label"] == "Changed caption" && i["resolved_icon"] == "hexface-test"
        })
    });
    let old = visible_files(&scene, "file-metadata")[0].1["theme_revision"]
        .as_u64()
        .unwrap();
    publisher
        .publish(&std::collections::BTreeMap::from([(
            "Net/IconThemeName".into(),
            V::String(b"HexBlue".as_slice().into()),
        )]))
        .unwrap();
    scene.until(
        "Native theme changes invalidate the visible metadata presentation",
        || {
            visible_files(&scene, "file-metadata").iter().any(|(_, i)| {
                i["id"] == id && i["theme_revision"].as_u64().unwrap() > old && i["uri"] == uri
            })
        },
    );
    scene.until(
        "The replacement theme supplies new native icon pixels",
        || art_visible([20, 40, 180]),
    );
    std::os::unix::fs::symlink("missing", desktop.join("broken")).unwrap();
    scene.until(
        "Broken symlink has a stable fallback and target tooltip",
        || {
            visible_files(&scene, "file-metadata").iter().any(|(_, i)| {
                i["name"] == "broken" && i["tooltip"].as_str().unwrap().contains("(broken)")
            })
        },
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(0).success());
}

#[test]
fn icon_grid_observes_live_workareas_gravity_fractional_density_and_restart_positions() {
    use hexface::hex_desktop::icon_grid::Cell;
    use hexface::hex_desktop::icon_positions::{Config, Document, Monitor, Position};
    let mut scene = Scene::new();
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    for n in 0..8 {
        std::fs::write(desktop.join(format!("file{n}.txt")), b"data").unwrap();
    }
    let uri = hexface::hex_desktop::policy::file_uri(&desktop.join("file0.txt")).unwrap();
    let directory = scene.root.join("config/xfce4/desktop");
    std::fs::create_dir_all(&directory).unwrap();
    let layout = Document {
        configs: vec![Config {
            level: 0,
            monitors: std::collections::BTreeMap::from([(
                "screen".into(),
                Monitor {
                    id: "screen".into(),
                    display_name: "screen".into(),
                    geometry: [0, 0, 800, 600],
                },
            )]),
            icons: std::collections::BTreeMap::from([(
                uri.clone(),
                Position {
                    cell: Cell { row: 2, col: 3 },
                    last_seen: 123,
                },
            )]),
        }],
    };
    std::fs::write(
        directory.join("icons.screen0.yaml"),
        layout.encode().unwrap(),
    )
    .unwrap();
    let mut wire = observe(&scene);
    let wm = peer(&mut wire);
    let check = atom(&mut wire, "_NET_SUPPORTING_WM_CHECK");
    let kind = atom(&mut wire, "WINDOW");
    wire.change_peer_property(
        wire.peer_window(wm.id()).unwrap(),
        check,
        kind,
        &X11PropertyData::from_words(vec![wm.id()]).unwrap(),
    )
    .unwrap();
    root_set(
        &mut wire,
        "_NET_SUPPORTING_WM_CHECK",
        "WINDOW",
        X11PropertyData::from_words(vec![wm.id()]).unwrap(),
    );
    let workarea_atom = atom(&mut wire, "_NET_WORKAREA");
    root_set(
        &mut wire,
        "_NET_SUPPORTED",
        "ATOM",
        X11PropertyData::from_words(vec![workarea_atom.id()]).unwrap(),
    );
    root_set(
        &mut wire,
        "_NET_CURRENT_DESKTOP",
        "CARDINAL",
        X11PropertyData::from_words(vec![0]).unwrap(),
    );
    root_set(
        &mut wire,
        "_NET_WORKAREA",
        "CARDINAL",
        X11PropertyData::from_words(vec![31, 47, 700, 500]).unwrap(),
    );
    start_xfconf(&mut scene);
    scene.start("grid", true);
    scene.until(
        "Saved source YAML cell and reserved workarea are observed",
        || {
            visible_files(&scene, "grid").iter().any(|(_, i)| {
                i["uri"] == uri
                    && i["cell"] == serde_json::json!([2, 3])
                    && i["bounds"][0].as_i64().unwrap() >= 31
                    && i["bounds"][1].as_i64().unwrap() >= 47
            })
        },
    );
    root_set(
        &mut wire,
        "_NET_WORKAREA",
        "CARDINAL",
        X11PropertyData::from_words(vec![60, 80, 300, 240]).unwrap(),
    );
    scene.until(
        "Panels on every edge change actual icon-grid bounds",
        || {
            scene.state("grid").is_some_and(|s| {
                s["desktop_actions"]["icons"][0]["grid"]["workarea"]
                    == serde_json::json!([60, 80, 300, 240])
            })
        },
    );
    good(xfconf_query(
        &scene,
        &["-p", "/desktop-icons/gravity", "-n", "-t", "int", "-s", "7"],
    ));
    good(scene.run(&["--arrange"]));
    scene.until("Bottom-right horizontal gravity is applied", || {
        scene
            .state("grid")
            .is_some_and(|s| s["desktop_actions"]["icons"][0]["grid"]["gravity"] == 7)
    });
    let output = wire.discover_outputs(&Default::default()).unwrap().outputs[0].id;
    wire.set_output_scale(output, hexface::ScaleFactor::new(5, 4).unwrap())
        .unwrap();
    wire.synchronize().unwrap();
    scene.until(
        "Fractional DPI updates logical grid geometry and retains current indices",
        || {
            scene
                .state("grid")
                .is_some_and(|s| s["surfaces"][0]["scale"]["numerator"] == 5)
                && visible_files(&scene, "grid")
                    .iter()
                    .all(|(_, i)| i["cell"][0].as_u64().is_some())
        },
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
    let saved =
        Document::parse(&std::fs::read(directory.join("icons.screen0.yaml")).unwrap()).unwrap();
    assert!(
        saved.configs[0]
            .icons
            .contains_key(desktop.join("file0.txt").to_str().unwrap())
    );
    scene.start("grid-restart", true);
    scene.until(
        "Native restart reloads saved source-format positions",
        || {
            scene.state("grid-restart").is_some_and(|s| {
                s["desktop_actions"]["positions"]["loaded"] == true
                    && s["desktop_actions"]["positions"]["error"].is_null()
            }) && visible_files(&scene, "grid-restart").len() == 8
        },
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(2).success());
}
#[test]
fn tiny_icon_workareas_keep_overflow_scrollable_and_malformed_layout_files_are_not_overwritten() {
    let mut scene = Scene::new();
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    for n in 0..80 {
        std::fs::write(desktop.join(format!("item{n}")), b"x").unwrap();
    }
    let directory = scene.root.join("config/xfce4/desktop");
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join("icons.screen0.yaml");
    std::fs::write(&file, b"configs: *unsupported-alias").unwrap();
    scene.start("overflow", true);
    scene.until(
        "Overflow is retained in distinct scroll pages despite refused saved input",
        || {
            visible_files(&scene, "overflow").len() == 80
                && visible_files(&scene, "overflow")
                    .iter()
                    .any(|(_, i)| i["page"].as_u64().unwrap() > 0)
                && scene
                    .state("overflow")
                    .is_some_and(|s| s["desktop_actions"]["positions"]["read_only"] == true)
        },
    );
    scene.until("Invalid source has a recovery backup", || {
        scene
            .state("overflow")
            .is_some_and(|s| s["desktop_actions"]["layouts"]["backup"].as_str().is_some())
    });
    click_layout_response(&scene, "overflow", -6);
    let window = scene.state("overflow").unwrap()["surfaces"][0]["id"]
        .as_u64()
        .unwrap();
    good(
        scene
            .command("xdotool")
            .args(["mousemove", "--window", &window.to_string(), "400", "400"])
            .output()
            .unwrap(),
    );
    good(
        scene
            .command("xdotool")
            .args(["click", "--repeat", "12", "--delay", "15", "5"])
            .output()
            .unwrap(),
    );
    scene.until("Native wheel scrolling reaches overflow icons", || {
        scene.state("overflow").is_some_and(|s| {
            s["desktop_actions"]["icons"][0]["scroll_y"]
                .as_f64()
                .unwrap_or(0.0)
                > 0.0
        }) && visible_files(&scene, "overflow")
            .iter()
            .any(|(_, i)| i["page"].as_u64().unwrap() > 0 && i["bounds"][1].as_i64().unwrap() < 600)
    });
    good(scene.run(&["--arrange"]));
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(0).success());
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"configs: *unsupported-alias"
    );
}

struct NativeThumbnailPeer {
    state: std::sync::Arc<std::sync::Mutex<Value>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl NativeThumbnailPeer {
    fn start(scene: &Scene) -> Self {
        use hexface::desktop_bus::{BusMessageKind as K, BusValue as B, DesktopBusConnection};
        use hexface::hex_desktop::thumbnails::{PATH, SERVICE};
        let mut bus = DesktopBusConnection::connect_address(&scene.address).unwrap();
        assert_eq!(bus.request_name(SERVICE, 4).unwrap(), 1);
        assert_eq!(
            bus.request_name("org.freedesktop.thumbnails.Cache1", 4)
                .unwrap(),
            1
        );
        let state = std::sync::Arc::new(std::sync::Mutex::new(
            serde_json::json!({"queues":0,"deleted":[]}),
        ));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (snapshot, ending, root) = (state.clone(), stop.clone(), scene.root.clone());
        let thread = std::thread::spawn(move || {
            let array = |v: Vec<String>| B::Array {
                element_signature: "s".into(),
                values: v.into_iter().map(B::String).collect(),
            };
            let mut handle = 0;
            while !ending.load(Ordering::SeqCst) {
                let Some(m) = bus.receive(Duration::from_millis(10)).unwrap() else {
                    continue;
                };
                if m.kind != K::MethodCall {
                    continue;
                }
                let mut ready = None;
                let result = match m.member.as_deref() {
                    Some("GetSupported") => vec![
                        array(vec!["file".into(); 3]),
                        array(vec![
                            "image/png".into(),
                            "application/octet-stream".into(),
                            "text/plain".into(),
                        ]),
                    ],
                    Some("GetFlavors") => vec![array(vec!["large".into()])],
                    Some("GetSchedulers") => vec![array(vec!["default".into()])],
                    Some("Queue") => {
                        let [
                            B::Array { values, .. },
                            B::Array { .. },
                            B::String(flavor),
                            B::String(_),
                            B::U32(_),
                        ] = m.body.as_slice()
                        else {
                            panic!("Queue signature")
                        };
                        assert_eq!(flavor, "large");
                        handle += 1;
                        let mut uris = vec![];
                        for value in values {
                            let B::String(uri) = value else {
                                panic!("Queue URI")
                            };
                            let path = root.join("cache/thumbnails/large").join(format!(
                                "{}.png",
                                hexface::hex_desktop::thumbnails::md5(uri.as_bytes())
                            ));
                            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                            png(&path, [20, 40, 180]);
                            uris.push(uri.clone());
                        }
                        ready = Some(uris);
                        let mut s = snapshot.lock().unwrap();
                        s["queues"] = serde_json::json!(s["queues"].as_u64().unwrap() + 1);
                        vec![B::U32(handle)]
                    }
                    Some("Dequeue") => vec![],
                    Some("Delete") => {
                        let [B::Array { values, .. }] = m.body.as_slice() else {
                            panic!("Delete signature")
                        };
                        for v in values {
                            let B::String(uri) = v else {
                                panic!("Delete URI")
                            };
                            snapshot.lock().unwrap()["deleted"]
                                .as_array_mut()
                                .unwrap()
                                .push(serde_json::json!(uri));
                        }
                        vec![]
                    }
                    _ => panic!("Unexpected thumbnail method"),
                };
                bus.reply(&m, result).unwrap();
                if let Some(uris) = ready {
                    bus.signal(PATH, SERVICE, "Ready", vec![B::U32(handle), array(uris)])
                        .unwrap();
                    bus.signal(PATH, SERVICE, "Finished", vec![B::U32(handle)])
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
impl Drop for NativeThumbnailPeer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}
#[test]
fn native_thumbnail_ready_pixels_preview_toggle_and_deleted_cache_requests_are_real() {
    let mut scene = Scene::new();
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let file = desktop.join("picture.png");
    png(&file, [180, 20, 40]);
    let uri = hexface::hex_desktop::policy::file_uri(&file).unwrap();
    let service = NativeThumbnailPeer::start(&scene);
    start_xfconf(&mut scene);
    scene.start("previews", true);
    scene.until("Qualified service thumbnails reach the native icon", || {
        visible_files(&scene, "previews")
            .iter()
            .any(|(_, i)| i["uri"] == uri && i["resolved_icon"] == "file-content")
    });
    scene.until("Actual cached blue pixels are visible", || {
        let Some(state) = scene.state("previews") else {
            return false;
        };
        let Some(window) = state["surfaces"][0]["id"].as_u64() else {
            return false;
        };
        let Some((_, i)) = visible_files(&scene, "previews")
            .into_iter()
            .find(|(_, i)| i["uri"] == uri)
        else {
            return false;
        };
        let x = i["bounds"][0].as_i64().unwrap().max(0) as u32;
        let y = i["bounds"][1].as_i64().unwrap().max(0) as u32;
        let points = (0..5)
            .flat_map(|dy| (0..5).map(move |dx| (x + dx * 8, y + dy * 8)))
            .collect::<Vec<_>>();
        scene
            .samples(window, &points)
            .is_some_and(|p| p.contains(&[20, 40, 180]))
    });
    good(xfconf_query(
        &scene,
        &[
            "-p",
            "/desktop-icons/show-thumbnails",
            "-n",
            "-t",
            "bool",
            "-s",
            "false",
        ],
    ));
    scene.until("Disabling previews returns the ordinary icon", || {
        visible_files(&scene, "previews")
            .iter()
            .any(|(_, i)| i["uri"] == uri && i["custom_icon"] == false)
    });
    good(xfconf_query(
        &scene,
        &["-p", "/desktop-icons/show-thumbnails", "-s", "true"],
    ));
    scene.until(
        "Reenabling previews qualifies a fresh service request",
        || {
            visible_files(&scene, "previews")
                .iter()
                .any(|(_, i)| i["uri"] == uri && i["custom_icon"] == true)
        },
    );
    std::fs::remove_file(file).unwrap();
    scene.until(
        "Deleted native files dequeue work and ask Cache1 to remove stale entries",
        || {
            visible_files(&scene, "previews").is_empty()
                && service.state.lock().unwrap()["deleted"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|u| u == &uri)
        },
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

fn click_layout_response(scene: &Scene, label: &str, response: i32) {
    scene.until("Layout chooser is mapped", || {
        scene.state(label).is_some_and(|s| {
            s["desktop_actions"]["layouts"]["chooser"]["window"]
                .as_u64()
                .is_some()
                && s["desktop_actions"]["layouts"]["chooser"]["buttons"]
                    .as_array()
                    .is_some_and(|buttons| {
                        buttons.iter().all(|b| {
                            b["bounds"][2].as_i64().unwrap_or(0) > 20
                                && b["bounds"][3].as_i64().unwrap_or(0) > 10
                        })
                    })
        })
    });
    let state = scene.state(label).unwrap();
    let chooser = &state["desktop_actions"]["layouts"]["chooser"];
    let button = chooser["buttons"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["response"] == response)
        .unwrap();
    let b = &button["bounds"];
    let x = b[0].as_i64().unwrap() + b[2].as_i64().unwrap() / 2;
    let y = b[1].as_i64().unwrap() + b[3].as_i64().unwrap() / 2;
    good(
        scene
            .command("xdotool")
            .args([
                "mousemove",
                "--sync",
                "--window",
                &chooser["window"].as_u64().unwrap().to_string(),
                &x.to_string(),
                &y.to_string(),
            ])
            .output()
            .unwrap(),
    );
    good(
        scene
            .command("xdotool")
            .args(["click", "1"])
            .output()
            .unwrap(),
    );
    scene.until("Layout response retired its dialog", || {
        scene
            .state(label)
            .is_some_and(|s| s["desktop_actions"]["layouts"]["chooser"].is_null())
    });
}
fn icon_items(scene: &Scene, label: &str) -> Vec<Value> {
    scene
        .state(label)
        .map(|s| {
            s["desktop_actions"]["icons"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|v| v["items"].as_array().unwrap().clone())
                .collect()
        })
        .unwrap_or_default()
}
fn pointer(scene: &Scene, label: &str, x: i64, y: i64) {
    let id = scene.state(label).unwrap()["surfaces"][0]["id"]
        .as_u64()
        .unwrap();
    good(
        scene
            .command("xdotool")
            .args([
                "mousemove",
                "--sync",
                "--window",
                &id.to_string(),
                &x.to_string(),
                &y.to_string(),
            ])
            .output()
            .unwrap(),
    );
}
fn click_icon(scene: &Scene, label: &str, item: &Value, modifiers: Option<&str>) {
    let b = &item["bounds"];
    pointer(
        scene,
        label,
        b[0].as_i64().unwrap() + b[2].as_i64().unwrap() / 2,
        b[1].as_i64().unwrap() + b[3].as_i64().unwrap() / 2,
    );
    if let Some(m) = modifiers {
        good(
            scene
                .command("xdotool")
                .args(["keydown", m])
                .output()
                .unwrap(),
        );
    }
    good(
        scene
            .command("xdotool")
            .args(["click", "1"])
            .output()
            .unwrap(),
    );
    if let Some(m) = modifiers {
        good(
            scene
                .command("xdotool")
                .args(["keyup", m])
                .output()
                .unwrap(),
        );
    }
}
fn selected(scene: &Scene, label: &str) -> Vec<String> {
    scene
        .state(label)
        .and_then(|s| {
            s["desktop_actions"]["icons"][0]["scroll"]["selection"]["selected"]
                .as_array()
                .cloned()
        })
        .unwrap_or_default()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}
fn peer_property(
    c: &mut X11Connection,
    window: X11Window,
    name: &str,
    kind: &str,
    words: Vec<u32>,
) {
    let property = atom(c, name);
    let kind = atom(c, kind);
    c.change_peer_property(
        c.peer_window(window.id()).unwrap(),
        property,
        kind,
        &X11PropertyData::from_words(words).unwrap(),
    )
    .unwrap();
    c.synchronize().unwrap();
}
#[test]
fn native_layout_chooser_cancel_preserves_candidates_and_selected_layout_survives_restart() {
    use hexface::hex_desktop::{
        icon_grid::Cell,
        icon_positions::{Config, Document, Monitor, Position},
    };
    use std::collections::BTreeMap;
    let mut scene = Scene::new();
    manual_placement(&scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let file = desktop.join("choice.txt");
    std::fs::write(&file, b"x").unwrap();
    let directory = scene.root.join("config/xfce4/desktop");
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("icons.screen0.yaml");
    let config = |id: &str, row| Config {
        level: 0,
        monitors: BTreeMap::from([(
            id.into(),
            Monitor {
                id: id.into(),
                display_name: id.into(),
                geometry: [0, 0, 800, 600],
            },
        )]),
        icons: BTreeMap::from([(
            file.to_str().unwrap().into(),
            Position {
                cell: Cell { row, col: 2 },
                last_seen: 7,
            },
        )]),
    };
    let before = Document {
        configs: vec![
            config("first old display", 1),
            config("second old display", 3),
        ],
    }
    .encode()
    .unwrap();
    std::fs::write(&path, &before).unwrap();
    scene.start("chooser", true);
    click_layout_response(&scene, "chooser", -6);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    scene.until("Cancelled assignment is explicitly deferred", || {
        scene.state("chooser").is_some_and(|s| {
            s["desktop_actions"]["layouts"]["deferred"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == "screen"))
        })
    });
    good(scene.run(&["--arrange"]));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    good(scene.run(&["--reload"]));
    click_layout_response(&scene, "chooser", 1001);
    scene.until("Chosen source path cell is actually restored", || {
        visible_files(&scene, "chooser")
            .iter()
            .any(|(_, i)| i["name"] == "choice.txt" && i["cell"] == serde_json::json!([3, 2]))
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(0).success());
    let saved = Document::parse(&std::fs::read(&path).unwrap()).unwrap();
    assert!(saved.configs[1].monitors.contains_key("screen"));
    assert!(saved.configs[0].monitors.contains_key("first old display"));
    scene.start("chosen-restart", true);
    scene.until("Exact chosen identity restarts without a chooser", || {
        visible_files(&scene, "chosen-restart")
            .iter()
            .any(|(_, i)| i["cell"] == serde_json::json!([3, 2]))
            && scene
                .state("chosen-restart")
                .is_some_and(|s| s["desktop_actions"]["layouts"]["chooser"].is_null())
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_invalid_position_recovery_preserves_backup_and_resets_only_after_explicit_response() {
    let mut scene = Scene::new();
    let directory = scene.root.join("config/xfce4/desktop");
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("icons.screen0.yaml");
    let invalid = b"configs: *not-a-layout";
    std::fs::write(&path, invalid).unwrap();
    scene.start("recovery", true);
    click_layout_response(&scene, "recovery", -6);
    assert_eq!(std::fs::read(&path).unwrap(), invalid);
    let backup = PathBuf::from(
        scene.state("recovery").unwrap()["desktop_actions"]["layouts"]["backup"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(std::fs::read(&backup).unwrap(), invalid);
    good(scene.run(&["--reload"]));
    click_layout_response(&scene, "recovery", -10);
    scene.until("Explicit reset admits a writable new source layout", || {
        scene.state("recovery").is_some_and(|s| {
            s["desktop_actions"]["positions"]["read_only"] == false
                && s["desktop_actions"]["positions"]["loaded"] == true
        })
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(0).success());
    assert!(
        hexface::hex_desktop::icon_positions::Document::parse(&std::fs::read(path).unwrap())
            .is_ok()
    );
    assert_eq!(std::fs::read(backup).unwrap(), invalid);
}
#[test]
fn native_legacy_path_positions_migrate_without_rewriting_the_rc_and_restore_after_restart() {
    let mut scene = Scene::new();
    manual_placement(&scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let file = desktop.join("legacy name.txt");
    std::fs::write(&file, b"data").unwrap();
    let directory = scene.root.join("config/xfce4/desktop");
    std::fs::create_dir_all(&directory).unwrap();
    let rc = directory.join("icons.screen0-784x584.rc");
    let original = format!("[{}]\nrow=2\ncol=3\n", file.display());
    std::fs::write(&rc, &original).unwrap();
    scene.start("legacy", true);
    scene.until(
        "Legacy path identifier maps onto real native icon cells",
        || {
            visible_files(&scene, "legacy").iter().any(|(_, i)| {
                i["name"] == "legacy name.txt" && i["cell"] == serde_json::json!([2, 3])
            })
        },
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(0).success());
    assert_eq!(std::fs::read_to_string(&rc).unwrap(), original);
    let saved = hexface::hex_desktop::icon_positions::Document::parse(
        &std::fs::read(directory.join("icons.screen0.yaml")).unwrap(),
    )
    .unwrap();
    assert!(saved.configs[0].icons.contains_key(file.to_str().unwrap()));
    scene.start("legacy-restart", true);
    scene.until("Migrated positions restore from modern YAML", || {
        visible_files(&scene, "legacy-restart")
            .iter()
            .any(|(_, i)| i["cell"] == serde_json::json!([2, 3]))
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
    assert_eq!(std::fs::read_to_string(rc).unwrap(), original);
}
#[test]
fn native_pointer_selection_ctrl_shift_rubber_band_removal_and_menu_cancel_are_identity_based() {
    use hexface::hex_desktop::{
        icon_grid::Cell,
        icon_positions::{Config, Document, Monitor, Position},
    };
    use std::collections::BTreeMap;
    let mut scene = Scene::new();
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let mut icons = BTreeMap::new();
    for (name, row, col) in [("a", 0, 0), ("b", 0, 1), ("c", 1, 0), ("d", 1, 1)] {
        let path = desktop.join(name);
        std::fs::write(&path, b"x").unwrap();
        icons.insert(
            path.to_str().unwrap().to_string(),
            Position {
                cell: Cell { row, col },
                last_seen: 0,
            },
        );
    }
    let directory = scene.root.join("config/xfce4/desktop");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join("icons.screen0.yaml"),
        Document {
            configs: vec![Config {
                level: 0,
                monitors: BTreeMap::from([(
                    "screen".into(),
                    Monitor {
                        id: "screen".into(),
                        display_name: "screen".into(),
                        geometry: [0, 0, 800, 600],
                    },
                )]),
                icons,
            }],
        }
        .encode()
        .unwrap(),
    )
    .unwrap();
    scene.start("pointer", true);
    scene.until("Native pointer fixtures render", || {
        visible_files(&scene, "pointer").len() == 4
    });
    let named = |name: &str| {
        visible_files(&scene, "pointer")
            .into_iter()
            .find(|(_, i)| i["name"] == name)
            .unwrap()
            .1
    };
    let a = named("a");
    let b = named("b");
    let c = named("c");
    let id = |v: &Value| v["id"].as_u64().unwrap().to_string();
    click_icon(&scene, "pointer", &a, None);
    scene.until("Single selected ID", || {
        selected(&scene, "pointer") == vec![id(&a)]
    });
    click_icon(&scene, "pointer", &b, Some("ctrl"));
    scene.until("Ctrl adds by stable ID", || {
        selected(&scene, "pointer").contains(&id(&a))
            && selected(&scene, "pointer").contains(&id(&b))
    });
    click_icon(&scene, "pointer", &a, Some("ctrl"));
    scene.until("Ctrl release toggles selected ID", || {
        !selected(&scene, "pointer").contains(&id(&a))
            && selected(&scene, "pointer").contains(&id(&b))
    });
    click_icon(&scene, "pointer", &a, None);
    click_icon(&scene, "pointer", &c, Some("shift"));
    scene.until("Source row-major range selects intervening cells", || {
        [&a, &b, &c]
            .iter()
            .all(|i| selected(&scene, "pointer").contains(&id(i)))
    });
    pointer(&scene, "pointer", 750, 550);
    good(
        scene
            .command("xdotool")
            .args(["mousedown", "1"])
            .output()
            .unwrap(),
    );
    pointer(&scene, "pointer", 0, 0);
    scene.until("Real native rubber band includes file IDs", || {
        visible_files(&scene, "pointer")
            .iter()
            .all(|(_, i)| selected(&scene, "pointer").contains(&id(i)))
    });
    good(
        scene
            .command("xdotool")
            .args(["mouseup", "1"])
            .output()
            .unwrap(),
    );
    click_icon(&scene, "pointer", &a, None);
    let bounds = &a["bounds"];
    pointer(
        &scene,
        "pointer",
        bounds[0].as_i64().unwrap() + 5,
        bounds[1].as_i64().unwrap() + 5,
    );
    good(
        scene
            .command("xdotool")
            .args(["mousedown", "1"])
            .output()
            .unwrap(),
    );
    std::fs::remove_file(desktop.join("a")).unwrap();
    scene.until("Removed pressed identity retires selection", || {
        !selected(&scene, "pointer").contains(&id(&a))
            && visible_files(&scene, "pointer").len() == 3
    });
    good(
        scene
            .command("xdotool")
            .args(["mouseup", "1"])
            .output()
            .unwrap(),
    );
    good(scene.run(&["--menu"]));
    menu_ready(&scene, "pointer");
    key(&scene, &["Escape"]);
    scene.until("Menu cancels pending gesture", || {
        scene.state("pointer").is_some_and(|s| {
            s["desktop_actions"]["icons"][0]["scroll"]["selection"]["gesture"].is_null()
        })
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(0).success());
}
#[test]
fn native_minimized_window_modes_filter_live_states_and_dispatch_restore_and_close_requests() {
    let mut scene = Scene::new();
    start_xfconf(&mut scene);
    good(xfconf_query(
        &scene,
        &["-p", "/desktop-icons/style", "-n", "-t", "int", "-s", "1"],
    ));
    let mut wire = observe(&scene);
    let app = wire
        .create_window(
            X11WindowGeometry {
                x: 30,
                y: 30,
                width: 120,
                height: 90,
            },
            X11EventMask::from_bits(0).unwrap(),
        )
        .unwrap()
        .0;
    wire.set_title(
        app,
        &X11WindowTitle::new("Window icon fixture".into()).unwrap(),
    )
    .unwrap();
    let hidden = atom(&mut wire, "_NET_WM_STATE_HIDDEN").id();
    let skip = atom(&mut wire, "_NET_WM_STATE_SKIP_TASKBAR").id();
    peer_property(&mut wire, app, "_NET_WM_STATE", "ATOM", vec![hidden]);
    peer_property(&mut wire, app, "_NET_WM_DESKTOP", "CARDINAL", vec![0]);
    peer_property(
        &mut wire,
        app,
        "_NET_WM_ICON",
        "CARDINAL",
        vec![1, 1, 0xff197dd7],
    );
    root_set(
        &mut wire,
        "_NET_CLIENT_LIST",
        "WINDOW",
        X11PropertyData::from_words(vec![app.id()]).unwrap(),
    );
    root_set(
        &mut wire,
        "_NET_NUMBER_OF_DESKTOPS",
        "CARDINAL",
        X11PropertyData::from_words(vec![2]).unwrap(),
    );
    root_set(
        &mut wire,
        "_NET_CURRENT_DESKTOP",
        "CARDINAL",
        X11PropertyData::from_words(vec![0]).unwrap(),
    );
    let root = wire.peer_window(wire.screen().root).unwrap();
    wire.set_peer_event_mask(root, X11EventMask::SUBSTRUCTURE)
        .unwrap();
    wire.synchronize().unwrap();
    scene.start("window-icons", true);
    let windows = || {
        icon_items(&scene, "window-icons")
            .into_iter()
            .filter(|i| {
                i["uri"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("window://"))
            })
            .collect::<Vec<_>>()
    };
    scene.until("Minimized window presents a real native icon", || {
        windows().len() == 1
            && windows()[0]["bounds"][0].as_i64().unwrap_or(-1) >= 0
            && windows()[0]["bounds"][2].as_i64().unwrap_or(0) > 20
    });
    assert!(visible_files(&scene, "window-icons").is_empty());
    let first = windows()[0].clone();
    assert_eq!(
        first["custom_icon"], true,
        "Real EWMH icon pages decode on the window worker"
    );
    click_icon(&scene, "window-icons", &first, None);
    scene.until("Window manager uses single selection", || {
        selected(&scene, "window-icons") == vec![first["id"].as_u64().unwrap().to_string()]
    });
    root_set(
        &mut wire,
        "_NET_CURRENT_DESKTOP",
        "CARDINAL",
        X11PropertyData::from_words(vec![1]).unwrap(),
    );
    scene.until("Other workspace retires window icon selection", || {
        windows().is_empty() && selected(&scene, "window-icons").is_empty()
    });
    peer_property(
        &mut wire,
        app,
        "_NET_WM_DESKTOP",
        "CARDINAL",
        vec![u32::MAX],
    );
    scene.until("Pinned minimized icon follows active workspace", || {
        windows().len() == 1
    });
    peer_property(&mut wire, app, "_NET_WM_STATE", "ATOM", vec![hidden, skip]);
    scene.until("Skip-tasklist removes window icon", || windows().is_empty());
    peer_property(&mut wire, app, "_NET_WM_STATE", "ATOM", vec![hidden]);
    scene.until("Cleared skip-tasklist restores icon", || {
        windows().len() == 1
    });
    scene.until(
        "Restored window icon receives its native allocation",
        || {
            windows().len() == 1
                && windows()[0]["bounds"][0].as_i64().unwrap_or(-1) >= 0
                && windows()[0]["bounds"][2].as_i64().unwrap_or(0) > 20
        },
    );
    // Complete the live workspace/filter replacement and native label allocation before
    // beginning a new multipress sequence; a layout change intentionally cancels it.
    std::thread::sleep(Duration::from_millis(600));
    let item = windows()[0].clone();
    let b = &item["bounds"];
    pointer(
        &scene,
        "window-icons",
        b[0].as_i64().unwrap() + 10,
        b[1].as_i64().unwrap() + 10,
    );
    good(
        scene
            .command("xdotool")
            .args(["click", "--repeat", "2", "--delay", "80", "1"])
            .output()
            .unwrap(),
    );
    let active = atom(&mut wire, "_NET_ACTIVE_WINDOW").id();
    let deadline = Instant::now() + DEADLINE;
    loop {
        assert!(
            Instant::now() < deadline,
            "Window icon restore did not reach WM: {} LOG {}",
            scene.state("window-icons").unwrap()["desktop_actions"],
            std::fs::read_to_string(scene.root.join("window-icons.log")).unwrap_or_default()
        );
        if let Some(X11ServerMessage::Event(e)) =
            wire.poll_message(Duration::from_millis(20)).unwrap()
        {
            if let X11EventKind::ClientMessage {
                window,
                message_type,
                ..
            } = e.kind
            {
                if window == app.id() && message_type == active {
                    break;
                }
            }
        }
    }
    good(
        scene
            .command("xdotool")
            .args(["click", "3"])
            .output()
            .unwrap(),
    );
    menu_ready(&scene, "window-icons");
    key(&scene, &["End", "Return"]);
    let close = atom(&mut wire, "_NET_CLOSE_WINDOW").id();
    let deadline = Instant::now() + DEADLINE;
    loop {
        assert!(
            Instant::now() < deadline,
            "Window icon close did not reach WM"
        );
        if let Some(X11ServerMessage::Event(e)) =
            wire.poll_message(Duration::from_millis(20)).unwrap()
        {
            if let X11EventKind::ClientMessage {
                window,
                message_type,
                ..
            } = e.kind
            {
                if window == app.id() && message_type == close {
                    break;
                }
            }
        }
    }
    peer_property(&mut wire, app, "_NET_WM_STATE", "ATOM", vec![]);
    scene.until("Unminimize retires icon", || windows().is_empty());
    good(xfconf_query(
        &scene,
        &["-p", "/desktop-icons/style", "-s", "0"],
    ));
    scene.until("None mode clears the manager", || {
        icon_items(&scene, "window-icons").is_empty()
    });
    good(xfconf_query(
        &scene,
        &["-p", "/desktop-icons/style", "-s", "2"],
    ));
    scene.until("Files mode resumes file discovery", || {
        scene.root.join("Desktop").is_dir() && !icon_items(&scene, "window-icons").is_empty()
    });
    good(xfconf_query(
        &scene,
        &["-p", "/desktop-icons/style", "-s", "1"],
    ));
    peer_property(&mut wire, app, "_NET_WM_STATE", "ATOM", vec![hidden]);
    scene.until("Window mode replaces file cells", || {
        windows().len() == 1 && visible_files(&scene, "window-icons").is_empty()
    });
    wire.destroy_window(app).unwrap();
    root_set(
        &mut wire,
        "_NET_CLIENT_LIST",
        "WINDOW",
        X11PropertyData::from_words(vec![]).unwrap(),
    );
    scene.until("Destroyed window loses its record and selection", || {
        windows().is_empty() && selected(&scene, "window-icons").is_empty()
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

struct NativeFileManager {
    calls: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    mode: std::sync::Arc<AtomicUsize>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl NativeFileManager {
    fn start(scene: &Scene) -> Self {
        use hexface::desktop_bus::{BusMessageKind as K, BusValue as B, DesktopBusConnection};
        let mut bus = DesktopBusConnection::connect_address(&scene.address).unwrap();
        assert_eq!(bus.request_name("org.xfce.FileManager", 4).unwrap(), 1);
        let mode = std::sync::Arc::new(AtomicUsize::new(0));
        let reply_mode = mode.clone();
        let calls = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (recorded, ending) = (calls.clone(), stop.clone());
        let rename_config = scene.root.join("rename.json");
        let trash_root = scene.root.join("fixture-trash");
        let user_trash = scene.root.join("data/Trash/files");
        let thread = std::thread::spawn(move || {
            while !ending.load(Ordering::SeqCst) {
                let Some(m) = bus.receive(Duration::from_millis(10)).unwrap() else {
                    continue;
                };
                if m.kind != K::MethodCall {
                    continue;
                }
                if m.member.as_deref() == Some("QueryTrash") {
                    assert_eq!(m.interface.as_deref(), Some("org.xfce.Trash"));
                    let full = [&user_trash, &trash_root]
                        .iter()
                        .any(|p| std::fs::read_dir(p).is_ok_and(|mut d| d.next().is_some()));
                    bus.reply(&m, vec![B::Bool(full)]).unwrap();
                    continue;
                }
                let strings = |b: &B| match b {
                    B::String(s) => s.clone(),
                    _ => panic!("FileManager string signature"),
                };
                let value = match m.member.as_deref() {
                    Some("EmptyTrash") => {
                        assert_eq!(m.body.len(), 2);
                        serde_json::json!({"method":"EmptyTrash"})
                    }
                    Some("RenameFile") => {
                        let [uri, display, time] = m.body.as_slice() else {
                            panic!("RenameFile signature")
                        };
                        serde_json::json!({"method":"RenameFile","body":[strings(uri),strings(display),strings(time)]})
                    }
                    Some("BulkRename") => {
                        let [
                            cwd,
                            B::Array {
                                element_signature,
                                values,
                            },
                            B::Bool(standalone),
                            display,
                            time,
                        ] = m.body.as_slice()
                        else {
                            panic!("BulkRename signature")
                        };
                        assert_eq!(element_signature, "s");
                        serde_json::json!({"method":"BulkRename","body":[strings(cwd),values.iter().map(strings).collect::<Vec<_>>(),standalone,strings(display),strings(time)]})
                    }
                    Some("LaunchFiles") => {
                        let [
                            cwd,
                            B::Array {
                                element_signature,
                                values,
                            },
                            display,
                            time,
                        ] = m.body.as_slice()
                        else {
                            panic!("LaunchFiles signature")
                        };
                        assert_eq!(element_signature, "s");
                        serde_json::json!({"method":"LaunchFiles","cwd":strings(cwd),"uris":values.iter().map(strings).collect::<Vec<_>>(),"display":strings(display),"time":strings(time)})
                    }
                    Some(
                        method @ ("DisplayFileProperties"
                        | "DisplayFolderAndSelect"
                        | "DisplayApplicationChooserDialog"),
                    ) => {
                        let body = m
                            .body
                            .iter()
                            .map(|v| match v {
                                B::String(s) => serde_json::json!(s),
                                B::Bool(b) => serde_json::json!(b),
                                _ => panic!("File-manager UI argument type"),
                            })
                            .collect::<Vec<_>>();
                        serde_json::json!({"method":method,"body":body})
                    }
                    Some("DisplayFolder") => {
                        let [uri, display, time] = m.body.as_slice() else {
                            panic!("DisplayFolder signature")
                        };
                        serde_json::json!({"method":"DisplayFolder","uris":[strings(uri)],"display":strings(display),"time":strings(time)})
                    }
                    Some(
                        method @ ("CopyTo" | "MoveInto" | "LinkInto" | "Execute" | "MoveToTrash"
                        | "UnlinkFiles"),
                    ) => {
                        let stringify = |v: &B| match v {
                            B::String(s) => serde_json::json!(s),
                            B::Array {
                                element_signature,
                                values,
                            } => {
                                assert_eq!(element_signature, "s");
                                serde_json::json!(values.iter().map(strings).collect::<Vec<_>>())
                            }
                            _ => panic!("Drop wire type"),
                        };
                        let expected = match method {
                            "MoveToTrash" => 3,
                            "UnlinkFiles" => 4,
                            _ => 5,
                        };
                        assert_eq!(m.body.len(), expected);
                        let body = m.body.iter().map(stringify).collect::<Vec<_>>();
                        serde_json::json!({"method":method,"body":body})
                    }
                    _ => panic!("Unexpected FileManager method: {:?}", m.member),
                };
                assert_eq!(m.path.as_deref(), Some("/org/xfce/FileManager"));
                assert!(matches!(
                    m.interface.as_deref(),
                    Some("org.xfce.FileManager" | "org.xfce.Trash" | "org.xfce.Thunar")
                ));
                recorded.lock().unwrap().push(value);
                match reply_mode.load(Ordering::SeqCst) {
                    1 => {
                        bus.reply_error(
                            &m,
                            "org.freedesktop.DBus.Error.AccessDenied",
                            vec![B::String("Denied fixture".into())],
                        )
                        .unwrap();
                    }
                    2 => {
                        bus.reply(&m, vec![B::String("malformed fixture".into())])
                            .unwrap();
                    }
                    3 => (),
                    7 if matches!(
                        m.member.as_deref(),
                        Some("CopyTo" | "MoveInto" | "LinkInto")
                    ) =>
                    {
                        let B::Array {
                            values: sources, ..
                        } = &m.body[1]
                        else {
                            unreachable!()
                        };
                        let from = sources
                            .iter()
                            .map(|v| hexface::uri_launcher::file_uri_path(&strings(v)).unwrap())
                            .collect::<Vec<_>>();
                        let to = if m.member.as_deref() == Some("CopyTo") {
                            let B::Array { values, .. } = &m.body[2] else {
                                unreachable!()
                            };
                            values
                                .iter()
                                .map(|v| hexface::uri_launcher::file_uri_path(&strings(v)).unwrap())
                                .collect::<Vec<_>>()
                        } else {
                            let dir =
                                hexface::uri_launcher::file_uri_path(&strings(&m.body[2])).unwrap();
                            from.iter()
                                .map(|p| dir.join(p.file_name().unwrap()))
                                .collect::<Vec<_>>()
                        };
                        let result = (|| -> std::io::Result<()> {
                            for (a, b) in from.iter().zip(&to) {
                                if std::fs::symlink_metadata(b).is_ok() {
                                    return Err(std::io::Error::other("fixture conflict"));
                                }
                                match m.member.as_deref().unwrap() {
                                    "CopyTo" => {
                                        std::fs::copy(a, b)?;
                                    }
                                    "MoveInto" => std::fs::rename(a, b)?,
                                    _ => std::os::unix::fs::symlink(a, b)?,
                                }
                            }
                            Ok(())
                        })();
                        if result.is_ok() {
                            bus.reply(&m, vec![]).unwrap();
                        } else {
                            bus.reply_error(&m, "org.xfce.FileManager.Error.Failed", vec![])
                                .unwrap();
                        }
                    }
                    11 if m.member.as_deref() == Some("EmptyTrash") => {
                        for e in std::fs::read_dir(&user_trash).unwrap() {
                            let e = e.unwrap();
                            std::fs::remove_file(e.path()).unwrap();
                        }
                        bus.reply(&m, vec![]).unwrap();
                    }
                    8 if m.member.as_deref() == Some("UnlinkFiles") => {
                        let B::Array { values, .. } = &m.body[1] else {
                            unreachable!()
                        };
                        for v in values {
                            std::fs::remove_file(
                                hexface::uri_launcher::file_uri_path(&strings(v)).unwrap(),
                            )
                            .unwrap();
                        }
                        bus.reply(&m, vec![]).unwrap();
                    }
                    9 if m.member.as_deref() == Some("MoveToTrash") => {
                        std::fs::create_dir_all(&trash_root).unwrap();
                        let B::Array { values, .. } = &m.body[0] else {
                            unreachable!()
                        };
                        for v in values {
                            let p = hexface::uri_launcher::file_uri_path(&strings(v)).unwrap();
                            std::fs::rename(&p, trash_root.join(p.file_name().unwrap())).unwrap();
                        }
                        bus.reply(&m, vec![]).unwrap();
                    }
                    6 if matches!(m.member.as_deref(), Some("RenameFile" | "BulkRename")) => {
                        let mapping: Value =
                            serde_json::from_slice(&std::fs::read(&rename_config).unwrap())
                                .unwrap();
                        let old = if m.member.as_deref() == Some("RenameFile") {
                            vec![
                                hexface::uri_launcher::file_uri_path(&strings(&m.body[0])).unwrap(),
                            ]
                        } else {
                            let cwd = std::path::PathBuf::from(strings(&m.body[0]));
                            let B::Array { values, .. } = &m.body[1] else {
                                unreachable!()
                            };
                            values.iter().map(|v| cwd.join(strings(v))).collect()
                        };
                        let pairs = old
                            .into_iter()
                            .map(|p| {
                                let name = p.file_name().unwrap().to_str().unwrap();
                                let new = p.parent().unwrap().join(mapping[name].as_str().unwrap());
                                (p, new)
                            })
                            .collect::<Vec<_>>();
                        if pairs
                            .iter()
                            .any(|(_, new)| std::fs::symlink_metadata(new).is_ok())
                        {
                            bus.reply_error(&m, "org.xfce.FileManager.Error.Exists", vec![])
                                .unwrap();
                        } else {
                            for (old, new) in pairs {
                                std::fs::rename(old, new).unwrap();
                            }
                            bus.reply(&m, vec![]).unwrap();
                        }
                    }
                    _ => {
                        bus.reply(&m, vec![]).unwrap();
                    }
                }
            }
        });
        Self {
            mode,
            calls,
            stop,
            thread: Some(thread),
        }
    }
    fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }
}
impl Drop for NativeFileManager {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}
fn input_settings(scene: &mut Scene) {
    start_xfconf(scene);
    for leaf in [
        "show-home",
        "show-documents",
        "show-settings",
        "show-filesystem",
        "show-trash",
        "show-removable",
        "show-device-fixed",
        "show-device-removable",
        "show-network-removable",
        "show-unknown-removable",
    ] {
        good(xfconf_query(
            scene,
            &[
                "-c",
                "xfce4-desktop",
                "-p",
                &format!("/desktop-icons/file-icons/{leaf}"),
                "-n",
                "-t",
                "bool",
                "-s",
                "false",
            ],
        ));
    }
}
fn input_ready(scene: &Scene, label: &str, count: usize) {
    scene.until("Input icons allocated and file backend qualified", || {
        let files = visible_files(scene, label);
        files.len() == count
            && icon_items(scene, label).len() == count
            && files.iter().all(|(_, i)| {
                i["bounds"][0].as_i64().unwrap_or(-1) >= 0
                    && i["bounds"][2].as_i64().unwrap_or(0) > 20
            })
            && scene
                .state(label)
                .is_some_and(|s| s["desktop_actions"]["activation"]["available"] == true)
    });
    std::thread::sleep(Duration::from_millis(800));
}
fn focus_desktop(scene: &Scene, label: &str) {
    let id = scene.state(label).unwrap()["surfaces"][0]["id"]
        .as_u64()
        .unwrap()
        .to_string();
    good(
        scene
            .command("xdotool")
            .args(["windowfocus", "--sync", &id])
            .output()
            .unwrap(),
    );
}
#[test]
fn native_click_activation_honors_single_double_hover_and_literal_backend_receipts() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let path = desktop.join("é space ' $(literal).txt");
    std::fs::write(&path, b"literal").unwrap();
    let backend = NativeFileManager::start(&scene);
    scene.start("clicks", true);
    input_ready(&scene, "clicks", 1);
    let file = visible_files(&scene, "clicks")[0].1.clone();
    click_icon(&scene, "clicks", &file, None);
    std::thread::sleep(Duration::from_millis(100));
    std::thread::sleep(Duration::from_millis(450));
    assert!(backend.calls().is_empty());
    good(
        scene
            .command("xdotool")
            .args(["click", "--repeat", "2", "--delay", "80", "1"])
            .output()
            .unwrap(),
    );
    scene.until("One double-click dispatch", || backend.calls().len() == 1);
    let call = &backend.calls()[0];
    assert_eq!(
        call["uris"],
        serde_json::json!([hexface::hex_desktop::policy::file_uri(&path).unwrap()])
    );
    assert_eq!(call["cwd"], desktop.to_str().unwrap());
    assert_eq!(call["display"], scene.display);
    assert!(call["time"].as_str().unwrap().starts_with("_TIME"));
    for property in [
        "/desktop-icons/single-click",
        "/desktop-icons/single-click-underline-hover",
    ] {
        good(xfconf_query(
            &scene,
            &[
                "-c",
                "xfce4-desktop",
                "-p",
                property,
                "-n",
                "-t",
                "bool",
                "-s",
                "true",
            ],
        ));
    }
    scene.until("Live single-click policy", || {
        scene
            .state("clicks")
            .is_some_and(|s| s["desktop_actions"]["icons"][0]["scroll"]["single_click"] == true)
    });
    pointer(&scene, "clicks", 750, 550);
    // Live settings may rebuild the label/grid after font metrics resolve.
    // Probe the current cell, rather than retaining its pre-change allocation.
    let mut moved = 0;
    scene.until("Native label hover underline", || {
        moved += 1;
        let file = visible_files(&scene, "clicks")[0].1.clone();
        let b = &file["bounds"];
        let x = b[0].as_i64().unwrap() + b[2].as_i64().unwrap() / 2 + (moved % 2);
        let y = b[1].as_i64().unwrap() + b[3].as_i64().unwrap() / 2;
        good(
            scene
                .command("xdotool")
                .args([
                    "mousemove",
                    "--window",
                    &scene.state("clicks").unwrap()["surfaces"][0]["id"]
                        .as_u64()
                        .unwrap()
                        .to_string(),
                    &x.to_string(),
                    &y.to_string(),
                ])
                .output()
                .unwrap(),
        );
        scene
            .state("clicks")
            .is_some_and(|s| s["desktop_actions"]["icons"][0]["scroll"]["underlined"] == true)
    });
    std::thread::sleep(Duration::from_millis(450));
    click_icon(&scene, "clicks", &file, None);
    scene.until("One single-click dispatch", || backend.calls().len() == 2);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(backend.calls().len(), 2);
    pointer(&scene, "clicks", 750, 550);
    scene.until("Hover clears on departure", || {
        scene
            .state("clicks")
            .is_some_and(|s| s["desktop_actions"]["icons"][0]["scroll"]["underlined"] == false)
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_keyboard_search_accel_overrides_and_multi_open_follow_selected_ids() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    for name in ["Alpha.txt", "Zulu.txt"] {
        std::fs::write(desktop.join(name), b"x").unwrap();
    }
    std::fs::write(desktop.join(".hidden"), b"hidden").unwrap();
    let backend = NativeFileManager::start(&scene);
    scene.start("keys", true);
    input_ready(&scene, "keys", 2);
    focus_desktop(&scene, "keys");
    key(&scene, &["Home"]);
    scene.until("Keyboard cursor selects an icon", || {
        selected(&scene, "keys").len() == 1
    });
    key(&scene, &["ctrl+a"]);
    scene.until("Keyboard selects all admitted icons", || {
        selected(&scene, "keys").len() >= 2
    });
    key(&scene, &["Escape"]);
    scene.until("Escape clears selection", || {
        selected(&scene, "keys").is_empty()
    });
    key(&scene, &["z"]);
    let z = visible_files(&scene, "keys")
        .into_iter()
        .find(|(_, i)| i["name"] == "Zulu.txt")
        .unwrap()
        .1;
    scene.until("Committed IM text selects its prefix", || {
        selected(&scene, "keys") == vec![z["id"].as_u64().unwrap().to_string()]
    });
    scene.until("Typeahead expires after inactivity", || {
        scene
            .state("keys")
            .is_some_and(|s| s["desktop_actions"]["icons"][0]["scroll"]["search"]["query"] == "")
    });
    let dir = scene.root.join("config/xfce4/desktop");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("accels.scm"),
        "(gtk_accel_path \"<Actions>/XfdesktopIconView/activate-3\" \"F8\")\n",
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(1200));
    // Direct XTEST keycode avoids xdotool adding Alt for repeated Xvfb F-key levels.
    key(&scene, &["74"]);
    scene.until("Live SDK accelerator override opens selected URI", || {
        backend.calls().len() == 1
    });
    assert_eq!(
        backend.calls()[0]["uris"],
        serde_json::json!([z["uri"].as_str().unwrap()])
    );
    key(&scene, &["ctrl+a", "ctrl+o"]);
    scene.until("All selected regular URIs are dispatched once", || {
        backend.calls().len() == 3
    });
    let uris = backend.calls()[1..]
        .iter()
        .flat_map(|c| {
            c["uris"]
                .as_array()
                .unwrap()
                .iter()
                .map(|u| u.as_str().unwrap().to_owned())
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(uris.len(), 2);
    key(&scene, &["alt+Home"]);
    scene.until("Home shortcut works while its icon is hidden", || {
        backend.calls().len() == 4
    });
    assert_eq!(backend.calls()[3]["method"], "DisplayFolder");
    key(&scene, &["ctrl+h"]);
    scene.until(
        "Guarded show-hidden shortcut updates the live model",
        || visible_files(&scene, "keys").len() == 3,
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_context_menus_keep_targets_cancel_stale_files_and_return_desktop_focus() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    std::fs::write(desktop.join("context.txt"), b"x").unwrap();
    let backend = NativeFileManager::start(&scene);
    scene.start("context", true);
    input_ready(&scene, "context", 1);
    let file = visible_files(&scene, "context")[0].1.clone();
    click_icon(&scene, "context", &file, None);
    focus_desktop(&scene, "context");
    key(&scene, &["shift+76"]);
    let menu = menu_ready(&scene, "context");
    assert_eq!(menu["context"], "file");
    assert_eq!(
        menu["target_ids"],
        serde_json::json!([file["id"].as_u64().unwrap()])
    );
    assert!(
        menu["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["action"] == "open" && i["enabled"] == true)
    );
    assert!(
        menu["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["action"] == "properties" && i["enabled"] == true)
    );
    key(&scene, &["Escape"]);
    scene.until("Popup dismissal returns focus", || {
        scene.state("context").is_some_and(|s| {
            s["desktop_actions"]["menu"]["open"] == false
                && s["desktop_actions"]["menu"]["focus_returned"] == true
        })
    });
    good(scene.run(&["--menu"]));
    assert_eq!(menu_ready(&scene, "context")["context"], "file");
    std::fs::remove_file(desktop.join("context.txt")).unwrap();
    scene.until("Popup target retirement closes the old menu", || {
        scene
            .state("context")
            .is_some_and(|s| s["desktop_actions"]["menu"]["open"] == false)
    });
    assert!(backend.calls().is_empty());
    pointer(&scene, "context", 750, 550);
    good(
        scene
            .command("xdotool")
            .args(["click", "3"])
            .output()
            .unwrap(),
    );
    assert_eq!(menu_ready(&scene, "context")["context"], "background");
    key(&scene, &["Escape"]);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

#[test]
fn native_file_activation_protocol_rejects_stale_owners_targets_denials_and_uncertain_retries() {
    use hexface::{
        desktop_bus::DesktopBusConnection,
        hex_desktop::{
            file_actions::{Request, Target, execute},
            icon_metadata::Stamp,
            policy::file_uri,
        },
    };
    let scene = Scene::new();
    let backend = NativeFileManager::start(&scene);
    let path = scene.root.join("literal ' $(no-execution).txt");
    std::fs::write(&path, b"x").unwrap();
    let target = Target {
        id: 1,
        uri: file_uri(&path).unwrap(),
        path: Some(path.clone()),
        stamp: Stamp::at(&path),
        target: None,
        directory: false,
    };
    let mut bus = DesktopBusConnection::connect_address(&scene.address).unwrap();
    let mut request = Request {
        serial: 1,
        epoch: 0,
        expected_owner: Some(bus.get_name_owner("org.xfce.FileManager").unwrap()),
        targets: vec![
            target.clone(),
            Target::directory(scene.root.clone()).unwrap(),
        ],
        display: scene.display.clone(),
        time: 42,
    };
    let result = execute(&mut bus, &request, || true);
    assert_eq!(result.accepted, 2);
    assert!(result.error.is_none());
    assert!(!result.uncertain);
    assert_eq!(backend.calls()[0]["time"], "_TIME42");
    assert_eq!(backend.calls()[1]["method"], "DisplayFolder");
    request.targets = vec![target.clone()];
    for (mode, uncertain) in [(1, true), (2, true), (3, true)] {
        backend.mode.store(mode, Ordering::SeqCst);
        let started = Instant::now();
        let result = execute(&mut bus, &request, || true);
        assert_eq!(result.accepted, 0);
        assert!(result.error.is_some());
        assert_eq!(result.uncertain, uncertain);
        assert!(started.elapsed() < Duration::from_secs(2));
    }
    assert_eq!(backend.calls().len(), 5);
    let result = execute(&mut bus, &request, || false);
    assert!(result.error.is_some());
    assert_eq!(backend.calls().len(), 5);
    std::fs::write(&path, b"replaced contents").unwrap();
    let result = execute(&mut bus, &request, || true);
    assert!(result.error.is_some());
    assert_eq!(backend.calls().len(), 5);
    request.targets = vec![Target::directory(scene.root.clone()).unwrap()];
    drop(backend);
    let replacement = NativeFileManager::start(&scene);
    let result = execute(&mut bus, &request, || true);
    assert!(result.error.is_some());
    assert_eq!(result.accepted, 0);
    assert!(replacement.calls().is_empty());
}

enum DropPeerCommand {
    Enter(u32, i16, i16),
    Drop(u32),
    Leave(u32),
    Stop,
}
struct DropPeer {
    tx: std::sync::mpsc::Sender<DropPeerCommand>,
    state: std::sync::Arc<std::sync::Mutex<Value>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl DropPeer {
    fn start(
        scene: &Scene,
        offers: Vec<(&str, Vec<u8>)>,
        actions: Vec<&str>,
        name: Option<&str>,
        xds_reply: u8,
        incr: bool,
    ) -> Self {
        let (mut wire, offers, actions, name) = (
            observe(scene),
            offers
                .into_iter()
                .map(|(n, b)| (n.to_owned(), b))
                .collect::<std::collections::BTreeMap<_, _>>(),
            actions.into_iter().map(str::to_owned).collect::<Vec<_>>(),
            name.map(str::to_owned),
        );
        let source = peer(&mut wire);
        let source_peer = wire.peer_window(source.id()).unwrap();
        claim(&mut wire, "XdndSelection", source);
        let list = atom(&mut wire, "XdndActionList");
        let atom_type = atom(&mut wire, "ATOM");
        let action_ids = actions
            .iter()
            .map(|s| atom(&mut wire, s).id())
            .collect::<Vec<_>>();
        wire.change_peer_property(
            source_peer,
            list,
            atom_type,
            &X11PropertyData::from_words(action_ids).unwrap(),
        )
        .unwrap();
        if let Some(name) = &name {
            let property = atom(&mut wire, "XdndDirectSave0");
            let kind = atom(&mut wire, "text/plain");
            wire.change_peer_property(
                source_peer,
                property,
                kind,
                &X11PropertyData::from_bytes(name.as_bytes().to_vec()).unwrap(),
            )
            .unwrap();
        }
        let mut target_names = offers.keys().cloned().collect::<Vec<_>>();
        if name.is_some() {
            target_names.push("XdndDirectSave0".into());
        }
        target_names.sort();
        target_names.dedup();
        let offered = target_names
            .iter()
            .map(|s| atom(&mut wire, s).id())
            .collect::<Vec<_>>();
        let state = std::sync::Arc::new(std::sync::Mutex::new(
            serde_json::json!({"statuses":[],"finished":[],"requests":[],"xds_uris":[]}),
        ));
        let record = state.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let mut pending: std::collections::BTreeMap<(u32, u32), (String, Vec<u8>, usize)> =
                Default::default();
            let send = |wire: &mut X11Connection, dest: u32, kind: &str, payload: [u32; 5]| {
                let message_type = atom(wire, kind);
                let dest = wire.peer_window(dest).unwrap();
                wire.desktop_operation(X11DesktopOperation::ClientMessage {
                    destination: dest,
                    window: dest,
                    message_type,
                    payload,
                })
                .unwrap();
            };
            loop {
                while let Ok(cmd) = rx.try_recv() {
                    match cmd {
                        DropPeerCommand::Stop => return,
                        DropPeerCommand::Enter(dest, x, y) => {
                            let mut values = [source.id(), 5 << 24, 0, 0, 0];
                            for (a, b) in values[2..].iter_mut().zip(&offered) {
                                *a = *b;
                            }
                            send(&mut wire, dest, "XdndEnter", values);
                            let suggested = atom(
                                &mut wire,
                                actions
                                    .first()
                                    .map(String::as_str)
                                    .unwrap_or("XdndActionCopy"),
                            )
                            .id();
                            send(
                                &mut wire,
                                dest,
                                "XdndPosition",
                                [
                                    source.id(),
                                    0,
                                    ((x as u16 as u32) << 16) | (y as u16 as u32),
                                    0,
                                    suggested,
                                ],
                            );
                        }
                        DropPeerCommand::Drop(dest) => {
                            send(&mut wire, dest, "XdndDrop", [source.id(), 0, 0, 0, 0])
                        }
                        DropPeerCommand::Leave(dest) => {
                            send(&mut wire, dest, "XdndLeave", [source.id(), 0, 0, 0, 0])
                        }
                    }
                }
                let Some(message) = wire.poll_message(Duration::from_millis(10)).unwrap() else {
                    continue;
                };
                let X11ServerMessage::Event(event) = message else {
                    continue;
                };
                match event.kind {
                    X11EventKind::ClientMessage {
                        message_type, data, ..
                    } => {
                        let message_type = wire.observed_atom(message_type).unwrap();
                        let kind = wire.get_atom_name(message_type).unwrap();
                        let kind = String::from_utf8_lossy(kind.as_bytes()).to_string();
                        let words = data
                            .chunks_exact(4)
                            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                            .collect::<Vec<_>>();
                        if kind == "XdndStatus" {
                            record.lock().unwrap()["statuses"]
                                .as_array_mut()
                                .unwrap()
                                .push(
                                    serde_json::json!({"accept":words[1]&1!=0,"action":words[4]}),
                                );
                        }
                        if kind == "XdndFinished" {
                            let action = if words[2] != 0 {
                                let a = wire.observed_atom(words[2]).unwrap();
                                String::from_utf8_lossy(wire.get_atom_name(a).unwrap().as_bytes())
                                    .to_string()
                            } else {
                                "none".into()
                            };
                            record.lock().unwrap()["finished"]
                                .as_array_mut()
                                .unwrap()
                                .push(serde_json::json!({"success":words[1]&1!=0,"action":action}));
                        }
                    }
                    X11EventKind::SelectionRequested(request) => {
                        let target = wire.observed_atom(request.target).unwrap();
                        let target_name =
                            String::from_utf8_lossy(wire.get_atom_name(target).unwrap().as_bytes())
                                .to_string();
                        record.lock().unwrap()["requests"]
                            .as_array_mut()
                            .unwrap()
                            .push(serde_json::json!(target_name));
                        let peer = wire.peer_window(request.requestor_window).unwrap();
                        let property = request.property.unwrap_or(request.target);
                        let property_atom = wire.observed_atom(property).unwrap();
                        let bytes = if target_name == "XdndDirectSave0" {
                            let xds = atom(&mut wire, "XdndDirectSave0");
                            let p = wire
                                .get_property(source_peer, xds, None, 0, 4096, false)
                                .unwrap();
                            let uri =
                                String::from_utf8(p.data.unwrap().encoded().to_vec()).unwrap();
                            record.lock().unwrap()["xds_uris"]
                                .as_array_mut()
                                .unwrap()
                                .push(serde_json::json!(uri));
                            if xds_reply == b'S' {
                                let tail = uri.strip_prefix("file://").unwrap();
                                let raw = tail.as_bytes();
                                let mut bytes = vec![];
                                let mut n = 0;
                                while n < raw.len() {
                                    if raw[n] == b'%' {
                                        bytes.push(
                                            u8::from_str_radix(&tail[n + 1..n + 3], 16).unwrap(),
                                        );
                                        n += 3
                                    } else {
                                        bytes.push(raw[n]);
                                        n += 1
                                    }
                                }
                                let path = PathBuf::from(String::from_utf8(bytes).unwrap());
                                let bytes = offers
                                    .get("application/octet-stream")
                                    .cloned()
                                    .unwrap_or_else(|| b"direct-save bytes".to_vec());
                                std::fs::write(path, bytes).unwrap();
                            }
                            Some(vec![xds_reply])
                        } else {
                            offers.get(&target_name).cloned()
                        };
                        if let Some(bytes) = bytes {
                            if incr && bytes.len() > 32768 {
                                wire.set_peer_event_mask(peer, X11EventMask::PROPERTY_CHANGED)
                                    .unwrap();
                                let kind = atom(&mut wire, "INCR");
                                wire.change_peer_property(
                                    peer,
                                    property_atom,
                                    kind,
                                    &X11PropertyData::from_words(vec![bytes.len() as u32]).unwrap(),
                                )
                                .unwrap();
                                pending.insert((peer.id(), property), (target_name, bytes, 0));
                            } else {
                                wire.change_peer_property(
                                    peer,
                                    property_atom,
                                    target,
                                    &X11PropertyData::from_bytes(bytes).unwrap(),
                                )
                                .unwrap();
                            }
                            wire.send_selection_notify(
                                peer,
                                X11SelectionNotifyEvent {
                                    time_ms: request.time_ms,
                                    requestor_window: request.requestor_window,
                                    selection: request.selection,
                                    target: request.target,
                                    property: Some(property),
                                },
                            )
                            .unwrap();
                        } else {
                            wire.send_selection_notify(
                                peer,
                                X11SelectionNotifyEvent {
                                    time_ms: request.time_ms,
                                    requestor_window: request.requestor_window,
                                    selection: request.selection,
                                    target: request.target,
                                    property: None,
                                },
                            )
                            .unwrap();
                        }
                    }
                    X11EventKind::PropertyChanged {
                        window,
                        atom: property,
                        state: X11PropertyState::Deleted,
                        ..
                    } => {
                        if let Some((kind, bytes, offset)) = pending.get_mut(&(window, property)) {
                            let next = (*offset + 16384).min(bytes.len());
                            let target = atom(&mut wire, kind);
                            let prop = wire.observed_atom(property).unwrap();
                            let peer = wire.peer_window(window).unwrap();
                            let data =
                                X11PropertyData::from_bytes(bytes[*offset..next].to_vec()).unwrap();
                            let _ = wire.change_peer_property(peer, prop, target, &data);
                            let finished = *offset == bytes.len();
                            *offset = next;
                            if finished {
                                pending.remove(&(window, property));
                            }
                        }
                    }
                    _ => (),
                }
            }
        });
        Self {
            tx,
            state,
            thread: Some(thread),
        }
    }
    fn enter(&self, scene: &Scene, label: &str, x: i16, y: i16) -> u32 {
        let target = scene.state(label).unwrap()["surfaces"][0]["id"]
            .as_u64()
            .unwrap() as u32;
        self.tx.send(DropPeerCommand::Enter(target, x, y)).unwrap();
        target
    }
    fn accepted(&self) -> bool {
        self.state.lock().unwrap()["statuses"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["accept"] == true)
    }
    fn finish(&self) -> Option<Value> {
        self.state.lock().unwrap()["finished"]
            .as_array()
            .unwrap()
            .last()
            .cloned()
    }
}
impl Drop for DropPeer {
    fn drop(&mut self) {
        let _ = self.tx.send(DropPeerCommand::Stop);
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}
#[test]
fn native_icon_group_drag_commits_positions_once_cancels_escape_and_survives_restart() {
    let mut scene = Scene::new();
    manual_placement(&scene);
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    for name in ["a", "b"] {
        std::fs::write(desktop.join(name), b"x").unwrap();
    }
    let _service = NativeFileManager::start(&scene);
    scene.start("drag-icons", true);
    input_ready(&scene, "drag-icons", 2);
    let items = visible_files(&scene, "drag-icons");
    let a = items
        .iter()
        .find(|(_, i)| i["name"] == "a")
        .unwrap()
        .1
        .clone();
    let b = items
        .iter()
        .find(|(_, i)| i["name"] == "b")
        .unwrap()
        .1
        .clone();
    click_icon(&scene, "drag-icons", &a, None);
    click_icon(&scene, "drag-icons", &b, Some("ctrl"));
    let grid = scene.state("drag-icons").unwrap()["desktop_actions"]["icons"][0]["grid"].clone();
    let width = grid["slot"][0].as_i64().unwrap();
    let a_bounds = a["bounds"].clone();
    let startx = a_bounds[0].as_i64().unwrap() + 20;
    let starty = a_bounds[1].as_i64().unwrap() + 20;
    pointer(&scene, "drag-icons", startx, starty);
    good(
        scene
            .command("xdotool")
            .args(["mousedown", "1"])
            .output()
            .unwrap(),
    );
    pointer(&scene, "drag-icons", startx + width * 2, starty + 10);
    std::thread::sleep(Duration::from_millis(150));
    pointer(&scene, "drag-icons", startx + width * 2, starty + 10);
    std::thread::sleep(Duration::from_millis(150));
    good(
        scene
            .command("xdotool")
            .args(["mouseup", "1"])
            .output()
            .unwrap(),
    );
    scene.until("Group drag persists a new pair of cells", || {
        scene.state("drag-icons").is_some_and(|s| {
            s["desktop_actions"]["drag_drop"]["outcomes"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v["success"] == true))
        })
    });
    let after = visible_files(&scene, "drag-icons");
    assert!(
        after
            .iter()
            .all(|(_, i)| i["cell"][1].as_u64().unwrap() >= 1)
    );
    let positions = scene.root.join("config/xfce4/desktop/icons.screen0.yaml");
    scene.until("Drag positions reach the source YAML store", || {
        std::fs::read_to_string(&positions).is_ok_and(|s| s.contains("col: 2"))
    });
    let saved = std::fs::read(&positions).unwrap();
    let first = after[0].1.clone();
    click_icon(&scene, "drag-icons", &first, None);
    let bounds = &first["bounds"];
    pointer(
        &scene,
        "drag-icons",
        bounds[0].as_i64().unwrap() + 20,
        bounds[1].as_i64().unwrap() + 20,
    );
    good(
        scene
            .command("xdotool")
            .args(["mousedown", "1"])
            .output()
            .unwrap(),
    );
    pointer(&scene, "drag-icons", 700, 400);
    key(&scene, &["Escape"]);
    good(
        scene
            .command("xdotool")
            .args(["mouseup", "1"])
            .output()
            .unwrap(),
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(std::fs::read(&positions).unwrap(), saved);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
    scene.start("drag-restart", true);
    input_ready(&scene, "drag-restart", 2);
    assert!(
        visible_files(&scene, "drag-restart")
            .iter()
            .all(|(_, i)| i["cell"][1].as_u64().unwrap() >= 1)
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(2).success());
}
#[test]
fn native_uri_drop_negotiates_typed_move_and_ask_copy_without_source_delete() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let src = scene.root.join("outside");
    std::fs::write(&src, b"x").unwrap();
    let service = NativeFileManager::start(&scene);
    scene.start("uri-drop", true);
    input_ready(&scene, "uri-drop", 0);
    for ask in [false, true] {
        let peer = DropPeer::start(
            &scene,
            vec![(
                "text/uri-list",
                format!(
                    "{}\r\n",
                    hexface::hex_desktop::policy::file_uri(&src).unwrap()
                )
                .into_bytes(),
            )],
            if ask {
                vec![
                    "XdndActionAsk",
                    "XdndActionCopy",
                    "XdndActionMove",
                    "XdndActionLink",
                ]
            } else {
                vec!["XdndActionCopy", "XdndActionMove"]
            },
            None,
            b'E',
            false,
        );
        let dest = peer.enter(&scene, "uri-drop", 400, 300);
        scene.until("Independent URI source receives an admitted action", || {
            peer.accepted()
        });
        peer.tx.send(DropPeerCommand::Drop(dest)).unwrap();
        if ask {
            scene.until("Drop asks which supported action to perform", || {
                scene
                    .state("uri-drop")
                    .is_some_and(|s| s["desktop_actions"]["drag_drop"]["chooser"]["ready"] == true)
            });
            key(&scene, &["Home", "Return"]);
        }
        scene.until("One XDND completion reaches the independent source", || {
            peer.finish().is_some()
        });
        let finish = peer.finish().unwrap();
        assert_eq!(
            finish["success"],
            true,
            "ask={ask} state={} backend={:?}",
            scene.state("uri-drop").unwrap()["desktop_actions"],
            service.calls()
        );
        assert_eq!(
            finish["action"],
            if ask {
                "XdndActionCopy"
            } else {
                "XdndActionMove"
            }
        );
        assert!(
            !peer.state.lock().unwrap()["requests"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "DELETE")
        );
    }
    scene.until("Backend sees exactly one chosen transfer per drop", || {
        service.calls().len() == 2
    });
    assert_eq!(service.calls()[0]["method"], "MoveInto");
    assert_eq!(service.calls()[1]["method"], "CopyTo");
    assert!(src.exists());
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_direct_save_and_incr_fallback_publish_complete_create_only_files() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let _service = NativeFileManager::start(&scene);
    scene.start("stream-drop", true);
    input_ready(&scene, "stream-drop", 0);
    for (reply, name, expected) in [
        (b'S', Some("direct.bin"), "direct.bin"),
        (b'F', Some("stream.bin"), "stream.bin"),
        (b'E', None, "Dropped data"),
    ] {
        let bytes = vec![0xa5; 150_000];
        let peer = DropPeer::start(
            &scene,
            vec![("application/octet-stream", bytes.clone())],
            vec!["XdndActionCopy"],
            name,
            reply,
            true,
        );
        let dest = peer.enter(&scene, "stream-drop", 500, 300);
        scene.until("Direct-save source receives admission", || peer.accepted());
        peer.tx.send(DropPeerCommand::Drop(dest)).unwrap();
        scene.until(
            "Independent source receives a truthful save completion",
            || peer.finish().is_some(),
        );
        assert_eq!(peer.finish().unwrap()["success"], true);
        assert_eq!(std::fs::read(desktop.join(expected)).unwrap(), bytes);
        if name.is_some() {
            let uri = peer.state.lock().unwrap()["xds_uris"][0]
                .as_str()
                .unwrap()
                .to_owned();
            assert!(uri.contains(".hex-desktop-drop-"));
        }
    }
    assert!(std::fs::read_dir(&desktop).unwrap().all(|p| {
        !p.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".hex-desktop-drop-")
    }));
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

#[test]
fn native_drop_leave_cancel_errors_malformed_names_and_oversized_streams_do_not_mutate_files() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let outside = scene.root.join("outside");
    std::fs::write(&outside, b"keep").unwrap();
    let service = NativeFileManager::start(&scene);
    scene.start("drop-errors", true);
    input_ready(&scene, "drop-errors", 0);
    let uri = format!(
        "{}\r\n",
        hexface::hex_desktop::policy::file_uri(&outside).unwrap()
    )
    .into_bytes();
    {
        let peer = DropPeer::start(
            &scene,
            vec![("text/uri-list", uri.clone())],
            vec!["XdndActionCopy", "XdndActionMove"],
            None,
            b'E',
            false,
        );
        let dest = peer.enter(&scene, "drop-errors", 400, 300);
        scene.until("Leaving source was first admitted", || peer.accepted());
        peer.tx.send(DropPeerCommand::Leave(dest)).unwrap();
        scene.until("Leave retires cached URI qualification", || {
            scene
                .state("drop-errors")
                .is_some_and(|s| s["desktop_actions"]["drag_drop"]["incoming"].is_null())
        });
        assert!(peer.finish().is_none());
    }
    {
        let peer = DropPeer::start(
            &scene,
            vec![("text/uri-list", uri.clone())],
            vec!["XdndActionAsk", "XdndActionCopy", "XdndActionMove"],
            None,
            b'E',
            false,
        );
        let dest = peer.enter(&scene, "drop-errors", 400, 300);
        scene.until("Ask source admitted", || peer.accepted());
        peer.tx.send(DropPeerCommand::Drop(dest)).unwrap();
        scene.until("Ask chooser grabs are ready", || {
            scene
                .state("drop-errors")
                .is_some_and(|s| s["desktop_actions"]["drag_drop"]["chooser"]["ready"] == true)
        });
        key(&scene, &["Escape"]);
        scene.until("Escape returns a negative completion", || {
            peer.finish().is_some()
        });
        assert_eq!(peer.finish().unwrap()["success"], false);
    }
    for (offers, name, reply, incr) in [
        (
            vec![("text/uri-list", b"file:///bad%00name".to_vec())],
            None,
            b'E',
            false,
        ),
        (
            vec![("application/octet-stream", b"no save".to_vec())],
            Some("../escape"),
            b'S',
            false,
        ),
        (
            vec![("application/octet-stream", b"no save".to_vec())],
            Some("error.bin"),
            b'E',
            false,
        ),
        (
            vec![("application/octet-stream", vec![0; 1024 * 1024 + 1])],
            None,
            b'E',
            true,
        ),
    ] {
        let peer = DropPeer::start(&scene, offers, vec!["XdndActionCopy"], name, reply, incr);
        let dest = peer.enter(&scene, "drop-errors", 400, 300);
        peer.tx.send(DropPeerCommand::Drop(dest)).unwrap();
        scene.until("Invalid drop receives one negative completion", || {
            peer.finish().is_some()
        });
        assert_eq!(peer.finish().unwrap()["success"], false);
        assert_eq!(
            peer.state.lock().unwrap()["finished"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    assert!(service.calls().is_empty());
    assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
    assert_eq!(std::fs::read_dir(&desktop).unwrap().count(), 0);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_link_executable_and_trash_drops_use_distinct_qualified_backend_methods() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    std::fs::write(
        desktop.join("receiver.desktop"),
        b"[Desktop Entry]\nType=Application\nName=Receiver\nExec=/usr/bin/true\n",
    )
    .unwrap();
    let outside = scene.root.join("outside");
    std::fs::write(&outside, b"keep").unwrap();
    let service = NativeFileManager::start(&scene);
    scene.start("drop-targets", true);
    input_ready(&scene, "drop-targets", 1);
    for (action, point, method) in [
        ("XdndActionLink", [400, 300], "LinkInto"),
        (
            "XdndActionPrivate",
            {
                let item = visible_files(&scene, "drop-targets")[0].1.clone();
                [
                    item["bounds"][0].as_i64().unwrap() as i16 + 20,
                    item["bounds"][1].as_i64().unwrap() as i16 + 20,
                ]
            },
            "Execute",
        ),
    ] {
        let peer = DropPeer::start(
            &scene,
            vec![(
                "text/uri-list",
                format!(
                    "{}\r\n",
                    hexface::hex_desktop::policy::file_uri(&outside).unwrap()
                )
                .into_bytes(),
            )],
            vec![action],
            None,
            b'E',
            false,
        );
        let dest = peer.enter(&scene, "drop-targets", point[0], point[1]);
        scene.until("Typed drop target is admitted", || peer.accepted());
        peer.tx.send(DropPeerCommand::Drop(dest)).unwrap();
        scene.until("Typed drop completes", || peer.finish().is_some());
        assert_eq!(
            peer.finish().unwrap()["success"],
            true,
            "{}",
            scene.state("drop-targets").unwrap()["desktop_actions"]["drag_drop"]
        );
        assert_eq!(peer.finish().unwrap()["action"], action);
        assert_eq!(service.calls().last().unwrap()["method"], method);
    }
    good(xfconf_query(
        &scene,
        &["-p", "/desktop-icons/file-icons/show-trash", "-s", "true"],
    ));
    scene.until("Trash target appears", || {
        icon_items(&scene, "drop-targets")
            .iter()
            .any(|i| i["uri"] == "trash:///" && i["bounds"][2].as_i64().unwrap_or(0) > 20)
    });
    let trash = icon_items(&scene, "drop-targets")
        .into_iter()
        .find(|i| i["uri"] == "trash:///")
        .unwrap();
    let peer = DropPeer::start(
        &scene,
        vec![(
            "text/uri-list",
            format!(
                "{}\r\n",
                hexface::hex_desktop::policy::file_uri(&outside).unwrap()
            )
            .into_bytes(),
        )],
        vec!["XdndActionMove"],
        None,
        b'E',
        false,
    );
    let dest = peer.enter(
        &scene,
        "drop-targets",
        trash["bounds"][0].as_i64().unwrap() as i16 + 20,
        trash["bounds"][1].as_i64().unwrap() as i16 + 20,
    );
    scene.until("Trash move is admitted", || peer.accepted());
    peer.tx.send(DropPeerCommand::Drop(dest)).unwrap();
    scene.until("Trash request completes", || peer.finish().is_some());
    assert_eq!(peer.finish().unwrap()["success"], true);
    assert_eq!(service.calls().last().unwrap()["method"], "MoveToTrash");
    assert!(outside.exists());
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

#[test]
fn native_icon_drag_between_outputs_preserves_ownership_and_restart_positions() {
    let mut scene = Scene::new();
    manual_placement(&scene);
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &scene.root.join("drag-xorg"),
    );
    scene.display = server.name();
    server.tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY0",
            "--mode",
            "640x480",
            "--pos",
            "0x0",
            "--primary",
            "--output",
            "DUMMY1",
            "--mode",
            "640x480",
            "--pos",
            "640x0",
            "--fb",
            "1280x480",
        ],
    );
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    std::fs::write(desktop.join("moving"), b"untouched").unwrap();
    let _service = NativeFileManager::start(&scene);
    scene.start("cross-drag", true);
    input_ready(&scene, "cross-drag", 1);
    let mut native = observe(&scene);
    let output = native
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs
        .into_iter()
        .find(|o| o.name == "DUMMY1")
        .unwrap();
    native
        .set_output_scale(output.id, hexface::ScaleFactor::new(5, 4).unwrap())
        .unwrap();
    native.synchronize().unwrap();
    scene.until("Receiving desktop adopts fractional scale", || {
        scene.state("cross-drag").is_some_and(|s| {
            s["surfaces"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["scale"]["numerator"] == 5 && v["scale"]["denominator"] == 4)
        })
    });
    let original = visible_files(&scene, "cross-drag");
    assert_eq!(original[0].0, "DUMMY0");
    let bounds = &original[0].1["bounds"];
    let x = bounds[0].as_i64().unwrap() + 20;
    let y = bounds[1].as_i64().unwrap() + 20;
    let motion = |x: i64, y: i64| {
        good(
            scene
                .command("xdotool")
                .args(["mousemove", &x.to_string(), &y.to_string()])
                .output()
                .unwrap(),
        );
    };
    motion(x, y);
    good(
        scene
            .command("xdotool")
            .args(["mousedown", "1"])
            .output()
            .unwrap(),
    );
    motion(x + 40, y + 10);
    std::thread::sleep(Duration::from_millis(180));
    scene.until("Native source drag is active", || {
        scene
            .state("cross-drag")
            .is_some_and(|s| !s["desktop_actions"]["drag_drop"]["source"].is_null())
    });
    motion(900, 180);
    let target = output_window(&scene, "cross-drag", "DUMMY1").unwrap();
    let mut step = 0;
    scene.until(
        "Receiving output and source acknowledge current move action",
        || {
            step += 1;
            motion(900 + step % 2, 180);
            scene.state("cross-drag").is_some_and(|s| {
                let d = &s["desktop_actions"]["drag_drop"];
                d["incoming"]["output"] == "DUMMY1"
                    && d["source"]["destination"] == target
                    && d["source"]["action"] == "move"
            })
        },
    );
    // Selected action is retained while the SDK exchanges status for a newer
    // motion. Stop moving before releasing; this fixture tests a settled drop.
    std::thread::sleep(Duration::from_millis(250));
    good(
        scene
            .command("xdotool")
            .args(["mouseup", "1"])
            .output()
            .unwrap(),
    );
    scene.until("Cross-output placement is saved and acknowledged", || {
        let items = visible_files(&scene, "cross-drag");
        items.len() == 1
            && items[0].0 == "DUMMY1"
            && scene.state("cross-drag").is_some_and(|s| {
                s["desktop_actions"]["drag_drop"]["outcomes"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| v["success"] == true))
            })
    });
    let cell = visible_files(&scene, "cross-drag")[0].1["cell"].clone();
    assert_eq!(std::fs::read(desktop.join("moving")).unwrap(), b"untouched");
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
    scene.start("cross-restart", true);
    input_ready(&scene, "cross-restart", 1);
    let items = visible_files(&scene, "cross-restart");
    assert_eq!(items[0].0, "DUMMY1");
    assert_eq!(items[0].1["cell"], cell);
    // Removing the receiving output during Ask retires the receipt and its popup.
    let outside = scene.root.join("external-drop");
    std::fs::write(&outside, b"preserved").unwrap();
    let peer = DropPeer::start(
        &scene,
        vec![(
            "text/uri-list",
            format!(
                "{}\r\n",
                hexface::hex_desktop::policy::file_uri(&outside).unwrap()
            )
            .into_bytes(),
        )],
        vec!["XdndActionAsk", "XdndActionCopy", "XdndActionMove"],
        None,
        b'E',
        false,
    );
    let target = output_window(&scene, "cross-restart", "DUMMY1").unwrap() as u32;
    peer.tx
        .send(DropPeerCommand::Enter(target, 1100, 300))
        .unwrap();
    scene.until("Secondary output admits Ask", || peer.accepted());
    peer.tx.send(DropPeerCommand::Drop(target)).unwrap();
    scene.until("Secondary Ask popup is ready", || {
        scene
            .state("cross-restart")
            .is_some_and(|s| s["desktop_actions"]["drag_drop"]["chooser"]["ready"] == true)
    });
    server.tool_ok("xrandr", &["--output", "DUMMY1", "--off"]);
    scene.until("Removed output refuses the pending drop", || {
        peer.finish().is_some()
    });
    assert_eq!(peer.finish().unwrap()["success"], false);
    assert_eq!(std::fs::read(&outside).unwrap(), b"preserved");
    scene.until("Existing icon survives output removal exactly once", || {
        visible_files(&scene, "cross-restart").len() == 1
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(2).success());
}

#[test]
fn native_ask_drop_revalidates_source_owner_and_replaced_destination() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let folder = desktop.join("folder");
    std::fs::create_dir(&folder).unwrap();
    let outside = scene.root.join("outside");
    std::fs::write(&outside, b"unchanged").unwrap();
    let service = NativeFileManager::start(&scene);
    scene.start("ask-revalidate", true);
    input_ready(&scene, "ask-revalidate", 1);
    let offers = || {
        vec![(
            "text/uri-list",
            format!(
                "{}\r\n",
                hexface::hex_desktop::policy::file_uri(&outside).unwrap()
            )
            .into_bytes(),
        )]
    };
    for replace_owner in [true, false] {
        let peer = DropPeer::start(
            &scene,
            offers(),
            vec!["XdndActionAsk", "XdndActionCopy", "XdndActionMove"],
            None,
            b'E',
            false,
        );
        let point = if replace_owner {
            [400, 300]
        } else {
            let item = visible_files(&scene, "ask-revalidate")[0].1.clone();
            [
                item["bounds"][0].as_i64().unwrap() as i16 + 20,
                item["bounds"][1].as_i64().unwrap() as i16 + 20,
            ]
        };
        let dest = peer.enter(&scene, "ask-revalidate", point[0], point[1]);
        scene.until("Ask action admitted", || peer.accepted());
        peer.tx.send(DropPeerCommand::Drop(dest)).unwrap();
        scene.until("Ask chooser ready", || {
            scene
                .state("ask-revalidate")
                .is_some_and(|s| s["desktop_actions"]["drag_drop"]["chooser"]["ready"] == true)
        });
        let successor = if replace_owner {
            Some(DropPeer::start(
                &scene,
                offers(),
                vec!["XdndActionCopy"],
                None,
                b'E',
                false,
            ))
        } else {
            std::fs::rename(&folder, desktop.join("retired-folder")).unwrap();
            std::fs::create_dir(&folder).unwrap();
            None
        };
        key(&scene, &["Home", "Return"]);
        scene.until("Stale Ask receipt receives a negative completion", || {
            peer.finish().is_some()
        });
        assert_eq!(peer.finish().unwrap()["success"], false);
        drop(successor);
    }
    assert!(service.calls().is_empty());
    assert_eq!(std::fs::read(&outside).unwrap(), b"unchanged");
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

fn install_editor(scene: &Scene, config: Value) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(
        scene.root.join("editor.py"),
        include_str!("fixtures/hex-desktop-editor.py"),
    )
    .unwrap();
    std::fs::set_permissions(
        scene.root.join("editor.py"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    std::fs::write(
        scene.root.join("config.json"),
        serde_json::to_vec(&config).unwrap(),
    )
    .unwrap();
    std::fs::create_dir_all(scene.root.join("data/mime")).unwrap();
    std::fs::write(
        scene.root.join("data/mime/globs2"),
        "100:application/x-desktop:*.desktop\n",
    )
    .unwrap();
}
fn choose_caption(scene: &Scene, label: &str, caption: &str) {
    let menu = menu_ready(scene, label);
    let index = menu["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["enabled"] != false)
        .position(|i| i["caption"] == caption)
        .unwrap_or_else(|| panic!("Missing {caption}: {menu}"));
    key(scene, &["Home"]);
    for _ in 0..index {
        key(scene, &["Down"]);
    }
    key(scene, &["Return"]);
}
#[test]
fn native_browser_url_drop_creates_literal_link_at_saved_cell_then_activates_separately() {
    let mut scene = Scene::new();
    manual_placement(&scene);
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let title = "é ' $(literal)";
    let url = "https://example.com/a%20b?q=$(literal)#é";
    let document = format!("[Desktop Entry]\nType=Link\nName={title}\nURL={url}\n");
    install_editor(
        &scene,
        serde_json::json!({"filename":"literal link.desktop","document":document}),
    );
    let backend = NativeFileManager::start(&scene);
    scene.start("url-launcher", true);
    input_ready(&scene, "url-launcher", 0);
    let peer = DropPeer::start(
        &scene,
        vec![
            ("_NETSCAPE_URL", format!("{url}\n{title}").into_bytes()),
            ("text/uri-list", format!("{url}\r\n").into_bytes()),
        ],
        vec!["XdndActionCopy"],
        None,
        b'E',
        false,
    );
    let dest = peer.enter(&scene, "url-launcher", 400, 300);
    scene.until("URL receives Copy admission", || peer.accepted());
    peer.tx.send(DropPeerCommand::Drop(dest)).unwrap();
    scene.until("Source observes editor-start admission", || {
        peer.finish().is_some()
    });
    assert_eq!(peer.finish().unwrap()["success"], true);
    scene.until("Editor receipt publishes the saved link", || {
        scene.state("url-launcher").is_some_and(|s| {
            s["desktop_actions"]["launcher_editor"]["outcomes"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v["saved"] == true))
        })
    });
    assert_eq!(
        std::fs::read_to_string(desktop.join("literal link.desktop")).unwrap(),
        document
    );
    let calls = std::fs::read_to_string(scene.root.join("calls.jsonl")).unwrap();
    assert!(calls.contains("--url"));
    assert!(calls.contains("$(literal)"));
    assert!(backend.calls().is_empty());
    scene.until("New launcher adopts requested source cell", || {
        visible_files(&scene, "url-launcher").iter().any(|(_, i)| {
            i["name"] == "literal link.desktop" && i["cell"] == serde_json::json!([3, 5])
        })
    });
    input_ready(&scene, "url-launcher", 1);
    let item = visible_files(&scene, "url-launcher")[0].1.clone();
    click_icon(&scene, "url-launcher", &item, None);
    key(&scene, &["Return"]);
    scene.until("Explicit later activation reaches the backend", || {
        !backend.calls().is_empty()
    });
    assert_eq!(backend.calls()[0]["method"], "Execute");
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_launcher_create_edit_cancel_and_stale_entry_menus_have_real_effects() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let original = "[Desktop Entry]\nType=Application\nName=Original\nName[pt]=Original PT\nExec=/bin/true\nX-Custom=keep\n# preserved\n";
    install_editor(&scene, serde_json::json!({"document":original}));
    let backend = NativeFileManager::start(&scene);
    scene.start("launcher-menu", true);
    input_ready(&scene, "launcher-menu", 0);
    good(scene.run(&["--menu"]));
    choose_caption(&scene, "launcher-menu", "Create Launcher");
    scene.until("Create Launcher writes a new entry", || {
        desktop.join("saved.desktop").exists()
    });
    scene.until("Creation releases its editor receipt", || {
        scene
            .state("launcher-menu")
            .is_some_and(|s| s["desktop_actions"]["launcher_editor"]["busy"] == false)
    });
    scene.until("Created icon is displayed", || {
        visible_files(&scene, "launcher-menu").len() == 1
    });
    let changed = original.replace("Name=Original\n", "Name=Changed\n");
    install_editor(&scene, serde_json::json!({"document":changed}));
    let open_edit = |scene: &Scene| {
        input_ready(scene, "launcher-menu", 1);
        good(
            scene
                .command("xdotool")
                .args(["mousemove", "700", "500"])
                .output()
                .unwrap(),
        );
        let item = visible_files(scene, "launcher-menu")[0].1.clone();
        click_icon(scene, "launcher-menu", &item, None);
        good(
            scene
                .command("xdotool")
                .args(["click", "3"])
                .output()
                .unwrap(),
        );
        choose_caption(scene, "launcher-menu", "Edit Launcher");
    };
    open_edit(&scene);
    scene.until("Edit publishes changed entry", || {
        std::fs::read_to_string(desktop.join("saved.desktop")).is_ok_and(|s| s == changed)
    });
    scene.until("Editor returns an explicit save receipt", || {
        scene.state("launcher-menu").is_some_and(|s| {
            s["desktop_actions"]["launcher_editor"]["outcomes"]
                .as_array()
                .is_some_and(|a| a.len() == 2)
        })
    });
    assert!(
        std::fs::read_dir(&desktop).unwrap().any(|p| p
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("backup"))
    );
    install_editor(&scene, serde_json::json!({"mode":"cancel"}));
    open_edit(&scene);
    scene.until("Cancel is a separate editor outcome", || {
        scene.state("launcher-menu").is_some_and(|s| {
            s["desktop_actions"]["launcher_editor"]["outcomes"]
                .as_array()
                .is_some_and(|a| a.last().is_some_and(|v| v["cancelled"] == true))
        })
    });
    assert_eq!(
        std::fs::read_to_string(desktop.join("saved.desktop")).unwrap(),
        changed
    );
    install_editor(
        &scene,
        serde_json::json!({"mode":"stale","original":desktop.join("saved.desktop"),"document":original}),
    );
    open_edit(&scene);
    scene.until("Changed source refuses editor publication", || {
        scene.state("launcher-menu").is_some_and(|s| {
            s["desktop_actions"]["launcher_editor"]["outcomes"]
                .as_array()
                .is_some_and(|a| {
                    a.last().is_some_and(|v| {
                        v["error"]
                            .as_str()
                            .is_some_and(|e| e.contains("changed while editing"))
                    })
                })
        })
    });
    assert!(
        std::fs::read_to_string(desktop.join("saved.desktop"))
            .unwrap()
            .contains("Name=Newer")
    );
    assert!(backend.calls().is_empty());
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_url_cancel_refusal_and_reload_preserve_editor_outcomes_and_original_files() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    install_editor(&scene, serde_json::json!({"mode":"cancel"}));
    let _backend = NativeFileManager::start(&scene);
    scene.start("url-refusal", true);
    input_ready(&scene, "url-refusal", 0);
    for (bytes, accepted) in [
        (b"https://example.com/\nTitle".to_vec(), true),
        (b"malformed\nTitle".to_vec(), false),
    ] {
        let peer = DropPeer::start(
            &scene,
            vec![("_NETSCAPE_URL", bytes)],
            vec!["XdndActionCopy"],
            None,
            b'E',
            false,
        );
        let dest = peer.enter(&scene, "url-refusal", 400, 300);
        peer.tx.send(DropPeerCommand::Drop(dest)).unwrap();
        scene.until("URL drop returns explicit admission/refusal", || {
            peer.finish().is_some()
        });
        assert_eq!(peer.finish().unwrap()["success"], accepted);
        if accepted {
            scene.until("URL editor cancel is observed separately", || {
                scene.state("url-refusal").is_some_and(|s| {
                    s["desktop_actions"]["launcher_editor"]["outcomes"]
                        .as_array()
                        .is_some_and(|a| a.last().is_some_and(|v| v["cancelled"] == true))
                })
            });
        }
    }
    install_editor(&scene, serde_json::json!({"mode":"sleep"}));
    good(scene.run(&["--menu"]));
    choose_caption(&scene, "url-refusal", "Create URL Link");
    scene.until("Owned editor starts", || {
        scene.root.join("started").exists()
    });
    good(scene.run(&["--reload"]));
    scene.until("Reload retires the editor and clears staged files", || {
        scene
            .state("url-refusal")
            .is_some_and(|s| s["desktop_actions"]["launcher_editor"]["busy"] == false)
    });
    assert_eq!(std::fs::read_dir(&desktop).unwrap().count(), 0);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

#[test]
fn native_file_context_reveal_properties_and_open_with_use_typed_source_clients() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let path = desktop.join("literal ' $(file).txt");
    std::fs::write(&path, b"unchanged").unwrap();
    let backend = NativeFileManager::start(&scene);
    scene.start("file-clients", true);
    input_ready(&scene, "file-clients", 1);
    for (index, (caption, method)) in [
        ("Show in File Manager", "DisplayFolderAndSelect"),
        ("Properties", "DisplayFileProperties"),
        (
            "Open with another application",
            "DisplayApplicationChooserDialog",
        ),
        (
            "Set Default Application...",
            "DisplayApplicationChooserDialog",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        good(
            scene
                .command("xdotool")
                .args(["mousemove", "700", "500"])
                .output()
                .unwrap(),
        );
        let item = visible_files(&scene, "file-clients")[0].1.clone();
        click_icon(&scene, "file-clients", &item, None);
        good(
            scene
                .command("xdotool")
                .args(["click", "3"])
                .output()
                .unwrap(),
        );
        choose_caption(&scene, "file-clients", caption);
        scene.until(
            "One chosen context operation reaches the qualified service",
            || backend.calls().len() == index + 1,
        );
        assert_eq!(backend.calls()[index]["method"], method);
        scene.until("Context popup closes before the next gesture", || {
            scene
                .state("file-clients")
                .is_some_and(|s| s["desktop_actions"]["menu"]["open"] == false)
        });
    }
    let calls = backend.calls();
    assert_eq!(calls[0]["body"][1], "literal ' $(file).txt");
    assert_eq!(
        calls[1]["body"][0],
        hexface::hex_desktop::policy::file_uri(&path).unwrap()
    );
    assert_eq!(calls[2]["body"][1], true);
    assert_eq!(calls[2]["body"][2], false);
    assert_eq!(calls[3]["body"][1], true);
    assert_eq!(calls[3]["body"][2], true);
    assert_eq!(std::fs::read(path).unwrap(), b"unchanged");
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

#[test]
fn native_installed_editor_creates_link_through_its_real_private_dialog() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let _service = NativeFileManager::start(&scene);
    scene.start("installed-editor", true);
    input_ready(&scene, "installed-editor", 0);
    let peer = DropPeer::start(
        &scene,
        vec![(
            "_NETSCAPE_URL",
            b"https://example.com/native%20link\nNative URL".to_vec(),
        )],
        vec!["XdndActionCopy"],
        None,
        b'E',
        false,
    );
    let dest = peer.enter(&scene, "installed-editor", 400, 300);
    scene.until("Real editor source admitted", || peer.accepted());
    peer.tx.send(DropPeerCommand::Drop(dest)).unwrap();
    scene.until("Installed editor starts", || peer.finish().is_some());
    assert_eq!(peer.finish().unwrap()["success"], true);
    let mut editor = None;
    scene.until(
        "Installed editor dialog maps on the private display",
        || {
            let result = scene
                .command("xdotool")
                .args([
                    "search",
                    "--onlyvisible",
                    "--class",
                    "exo-desktop-item-edit",
                ])
                .output()
                .unwrap();
            editor = String::from_utf8_lossy(&result.stdout)
                .lines()
                .find_map(|s| s.parse::<u64>().ok());
            editor.is_some()
        },
    );
    good(
        scene
            .command("xdotool")
            .args(["windowfocus", &editor.unwrap().to_string(), "key", "alt+r"])
            .output()
            .unwrap(),
    );
    scene.until(
        "Native Create button completes the saved-URI contract",
        || {
            scene.state("installed-editor").is_some_and(|s| {
                s["desktop_actions"]["launcher_editor"]["outcomes"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| v["saved"] == true))
            })
        },
    );
    let file = std::fs::read_dir(&desktop)
        .unwrap()
        .map(|p| p.unwrap().path())
        .find(|p| p.extension().is_some_and(|s| s == "desktop"))
        .unwrap();
    let content = std::fs::read_to_string(file).unwrap();
    assert!(content.contains("Name=Native URL"));
    assert!(content.contains("URL=https://example.com/native%20link"));
    assert!(content.contains("Type=Link"));
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

fn creation_prompt_ready(scene: &Scene, label: &str) -> u64 {
    let mut window = None;
    scene.until("Native filename prompt is mapped", || {
        window = scene
            .state(label)
            .and_then(|s| s["desktop_actions"]["creation"]["prompt"]["window"].as_u64());
        window.is_some_and(|w| {
            scene
                .command("xwininfo")
                .args(["-id", &w.to_string()])
                .output()
                .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("IsViewable"))
        })
    });
    let window = window.unwrap();
    good(
        scene
            .command("xdotool")
            .args(["windowfocus", "--sync", &window.to_string()])
            .output()
            .unwrap(),
    );
    window
}
fn popup_with_caption(scene: &Scene, label: &str, caption: &str) -> Option<(u64, Value)> {
    let state = scene.state(label)?;
    state["desktop_actions"]["menu"]["popups"]
        .as_array()?
        .iter()
        .filter(|p| p["mapped"] == true)
        .find_map(|p| {
            let window = p["window"].as_u64()?;
            let item = p["items"].as_array()?.iter().find(|i| {
                i["caption"] == caption
                    && i["sensitive"] == true
                    && i["bounds"][2].as_i64().unwrap_or(0) > 0
            })?;
            let mapped = scene
                .command("xwininfo")
                .args(["-id", &window.to_string()])
                .output()
                .ok()
                .is_some_and(|o| {
                    o.status.success() && String::from_utf8_lossy(&o.stdout).contains("IsViewable")
                });
            mapped.then(|| (window, item.clone()))
        })
}
fn point_popup_item(scene: &Scene, label: &str, caption: &str, activate: bool) {
    let mut target = None;
    scene.until(
        &format!("Actual submenu item {caption} is mapped and allocated"),
        || {
            target = popup_with_caption(scene, label, caption);
            target.is_some()
        },
    );
    let (window, item) = target.unwrap();
    let b = &item["bounds"];
    let x = b[0].as_i64().unwrap() + b[2].as_i64().unwrap() / 2;
    let y = b[1].as_i64().unwrap() + b[3].as_i64().unwrap() / 2;
    good(
        scene
            .command("xdotool")
            .args([
                "mousemove",
                "--window",
                &window.to_string(),
                &x.to_string(),
                &y.to_string(),
            ])
            .output()
            .unwrap(),
    );
    if activate {
        // HexTk deliberately ignores releases for the first 500ms of a popup.
        // Exercise a deliberate click, after the native submenu settles.
        std::thread::sleep(Duration::from_millis(550));
        good(
            scene
                .command("xdotool")
                .args(["click", "1"])
                .output()
                .unwrap(),
        );
    }
}
fn accept_creation_name(scene: &Scene, label: &str, name: &str) {
    creation_prompt_ready(scene, label);
    key(scene, &["ctrl+a"]);
    good(
        scene
            .command("xdotool")
            .args(["type", "--clearmodifiers", "--delay", "1", "--", name])
            .output()
            .unwrap(),
    );
    key(scene, &["Return"]);
}
#[test]
fn native_creation_prompt_keyboard_catalog_and_create_only_failures_preserve_originals() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    std::fs::create_dir_all(scene.root.join("Templates/Office")).unwrap();
    std::fs::write(
        scene.root.join("Templates/Office/letter.txt"),
        b"template source data",
    )
    .unwrap();
    let _service = NativeFileManager::start(&scene);
    scene.start("creation-workflow", true);
    input_ready(&scene, "creation-workflow", 0);
    scene.until("Template hierarchy is discovered asynchronously", || {
        scene.state("creation-workflow").is_some_and(|s| {
            s["desktop_actions"]["creation"]["catalog"]["entries"]
                .as_array()
                .is_some_and(|a| a.first().is_some_and(|n| n["label"] == "Office"))
        })
    });
    focus_desktop(&scene, "creation-workflow");
    key(&scene, &["ctrl+shift+n"]);
    accept_creation_name(&scene, "creation-workflow", "Folder ' $(literal)");
    scene.until("Folder is created by the native worker", || {
        desktop.join("Folder ' $(literal)").is_dir()
    });
    scene.until("Creation operation releases its receipt", || {
        scene
            .state("creation-workflow")
            .is_some_and(|s| s["desktop_actions"]["creation"]["busy"] == false)
    });
    good(scene.run(&["--menu"]));
    let menu = menu_ready(&scene, "creation-workflow");
    let root = menu["popups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["window"] == menu["window"])
        .unwrap();
    let index = root["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["sensitive"] == true)
        .position(|i| i["caption"] == "Create Document")
        .unwrap();
    key(&scene, &["Home"]);
    for _ in 0..index {
        key(&scene, &["Down"]);
    }
    key(&scene, &["Right"]);
    scene.until(
        "Keyboard Right opens actual Create Document submenu",
        || popup_with_caption(&scene, "creation-workflow", "Office").is_some(),
    );
    key(&scene, &["Escape"]);
    scene.until("Escape leaves no filename prompt", || {
        scene.state("creation-workflow").is_some_and(|s| {
            s["desktop_actions"]["menu"]["open"] == false
                && s["desktop_actions"]["creation"]["prompt"].is_null()
        })
    });
    good(scene.run(&["--menu"]));
    menu_ready(&scene, "creation-workflow");
    point_popup_item(&scene, "creation-workflow", "Create Document", false);
    point_popup_item(&scene, "creation-workflow", "Office", false);
    point_popup_item(&scene, "creation-workflow", "letter", true);
    accept_creation_name(&scene, "creation-workflow", "letter copy.txt");
    scene.until("Selected template bytes are published create-only", || {
        std::fs::read(desktop.join("letter copy.txt")).is_ok_and(|b| b == b"template source data")
    });
    scene.until("Template creation returns its receipt", || {
        scene
            .state("creation-workflow")
            .is_some_and(|s| s["desktop_actions"]["creation"]["busy"] == false)
    });
    good(scene.run(&["--menu"]));
    menu_ready(&scene, "creation-workflow");
    point_popup_item(&scene, "creation-workflow", "Create Document", false);
    point_popup_item(&scene, "creation-workflow", "Empty File", true);
    accept_creation_name(&scene, "creation-workflow", "empty.dat");
    scene.until("Empty File publishes a zero-byte regular file", || {
        std::fs::read(desktop.join("empty.dat")).is_ok_and(|b| b.is_empty())
    });
    scene.until("Empty creation returns its receipt", || {
        scene
            .state("creation-workflow")
            .is_some_and(|s| s["desktop_actions"]["creation"]["busy"] == false)
    });
    good(scene.run(&["--menu"]));
    choose_caption(&scene, "creation-workflow", "Create folder");
    creation_prompt_ready(&scene, "creation-workflow");
    key(&scene, &["Escape"]);
    scene.until(
        "Cancelling the native prompt publishes a cancellation receipt",
        || {
            scene.state("creation-workflow").is_some_and(|s| {
                s["desktop_actions"]["creation"]["outcomes"]
                    .as_array()
                    .is_some_and(|a| a.last().is_some_and(|v| v["cancelled"] == true))
            })
        },
    );
    good(scene.run(&["--menu"]));
    choose_caption(&scene, "creation-workflow", "Create folder");
    accept_creation_name(&scene, "creation-workflow", "letter copy.txt");
    scene.until(
        "Collision is diagnosed without replacing the original",
        || {
            scene.state("creation-workflow").is_some_and(|s| {
                s["desktop_actions"]["creation"]["outcomes"]
                    .as_array()
                    .is_some_and(|a| a.last().is_some_and(|v| v["error"].is_string()))
            })
        },
    );
    assert_eq!(
        std::fs::read(desktop.join("letter copy.txt")).unwrap(),
        b"template source data"
    );
    good(scene.run(&["--menu"]));
    choose_caption(&scene, "creation-workflow", "Create folder");
    creation_prompt_ready(&scene, "creation-workflow");
    std::fs::write(
        scene.root.join("Templates/Office/fresh.txt"),
        b"fresh template",
    )
    .unwrap();
    good(scene.run(&["--reload"]));
    scene.until("Reload retires native creation prompt", || {
        scene.state("creation-workflow").is_some_and(|s| {
            s["desktop_actions"]["creation"]["prompt"].is_null()
                && s["desktop_actions"]["creation"]["busy"] == false
        })
    });
    scene.until(
        "Cancelled catalog work is replaced with a fresh scan",
        || {
            scene.state("creation-workflow").is_some_and(|s| {
                s["desktop_actions"]["creation"]["catalog"]["entries"]
                    .as_array()
                    .is_some_and(|entries| {
                        entries.iter().any(|n| {
                            n["children"]
                                .as_array()
                                .is_some_and(|c| c.iter().any(|t| t["label"] == "fresh"))
                        })
                    })
            })
        },
    );
    assert_eq!(std::fs::read_dir(&desktop).unwrap().count(), 3);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_single_bulk_and_broken_link_rename_reconcile_saved_positions_without_duplicate_dispatch()
{
    let mut scene = Scene::new();
    manual_placement(&scene);
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    for name in ["a ' $(literal).txt", "b.txt"] {
        std::fs::write(desktop.join(name), b"data").unwrap();
    }
    std::os::unix::fs::symlink("missing-target", desktop.join("broken-link")).unwrap();
    std::fs::write(scene.root.join("rename.json"),serde_json::to_vec(&serde_json::json!({"a ' $(literal).txt":"renamed.txt","b.txt":"bulk-b.txt","renamed.txt":"bulk-a.txt","broken-link":"renamed-link"})).unwrap()).unwrap();
    let backend = NativeFileManager::start(&scene);
    backend.mode.store(6, Ordering::SeqCst);
    scene.start("rename-workflow", true);
    input_ready(&scene, "rename-workflow", 3);
    let original = visible_files(&scene, "rename-workflow")
        .iter()
        .find(|(_, i)| i["name"] == "a ' $(literal).txt")
        .unwrap()
        .1
        .clone();
    let id = original["id"].clone();
    let cell = original["cell"].clone();
    let positions = scene.root.join("config/xfce4/desktop/icons.screen0.yaml");
    scene.until("Original positions are saved before backend rename", || {
        std::fs::read_to_string(&positions).is_ok_and(|s| s.contains("literal"))
    });
    click_icon(&scene, "rename-workflow", &original, None);
    focus_desktop(&scene, "rename-workflow");
    // Xvfb repeats F-key keysyms at Alt levels; send the physical F2 keycode.
    key(&scene, &["68"]);
    scene.until(
        "Single rename reconciles same identity and source cell",
        || {
            visible_files(&scene, "rename-workflow")
                .iter()
                .any(|(_, i)| i["name"] == "renamed.txt" && i["id"] == id && i["cell"] == cell)
        },
    );
    scene.until("Renamed path position persists", || {
        std::fs::read_to_string(&positions)
            .is_ok_and(|s| s.contains("renamed.txt") && !s.contains("literal"))
    });
    assert_eq!(backend.calls().len(), 1);
    assert_eq!(backend.calls()[0]["method"], "RenameFile");
    input_ready(&scene, "rename-workflow", 3);
    good(
        scene
            .command("xdotool")
            .args(["mousemove", "700", "500"])
            .output()
            .unwrap(),
    );
    let items = visible_files(&scene, "rename-workflow");
    let a = items
        .iter()
        .find(|(_, i)| i["name"] == "renamed.txt")
        .unwrap()
        .1
        .clone();
    let b = items
        .iter()
        .find(|(_, i)| i["name"] == "b.txt")
        .unwrap()
        .1
        .clone();
    click_icon(&scene, "rename-workflow", &a, None);
    click_icon(&scene, "rename-workflow", &b, Some("ctrl"));
    focus_desktop(&scene, "rename-workflow");
    key(&scene, &["68"]);
    scene.until(
        "Bulk rename preserves both files and all identities",
        || desktop.join("bulk-a.txt").exists() && desktop.join("bulk-b.txt").exists(),
    );
    assert_eq!(backend.calls().len(), 2);
    assert_eq!(backend.calls()[1]["method"], "BulkRename");
    assert_eq!(backend.calls()[1]["body"][2], false);
    input_ready(&scene, "rename-workflow", 3);
    good(
        scene
            .command("xdotool")
            .args(["mousemove", "700", "500"])
            .output()
            .unwrap(),
    );
    let link = visible_files(&scene, "rename-workflow")
        .iter()
        .find(|(_, i)| i["name"] == "broken-link")
        .unwrap()
        .1
        .clone();
    click_icon(&scene, "rename-workflow", &link, None);
    focus_desktop(&scene, "rename-workflow");
    key(&scene, &["68"]);
    scene.until("Broken symlink is renamed as a directory entry", || {
        std::fs::symlink_metadata(desktop.join("renamed-link")).is_ok()
    });
    assert_eq!(
        std::fs::read_link(desktop.join("renamed-link")).unwrap(),
        std::path::PathBuf::from("missing-target")
    );
    assert_eq!(backend.calls().len(), 3);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
    scene.start("rename-restart", true);
    input_ready(&scene, "rename-restart", 3);
    assert!(
        visible_files(&scene, "rename-restart")
            .iter()
            .any(|(_, i)| i["name"] == "bulk-a.txt" && i["cell"] == cell)
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(2).success());
}

/// Independent wire client: offers actual CLIPBOARD targets without using the SDK Clipboard.
struct ClipboardPeer {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    window: u32,
}
impl ClipboardPeer {
    fn start(scene: &Scene, bytes: Vec<u8>, replace_on_read: bool) -> Self {
        Self::options(scene, bytes, replace_on_read, false)
    }
    fn options(scene: &Scene, bytes: Vec<u8>, replace_on_read: bool, stall_targets: bool) -> Self {
        let mut c = observe(scene);
        let window = peer(&mut c);
        claim(&mut c, "CLIPBOARD", window);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ending = stop.clone();
        let id = window.id();
        let thread = std::thread::spawn(move || {
            while !ending.load(Ordering::SeqCst) {
                let Some(X11ServerMessage::Event(event)) =
                    c.poll_message(Duration::from_millis(10)).unwrap()
                else {
                    continue;
                };
                if let X11EventKind::SelectionRequested(r) = event.kind {
                    let target = c.observed_atom(r.target).unwrap();
                    let name = String::from_utf8_lossy(c.get_atom_name(target).unwrap().as_bytes())
                        .to_string();
                    let requestor = c.peer_window(r.requestor_window).unwrap();
                    let property = r.property.unwrap_or(r.target);
                    let prop = c.observed_atom(property).unwrap();
                    if stall_targets && name == "TARGETS" {
                        continue;
                    }
                    let supported = if name == "TARGETS" {
                        let names = ["TARGETS", "x-special/gnome-copied-files"];
                        let ids = names.map(|n| atom(&mut c, n).id());
                        let kind = atom(&mut c, "ATOM");
                        c.change_peer_property(
                            requestor,
                            prop,
                            kind,
                            &X11PropertyData::from_words(ids.to_vec()).unwrap(),
                        )
                        .unwrap();
                        true
                    } else if name == "x-special/gnome-copied-files" {
                        if replace_on_read {
                            let replacement = peer(&mut c);
                            claim(&mut c, "CLIPBOARD", replacement);
                        }
                        c.change_peer_property(
                            requestor,
                            prop,
                            target,
                            &X11PropertyData::from_bytes(bytes.clone()).unwrap(),
                        )
                        .unwrap();
                        true
                    } else {
                        false
                    };
                    c.send_selection_notify(
                        requestor,
                        X11SelectionNotifyEvent {
                            time_ms: r.time_ms,
                            requestor_window: r.requestor_window,
                            selection: r.selection,
                            target: r.target,
                            property: supported.then_some(property),
                        },
                    )
                    .unwrap();
                    c.synchronize().unwrap();
                }
            }
        });
        Self {
            stop,
            thread: Some(thread),
            window: id,
        }
    }
}
impl Drop for ClipboardPeer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}
fn clipboard_read(scene: &Scene, name: &str) -> Vec<u8> {
    let mut c = observe(scene);
    let w = peer(&mut c);
    let selection = atom(&mut c, "CLIPBOARD");
    let target = atom(&mut c, name);
    let prop = atom(&mut c, "_HEX_TEST_CLIPBOARD");
    c.convert_selection(w, selection, target, Some(prop), 0)
        .unwrap();
    let deadline = Instant::now() + DEADLINE;
    loop {
        assert!(Instant::now() < deadline, "Clipboard response for {name}");
        if let Some(X11ServerMessage::Event(e)) = c.poll_message(Duration::from_millis(20)).unwrap()
        {
            if let X11EventKind::SelectionNotified(n) = e.kind {
                assert!(
                    n.property.is_some(),
                    "Selection conversion refused for {name}"
                );
                let p = c.peer_window(w.id()).unwrap();
                let r = c.get_property(p, prop, None, 0, 4096, true).unwrap();
                assert_eq!(r.property_type, Some(target));
                assert_eq!(r.format, 8);
                assert_eq!(r.bytes_after, 0);
                return r.data.unwrap().encoded().to_vec();
            }
        }
    }
}
fn clipboard_state(scene: &Scene, label: &str) -> Value {
    scene.state(label).unwrap()["desktop_actions"]["clipboard"].clone()
}
fn paste_outcome(scene: &Scene, label: &str, count: usize) -> Value {
    scene.until("Paste publishes an explicit operation result", || {
        clipboard_state(scene, label)["outcomes"]
            .as_array()
            .is_some_and(|v| v.len() == count)
    });
    clipboard_state(scene, label)["outcomes"][count - 1].clone()
}
fn context_folder_paste(scene: &Scene, label: &str, name: &str) {
    let item = visible_files(scene, label)
        .into_iter()
        .find(|(_, i)| i["label"] == name)
        .unwrap()
        .1;
    click_icon(scene, label, &item, None);
    good(
        scene
            .command("xdotool")
            .args(["click", "3"])
            .output()
            .unwrap(),
    );
    choose_caption(scene, label, "Paste Into Folder");
}
#[test]
fn native_clipboard_three_formats_cut_owner_loss_and_paste_results_preserve_intent() {
    use hexface::hex_desktop::{clipboard as cb, policy::file_uri};
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let original = desktop.join("literal ' $(file).txt");
    std::fs::write(&original, b"clipboard contents").unwrap();
    for n in ["copy-folder", "move-folder"] {
        std::fs::create_dir(desktop.join(n)).unwrap();
    }
    let backend = NativeFileManager::start(&scene);
    scene.start("clipboard", true);
    input_ready(&scene, "clipboard", 3);
    let item = visible_files(&scene, "clipboard")
        .into_iter()
        .find(|(_, i)| i["label"] == "literal ' $(file).txt")
        .unwrap()
        .1;
    click_icon(&scene, "clipboard", &item, None);
    key(&scene, &["ctrl+c"]);
    scene.until("Copy claims the native clipboard", || {
        clipboard_state(&scene, "clipboard")["can_paste"] == true
    });
    let uri = file_uri(&original).unwrap();
    assert_eq!(
        cb::parse(&clipboard_read(&scene, cb::COPIED)).unwrap().uris,
        vec![uri.clone()]
    );
    assert_eq!(
        clipboard_read(&scene, cb::URI_LIST),
        format!("{uri}\r\n").as_bytes()
    );
    assert_eq!(
        clipboard_read(&scene, cb::UTF8),
        original.to_str().unwrap().as_bytes()
    );
    backend.mode.store(7, Ordering::SeqCst);
    context_folder_paste(&scene, "clipboard", "copy-folder");
    assert_eq!(paste_outcome(&scene, "clipboard", 1)["state"], "admitted");
    assert_eq!(backend.calls()[0]["method"], "CopyTo");
    assert_eq!(
        std::fs::read(desktop.join("copy-folder/literal ' $(file).txt")).unwrap(),
        b"clipboard contents"
    );
    assert!(original.exists());
    let item = visible_files(&scene, "clipboard")
        .into_iter()
        .find(|(_, i)| i["label"] == "literal ' $(file).txt")
        .unwrap()
        .1;
    click_icon(&scene, "clipboard", &item, None);
    key(&scene, &["ctrl+x"]);
    scene.until("Cut dims the selected identity", || {
        visible_files(&scene, "clipboard")
            .into_iter()
            .any(|(_, i)| {
                i["label"] == "literal ' $(file).txt"
                    && i["opacity"]
                        .as_f64()
                        .is_some_and(|v| (v - 0.5).abs() < 0.01)
            })
    });
    backend.mode.store(1, Ordering::SeqCst);
    context_folder_paste(&scene, "clipboard", "move-folder");
    assert_eq!(paste_outcome(&scene, "clipboard", 2)["state"], "rejected");
    assert!(cb::parse(&clipboard_read(&scene, cb::COPIED)).unwrap().cut);
    assert!(original.exists());
    backend.mode.store(7, Ordering::SeqCst);
    context_folder_paste(&scene, "clipboard", "move-folder");
    assert_eq!(paste_outcome(&scene, "clipboard", 3)["state"], "admitted");
    assert_eq!(backend.calls()[2]["method"], "MoveInto");
    scene.until("Admitted local cut clears only its owned offer", || {
        clipboard_state(&scene, "clipboard")["can_paste"] == false
    });
    assert!(!original.exists());
    assert_eq!(
        std::fs::read(desktop.join("move-folder/literal ' $(file).txt")).unwrap(),
        b"clipboard contents"
    );
    let incoming = scene.root.join("incoming.txt");
    std::fs::write(&incoming, b"external").unwrap();
    let peer = ClipboardPeer::start(
        &scene,
        format!("copy\n{}", file_uri(&incoming).unwrap()).into_bytes(),
        false,
    );
    scene.until("External owner advertises copied-files", || {
        clipboard_state(&scene, "clipboard")["owner"] == peer.window
            && clipboard_state(&scene, "clipboard")["can_paste"] == true
    });
    key(&scene, &["ctrl+v"]);
    assert_eq!(paste_outcome(&scene, "clipboard", 4)["state"], "admitted");
    assert!(incoming.exists());
    assert_eq!(
        std::fs::read(desktop.join("incoming.txt")).unwrap(),
        b"external"
    );
    let mut observer = observe(&scene);
    assert_eq!(selection(&mut observer, "CLIPBOARD"), Some(peer.window));
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_clipboard_owner_replacement_malformed_content_and_stale_cut_do_not_dispatch() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let file = desktop.join("source.txt");
    std::fs::write(&file, b"original").unwrap();
    let backend = NativeFileManager::start(&scene);
    scene.start("clipboard-reject", true);
    input_ready(&scene, "clipboard-reject", 1);
    let item = visible_files(&scene, "clipboard-reject")[0].1.clone();
    click_icon(&scene, "clipboard-reject", &item, None);
    key(&scene, &["ctrl+x"]);
    scene.until("Owned cut dims", || {
        visible_files(&scene, "clipboard-reject")[0].1["opacity"]
            .as_f64()
            .is_some_and(|v| (v - 0.5).abs() < 0.01)
    });
    let stalled = ClipboardPeer::options(&scene, b"copy\nfile:///ignored".to_vec(), false, true);
    scene.until("Stalled new owner still restores cut opacity", || {
        visible_files(&scene, "clipboard-reject")[0].1["opacity"] == 1.0
            && clipboard_state(&scene, "clipboard-reject")["owner"] == stalled.window
    });
    scene.until("Stalled target discovery expires without dispatch", || {
        clipboard_state(&scene, "clipboard-reject")["error"]
            .as_str()
            .is_some_and(|e| e.contains("timed out"))
    });
    assert!(backend.calls().is_empty());
    drop(stalled);
    let malformed = ClipboardPeer::start(
        &scene,
        b"move\nfile:///tmp/should-not-dispatch".to_vec(),
        false,
    );
    scene.until("Owner replacement restores cut opacity", || {
        visible_files(&scene, "clipboard-reject")[0].1["opacity"] == 1.0
            && clipboard_state(&scene, "clipboard-reject")["owner"] == malformed.window
            && clipboard_state(&scene, "clipboard-reject")["can_paste"] == true
    });
    key(&scene, &["ctrl+v"]);
    scene.until("Malformed copied-files reports failure", || {
        clipboard_state(&scene, "clipboard-reject")["error"]
            .as_str()
            .is_some_and(|e| e.contains("header"))
    });
    assert!(backend.calls().is_empty());
    drop(malformed);
    let changed = ClipboardPeer::start(
        &scene,
        format!(
            "cut\n{}",
            hexface::hex_desktop::policy::file_uri(&file).unwrap()
        )
        .into_bytes(),
        true,
    );
    scene.until("Replacement fixture offers files", || {
        clipboard_state(&scene, "clipboard-reject")["owner"] == changed.window
            && clipboard_state(&scene, "clipboard-reject")["can_paste"] == true
    });
    key(&scene, &["ctrl+v"]);
    scene.until("Mid-read owner replacement is rejected", || {
        scene.state("clipboard-reject").is_some_and(|s| {
            s["desktop_actions"]["error"]
                .as_str()
                .is_some_and(|e| e.contains("owner changed"))
        })
    });
    assert!(backend.calls().is_empty());
    drop(changed);
    let item = visible_files(&scene, "clipboard-reject")[0].1.clone();
    click_icon(&scene, "clipboard-reject", &item, None);
    key(&scene, &["ctrl+x"]);
    scene.until("Cut is claimed again", || {
        visible_files(&scene, "clipboard-reject")[0].1["opacity"]
            .as_f64()
            .is_some_and(|v| (v - 0.5).abs() < 0.01)
    });
    std::fs::rename(&file, desktop.join("old.txt")).unwrap();
    std::fs::write(&file, b"replacement").unwrap();
    scene.until(
        "Replacement file model is allocated before stale-paste input",
        || {
            visible_files(&scene, "clipboard-reject").len() == 2
                && visible_files(&scene, "clipboard-reject")
                    .iter()
                    .all(|(_, i)| {
                        i["bounds"][0].as_i64().unwrap_or(-1) >= 0
                            && i["bounds"][3].as_i64().unwrap_or(0) > 20
                    })
        },
    );
    focus_desktop(&scene, "clipboard-reject");
    key(&scene, &["ctrl+v"]);
    scene.until("Stale cut fails without a backend call", || {
        scene.state("clipboard-reject").is_some_and(|s| {
            s["desktop_actions"]["clipboard"]["error"]
                .as_str()
                .is_some_and(|e| {
                    e.contains("changed") || e.contains("disappeared") || e.contains("Unavailable")
                })
        })
    });
    assert!(backend.calls().is_empty());
    assert_eq!(std::fs::read(file).unwrap(), b"replacement");
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
/// Waits for the question about removing files, and presses this key in it.
fn answer_removal(scene: &Scene, question: &str, answer: &str) {
    scene.until("The desktop asks before it removes a file", || {
        let title = format!("^{question}$");
        let mut search = scene.command("xdotool");
        search.args(["search", "--onlyvisible", "--name", &title]);
        search.args(["windowfocus", "--sync", "key", answer]);
        search.output().unwrap().status.success()
    });
}
#[test]
fn delete_and_shift_delete_ask_before_they_remove() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let path = desktop.join("delete-me.txt");
    let trashed = scene.root.join("data/Trash/files/delete-me.txt");
    std::fs::write(&path, b"private disposable").unwrap();
    let backend = NativeFileManager::start(&scene);
    scene.start("deletion", true);
    let select = || {
        input_ready(&scene, "deletion", 1);
        let item = visible_files(&scene, "deletion")[0].1.clone();
        click_icon(&scene, "deletion", &item, None);
        focus_desktop(&scene, "deletion");
    };
    select();
    key(&scene, &["Delete"]);
    answer_removal(&scene, "Move to Trash", "Escape");
    std::thread::sleep(Duration::from_millis(500));
    assert!(path.exists() && !trashed.exists());
    select();
    key(&scene, &["Delete"]);
    answer_removal(&scene, "Move to Trash", "Return");
    scene.until("The file is in the Trash", || {
        !path.exists() && std::fs::read(&trashed).is_ok_and(|text| text == b"private disposable")
    });
    scene.until("Model observes removal", || {
        visible_files(&scene, "deletion").is_empty()
    });
    std::fs::write(&path, b"second private disposable").unwrap();
    select();
    key(&scene, &["shift+Delete"]);
    answer_removal(&scene, "Delete permanently", "Escape");
    std::thread::sleep(Duration::from_millis(500));
    assert!(path.exists());
    select();
    key(&scene, &["shift+Delete"]);
    answer_removal(&scene, "Delete permanently", "Return");
    scene.until("The new file is gone", || !path.exists());
    let left = std::fs::read_dir(trashed.parent().unwrap()).unwrap();
    assert_eq!(left.count(), 1);
    assert!(backend.calls().is_empty());
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

#[path = "support/media_fixture.rs"]
mod media_fixture;
fn enable_special(scene: &Scene, leaf: &str, value: bool) {
    good(xfconf_query(
        scene,
        &[
            "-c",
            "xfce4-desktop",
            "-p",
            &format!("/desktop-icons/file-icons/{leaf}"),
            "-s",
            if value { "true" } else { "false" },
        ],
    ));
}
fn icon_by_identity(scene: &Scene, label: &str, identity: &str) -> Option<Value> {
    scene.state(label)?["desktop_actions"]["icons"]
        .as_array()?
        .iter()
        .flat_map(|o| o["items"].as_array().into_iter().flatten())
        .find(|i| i["identity"] == identity)
        .cloned()
}
fn special_ready(scene: &Scene, label: &str, identity: &str) -> Value {
    scene.until(
        "Special icon receives current metadata and an allocation",
        || {
            scene.state(label).is_some_and(|s| {
                s["desktop_actions"]["positions"]["loaded"] == true
                    && s["desktop_actions"]["layouts"]["assigned"]
                        .as_object()
                        .is_some_and(|m| !m.is_empty())
            }) && icon_by_identity(scene, label, identity).is_some_and(|i| {
                i["bounds"][0].as_i64().unwrap_or(-1) >= 0
                    && i["bounds"][1].as_i64().unwrap_or(-1) >= 0
                    && i["bounds"][2].as_i64().unwrap_or(0) > 20
                    && i["bounds"][3].as_i64().unwrap_or(0) > 20
            })
        },
    );
    icon_by_identity(scene, label, identity).unwrap()
}
#[test]
fn native_special_places_live_trash_counts_cancel_confirm_and_location_actions_are_distinct() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    for leaf in ["show-home", "show-filesystem", "show-trash"] {
        enable_special(&scene, leaf, true);
    }
    let trash = scene.root.join("data/Trash/files");
    std::fs::create_dir_all(&trash).unwrap();
    std::fs::write(trash.join("one"), b"retained").unwrap();
    let backend = NativeFileManager::start(&scene);
    scene.start("special", true);
    let item = special_ready(&scene, "special", "trash");
    assert_eq!(item["trash"]["count"], 1);
    assert_eq!(item["icon_names"][0], "user-trash-full");
    let id = item["id"].clone();
    let cell = item["cell"].clone();
    click_icon(&scene, "special", &item, None);
    good(
        scene
            .command("xdotool")
            .args(["click", "3"])
            .output()
            .unwrap(),
    );
    let menu = menu_ready(&scene, "special");
    assert!(
        !menu["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["action"] == "delete")
    );
    choose_caption(&scene, "special", "Empty Trash");
    scene.until(
        "Cancelled backend EmptyTrash is admitted without desktop-side deletion",
        || backend.calls().len() == 1,
    );
    assert!(trash.join("one").exists());
    let item = special_ready(&scene, "special", "trash");
    click_icon(&scene, "special", &item, None);
    good(
        scene
            .command("xdotool")
            .args(["click", "3"])
            .output()
            .unwrap(),
    );
    backend.mode.store(11, Ordering::SeqCst);
    choose_caption(&scene, "special", "Empty Trash");
    scene.until(
        "Confirmed private backend empties Trash and live metadata follows",
        || {
            icon_by_identity(&scene, "special", "trash")
                .is_some_and(|i| i["trash"]["count"] == 0 && i["icon_names"][0] == "user-trash")
        },
    );
    let empty = special_ready(&scene, "special", "trash");
    assert_eq!(empty["id"], id);
    assert_eq!(empty["cell"], cell);
    click_icon(&scene, "special", &empty, None);
    good(
        scene
            .command("xdotool")
            .args(["click", "3"])
            .output()
            .unwrap(),
    );
    assert!(
        menu_ready(&scene, "special")["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["action"] == "empty-trash" && i["enabled"] == false)
    );
    key(&scene, &["Escape"]);
    backend.mode.store(0, Ordering::SeqCst);
    for identity in ["home", "filesystem"] {
        let item = special_ready(&scene, "special", identity);
        click_icon(&scene, "special", &item, None);
        key(&scene, &["Return"]);
    }
    scene.until(
        "Home/root activate their qualified distinct locations",
        || backend.calls().len() == 4,
    );
    assert_eq!(backend.calls()[2]["method"], "DisplayFolder");
    assert_eq!(backend.calls()[3]["method"], "DisplayFolder");
    assert_ne!(backend.calls()[2]["uris"], backend.calls()[3]["uris"]);
    // The service may know of files elsewhere. Without it only the local ones count.
    std::fs::create_dir_all(scene.root.join("fixture-trash")).unwrap();
    std::fs::write(
        scene.root.join("fixture-trash/remote"),
        b"disposable remote fixture",
    )
    .unwrap();
    scene.until(
        "Remote aggregate fullness is observed without an invented count",
        || {
            icon_by_identity(&scene, "special", "trash").is_some_and(|i| {
                i["trash"]["full"] == true
                    && i["trash"]["count"].is_null()
                    && i["icon_names"][0] == "user-trash-full"
            })
        },
    );
    drop(backend);
    scene.until(
        "Owner loss leaves the local count and revokes action authority",
        || {
            icon_by_identity(&scene, "special", "trash").is_some_and(|i| {
                i["trash"]["owner"].is_null()
                    && i["trash"]["full"] == false
                    && i["trash"]["count"] == 0
                    && i["icon_names"][0] == "user-trash"
            })
        },
    );
    let unavailable = special_ready(&scene, "special", "trash");
    click_icon(&scene, "special", &unavailable, None);
    good(
        scene
            .command("xdotool")
            .args(["click", "3"])
            .output()
            .unwrap(),
    );
    assert!(
        menu_ready(&scene, "special")["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["action"] == "empty-trash" && i["enabled"] == false)
    );
    key(&scene, &["Escape"]);
    let replacement = NativeFileManager::start(&scene);
    scene.until(
        "Replacement service requires a fresh aggregate observation",
        || {
            icon_by_identity(&scene, "special", "trash")
                .is_some_and(|i| i["trash"]["owner"].is_string() && i["trash"]["full"] == true)
        },
    );
    assert!(replacement.calls().is_empty());
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_media_mount_open_unmount_eject_keep_stable_identity_and_position() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    scene.system_address = Some(scene.address.clone());
    for leaf in ["show-removable", "show-device-removable"] {
        enable_special(&scene, leaf, true);
    }
    let service = media_fixture::Service::start(&scene.address, scene.root.join("media-root"));
    let backend = NativeFileManager::start(&scene);
    scene.start("media", true);
    let item = special_ready(&scene, "media", "volume:uuid:fixture-uuid");
    assert_eq!(item["media"]["owner"], service.owner);
    assert!(!service.state.lock().unwrap().mounted);
    let id = item["id"].clone();
    let cell = item["cell"].clone();
    click_icon(&scene, "media", &item, None);
    key(&scene, &["Return"]);
    scene.until(
        "Successful qualified mount opens its admitted root exactly once",
        || backend.calls().len() == 1,
    );
    assert_eq!(service.calls().len(), 1);
    assert_eq!(service.calls()[0].member.as_deref(), Some("Mount"));
    assert_eq!(
        backend.calls()[0]["uris"][0],
        hexface::hex_desktop::policy::file_uri(&scene.root.join("media-root")).unwrap()
    );
    scene.until(
        "Mounted observation retains the icon identity and position",
        || {
            icon_by_identity(&scene, "media", "volume:uuid:fixture-uuid")
                .is_some_and(|i| i["media"]["unmount"] == true)
        },
    );
    let mounted = special_ready(&scene, "media", "volume:uuid:fixture-uuid");
    assert_eq!(mounted["id"], id);
    assert_eq!(mounted["cell"], cell);
    click_icon(&scene, "media", &mounted, None);
    good(
        scene
            .command("xdotool")
            .args(["click", "3"])
            .output()
            .unwrap(),
    );
    choose_caption(&scene, "media", "Unmount");
    scene.until("Unmount reconciles to an unmounted volume", || {
        icon_by_identity(&scene, "media", "volume:uuid:fixture-uuid")
            .is_some_and(|i| i["media"]["mount"] == true)
    });
    assert_eq!(backend.calls().len(), 1);
    let item = special_ready(&scene, "media", "volume:uuid:fixture-uuid");
    assert_eq!(item["id"], id);
    assert_eq!(item["cell"], cell);
    click_icon(&scene, "media", &item, None);
    good(
        scene
            .command("xdotool")
            .args(["click", "3"])
            .output()
            .unwrap(),
    );
    choose_caption(&scene, "media", "Eject");
    scene.until(
        "Ejected device retires its icon without an additional open",
        || icon_by_identity(&scene, "media", "volume:uuid:fixture-uuid").is_none(),
    );
    assert_eq!(service.calls().len(), 3);
    assert_eq!(backend.calls().len(), 1);
    assert_eq!(service.calls()[2].member.as_deref(), Some("Eject"));
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_media_denial_and_reload_during_mount_never_open_a_retired_target() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    scene.system_address = Some(scene.address.clone());
    for leaf in ["show-removable", "show-device-removable"] {
        enable_special(&scene, leaf, true);
    }
    let service = media_fixture::Service::start(&scene.address, scene.root.join("media-root"));
    let backend = NativeFileManager::start(&scene);
    service.mode.store(1, Ordering::SeqCst);
    scene.start("media-cancel", true);
    let item = special_ready(&scene, "media-cancel", "volume:uuid:fixture-uuid");
    click_icon(&scene, "media-cancel", &item, None);
    key(&scene, &["Return"]);
    scene.until("Denied mount reports failure without opening", || {
        scene.state("media-cancel").is_some_and(|s| {
            s["desktop_actions"]["media"]["outcomes"]
                .as_array()
                .is_some_and(|v| v.len() == 1)
        })
    });
    assert!(backend.calls().is_empty());
    service.mode.store(7, Ordering::SeqCst);
    let item = special_ready(&scene, "media-cancel", "volume:uuid:fixture-uuid");
    click_icon(&scene, "media-cancel", &item, None);
    key(&scene, &["Return"]);
    scene.until("Private authority has one pending mount request", || {
        service.calls().len() == 2
    });
    good(scene.run(&["--reload"]));
    service.release.store(true, Ordering::SeqCst);
    scene.until(
        "Retired mount result is recorded without open-after-success",
        || {
            scene.state("media-cancel").is_some_and(|s| {
                s["desktop_actions"]["media"]["outcomes"]
                    .as_array()
                    .is_some_and(|v| v.len() == 2 && v[1]["retired"] == true)
            })
        },
    );
    assert!(backend.calls().is_empty());
    assert_eq!(service.calls().len(), 2);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

// XD45/46 fixtures own only private Xvfb root properties and temporary XDG data.
fn menu_wm(c: &mut X11Connection, count: u32) -> X11Window {
    let wm = peer(c);
    claim(c, "WM_S0", wm);
    peer_property(c, wm, "_NET_SUPPORTING_WM_CHECK", "WINDOW", vec![wm.id()]);
    root_set(
        c,
        "_NET_SUPPORTING_WM_CHECK",
        "WINDOW",
        X11PropertyData::from_words(vec![wm.id()]).unwrap(),
    );
    let caps = [
        "_NET_ACTIVE_WINDOW",
        "_NET_CURRENT_DESKTOP",
        "_NET_NUMBER_OF_DESKTOPS",
    ]
    .iter()
    .map(|n| atom(c, n).id())
    .collect();
    root_set(
        c,
        "_NET_SUPPORTED",
        "ATOM",
        X11PropertyData::from_words(caps).unwrap(),
    );
    root_set(
        c,
        "_NET_NUMBER_OF_DESKTOPS",
        "CARDINAL",
        X11PropertyData::from_words(vec![count]).unwrap(),
    );
    root_set(
        c,
        "_NET_CURRENT_DESKTOP",
        "CARDINAL",
        X11PropertyData::from_words(vec![0]).unwrap(),
    );
    root_set(
        c,
        "_NET_DESKTOP_NAMES",
        "UTF8_STRING",
        X11PropertyData::from_bytes(b"One\0Two\0Three\0".to_vec()).unwrap(),
    );
    let root = c.peer_window(c.screen().root).unwrap();
    c.set_peer_event_mask(root, X11EventMask::SUBSTRUCTURE)
        .unwrap();
    c.synchronize().unwrap();
    wm
}
fn menu_messages(c: &mut X11Connection, wait: Duration) -> Vec<(u32, u32, [u32; 5])> {
    let end = Instant::now() + wait;
    let mut out = vec![];
    while Instant::now() < end {
        if let Some(X11ServerMessage::Event(e)) = c.poll_message(Duration::from_millis(10)).unwrap()
        {
            if let X11EventKind::ClientMessage {
                window,
                message_type,
                data,
                ..
            } = e.kind
            {
                let mut v = [0u32; 5];
                for (i, n) in data.chunks_exact(4).enumerate() {
                    v[i] = u32::from_le_bytes(n.try_into().unwrap());
                }
                out.push((window, message_type, v));
            }
        }
    }
    out
}
fn workspace_answer(scene: &Scene, label: &str, accept: bool) {
    let mut dialog = None;
    scene.until("Workspace confirmation mapped", || {
        dialog = scene.state(label).and_then(|s| {
            let d = &s["desktop_actions"]["window_list"]["confirmation"];
            d["window"].as_u64().map(|w| (w, d.clone()))
        });
        dialog.is_some()
    });
    let (window, d) = dialog.unwrap();
    let response = if accept { -3 } else { -6 };
    let button = d["buttons"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["response"] == response)
        .unwrap();
    let a = &button["bounds"];
    good(
        scene
            .command("xdotool")
            .args([
                "mousemove",
                "--window",
                &window.to_string(),
                &(a[0].as_i64().unwrap() + a[2].as_i64().unwrap() / 2).to_string(),
                &(a[1].as_i64().unwrap() + a[3].as_i64().unwrap() / 2).to_string(),
                "click",
                "1",
            ])
            .output()
            .unwrap(),
    );
    scene.until("Confirmation retired", || {
        scene
            .state(label)
            .is_some_and(|s| s["desktop_actions"]["window_list"]["confirmation"].is_null())
    });
}
#[test]
fn native_xd46_window_groups_icons_cross_workspace_activation_and_owner_fences() {
    use hexface::hex_desktop::window_menu as wm;
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let mut c = observe(&scene);
    let _wm = menu_wm(&mut c, 3);
    let app = peer(&mut c);
    c.set_title(
        app,
        &X11WindowTitle::new("Literal <urgent>_&".into()).unwrap(),
    )
    .unwrap();
    peer_property(&mut c, app, "_NET_WM_DESKTOP", "CARDINAL", vec![2]);
    peer_property(
        &mut c,
        app,
        "_NET_WM_ICON",
        "CARDINAL",
        vec![1, 1, 0xff0088dd],
    );
    let urgent = atom(&mut c, "_NET_WM_STATE_DEMANDS_ATTENTION").id();
    peer_property(&mut c, app, "_NET_WM_STATE", "ATOM", vec![urgent]);
    root_set(
        &mut c,
        "_NET_CLIENT_LIST",
        "WINDOW",
        X11PropertyData::from_words(vec![app.id()]).unwrap(),
    );
    let expected = wm::observe(&mut c, 0).unwrap();
    scene.start("xd46", true);
    scene.until("Window menu worker owns qualified scene", || {
        scene.state("xd46").is_some_and(|s| {
            s["desktop_actions"]["window_list"]["windows"] == 1
                && !s["desktop_actions"]["window_list"]["authority"].is_null()
        })
    });
    input_ready(&scene, "xd46", 0);
    good(scene.run(&["--windowlist"]));
    menu_ready(&scene, "xd46");
    point_popup_item(&scene, "xd46", "Literal <urgent>_&", true);
    let active = atom(&mut c, "_NET_ACTIVE_WINDOW").id();
    let switch = atom(&mut c, "_NET_CURRENT_DESKTOP").id();
    let requests = menu_messages(&mut c, Duration::from_millis(500));
    let relevant = requests
        .iter()
        .filter(|r| r.1 == switch || (r.1 == active && r.0 == app.id()))
        .collect::<Vec<_>>();
    assert_eq!(
        relevant.len(),
        2,
        "{requests:?} {}",
        scene.state("xd46").unwrap()["desktop_actions"]
    );
    assert_eq!(relevant[0].1, switch);
    assert_eq!(relevant[0].2[0], 2);
    assert_eq!(relevant[1].0, app.id());
    assert_eq!(relevant[1].1, active);
    // Source-defined submenus and current-only plus urgent section consume live Xfconf values.
    for (key, value) in [
        ("show-submenus", "true"),
        ("show-all-workspaces", "false"),
        ("show-urgent-windows-section", "true"),
        ("show-icons", "false"),
    ] {
        good(xfconf_query(
            &scene,
            &[
                "-p",
                &format!("/windowlist-menu/{key}"),
                "-n",
                "-t",
                "bool",
                "-s",
                value,
            ],
        ));
    }
    scene.until("Window preferences applied", || {
        scene.state("xd46").is_some_and(|s| {
            s["settings"]["properties"]["/windowlist-menu/show-submenus"]["value"] == true
                && s["settings"]["properties"]["/windowlist-menu/show-icons"]["value"] == false
        })
    });
    good(scene.run(&["--windowlist"]));
    let menu = menu_ready(&scene, "xd46");
    assert!(
        menu["popups"][0]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["caption"] == "One")
    );
    assert!(
        menu["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["caption"] == "Urgent Windows")
    );
    assert!(
        menu["popups"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|p| p["items"].as_array().unwrap())
            .all(|i| i["image"] == false)
    );
    key(&scene, &["Escape"]);
    let replacement = peer(&mut c);
    claim(&mut c, "WM_S0", replacement);
    assert!(
        wm::execute(
            &mut c,
            0,
            &expected,
            &wm::Operation::Activate(expected.windows[0].clone()),
            777,
            || false
        )
        .is_err()
    );
    assert!(
        menu_messages(&mut c, Duration::from_millis(100))
            .iter()
            .all(|r| r.1 != active && r.1 != switch)
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_xd46_workspace_add_remove_cancel_and_topology_revalidation() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let mut c = observe(&scene);
    let _wm = menu_wm(&mut c, 3);
    scene.start("workspace-menu", true);
    scene.until("Workspace menu ready", || {
        scene
            .state("workspace-menu")
            .is_some_and(|s| s["desktop_actions"]["window_list"]["workspaces"] == 3)
    });
    let resize = atom(&mut c, "_NET_NUMBER_OF_DESKTOPS").id();
    input_ready(&scene, "workspace-menu", 0);
    good(scene.run(&["--windowlist"]));
    menu_ready(&scene, "workspace-menu");
    point_popup_item(&scene, "workspace-menu", "Add Workspace", true);
    assert!(
        menu_messages(&mut c, Duration::from_millis(400))
            .iter()
            .any(|r| r.1 == resize && r.2[0] == 4)
    );
    for accept in [false, true] {
        good(scene.run(&["--windowlist"]));
        menu_ready(&scene, "workspace-menu");
        point_popup_item(&scene, "workspace-menu", "Remove Workspace \"Three\"", true);
        workspace_answer(&scene, "workspace-menu", accept);
        let requests = menu_messages(&mut c, Duration::from_millis(400));
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.1 == resize && r.2[0] == 2)
                .count(),
            usize::from(accept)
        );
    }
    good(scene.run(&["--windowlist"]));
    menu_ready(&scene, "workspace-menu");
    point_popup_item(&scene, "workspace-menu", "Remove Workspace \"Three\"", true);
    root_set(
        &mut c,
        "_NET_NUMBER_OF_DESKTOPS",
        "CARDINAL",
        X11PropertyData::from_words(vec![2]).unwrap(),
    );
    workspace_answer(&scene, "workspace-menu", true);
    scene.until("Stale confirmation reports topology error", || {
        scene.state("workspace-menu").is_some_and(|s| {
            s["desktop_actions"]["error"]
                .as_str()
                .is_some_and(|e| e.contains("topology"))
        })
    });
    assert!(
        menu_messages(&mut c, Duration::from_millis(100))
            .iter()
            .all(|r| r.1 != resize)
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_xd45_applications_submenu_tree_visibility_icons_live_refresh_and_file_menu_survive() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    std::fs::create_dir_all(scene.root.join("Desktop")).unwrap();
    std::fs::create_dir_all(scene.root.join("config/menus")).unwrap();
    std::fs::create_dir_all(scene.root.join("data/applications")).unwrap();
    std::fs::create_dir_all(scene.root.join("data/desktop-directories")).unwrap();
    let marker = scene.root.join("launched");
    let entry = scene.root.join("data/applications/fixture.desktop");
    std::fs::write(&entry,format!("[Desktop Entry]\nType=Application\nName=Literal <app>_&\nOnlyShowIn=XFCE;\nIcon=utilities-terminal\nExec=/usr/bin/touch {}\n",marker.display())).unwrap();
    std::fs::write(
        scene.root.join("data/desktop-directories/tools.directory"),
        "[Desktop Entry]\nType=Directory\nName=Tools\nIcon=applications-utilities\n",
    )
    .unwrap();
    let source = scene.root.join("config/menus/xfce-applications.menu");
    std::fs::write(&source,"<Menu><Name>Root</Name><DefaultDirectoryDirs/><Menu><Name>Tools</Name><Directory>tools.directory</Directory><Include><All/></Include></Menu></Menu>").unwrap();
    scene.start("xd45", true);
    scene.until("Real source inventory loaded", || {
        scene
            .state("xd45")
            .is_some_and(|s| !s["desktop_actions"]["applications_menu"]["source"].is_null())
    });
    input_ready(&scene, "xd45", 0);
    good(scene.run(&["--menu"]));
    menu_ready(&scene, "xd45");
    point_popup_item(&scene, "xd45", "Applications", false);
    key(&scene, &["Right"]);
    point_popup_item(&scene, "xd45", "Tools", false);
    key(&scene, &["Right"]);
    point_popup_item(&scene, "xd45", "Literal <app>_&", true);
    scene.until("Native nested application launches", || marker.is_file());
    let before =
        scene.state("xd45").unwrap()["desktop_actions"]["applications_menu"]["revision"].clone();
    std::fs::write(
        &entry,
        "[Desktop Entry]\nType=Application\nName=Literal <app>_&\nNoDisplay=true\nExec=/bin/true\n",
    )
    .unwrap();
    scene.until("Desktop entry changes refresh inventory", || {
        scene
            .state("xd45")
            .is_some_and(|s| s["desktop_actions"]["applications_menu"]["revision"] != before)
    });
    good(xfconf_query(
        &scene,
        &[
            "-p",
            "/desktop-menu/show",
            "-n",
            "-t",
            "bool",
            "-s",
            "false",
        ],
    ));
    scene.until("Apps visibility preference applied", || {
        scene
            .state("xd45")
            .is_some_and(|s| s["settings"]["properties"]["/desktop-menu/show"]["value"] == false)
    });
    good(scene.run(&["--menu"]));
    let m = menu_ready(&scene, "xd45");
    assert!(
        m["popups"][0]["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["caption"] != "Applications")
    );
    assert!(
        m["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["caption"] == "Create folder")
    );
    key(&scene, &["Escape"]);
    std::fs::remove_file(&source).unwrap();
    good(xfconf_query(
        &scene,
        &["-p", "/desktop-menu/show", "-s", "true"],
    ));
    scene.until("Missing menu backend is explicit", || {
        scene.state("xd45").is_some_and(|s| {
            s["desktop_actions"]["applications_menu"]["error"]
                .as_str()
                .is_some_and(|e| e.contains("backend"))
        })
    });
    good(scene.run(&["--menu"]));
    let m = menu_ready(&scene, "xd45");
    assert!(
        m["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["caption"] == "Applications unavailable")
    );
    assert!(
        m["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["caption"] == "Create folder")
    );
    key(&scene, &["Escape"]);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

// XD47–XD49 native settings use the same private Xvfb/Xfconf fixture as the desktop.
const PREFERENCES_PROGRAM: &str = env!("CARGO_BIN_EXE_hex-desktop-settings");
fn start_desktop_preferences(scene: &mut Scene, label: &str, section: &str) -> usize {
    let log = std::fs::File::create(scene.root.join(format!("{label}.log"))).unwrap();
    let child = scene
        .command(PREFERENCES_PROGRAM)
        .args([
            "--display",
            &scene.display,
            "--section",
            section,
            "--status-file",
        ])
        .arg(scene.root.join(format!("{label}.json")))
        .args(["--duration", "300"])
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    let index = scene.children.len();
    scene.children.push(child);
    scene.until(
        "Native desktop preferences are mapped with observed settings",
        || {
            scene.state(label).is_some_and(|s| {
                s["window"].is_u64()
                    && s["settings"]["owner"].is_string()
                    && s["controls"]["section"]["bounds"][2].as_i64().unwrap_or(0) > 0
            })
        },
    );
    index
}
fn settings_focus(scene: &Scene, label: &str, id: &str) {
    let state = scene.state(label).unwrap();
    let window = state["window"].as_u64().unwrap();
    good(
        scene
            .command("xdotool")
            .args(["windowfocus", "--sync", &window.to_string()])
            .output()
            .unwrap(),
    );
    std::thread::sleep(Duration::from_millis(200));
    for _ in 0..80 {
        let s = scene.state(label).unwrap();
        if s["controls"][id]["focus"] == true {
            // The shared adapter processes queued Tab navigation on its audit timer.
            // Require a quiet focused target before sending an activating key.
            std::thread::sleep(Duration::from_millis(250));
            if scene
                .state(label)
                .is_some_and(|s| s["controls"][id]["focus"] == true)
            {
                return;
            }
            continue;
        }
        assert_eq!(
            s["controls"][id]["visible"], true,
            "Hidden settings control {id}: {s}"
        );
        assert_eq!(
            s["controls"][id]["sensitive"], true,
            "Insensitive settings control {id}: {s}"
        );
        key(scene, &["Tab"]);
        std::thread::sleep(Duration::from_millis(200));
    }
    panic!(
        "Keyboard could not reach settings control {id}: {}",
        scene.state(label).unwrap()
    );
}
fn settings_choose(scene: &Scene, label: &str, id: &str, index: usize) {
    settings_focus(scene, label, id);
    key(scene, &["Home"]);
    for _ in 0..index {
        key(scene, &["Down"]);
    }
    std::thread::sleep(Duration::from_millis(120));
}
fn settings_property(scene: &Scene, label: &str, path: &str) {
    let state = scene.state(label).unwrap();
    let i = state["properties"]
        .as_array()
        .unwrap()
        .iter()
        .position(|r| r["path"] == path)
        .unwrap_or_else(|| panic!("Missing {path}: {state}"));
    settings_choose(scene, label, "property", i);
    let end = Instant::now() + DEADLINE;
    loop {
        let s = scene.state(label).unwrap();
        if s["property"] == path && s["controls"]["apply"]["sensitive"] == true {
            return;
        }
        assert!(
            Instant::now() < end,
            "Selected setting {path} never became bound: {s}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn settings_text(scene: &Scene, label: &str, id: &str, value: &str) {
    settings_focus(scene, label, id);
    key(scene, &["ctrl+a"]);
    good(
        scene
            .command("xdotool")
            .args(["type", "--clearmodifiers", "--delay", "1", value])
            .output()
            .unwrap(),
    );
    std::thread::sleep(Duration::from_millis(100));
}
fn settings_press(scene: &Scene, label: &str, id: &str) {
    settings_focus(scene, label, id);
    key(scene, &["Return"]);
    std::thread::sleep(Duration::from_millis(100));
}
fn settings_applied(scene: &Scene, label: &str) {
    scene.until("Settings edit is read back", || {
        scene.state(label).is_some_and(|s| {
            s["busy"] == false
                && s["result"]
                    .as_str()
                    .is_some_and(|m| m.contains("independently read back"))
        })
    });
}
fn settings_shortcut(scene: &Scene, label: &str, path: &str) {
    let s = scene.state(label).unwrap();
    let index = s["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .position(|b| b["path"] == path)
        .unwrap();
    settings_choose(scene, label, "shortcut", index);
    let end = Instant::now() + DEADLINE;
    loop {
        let s = scene.state(label).unwrap();
        if s["shortcut"]["path"] == path {
            return;
        }
        assert!(
            Instant::now() < end,
            "Shortcut {path} was not selected: {s}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn native_xd48_icon_and_xd49_menu_controls_keyboard_apply_reset_stale_draft() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    std::fs::create_dir_all(scene.root.join("Desktop")).unwrap();
    std::fs::write(scene.root.join("Desktop/file.txt"), b"private").unwrap();
    scene.start("prefs-desktop", true);
    input_ready(&scene, "prefs-desktop", 1);
    good(xfconf_query(
        &scene,
        &["-p", "/unrelated", "-n", "-t", "string", "-s", "preserve"],
    ));
    let child = start_desktop_preferences(&mut scene, "icon-prefs", "icons");
    settings_property(&scene, "icon-prefs", "/desktop-icons/icon-size");
    settings_text(&scene, "icon-prefs", "number", "96");
    key(&scene, &["Return"]);
    settings_press(&scene, "icon-prefs", "apply");
    settings_applied(&scene, "icon-prefs");
    assert!(output_text(&xfconf_query(&scene, &["-p", "/desktop-icons/icon-size"])).contains("96"));
    scene.until(
        "Runtime desktop consumes icon size from preferences",
        || {
            scene.state("prefs-desktop").is_some_and(|s| {
                s["settings"]["properties"]["/desktop-icons/icon-size"]["value"] == 96
            })
        },
    );
    settings_text(&scene, "icon-prefs", "number", "112");
    key(&scene, &["Return"]);
    good(xfconf_query(
        &scene,
        &["-p", "/desktop-icons/icon-size", "-s", "80"],
    ));
    std::thread::sleep(Duration::from_millis(600));
    settings_press(&scene, "icon-prefs", "apply");
    scene.until("Dirty external edit is refused without overwriting", || {
        scene
            .state("icon-prefs")
            .is_some_and(|s| s["error"].as_str().is_some_and(|e| e.contains("changed")))
    });
    assert!(output_text(&xfconf_query(&scene, &["-p", "/desktop-icons/icon-size"])).contains("80"));
    settings_press(&scene, "icon-prefs", "reload");
    settings_press(&scene, "icon-prefs", "reset");
    scene.until("Per-setting reset removes the user value", || {
        !xfconf_query(&scene, &["-p", "/desktop-icons/icon-size"])
            .status
            .success()
    });
    assert!(output_text(&xfconf_query(&scene, &["-p", "/unrelated"])).contains("preserve"));
    settings_choose(&scene, "icon-prefs", "section", 2);
    scene.until("Menus section selected", || {
        scene
            .state("icon-prefs")
            .is_some_and(|s| s["section"] == "Menus")
    });
    settings_property(&scene, "icon-prefs", "/windowlist-menu/show-all-workspaces");
    settings_focus(&scene, "icon-prefs", "boolean");
    key(&scene, &["space"]);
    settings_press(&scene, "icon-prefs", "apply");
    scene.until("Window list preference publishes a typed boolean", || {
        output_text(&xfconf_query(
            &scene,
            &["-p", "/windowlist-menu/show-all-workspaces"],
        ))
        .contains("false")
    });
    settings_press(&scene, "icon-prefs", "close");
    assert!(scene.wait_exit(child).success());
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_xd47_folder_preview_apply_all_workspace_switch_cancel_and_removed_binding() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    std::fs::create_dir_all(scene.root.join("Desktop")).unwrap();
    let mut wire = observe(&scene);
    root_set(
        &mut wire,
        "_NET_NUMBER_OF_DESKTOPS",
        "CARDINAL",
        X11PropertyData::from_words(vec![3]).unwrap(),
    );
    root_set(
        &mut wire,
        "_NET_CURRENT_DESKTOP",
        "CARDINAL",
        X11PropertyData::from_words(vec![0]).unwrap(),
    );
    let folder = scene.root.join("Wallpapers");
    std::fs::create_dir(&folder).unwrap();
    let red = folder.join("01 red.png");
    let blue = folder.join("02 blue.png");
    png(&red, [210, 20, 40]);
    png(&blue, [20, 40, 210]);
    let first = "/backdrop/screen0/monitorscreen/workspace0/last-image";
    good(xfconf_query(
        &scene,
        &[
            "-p",
            first,
            "-n",
            "-t",
            "string",
            "-s",
            red.to_str().unwrap(),
        ],
    ));
    let child = start_desktop_preferences(&mut scene, "wallpaper-prefs", "background");
    scene.until("Current wallpaper is a real decoded native preview", || {
        scene.state("wallpaper-prefs").is_some_and(|s| {
            s["preview"]["ready"] == true && s["preview"]["path"] == red.to_str().unwrap()
        })
    });
    settings_text(
        &scene,
        "wallpaper-prefs",
        "folder",
        folder.to_str().unwrap(),
    );
    settings_press(&scene, "wallpaper-prefs", "scan");
    scene.until("Folder catalog uses source-supported image files", || {
        scene
            .state("wallpaper-prefs")
            .is_some_and(|s| s["catalog"].as_array().is_some_and(|v| v.len() == 2))
    });
    settings_choose(&scene, "wallpaper-prefs", "images", 1);
    scene.until("Selected folder image preview finishes", || {
        scene.state("wallpaper-prefs").is_some_and(|s| {
            s["preview"]["ready"] == true && s["preview"]["path"] == blue.to_str().unwrap()
        })
    });
    settings_press(&scene, "wallpaper-prefs", "apply-image");
    scene.until(
        "Selected image publishes to the exact source binding",
        || output_text(&xfconf_query(&scene, &["-p", first])).contains(blue.to_str().unwrap()),
    );
    settings_choose(&scene, "wallpaper-prefs", "workspace", 2);
    scene.until(
        "Workspace binding changes without rewriting another workspace",
        || {
            scene
                .state("wallpaper-prefs")
                .is_some_and(|s| s["context"]["workspace"] == 2)
        },
    );
    settings_text(
        &scene,
        "wallpaper-prefs",
        "folder",
        folder.to_str().unwrap(),
    );
    settings_press(&scene, "wallpaper-prefs", "scan");
    scene.until("Second binding catalog ready", || {
        scene
            .state("wallpaper-prefs")
            .is_some_and(|s| s["catalog"].as_array().is_some_and(|v| v.len() == 2))
    });
    settings_choose(&scene, "wallpaper-prefs", "images", 0);
    scene.until("Second binding preview ready", || {
        scene
            .state("wallpaper-prefs")
            .is_some_and(|s| s["preview"]["ready"] == true)
    });
    settings_press(&scene, "wallpaper-prefs", "cancel-preview");
    assert!(output_text(&xfconf_query(&scene, &["-p", first])).contains(blue.to_str().unwrap()));
    assert!(
        !xfconf_query(
            &scene,
            &[
                "-p",
                "/backdrop/screen0/monitorscreen/workspace2/last-image"
            ]
        )
        .status
        .success()
    );
    settings_press(&scene, "wallpaper-prefs", "all-workspaces");
    scene.until("Apply-to-all uses shared workspace number and mode", || {
        output_text(&xfconf_query(
            &scene,
            &["-p", "/backdrop/single-workspace-number"],
        ))
        .contains("2")
            && output_text(&xfconf_query(
                &scene,
                &["-p", "/backdrop/single-workspace-mode"],
            ))
            .contains("true")
    });
    root_set(
        &mut wire,
        "_NET_NUMBER_OF_DESKTOPS",
        "CARDINAL",
        X11PropertyData::from_words(vec![1]).unwrap(),
    );
    scene.until("Removed selected workspace revokes its binding", || {
        scene.state("wallpaper-prefs").is_some_and(|s| {
            s["context"].is_null() && s["controls"]["apply-image"]["sensitive"] == false
        })
    });
    assert!(output_text(&xfconf_query(&scene, &["-p", first])).contains(blue.to_str().unwrap()));
    settings_press(&scene, "wallpaper-prefs", "close");
    assert!(scene.wait_exit(child).success());
}
#[test]
fn native_xd49_shortcut_editor_conflicts_cancel_external_changes_and_live_runtime() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    std::fs::create_dir_all(scene.root.join("Desktop")).unwrap();
    scene.start("shortcut-desktop", true);
    input_ready(&scene, "shortcut-desktop", 0);
    let child = start_desktop_preferences(&mut scene, "shortcut-prefs", "shortcuts");
    let path = "<Actions>/XfdesktopFileIconManager/create-folder";
    settings_shortcut(&scene, "shortcut-prefs", path);
    settings_text(&scene, "shortcut-prefs", "shortcut-text", "F9");
    settings_press(&scene, "shortcut-prefs", "save-shortcut");
    let file = scene.root.join("config/xfce4/desktop/accels.scm");
    scene.until("Literal source shortcut is atomically saved", || {
        std::fs::read_to_string(&file).is_ok_and(|s| s.contains(path) && s.contains("F9"))
    });
    let before = std::fs::read(&file).unwrap();
    settings_text(&scene, "shortcut-prefs", "shortcut-text", "F5");
    settings_press(&scene, "shortcut-prefs", "save-shortcut");
    scene.until("Conflicting shortcut preserves all old bindings", || {
        scene
            .state("shortcut-prefs")
            .is_some_and(|s| s["error"].as_str().is_some_and(|e| e.contains("conflict")))
    });
    assert_eq!(std::fs::read(&file).unwrap(), before);
    settings_text(&scene, "shortcut-prefs", "shortcut-text", "F10");
    let mut external = before.clone();
    external.extend_from_slice(b"(gtk_accel_path \"<Actions>/Other/untouched\" \"F8\")\n");
    std::fs::write(&file, &external).unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    settings_press(&scene, "shortcut-prefs", "save-shortcut");
    scene.until("Changed-on-disk shortcut draft is rejected", || {
        scene
            .state("shortcut-prefs")
            .is_some_and(|s| s["error"].as_str().is_some_and(|e| e.contains("changed")))
    });
    assert_eq!(std::fs::read(&file).unwrap(), external);
    settings_press(&scene, "shortcut-prefs", "reload");
    settings_shortcut(&scene, "shortcut-prefs", path);
    settings_text(&scene, "shortcut-prefs", "shortcut-text", "");
    settings_press(&scene, "shortcut-prefs", "reload");
    assert_eq!(std::fs::read(&file).unwrap(), external);
    settings_press(&scene, "shortcut-prefs", "close");
    assert!(scene.wait_exit(child).success());
    scene.until(
        "Live desktop imports the exact source accelerator written by preferences",
        || {
            scene.state("shortcut-desktop").is_some_and(|s| {
                s["desktop_actions"]["icons"][0]["scroll"]["shortcuts"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|b| b["path"] == path && b["key"] == "F9"))
            })
        },
    );
    focus_desktop(&scene, "shortcut-desktop");
    pointer(&scene, "shortcut-desktop", 400, 300);
    good(
        scene
            .command("xdotool")
            .args(["click", "1"])
            .output()
            .unwrap(),
    );
    std::thread::sleep(Duration::from_millis(250));
    // Match earlier native accelerator tests: Xvfb repeats F-key symbols at Alt levels.
    // Keycode 75 is the unmodified physical F9; xdotool's symbolic F9 may add Alt.
    key(&scene, &["75"]);
    creation_prompt_ready(&scene, "shortcut-desktop");
    key(&scene, &["Escape"]);
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}
#[test]
fn native_xd47_preferences_monitor_binding_and_hotplug_share_runtime_output_admission() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &scene.root.join("xorg"),
    );
    scene.display = server.name();
    server.tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY0",
            "--mode",
            "640x480",
            "--pos",
            "0x0",
            "--primary",
            "--output",
            "DUMMY1",
            "--mode",
            "640x480",
            "--pos",
            "640x0",
            "--fb",
            "1280x480",
        ],
    );
    let child = start_desktop_preferences(&mut scene, "monitor-prefs", "background");
    scene.until("Settings sees both selected-screen outputs", || {
        scene
            .state("monitor-prefs")
            .is_some_and(|s| s["outputs"].as_array().is_some_and(|v| v.len() == 2))
    });
    let state = scene.state("monitor-prefs").unwrap();
    let index = state["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .position(|m| m["connector"] == "DUMMY1")
        .unwrap();
    settings_choose(&scene, "monitor-prefs", "output", index);
    scene.until("Display selection binds literal connector identity", || {
        scene
            .state("monitor-prefs")
            .is_some_and(|s| s["context"]["connector"] == "DUMMY1")
    });
    let path = "/backdrop/screen0/monitorDUMMY1/workspace0/image-style";
    settings_property(&scene, "monitor-prefs", path);
    settings_choose(&scene, "monitor-prefs", "choice", 6);
    settings_press(&scene, "monitor-prefs", "apply");
    scene.until("Spanning is refused on a non-controller display", || {
        scene
            .state("monitor-prefs")
            .is_some_and(|s| s["error"].as_str().is_some_and(|e| e.contains("Spanning")))
    });
    assert!(!xfconf_query(&scene, &["-p", path]).status.success());
    server.tool_ok("xrandr", &["--output", "DUMMY1", "--off"]);
    scene.until(
        "Removed display revokes settings binding and preview apply",
        || {
            scene.state("monitor-prefs").is_some_and(|s| {
                s["context"].is_null()
                    && s["controls"]["apply"]["sensitive"] == false
                    && s["controls"]["apply-image"]["sensitive"] == false
            })
        },
    );
    assert!(!xfconf_query(&scene, &["-p", path]).status.success());
    settings_press(&scene, "monitor-prefs", "close");
    assert!(scene.wait_exit(child).success());
}

#[test]
fn native_xd50_accessible_selection_menu_states_and_tiny_preferences_keyboard_focus() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    for name in ["Résumé very long desktop label.txt", "Zulu.txt"] {
        std::fs::write(desktop.join(name), b"x").unwrap();
    }
    scene.start("access", true);
    scene.until("Named icon accessible objects", || {
        let files = visible_files(&scene, "access");
        files.len() == 2
            && files.iter().all(|(_, i)| {
                i["accessibility"]["name"] == i["label"] && i["accessibility"]["role"] == 25
            })
    });
    input_ready(&scene, "access", 2);
    focus_desktop(&scene, "access");
    std::thread::sleep(Duration::from_millis(200));
    key(&scene, &["Home"]);
    scene.until(
        "Keyboard selection appears in SDK accessibility state",
        || {
            visible_files(&scene, "access")
                .iter()
                .filter(|(_, i)| i["accessibility"]["selected"] == true)
                .count()
                == 1
        },
    );
    key(&scene, &["ctrl+a"]);
    scene.until(
        "Accessible multi-selection follows native selection",
        || {
            visible_files(&scene, "access")
                .iter()
                .filter(|(_, i)| i["accessibility"]["selected"] == true)
                .count()
                == 2
        },
    );
    std::fs::remove_file(desktop.join("Zulu.txt")).unwrap();
    scene.until("Removed accessible target retires with file model", || {
        visible_files(&scene, "access").len() == 1
    });
    good(scene.run(&["--menu"]));
    menu_ready(&scene, "access");
    scene.until(
        "Menu accessible names and roles reflect actual captions",
        || {
            scene.state("access").is_some_and(|s| {
                s["desktop_actions"]["menu"]["popups"][0]["items"]
                    .as_array()
                    .is_some_and(|items| {
                        items
                            .iter()
                            .filter(|i| i["caption"].as_str().is_some_and(|s| !s.is_empty()))
                            .all(|i| {
                                i["accessibility"]["name"] == i["caption"]
                                    && i["accessibility"]["role"] == 34
                                    && i["accessibility"]["sensitive"] == i["sensitive"]
                            })
                    })
            })
        },
    );
    key(&scene, &["Escape"]);
    let mut wire = observe(&scene);
    let _wm = menu_wm(&mut wire, 1);
    let area = atom(&mut wire, "_NET_WORKAREA").id();
    root_set(
        &mut wire,
        "_NET_SUPPORTED",
        "ATOM",
        X11PropertyData::from_words(vec![area]).unwrap(),
    );
    root_set(
        &mut wire,
        "_NET_WORKAREA",
        "CARDINAL",
        X11PropertyData::from_words(vec![0, 0, 320, 240]).unwrap(),
    );
    let prefs = start_desktop_preferences(&mut scene, "tiny-prefs", "icons");
    scene.until("Preferences fits tiny native workarea", || {
        let Some(s) = scene.state("tiny-prefs") else {
            return false;
        };
        let Some(id) = s["window"].as_u64() else {
            return false;
        };
        let g = wire
            .query_window_geometry(wire.peer_window(id as u32).unwrap())
            .unwrap()
            .geometry;
        g.width <= 320 && g.height <= 240
    });
    settings_focus(&scene, "tiny-prefs", "property");
    settings_choose(&scene, "tiny-prefs", "section", 2);
    settings_focus(&scene, "tiny-prefs", "close");
    let s = scene.state("tiny-prefs").unwrap();
    assert_eq!(s["controls"]["close"]["accessibility"]["name"], "Close");
    let b = s["controls"]["close"]["bounds"].as_array().unwrap();
    assert!(
        b[1].as_i64().unwrap() >= 0 && b[1].as_i64().unwrap() < 240,
        "Focused control revealed: {s}"
    );
    settings_press(&scene, "tiny-prefs", "close");
    assert!(scene.wait_exit(prefs).success());
    focus_desktop(&scene, "access");
    key(&scene, &["Home"]);
    scene.until(
        "Desktop keyboard cursor remains reachable after dialog closes",
        || {
            visible_files(&scene, "access")
                .iter()
                .any(|(_, i)| i["accessibility"]["selected"] == true)
        },
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

#[test]
fn native_xd51_five_exact_scales_mixed_outputs_keep_logical_cells_pixels_and_hit_targets() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    let server = fakes::FakeXorg::start_with_root(
        &[
            fakes::FakeXorgDevice::Keyboard,
            fakes::FakeXorgDevice::Mouse,
        ],
        &scene.root.join("xorg"),
    );
    scene.display = server.name();
    server.tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    server.tool_ok(
        "xrandr",
        &[
            "--output",
            "DUMMY0",
            "--mode",
            "640x480",
            "--pos",
            "0x0",
            "--primary",
            "--output",
            "DUMMY1",
            "--mode",
            "640x480",
            "--pos",
            "640x0",
            "--fb",
            "1280x480",
        ],
    );
    let desktop = scene.root.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let svg = scene.root.join("asset.svg");
    std::fs::write(&svg,br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#80c040"/></svg>"##).unwrap();
    std::fs::write(
        desktop.join("Density.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=Density\nExec=true\nIcon={}\n",
            svg.display()
        ),
    )
    .unwrap();
    let mut wire = observe(&scene);
    let outputs = wire.discover_outputs(&Default::default()).unwrap().outputs;
    let first = outputs.iter().find(|o| o.name == "DUMMY0").unwrap().id;
    let second = outputs.iter().find(|o| o.name == "DUMMY1").unwrap().id;
    wire.set_output_scale(second, hexface::ScaleFactor::new(5, 4).unwrap())
        .unwrap();
    wire.synchronize().unwrap();
    scene.start("density", true);
    let mut logical = None;
    let mut identity: Option<String> = None;
    for (n, d) in [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1), (1, 1)] {
        let scale = hexface::ScaleFactor::new(n, d).unwrap();
        wire.set_output_scale(first, scale).unwrap();
        wire.synchronize().unwrap();
        scene.until("Exact output scale and icon density converge", || {
            scene.state("density").is_some_and(|s| {
                s["surfaces"].as_array().is_some_and(|a| {
                    a.len() == 2
                        && a[0]["scale"]["numerator"] == n
                        && a[0]["scale"]["denominator"] == d
                        && a[1]["scale"]["numerator"] == 5
                        && a[1]["scale"]["denominator"] == 4
                }) && visible_files(&scene, "density").iter().any(|(_, i)| {
                    i["density"]["numerator"] == n && i["density"]["denominator"] == d
                })
            })
        });
        if let Some(id) = &identity {
            scene.until("Density changes preserve keyboard selection", || {
                selected(&scene, "density") == vec![id.clone()]
            });
        }
        let (output, item) = visible_files(&scene, "density").into_iter().next().unwrap();
        assert_eq!(output, "DUMMY0");
        let b = item["bounds"].as_array().unwrap();
        let size = [b[2].as_i64().unwrap(), b[3].as_i64().unwrap()];
        if let Some(expected) = logical {
            assert_eq!(size, expected);
        } else {
            logical = Some(size);
        }
        let expected = (32u32 * n).div_ceil(d);
        assert_eq!(item["density"]["physical_icon_edge"], expected);
        let s = scene.state("density").unwrap();
        let window = s["surfaces"][0]["id"].as_u64().unwrap();
        let x = scale
            .snap_edge(b[0].as_i64().unwrap() + b[2].as_i64().unwrap() / 2)
            .unwrap() as i32;
        let y = scale.snap_edge(b[1].as_i64().unwrap() + 12).unwrap() as i32;
        let px = scale.snap_edge(b[0].as_i64().unwrap() + 12).unwrap() as u32;
        scene.until(&format!("Current vector pixels at {n}/{d}"), || {
            scene
                .samples(window, &[(px, y as u32)])
                .is_some_and(|v| v[0] == [128, 192, 64])
        });
        good(
            scene
                .command("xdotool")
                .args([
                    "mousemove",
                    "--window",
                    &window.to_string(),
                    &x.to_string(),
                    &y.to_string(),
                    "click",
                    "1",
                ])
                .output()
                .unwrap(),
        );
        scene.until("Physical pointer resolves the same logical icon", || {
            selected(&scene, "density") == vec![item["id"].as_u64().unwrap().to_string()]
        });
        focus_desktop(&scene, "density");
        identity = Some(item["id"].as_u64().unwrap().to_string());
    }
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

#[test]
fn native_xd52_unsupported_color_metadata_is_recoverable_in_desktop_and_preview() {
    let mut scene = Scene::new();
    start_xfconf(&mut scene);
    std::fs::create_dir(scene.root.join("Desktop")).unwrap();
    let image = scene.root.join("bad-profile.jpg");
    // Recognizable APP2 ICC marker: the installed JPEG decoder cannot transform it.
    std::fs::write(
        &image,
        b"\xff\xd8\xff\xe2\0\x10ICC_PROFILE\0\x01\x01\xff\xd9",
    )
    .unwrap();
    let property = "/backdrop/screen0/monitorscreen/workspace0/last-image";
    good(xfconf_query(
        &scene,
        &[
            "-p",
            property,
            "-n",
            "-t",
            "string",
            "-s",
            image.to_str().unwrap(),
        ],
    ));
    good(xfconf_query(
        &scene,
        &[
            "-p",
            "/backdrop/screen0/monitorscreen/workspace0/image-style",
            "-n",
            "-t",
            "int",
            "-s",
            "3",
        ],
    ));
    scene.start("bad-color", true);
    scene.until(
        "Unsupported profile produces a color canvas without terminating desktop",
        || {
            scene.state("bad-color").is_some_and(|s| {
                s["active"] == true
                    && s["desktop_actions"]["wallpaper"]["images"]
                        .as_array()
                        .is_some_and(|a| {
                            a.iter().any(|i| {
                                i["state"] == "color-canvas"
                                    && i["error"]
                                        .as_str()
                                        .is_some_and(|e| e.contains("JPEG embedded ICC"))
                            })
                        })
            })
        },
    );
    let prefs = start_desktop_preferences(&mut scene, "bad-preview", "background");
    scene.until(
        "Preferences reports rejected metadata without terminating",
        || {
            scene.state("bad-preview").is_some_and(|s| {
                s["preview"]["ready"] == false
                    && s["error"]
                        .as_str()
                        .is_some_and(|e| e.contains("JPEG embedded ICC"))
            })
        },
    );
    assert!(scene.children[prefs].try_wait().unwrap().is_none());
    png(&image, [80, 120, 160]);
    scene.until(
        "Valid replacement recovers wallpaper without restart",
        || {
            scene.state("bad-color").is_some_and(|s| {
                s["desktop_actions"]["wallpaper"]["images"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|i| i["state"] == "loaded"))
            })
        },
    );
    scene.until(
        "Valid replacement recovers native preview without restart",
        || {
            scene
                .state("bad-preview")
                .is_some_and(|s| s["preview"]["ready"] == true)
        },
    );
    std::fs::write(
        &image,
        include_bytes!("fixtures/hex-desktop-unsupported-icc.png"),
    )
    .unwrap();
    scene.until("Unsupported PNG intent is an inline preview error", || {
        scene.state("bad-preview").is_some_and(|s| {
            s["preview"]["ready"] == false && s["error"].as_str().is_some_and(|e| e.contains("ICC"))
        })
    });
    assert!(scene.children[prefs].try_wait().unwrap().is_none());
    assert!(scene.children[1].try_wait().unwrap().is_none());
    png(&image, [80, 120, 160]);
    scene.until("Preview recovers again after rejected PNG metadata", || {
        scene
            .state("bad-preview")
            .is_some_and(|s| s["preview"]["ready"] == true)
    });
    settings_press(&scene, "bad-preview", "close");
    assert!(scene.wait_exit(prefs).success());
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

fn managed_desktop_fixture(scene: &Scene) -> hexface::session_manager::ManagedSessionInstallation {
    use hexface::{
        desktop_installation::DesktopComponentInstallation,
        session_manager::ManagedSessionInstallation,
    };
    let managed = ManagedSessionInstallation::new(
        DesktopComponentInstallation::new(
            &scene.root.join("prefix space"),
            &scene.root.join("config"),
            &scene.root.join("data"),
            &scene.root.join("scales.json"),
        )
        .unwrap(),
    );
    managed
        .install(
            std::path::Path::new(env!("CARGO_BIN_EXE_hextk-desktop-session")),
            None,
        )
        .unwrap();
    managed
}
#[test]
fn native_xd53_managed_alias_launches_one_desktop_and_native_settings_and_queries_are_headless() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    std::fs::create_dir(scene.root.join("Desktop")).unwrap();
    let managed = managed_desktop_fixture(&scene);
    let bin = managed.desktop_deployment().bin().to_owned();
    for flag in ["--help", "--version", "--capabilities"] {
        let out = scene
            .command(bin.join("xfdesktop").to_str().unwrap())
            .arg(flag)
            .env_remove("DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .output()
            .unwrap();
        good(out);
    }
    assert!(!scene.has_owner("org.xfce.xfdesktop"));
    let path = scene.root.join("managed-desktop.json");
    let child = scene
        .command(bin.join("xfdesktop").to_str().unwrap())
        .args([
            "--display",
            &scene.display,
            "--duration",
            "60",
            "--status-file",
        ])
        .arg(&path)
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(scene.root.join("managed-desktop.log")).unwrap())
        .spawn()
        .unwrap();
    let desktop_index = scene.children.len();
    scene.children.push(child);
    scene.until("Managed alias starts the new desktop component", || {
        scene.state("managed-desktop").is_some_and(|s| {
            s["active"] == true && s["surfaces"].as_array().is_some_and(|a| a.len() == 1)
        })
    });
    assert!(
        !scene
            .command(bin.join("xfdesktop").to_str().unwrap())
            .args(["--display", &scene.display])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(managed.uninstall().is_err());
    let child = scene
        .command(bin.join("xfdesktop-settings").to_str().unwrap())
        .args([
            "--display",
            &scene.display,
            "--duration",
            "60",
            "--status-file",
        ])
        .arg(scene.root.join("managed-settings.json"))
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(scene.root.join("managed-settings.log")).unwrap())
        .spawn()
        .unwrap();
    let settings_index = scene.children.len();
    scene.children.push(child);
    scene.until(
        "Managed settings alias opens the new preferences with shared capabilities",
        || {
            scene.state("managed-settings").is_some_and(|s| {
                s["window"].as_u64().is_some()
                    && s["settings"]["owner"]
                        .as_str()
                        .is_some_and(|o| o.starts_with(':'))
                    && s["properties"].as_array().is_some_and(|p| !p.is_empty())
                    && s["capability_manifest"]["features"].is_array()
            })
        },
    );
    settings_press(&scene, "managed-settings", "close");
    scene.until("Native settings close response destroys its window", || {
        let s = scene.state("managed-settings").unwrap();
        let Some(id) = s["window"].as_u64() else {
            return true;
        };
        let mut x = observe(&scene);
        x.query_window_geometry(x.peer_window(id as u32).unwrap())
            .is_err()
    });
    assert!(scene.wait_exit(settings_index).success());
    good(
        scene
            .command(bin.join("xfdesktop").to_str().unwrap())
            .args(["--quit", "--display", &scene.display])
            .output()
            .unwrap(),
    );
    assert!(scene.wait_exit(desktop_index).success());
    scene.until("Managed desktop releases ownership", || {
        !scene.has_owner("org.xfce.xfdesktop")
    });
    managed.uninstall().unwrap();
}
#[test]
fn native_xd53_retained_selection_is_explicit_refuses_current_owner_and_preserves_remote_commands()
{
    use hexface::hex_desktop::installation::DesktopBackend;
    let mut scene = Scene::new();
    input_settings(&mut scene);
    std::fs::create_dir(scene.root.join("Desktop")).unwrap();
    let managed = managed_desktop_fixture(&scene);
    let bin = managed.desktop_deployment().bin().to_owned();
    // An external executable fixture implements xfdesktop's owner/command protocol; this tests
    // routing and ownership, without claiming a full upstream-engine differential comparison.
    let retained = scene.root.join("external-desktop");
    std::fs::copy(PROGRAM, &retained).unwrap();
    managed
        .select_desktop_backend(DesktopBackend::Retained, Some(&retained), None)
        .unwrap();
    let mut wire = observe(&scene);
    let foreign = peer(&mut wire);
    let (kind, atoms) = (atom(&mut wire, "_NET_WM_WINDOW_TYPE"), atom(&mut wire, "ATOM"));
    let desktop = atom(&mut wire, "_NET_WM_WINDOW_TYPE_DESKTOP").id();
    let desktop = X11PropertyData::from_words(vec![desktop]).unwrap();
    let owner = wire.peer_window(foreign.id()).unwrap();
    wire.change_peer_property(owner, kind, atoms, &desktop)
        .unwrap();
    root_set(
        &mut wire,
        "NAUTILUS_DESKTOP_WINDOW_ID",
        "WINDOW",
        X11PropertyData::from_words(vec![foreign.id()]).unwrap(),
    );
    assert!(
        !scene
            .command(bin.join("xfdesktop").to_str().unwrap())
            .args(["--display", &scene.display])
            .output()
            .unwrap()
            .status
            .success()
    );
    root_set(
        &mut wire,
        "NAUTILUS_DESKTOP_WINDOW_ID",
        "WINDOW",
        X11PropertyData::from_words(vec![0]).unwrap(),
    );
    scene.start("native-owner", true);
    scene.until("Native owner active", || {
        scene
            .state("native-owner")
            .is_some_and(|s| s["active"] == true)
    });

    assert!(
        !scene
            .command(bin.join("xfdesktop").to_str().unwrap())
            .args(["--display", &scene.display])
            .output()
            .unwrap()
            .status
            .success()
    );
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
    let run = || {
        scene
            .command(bin.join("xfdesktop").to_str().unwrap())
            .args([
                "--display",
                &scene.display,
                "--duration",
                "60",
                "--status-file",
            ])
            .arg(scene.root.join("retained-role.json"))
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(scene.root.join("retained-role.log")).unwrap())
            .spawn()
            .unwrap()
    };
    let child = run();
    let index = scene.children.len();
    scene.children.push(child);
    scene.until(
        "Selected external desktop obtains its own current owner",
        || {
            scene
                .state("retained-role")
                .is_some_and(|s| s["active"] == true)
        },
    );
    good(
        scene
            .command(bin.join("xfdesktop").to_str().unwrap())
            .args(["--quit", "--display", &scene.display])
            .output()
            .unwrap(),
    );
    assert!(scene.wait_exit(index).success());
    managed
        .select_desktop_backend(DesktopBackend::Native, None, None)
        .unwrap();
    managed.uninstall().unwrap();
}
#[test]
fn native_xd55_manifest_tracks_modes_and_replaced_backends_without_claiming_unknown_support() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    std::fs::create_dir(scene.root.join("Desktop")).unwrap();
    let backend = NativeFileManager::start(&scene);
    scene.start("capabilities", true);
    let record = |s: Value, id: &str| {
        s["capability_manifest"]["features"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()
            .clone()
    };
    scene.until(
        "Typed runtime inventory admits current local surfaces",
        || {
            scene
                .state("capabilities")
                .is_some_and(|s| record(s, "x11")["available"] == true)
        },
    );
    scene.until(
        "File backend owner presence remains unqualified availability",
        || {
            scene.state("capabilities").is_some_and(|s| {
                let r = record(s, "file-manager");
                r["owner"].as_str().is_some() && r["available"].is_null()
            })
        },
    );
    let s = scene.state("capabilities").unwrap();
    assert_eq!(record(s.clone(), "wayland")["implemented"], true);
    assert_eq!(record(s.clone(), "wayland")["enabled"], false);
    assert_eq!(record(s.clone(), "wayland")["available"], false);
    for id in ["webp", "thunarx-binary-plugins", "atspi-bus-bridge"] {
        let r = record(s.clone(), id);
        assert_eq!(r["implemented"], false);
        assert_eq!(r["available"], false);
    }
    good(xfconf_query(
        &scene,
        &["-p", "/desktop-icons/style", "-n", "-t", "int", "-s", "0"],
    ));
    scene.until(
        "Mode intent disables file features independently of implementation",
        || {
            scene.state("capabilities").is_some_and(|s| {
                let r = record(s, "file-icons");
                r["implemented"] == true && r["enabled"] == false && r["available"] == false
            })
        },
    );
    drop(backend);
    good(xfconf_query(
        &scene,
        &["-p", "/desktop-icons/style", "-s", "2"],
    ));
    scene.until("Retired backend owner is not retained as available", || {
        scene.state("capabilities").is_some_and(|s| {
            let r = record(s, "file-manager");
            r["owner"].is_null() && r["available"] != true
        })
    });
    good(scene.run(&["--quit"]));
    assert!(scene.wait_exit(1).success());
}

#[test]
fn native_xd53_managed_session_components_supervise_one_desktop_and_release_its_lease() {
    let mut scene = Scene::new();
    input_settings(&mut scene);
    std::fs::create_dir(scene.root.join("Desktop")).unwrap();
    let managed = managed_desktop_fixture(&scene);
    let child = scene
        .command(managed.desktop().executable().to_str().unwrap())
        .args(["--session", "--display", &scene.display, "--config"])
        .arg(scene.root.join("scales.json"))
        .args(["--duration", "60", "--status-file"])
        .arg(scene.root.join("coordinated.json"))
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(scene.root.join("coordinated.log")).unwrap())
        .spawn()
        .unwrap();
    let index = scene.children.len();
    scene.children.push(child);
    scene.until(
        "Managed login coordinator starts a single new desktop",
        || {
            scene.state("coordinated").is_some_and(|s| {
                s["active"] == true && s["surfaces"].as_array().is_some_and(|a| a.len() == 1)
            })
        },
    );
    assert!(scene.has_owner("org.freedesktop.Notifications"));
    assert!(managed.uninstall().is_err());
    good(scene.run(&["--quit"]));
    scene.until(
        "Desktop quit keeps the independent notifications component alive",
        || {
            !scene.has_owner("org.xfce.xfdesktop")
                && scene.has_owner("org.freedesktop.Notifications")
        },
    );
    assert!(scene.children[index].try_wait().unwrap().is_none());
    let status = scene
        .command("kill")
        .args(["-TERM", &scene.children[index].id().to_string()])
        .output()
        .unwrap();
    good(status);
    assert!(scene.wait_exit(index).success());
    scene.until(
        "Coordinated teardown retires the desktop and notification owners",
        || {
            !scene.has_owner("org.xfce.xfdesktop")
                && !scene.has_owner("org.freedesktop.Notifications")
        },
    );
    managed.uninstall().unwrap();
}

#[test]
fn native_xd56_bus_loss_retires_owned_work_preserves_data_and_allows_a_fresh_generation() {
    let mut scene = Scene::new();
    std::fs::create_dir_all(scene.root.join("Desktop")).unwrap();
    let user = scene.root.join("Desktop/keep.txt");
    std::fs::write(&user, b"last complete user data").unwrap();
    scene.start("lost-bus", true);
    scene.until("Desktop and file model ready", || {
        scene.state("lost-bus").is_some_and(|s| {
            s["active"] == true && s["desktop_actions"]["positions"]["loaded"] == true
        })
    });
    let mut x = observe(&scene);
    scene.bus.kill().unwrap();
    let _ = scene.bus.wait();
    assert!(!scene.wait_exit(0).success());
    let stopped = scene.state("lost-bus").unwrap();
    assert_eq!(stopped["phase"], "stopped");
    assert_eq!(stopped["lifecycle"]["cleanup_runs"], 1);
    assert!(stopped["lifecycle"]["error"].as_str().is_some());
    assert_eq!(stopped["desktop_actions"]["retirement"]["complete"], true);
    assert_eq!(
        stopped["desktop_actions"]["retirement"]["callbacks_fenced"],
        true
    );
    assert_eq!(stopped["surfaces"].as_array().unwrap().len(), 0);
    assert_eq!(selection(&mut x, "_NET_DESKTOP_MANAGER_S0"), None);
    assert_eq!(selection(&mut x, "XFDESKTOP_SELECTION_0"), None);
    assert_eq!(std::fs::read(&user).unwrap(), b"last complete user data");
    let mut bus = Command::new("dbus-daemon")
        .args(["--nofork", "--print-address=1"])
        .arg(format!(
            "--config-file={}",
            scene.root.join("bus.conf").display()
        ))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut address = String::new();
    BufReader::new(bus.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    scene.bus = bus;
    scene.address = address.trim().into();
    scene.start("fresh", true);
    scene.until("Fresh owner starts after retirement", || {
        scene.state("fresh").is_some_and(|s| s["active"] == true)
    });
    good(scene.run(&["-Q"]));
    assert!(scene.wait_exit(1).success());
    assert_eq!(
        scene.state("fresh").unwrap()["lifecycle"]["cleanup_runs"],
        1
    );
    assert_eq!(std::fs::read(&user).unwrap(), b"last complete user data");
}

#[test]
fn native_xd56_display_loss_reports_recoverable_retirement_without_panicking_or_rewriting_user_data()
 {
    let mut scene = Scene::new();
    let user = scene.root.join("preserved-layout-original");
    std::fs::write(&user, b"preserve even when the display disappears").unwrap();
    scene.start("display-lost", true);
    scene.until("Desktop ready", || {
        scene
            .state("display-lost")
            .is_some_and(|s| s["active"] == true)
    });
    scene.server.kill().unwrap();
    let _ = scene.server.wait();
    assert!(!scene.wait_exit(0).success());
    let log = std::fs::read_to_string(scene.root.join("display-lost.log")).unwrap();
    assert!(!log.contains("panicked"), "{log}");
    let stopped = scene.state("display-lost").unwrap();
    assert_eq!(stopped["phase"], "stopped");
    assert_eq!(stopped["lifecycle"]["cleanup_runs"], 1);
    assert_eq!(stopped["desktop_actions"]["retirement"]["complete"], true);
    assert_eq!(
        std::fs::read(user).unwrap(),
        b"preserve even when the display disappears"
    );
}

#[test]
fn native_xd56_independent_upstream_and_rust_lifecycle_traces_have_explicit_reference_versions() {
    let upstream =
        std::env::var("HEX_DESKTOP_REFERENCE").unwrap_or_else(|_| "/usr/bin/xfdesktop".into());
    assert!(std::path::Path::new(&upstream).is_absolute());
    let mut traces = vec![];
    for (engine, program) in [("installed-upstream", upstream.as_str()), ("rust", PROGRAM)] {
        let mut scene = Scene::new();
        std::fs::create_dir_all(scene.root.join("Desktop")).unwrap();
        let sentinel = scene.root.join("Desktop/acceptance.txt");
        std::fs::write(&sentinel, b"independent user data").unwrap();
        let hash = Command::new("sha256sum").arg(program).output().unwrap();
        good(hash.clone());
        let digest = String::from_utf8(hash.stdout)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .to_string();
        let version = scene.command(program).arg("--version").output().unwrap();
        assert!(version.status.success(), "{}", output_text(&version));
        let mut headless = vec![];
        for flag in ["--help", "--version"] {
            let output = scene
                .command(program)
                .arg(flag)
                .env_remove("DISPLAY")
                .env(
                    "DBUS_SESSION_BUS_ADDRESS",
                    "unix:path=/nonexistent-xd56-private-bus",
                )
                .output()
                .unwrap();
            headless.push(serde_json::json!({"flag":flag,"success":output.status.success()}));
        }
        start_xfconf(&mut scene);
        let log = std::fs::File::create(scene.root.join("reference.log")).unwrap();
        scene.children.push(
            scene
                .command(program)
                .arg("--disable-wm-check")
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .spawn()
                .unwrap(),
        );
        let desktop = scene.children.len() - 1;
        let mut x = observe(&scene);
        scene.until("Independent engine claims the desktop", || {
            scene.has_owner("org.xfce.xfdesktop")
                && selection(&mut x, "XFDESKTOP_SELECTION_0").is_some()
        });
        let owner = selection(&mut x, "XFDESKTOP_SELECTION_0").unwrap();
        good(scene.command(program).arg("--reload").output().unwrap());
        assert_eq!(selection(&mut x, "XFDESKTOP_SELECTION_0"), Some(owner));
        good(scene.command(program).arg("--quit").output().unwrap());
        assert!(scene.wait_exit(desktop).success());
        assert_eq!(selection(&mut x, "XFDESKTOP_SELECTION_0"), None);
        assert_eq!(selection(&mut x, "_NET_DESKTOP_MANAGER_S0"), None);
        scene.until("Service released", || {
            !scene.has_owner("org.xfce.xfdesktop")
        });
        assert_eq!(std::fs::read(sentinel).unwrap(), b"independent user data");
        traces.push(serde_json::json!({"engine":engine,"executable":program,"sha256":digest,
            "version":output_text(&version),"headless_information":headless,
            "assertions":["one-private-desktop-owner","reload-retains-selection","quit-releases-selections-and-service","user-data-preserved"],
            "isolation":"private Xvfb, session bus, Xfconf and temporary XDG roots"}));
    }
    if let Ok(path) = std::env::var("HEX_DESKTOP_ACCEPTANCE_TRACE") {
        std::fs::write(path,serde_json::to_vec_pretty(&serde_json::json!({"schema_version":1,"scope":"bounded lifecycle trace; installed upstream version is explicit, not frozen-source executable equivalence","traces":traces})).unwrap()).unwrap();
    }
}

#[test]
fn native_xd56_final_position_failure_is_visible_and_preserves_the_complete_preimage() {
    let mut scene = Scene::new();
    std::fs::create_dir_all(scene.root.join("Desktop")).unwrap();
    std::fs::write(scene.root.join("Desktop/keep.txt"), b"user content").unwrap();
    let directory = scene.root.join("config/xfce4/desktop");
    std::fs::create_dir_all(&directory).unwrap();
    let positions = directory.join("icons.screen0.yaml");
    let before = hexface::hex_desktop::icon_positions::Document::default()
        .encode()
        .unwrap();
    std::fs::write(&positions, &before).unwrap();
    let foreign = directory.join(".icons.screen0.yaml.hexface-lock");
    std::fs::write(&foreign, b"independent writer").unwrap();
    scene.start("save-failed", true);
    scene.until("Layout candidate is admitted", || {
        scene.state("save-failed").is_some_and(|s| {
            s["desktop_actions"]["positions"]["loaded"] == true
                && s["desktop_actions"]["icons"][0]["items"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|i| i["name"] == "keep.txt"))
        })
    });
    good(scene.run(&["-Q"]));
    assert!(scene.wait_exit(0).success());
    let stopped = scene.state("save-failed").unwrap();
    assert_eq!(stopped["desktop_actions"]["retirement"]["complete"], true);
    assert!(
        stopped["desktop_actions"]["positions"]["error"]
            .as_str()
            .is_some()
    );
    assert_eq!(stopped["desktop_actions"]["positions"]["read_only"], true);
    assert_eq!(std::fs::read(&positions).unwrap(), before);
    assert_eq!(std::fs::read(&foreign).unwrap(), b"independent writer");
    std::fs::remove_file(foreign).unwrap();
    scene.start("save-recovered", true);
    scene.until("Fresh generation recomputes the layout", || {
        scene.state("save-recovered").is_some_and(|s| {
            s["desktop_actions"]["icons"][0]["items"]
                .as_array()
                .is_some_and(|a| a.iter().any(|i| i["name"] == "keep.txt"))
        })
    });
    good(scene.run(&["-Q"]));
    assert!(scene.wait_exit(1).success());
    assert_ne!(std::fs::read(positions).unwrap(), before);
    assert_eq!(
        std::fs::read(scene.root.join("Desktop/keep.txt")).unwrap(),
        b"user content"
    );
}
