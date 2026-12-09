//! Module: hexface.tests.hexdesktop_native
//! Purpose: Exercise real desktop-only startup, command ownership and GApplication wire clients.
//! Created: 2026-12-09
//! Architecture: Private Xvfb/D-Bus and temporary XDG roots isolate effects. Independent gdbus
//! and xprop observe service behavior and native desktop windows; no host desktop is changed.
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
const PROGRAM: &str = env!("CARGO_BIN_EXE_hexdesktop");
const DEADLINE: Duration = Duration::from_secs(15);
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Scene {
    root: PathBuf,
    server: Child,
    bus: Child,
    address: String,
    display: String,
    children: Vec<Child>,
}
impl Scene {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "hexdesktop-native-{}-{}",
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
        let mut server = Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                "800x600x24",
                "-nolisten",
                "tcp",
            ])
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
                "unix:path=/nonexistent-hexdesktop-test-system-bus",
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
            assert!(Instant::now() < deadline, "Desktop process did not exit");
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
                "{message}\n{}",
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
    fn activate(&self, name: &str, parameter: &str) -> Output {
        self.remote("org.gtk.Actions.Activate", &[name, parameter, "{}"])
    }
    fn center_pixel(&self, window: u64) -> [u8; 3] {
        let capture = self
            .command("xwd")
            .args(["-silent", "-id", &window.to_string()])
            .output()
            .unwrap();
        assert!(capture.status.success());
        let bytes = capture.stdout;
        let word = |i: usize| u32::from_be_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!(word(11), 32);
        let offset = word(0) as usize + word(19) as usize * 12;
        let center = offset + word(5) as usize / 2 * word(12) as usize + word(4) as usize / 2 * 4;
        let pixel = u32::from_le_bytes(bytes[center..center + 4].try_into().unwrap());
        [14, 15, 16].map(|i| {
            let mask = word(i);
            ((pixel & mask) >> mask.trailing_zeros()) as u8
        })
    }
    fn last(&self, label: &str, action: &str, completed: bool) -> bool {
        self.state(label).is_some_and(|v| {
            v["commands"]
                .as_array()
                .and_then(|a| a.last())
                .is_some_and(|a| a["action"] == action && a["completed"] == completed)
        })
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
                "unix:path=/nonexistent-hexdesktop-test-bus",
            )
            .arg(flag)
            .output()
            .unwrap();
        assert!(result.status.success(), "{}", output_text(&result));
        assert!(output_text(&result).contains("Hexdesktop"));
    }
    for action in ["-Q", "-R", "-N", "-M", "-W", "-A"] {
        let result = scene.run(&[action]);
        assert!(!result.status.success());
        assert!(output_text(&result).contains("not running"));
        assert!(!scene.has_owner("org.xfce.xfdesktop"));
    }
    let wayland = scene.run(&["--backend=wayland"]);
    assert!(!wayland.status.success());
    assert!(output_text(&wayland).contains("Native Wayland is not implemented"));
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
        scene.center_pixel(id.parse().unwrap()) == [0x25, 0x3b, 0x53]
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
    for (action, parameter, expected) in [
        ("next", "[]", "XD13"),
        ("menu", "[<true>]", "XD45"),
        ("menu", "[<false>]", "XD46"),
        ("arrange", "[]", "XD21"),
    ] {
        let output = scene.activate(action, parameter);
        assert!(!output.status.success());
        assert!(
            output_text(&output).contains(expected),
            "{}",
            output_text(&output)
        );
        scene.until("Missing desktop action is explicitly rejected", || {
            scene.last("first", action, false)
        });
    }
    let arguments = ["hexdesktop", "--disable-debug"]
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
