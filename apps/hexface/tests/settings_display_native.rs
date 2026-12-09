//! Module: hexface.tests.settings_display_native
//! Purpose: Exercise settings discovery and display Keep/Revert through real native controls.
//! Created: 2026-12-07
//! Architecture: Private dummy Xorg, private D-Bus and temporary XDG roots isolate all effects;
//! independent xrandr and argument-recording fixtures observe the native application.
extern crate hexface as hex_toolkit;
#[path = "../../../tests/verify_gdk/fakes.rs"]
mod fakes;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
const PROGRAM: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
const DEADLINE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(30);
const INPUT_SETTLE: Duration = Duration::from_millis(300);
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    directory: PathBuf,
    server: fakes::FakeXorg,
    bus: Child,
    address: String,
    app: Option<Child>,
    status: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!(
            "hexface-settings-display-native-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        for p in ["data/applications", "config", "cache", "runtime", "empty"] {
            std::fs::create_dir_all(directory.join(p)).unwrap();
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            directory.join("runtime"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let server = fakes::FakeXorg::start_with_root(
            &[
                fakes::FakeXorgDevice::Keyboard,
                fakes::FakeXorgDevice::Mouse,
            ],
            &directory.join("server"),
        );
        server.tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
        server.tool_ok(
            "xrandr",
            &[
                "--output", "DUMMY0", "--mode", "640x480", "--pos", "0x0", "--output", "DUMMY1",
                "--mode", "640x480", "--pos", "640x0", "--fb", "1280x480",
            ],
        );
        let config = directory.join("bus.conf");
        std::fs::write(&config,format!("<busconfig><type>session</type><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth><apparmor mode=\"disabled\"/><policy context=\"default\"><allow send_destination=\"*\"/><allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",directory.display())).unwrap();
        let mut bus = Command::new("dbus-daemon")
            .args(["--nofork", "--print-address=1"])
            .arg(format!("--config-file={}", config.display()))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(bus.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let status = directory.join("status.json");
        Self {
            directory,
            server,
            bus,
            address: address.trim().into(),
            app: None,
            status,
        }
    }

    fn scale(&self, numerator: u32, denominator: u32) {
        use hexface::x11::*;
        let mut x = X11Connection::connect(
            X11Display::parse(&self.server.name()).unwrap(),
            None,
            DEADLINE,
        )
        .unwrap();
        let outputs = x.discover_outputs(&Default::default()).unwrap().outputs;
        for output in outputs {
            x.set_output_scale(
                output.id,
                hexface::ScaleFactor::new(numerator, denominator).unwrap(),
            )
            .unwrap();
        }
        x.synchronize().unwrap();
    }

    fn start(&mut self, role: &str) {
        let log = std::fs::File::create(self.directory.join("app.log")).unwrap();
        self.app = Some(
            Command::new(PROGRAM)
                .arg(role)
                .args([
                    "--duration",
                    "90",
                    "--display",
                    &self.server.name(),
                    "--config",
                ])
                .arg(self.directory.join("scales.json"))
                .arg("--status-file")
                .arg(&self.status)
                .env("DISPLAY", self.server.name())
                .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
                .env(
                    "DBUS_SYSTEM_BUS_ADDRESS",
                    "unix:path=/nonexistent-hexface-display-system-bus",
                )
                .env("XDG_CONFIG_HOME", self.directory.join("config"))
                .env("XDG_CONFIG_DIRS", self.directory.join("empty"))
                .env("XDG_DATA_HOME", self.directory.join("data"))
                .env("XDG_DATA_DIRS", self.directory.join("empty"))
                .env("XDG_CACHE_HOME", self.directory.join("cache"))
                .env("XDG_RUNTIME_DIR", self.directory.join("runtime"))
                .env("LP_NUM_THREADS", "2")
                .env("VK_DRIVER_FILES", "/usr/share/vulkan/icd.d/lvp_icd.json")
                .env("VK_ICD_FILENAMES", "/usr/share/vulkan/icd.d/lvp_icd.json")
                .env("LIBGL_ALWAYS_SOFTWARE", "1")
                .env("GALLIUM_DRIVER", "llvmpipe")
                .env_remove("XAUTHORITY")
                .env_remove("WAYLAND_DISPLAY")
                .env_remove("SESSION_MANAGER")
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .spawn()
                .unwrap(),
        );
    }

    fn state(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&std::fs::read(&self.status).ok()?).ok()
    }

    fn widget(&self, name: &str) -> Option<serde_json::Value> {
        self.state()?["dialogs"]
            .as_array()?
            .iter()
            .flat_map(|d| d["widgets"].as_array().into_iter().flatten())
            .find(|w| w["name"] == name)
            .cloned()
    }

    fn until(&self, message: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + DEADLINE;
        while !condition() {
            assert!(
                Instant::now() < deadline,
                "{message}\n{}\n{:?}",
                std::fs::read_to_string(self.directory.join("app.log")).unwrap_or_default(),
                self.state()
            );
            std::thread::sleep(POLL);
        }
    }

    fn click(&self, name: &str) {
        // Use one diagnostic publication for bounds and density. Hover must finish a frame
        // before press/release; pending confirmation also resizes this native window.
        let target = || {
            let state = self.state()?;
            let dialog = state["dialogs"].as_array()?.iter().find(|dialog| {
                dialog["widgets"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|widget| widget["name"] == name))
            })?;
            let widget = dialog["widgets"]
                .as_array()?
                .iter()
                .find(|w| w["name"] == name)?;
            Some(
                serde_json::json!({"id":dialog["id"],"scale":dialog["scale"],"bounds":widget["bounds"]}),
            )
        };
        let mut item = target().unwrap();
        let window = item["id"].as_u64().unwrap().to_string();
        self.server
            .tool_ok("xdotool", &["windowfocus", "--sync", &window]);
        let hover = |item: &serde_json::Value| {
            let b = &item["bounds"];
            let n = item["scale"]["numerator"].as_i64().unwrap();
            let d = item["scale"]["denominator"].as_i64().unwrap();
            self.server.tool_ok(
                "xdotool",
                &[
                    "mousemove",
                    "--window",
                    &window,
                    &((b[0].as_i64().unwrap() + b[2].as_i64().unwrap() / 2) * n / d).to_string(),
                    &((b[1].as_i64().unwrap() + b[3].as_i64().unwrap() / 2) * n / d).to_string(),
                ],
            );
        };
        hover(&item);
        let mut unchanged = Instant::now();
        self.until("native hover allocation settled", || {
            let next = target().unwrap();
            if next != item {
                item = next;
                hover(&item);
                unchanged = Instant::now();
            }
            unchanged.elapsed() >= INPUT_SETTLE
        });
        self.server.tool_ok("xdotool", &["click", "1"]);
    }

    fn tab_to(&self, name: &str) {
        let window = self.state().unwrap()["dialogs"][0]["id"]
            .as_u64()
            .unwrap()
            .to_string();
        self.server
            .tool_ok("xdotool", &["windowfocus", "--sync", &window]);
        std::thread::sleep(Duration::from_millis(550));
        for _ in 0..40 {
            if self.state().is_some_and(|s| {
                s["dialogs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|d| d["focus"] == name || d["focus_owner"] == name)
            }) {
                return;
            }
            self.server.tool_ok("xdotool", &["key", "Tab"]);
            std::thread::sleep(Duration::from_millis(550));
        }
        panic!("{name} was not keyboard reachable: {:?}", self.state());
    }

    fn edit(&self, name: &str, value: &str) {
        self.click(name);
        self.server.tool_ok("xdotool", &["key", "ctrl+a"]);
        self.server
            .tool_ok("xdotool", &["type", "--clearmodifiers", value]);
    }

    fn dimensions(&self) -> String {
        self.server.tool_ok("xrandr", &["--query"])
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(app) = &mut self.app {
            let _ = app.kill();
            let _ = app.wait();
        }
        let _ = self.bus.kill();
        let _ = self.bus.wait();
        if std::thread::panicking() {
            eprintln!(
                "native log: {}",
                std::fs::read_to_string(self.directory.join("app.log")).unwrap_or_default()
            );
        }
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

#[test]
fn native_settings_manager_discovers_filters_launches_standalone_and_observes_removal() {
    let mut f = Fixture::new();
    let script = f.directory.join("launch.sh");
    let marker = f.directory.join("launched");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \\\"$@\\\" > '{}'\n",
            marker.display()
        )
        .replace("\\\"", "\""),
    )
    .unwrap();
    let entry = f.directory.join("data/applications/live-settings.desktop");
    std::fs::write(&entry,format!("[Desktop Entry]\nType=Application\nName=Unique Fixture Module\nComment=Discoverable native test\nKeywords=distinct;keyword;\nExec=/bin/sh \"{}\" \"quoted argument\"\nCategories=Settings;X-XFCE-HardwareSettings;\nX-XfcePluggable=true\n",script.display())).unwrap();
    f.scale(5, 4);
    f.start("--settings-manager");
    f.until("registry settings module displayed", || {
        f.widget("settings-module-live-settings.desktop").is_some()
    });
    f.edit("settings-manager-category", "Personal");
    f.until("category filter hides hardware module", || {
        f.widget("settings-module-live-settings.desktop")
            .is_some_and(|w| w["visible"] == false)
    });
    f.edit("settings-manager-category", "Hardware");
    f.edit("settings-manager-search", "unique keyword");
    f.until("name and keyword filter finds module", || {
        f.widget("settings-module-live-settings.desktop")
            .is_some_and(|w| w["visible"] == true && w["sensitive"] == true)
    });
    f.server.tool_ok("xdotool", &["key", "Return"]);
    f.until("keyboard activation launched standalone", || {
        marker.exists()
    });
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap().trim(),
        "quoted argument"
    );
    std::fs::remove_file(entry).unwrap();
    f.until("removed settings entry disappears", || {
        f.widget("settings-module-live-settings.desktop").is_none()
    });
}

#[test]
fn native_display_editor_applies_mirror_reverts_and_watchdog_survives_editor_kill() {
    let mut f = Fixture::new();
    f.scale(3, 2);
    f.start("--display-settings");
    f.until("display editor capabilities ready", || {
        f.widget("display-modes-apply")
            .is_some_and(|w| w["sensitive"] == true)
    });
    f.click("display-modes-mirror");
    f.until("mirror control updated placement", || {
        f.widget("display-position-DUMMY1-X")
            .is_some_and(|w| w["text"] == "0")
    });
    f.click("display-modes-apply");
    f.until("native confirmation is active", || {
        f.widget("display-modes-keep")
            .is_some_and(|w| w["sensitive"] == true)
            && f.dimensions().contains("current 640 x 480")
    });
    f.click("display-modes-revert");
    f.until("native cancellation restored output layout", || {
        f.widget("display-modes-status")
            .and_then(|w| w["text"].as_str().map(str::to_owned))
            .is_some_and(|s| s.contains("cancelled"))
            && f.dimensions().contains("current 1280 x 480")
    });
    f.click("display-modes-mirror");
    f.until("mirror control updated placement", || {
        f.widget("display-position-DUMMY1-X")
            .is_some_and(|w| w["text"] == "0")
    });
    f.click("display-modes-apply");
    f.until("second confirmation is active", || {
        f.widget("display-modes-keep")
            .is_some_and(|w| w["sensitive"] == true)
            && f.dimensions().contains("current 640 x 480")
    });
    f.app.as_mut().unwrap().kill().unwrap();
    f.app.as_mut().unwrap().wait().unwrap();
    f.until("independent guardian restored after editor SIGKILL", || {
        f.dimensions().contains("current 1280 x 480")
    });
    assert!(!hexface::display_transaction::journal_path(&f.directory.join("scales.json")).exists());
}

#[test]
fn native_theme_controls_select_an_installed_asset_and_reset_the_saved_override() {
    let mut f = Fixture::new();
    let asset = f.directory.join("data/themes/zzHexfaceFixture/gtk-3.0");
    std::fs::create_dir_all(&asset).unwrap();
    std::fs::write(asset.join("gtk.css"), "* { color: #123456; }\n").unwrap();
    f.start("--appearance-themes");
    f.until("native theme chooser ready", || {
        f.widget("appearance-widget-theme").is_some()
    });
    f.tab_to("appearance-widget-theme");
    f.server.tool_ok("xdotool", &["key", "End"]);
    f.until("fixture asset selected", || {
        f.widget("appearance-widget-theme")
            .is_some_and(|w| w["text"] == "zzHexfaceFixture")
    });
    f.tab_to("appearance-theme-apply");
    f.server.tool_ok("xdotool", &["key", "space"]);
    let config = f.directory.join("scales.json");
    f.until("theme override saved", || {
        hexface::appearance_policy::AppearanceExtras::load(&config)
            .is_ok_and(|e| e.theme.as_deref() == Some("zzHexfaceFixture"))
    });
    f.until("theme apply completed", || {
        f.widget("appearance-theme-status").is_some_and(|w| {
            w["text"]
                .as_str()
                .is_some_and(|s| s.contains("Appearance saved"))
        })
    });
    f.tab_to("appearance-theme-reset");
    f.server.tool_ok("xdotool", &["key", "space"]);
    f.until("native theme reset released override", || {
        hexface::appearance_policy::AppearanceExtras::load(&config).is_ok_and(|e| e.theme.is_none())
    });
}
