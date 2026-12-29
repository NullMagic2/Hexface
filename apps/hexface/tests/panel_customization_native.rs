//! Module: hexface.tests.panel_customization_native
//! Purpose: Observe native panel backgrounds/opacity and real item drag/packing persistence.
//! Created: 2026-12-06
//! Architecture: Private dummy Xorg, D-Bus and temporary XDG roots run the SDK application.
//! Pixel and property observations use independent clients; compositor ownership is a fixture.

extern crate hexface as hex_toolkit;

#[path = "../../../tests/verify_gdk/fakes.rs"]
mod fakes;
use hexface::desktop_bus::{BusMessageKind, BusValue, DesktopBusConnection};
use hexface::desktop_panel::{PANEL_PATH, PANEL_SERVICE, PanelItems};
use hexface::geometry::PixelDimensions;
use hexface::panel_customization::*;
use hexface::panel_plugins::{
    PanelPluginRegistry, PluginSettings, SeparatorSettings, SeparatorStyle,
};
use hexface::x11::*;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
const PROGRAM: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
const DEADLINE: Duration = Duration::from_secs(12);
const STEP: Duration = Duration::from_millis(25);
static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    directory: PathBuf,
    config: PathBuf,
    status: PathBuf,
    host: Child,
    bus: Child,
    wm: Option<Child>,
    address: String,
    server: fakes::FakeXorg,
}

impl Fixture {
    fn new() -> Self {
        Self::new_with_wm(false)
    }

    fn new_with_wm(with_wm: bool) -> Self {
        let directory = std::env::temp_dir().join(format!(
            "hexface-customization-native-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        for name in ["config", "data", "cache", "runtime", "empty"] {
            std::fs::create_dir(directory.join(name)).unwrap();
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
        let bus_config = directory.join("bus.conf");
        std::fs::write(&bus_config,format!("<busconfig><type>session</type><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth><apparmor mode=\"disabled\"/><policy context=\"default\"><allow send_destination=\"*\"/><allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",directory.display())).unwrap();
        let mut bus = Command::new("dbus-daemon")
            .args(["--nofork", "--print-address=1"])
            .arg(format!("--config-file={}", bus_config.display()))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(bus.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let address = address.trim().to_owned();
        let config = directory.join("scales.json");
        let status = directory.join("status.json");
        let mut items = PanelItems::default();
        items
            .bind_panels(&["DUMMY0".into(), "DUMMY1".into()])
            .unwrap();
        items.save(&PanelItems::path_for(&config)).unwrap();
        let mut plugins = PanelPluginRegistry::default();
        plugins
            .bind_outputs(&["DUMMY0".into(), "DUMMY1".into()])
            .unwrap();
        let separator = plugins.add("DUMMY0", "separator").unwrap();
        plugins
            .configure(
                separator,
                PluginSettings::Separator(SeparatorSettings {
                    style: SeparatorStyle::Line,
                    expand: false,
                    size: 12,
                }),
            )
            .unwrap();
        plugins
            .save(&PanelPluginRegistry::path_for(&config))
            .unwrap();
        let wm = if with_wm {
            let log = std::fs::File::create(directory.join("wm.log")).unwrap();
            let child = Command::new(PROGRAM)
                .args([
                    "--window-manager",
                    "--duration",
                    "90",
                    "--display",
                    &server.name(),
                    "--config",
                ])
                .arg(&config)
                .env_remove("DBUS_SESSION_BUS_ADDRESS")
                .env_remove("DBUS_SYSTEM_BUS_ADDRESS")
                .env_remove("XAUTHORITY")
                .env_remove("WAYLAND_DISPLAY")
                .env("XDG_CONFIG_HOME", directory.join("config"))
                .env("XDG_CONFIG_DIRS", directory.join("empty"))
                .env("XDG_DATA_HOME", directory.join("data"))
                .env("XDG_DATA_DIRS", directory.join("empty"))
                .env("XDG_CACHE_HOME", directory.join("cache"))
                .env("XDG_RUNTIME_DIR", directory.join("runtime"))
                .env("LP_NUM_THREADS", "2")
                .env("VK_DRIVER_FILES", "/usr/share/vulkan/icd.d/lvp_icd.json")
                .env("VK_ICD_FILENAMES", "/usr/share/vulkan/icd.d/lvp_icd.json")
                .env("LIBGL_ALWAYS_SOFTWARE", "1")
                .env("GALLIUM_DRIVER", "llvmpipe")
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .spawn()
                .unwrap();
            let mut x =
                X11Connection::connect(X11Display::parse(&server.name()).unwrap(), None, DEADLINE)
                    .unwrap();
            let root = x.screen().root;
            let deadline = Instant::now() + DEADLINE;
            while words(&mut x, root, b"_NET_SUPPORTING_WM_CHECK").is_empty() {
                assert!(Instant::now() < deadline, "private WM startup");
                std::thread::sleep(STEP);
            }
            Some(child)
        } else {
            None
        };
        let log = std::fs::File::create(directory.join("panel.log")).unwrap();
        let host = Command::new(PROGRAM)
            .args([
                "--panel",
                "--duration",
                "90",
                "--display",
                &server.name(),
                "--config",
            ])
            .arg(&config)
            .arg("--status-file")
            .arg(&status)
            .env("DBUS_SESSION_BUS_ADDRESS", &address)
            .env(
                "DBUS_SYSTEM_BUS_ADDRESS",
                "unix:path=/nonexistent-hexface-customization-system-bus",
            )
            .env("XDG_CONFIG_HOME", directory.join("config"))
            .env("XDG_CONFIG_DIRS", directory.join("empty"))
            .env("XDG_DATA_HOME", directory.join("data"))
            .env("XDG_DATA_DIRS", directory.join("empty"))
            .env("XDG_CACHE_HOME", directory.join("cache"))
            .env("XDG_RUNTIME_DIR", directory.join("runtime"))
            .env("DISPLAY", server.name())
            .env("LP_NUM_THREADS", "2")
            .env("VK_DRIVER_FILES", "/usr/share/vulkan/icd.d/lvp_icd.json")
            .env("VK_ICD_FILENAMES", "/usr/share/vulkan/icd.d/lvp_icd.json")
            .env("LIBGL_ALWAYS_SOFTWARE", "1")
            .env("GALLIUM_DRIVER", "llvmpipe")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .env_remove("SESSION_MANAGER")
            .env_remove("XAUTHORITY")
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        let fixture = Self {
            directory,
            config,
            status,
            host,
            bus,
            wm,
            address,
            server,
        };
        fixture.until("two ordered panels ready", || {
            fixture.read().is_some_and(|s| {
                s["components"].as_array().is_some_and(|c| {
                    c.len() == 2
                        && s["extensions"].as_array().is_some_and(|items| {
                            items
                                .iter()
                                .all(|i| i["pid"].is_u64() && i["label"].is_string())
                        })
                        && c.iter().all(|p| {
                            p["customization"]["items"].as_array().is_some_and(|items| {
                                // Four built-ins, the clock, the bell, the mixer and a separator on DUMMY0 only.
                                items.len() == 7 + usize::from(p["output"] == "DUMMY0")
                                    && items.iter().all(|i| {
                                        i["physical_bounds"][2].as_i64().is_some_and(|w| w > 1)
                                    })
                            })
                        })
                })
            })
        });
        fixture
    }

    fn read(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&std::fs::read(&self.status).ok()?).ok()
    }

    fn panel(&self, home: &str) -> Option<serde_json::Value> {
        self.read()?["components"]
            .as_array()?
            .iter()
            .find(|p| p["output"] == home)
            .cloned()
    }

    fn until(&self, description: &str, mut predicate: impl FnMut() -> bool) {
        let deadline = Instant::now() + DEADLINE;
        while !predicate() {
            assert!(
                Instant::now() < deadline,
                "{description}\n{}\nstatus={:?}",
                std::fs::read_to_string(self.directory.join("panel.log")).unwrap_or_default(),
                self.read()
            );
            std::thread::sleep(STEP);
        }
    }

    fn x11(&self) -> X11Connection {
        X11Connection::connect(
            X11Display::parse(&self.server.name()).unwrap(),
            None,
            DEADLINE,
        )
        .unwrap()
    }

    fn bus(&self) -> DesktopBusConnection {
        DesktopBusConnection::connect_address(&self.address).unwrap()
    }

    fn store(&self) -> PanelCustomizationStore {
        PanelCustomizationStore::load(&PanelCustomizationStore::path_for(&self.config)).unwrap()
    }

    fn pixel(&self, home: &str, x: usize, y: usize) -> [u8; 3] {
        let id = self.panel(home).unwrap()["panel"]["id"]
            .as_u64()
            .unwrap()
            .to_string();
        self.window_pixel(&id, x, y)
    }

    fn window_pixel(&self, id: &str, x: usize, y: usize) -> [u8; 3] {
        let file = self.directory.join("capture.xwd");
        self.server.tool_ok(
            "xwd",
            &[
                "-silent",
                "-screen",
                "-id",
                id,
                "-out",
                file.to_str().unwrap(),
            ],
        );
        let bytes = std::fs::read(file).unwrap();
        let word = |i: usize| u32::from_be_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!(word(11), 32);
        assert_eq!(word(7), 0);
        let offset = word(0) as usize + word(19) as usize * 12 + y * word(12) as usize + x * 4;
        if offset + 4 > bytes.len() {
            return [0; 3];
        }
        let pixel = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let channel = |i| {
            let mask = word(i);
            ((pixel & mask) >> mask.trailing_zeros()) as u8
        };
        [channel(14), channel(15), channel(16)]
    }

    fn item(&self, home: &str, id: &PanelItemId) -> Option<serde_json::Value> {
        self.panel(home)?["customization"]["items"]
            .as_array()?
            .iter()
            .find(|i| i["id"] == id.key())
            .cloned()
    }

    fn drag(&self, source: &str, id: &PanelItemId, target: &str, before: &PanelItemId) {
        let from = self.item(source, id).unwrap();
        let to = self.item(target, before).unwrap();
        let b = &from["physical_bounds"];
        let t = &to["physical_bounds"];
        let x = (b[0].as_i64().unwrap() + b[2].as_i64().unwrap() / 2).to_string();
        let y = (b[1].as_i64().unwrap() + b[3].as_i64().unwrap() / 2).to_string();
        let tx = (t[0].as_i64().unwrap() + 1).to_string();
        let ty = (t[1].as_i64().unwrap() + t[3].as_i64().unwrap() / 2).to_string();
        self.server.tool_ok(
            "xdotool",
            &[
                "mousemove",
                &x,
                &y,
                "mousedown",
                "2",
                "sleep",
                "0.15",
                "mousemove",
                &tx,
                &ty,
                "sleep",
                "0.3",
            ],
        );
    }

    fn release(&self) {
        self.server.tool_ok("xdotool", &["mouseup", "2"]);
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(pid) = self.read().and_then(|s| s["profile_editor_pid"].as_u64()) {
            let _ = Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .status();
        }
        let _ = self.host.kill();
        let _ = self.host.wait();
        if let Some(wm) = &mut self.wm {
            let _ = wm.kill();
            let _ = wm.wait();
        }
        let _ = self.bus.kill();
        let _ = self.bus.wait();
        if std::thread::panicking() {
            if self.directory.join("capture.xwd").is_file() {
                let output = std::env::temp_dir().join(format!(
                    "hexface-native-failure-{}.xwd",
                    self.directory.file_name().unwrap().to_string_lossy()
                ));
                let _ = std::fs::copy(self.directory.join("capture.xwd"), &output);
                eprintln!("Private native capture: {}", output.display());
            }

            eprintln!(
                "panel log: {}",
                std::fs::read_to_string(self.directory.join("panel.log")).unwrap_or_default()
            );
        }
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn atom(x: &mut X11Connection, name: &[u8]) -> X11Atom {
    x.intern_atom(&X11AtomName::new(name.to_vec()).unwrap(), false)
        .unwrap()
        .unwrap()
}

fn words(x: &mut X11Connection, id: u32, name: &[u8]) -> Vec<u32> {
    let peer = x.peer_window(id).unwrap();
    let property = atom(x, name);
    x.get_property(peer, property, None, 0, 16, false)
        .unwrap()
        .data
        .map(|d| {
            d.encoded()
                .chunks_exact(4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn native_background_color_image_and_compositor_ownership_update_live_without_leaking_to_other_panels()
 {
    let f = Fixture::new();
    // The default Verano theme has a gradient. Compare the same untouched
    // point on the second panel before and after editing the first.
    let other_panel = f.pixel("DUMMY1", 320, 5);
    assert_ne!(other_panel, [0x24, 0x5b, 0x83]);
    let mut store = f.store();
    let appearance = &mut store.panels.get_mut("DUMMY0").unwrap().appearance;
    appearance.style = BackgroundStyle::Color;
    appearance.color = "#245b83".into();
    appearance.foreground = "#ffffff".into();
    appearance.enter_opacity = 80;
    appearance.leave_opacity = 40;
    store
        .save(&PanelCustomizationStore::path_for(&f.config))
        .unwrap();
    f.server.tool_ok("xdotool", &["mousemove", "300", "300"]);
    f.until("per-panel color painted", || {
        f.pixel("DUMMY0", 320, 5) == [0x24, 0x5b, 0x83]
    });
    assert_eq!(f.pixel("DUMMY1", 320, 5), other_panel);
    let mut x = f.x11();
    let panel = f.panel("DUMMY0").unwrap()["panel"]["id"].as_u64().unwrap() as u32;
    f.until("opaque fallback without compositor", || {
        words(&mut x, panel, b"_NET_WM_WINDOW_OPACITY") == [u32::MAX]
    });
    let selection = atom(&mut x, b"_NET_WM_CM_S0");
    let (owner, _) = x
        .create_window(
            X11WindowGeometry {
                x: 10,
                y: 100,
                width: 1,
                height: 1,
            },
            X11EventMask::DEFAULT,
        )
        .unwrap();
    x.set_selection_owner(selection, Some(owner), 0).unwrap();
    x.synchronize().unwrap();
    let alpha = ((u64::from(u32::MAX) * 40) / 100) as u32;
    f.until(
        "compositor ownership enables requested opacity property",
        || words(&mut x, panel, b"_NET_WM_WINDOW_OPACITY") == [alpha],
    );
    x.set_selection_owner(selection, None, 0).unwrap();
    x.synchronize().unwrap();
    f.until("compositor loss restores opaque fallback", || {
        words(&mut x, panel, b"_NET_WM_WINDOW_OPACITY") == [u32::MAX]
    });
    let image = f.directory.join("background fixture.png");
    let png = hexface::png::encode_png_rgba(
        PixelDimensions::new(2, 2).unwrap(),
        &vec![hexface::surface::RgbaPixel::new(190, 40, 70, 255); 4],
        hexface::color::RgbProfile::Srgb,
        Default::default(),
    )
    .unwrap();
    std::fs::write(&image, png.bytes()).unwrap();
    let mut store = f.store();
    let appearance = &mut store.panels.get_mut("DUMMY0").unwrap().appearance;
    appearance.style = BackgroundStyle::Image;
    appearance.image = Some(image.clone());
    store
        .save(&PanelCustomizationStore::path_for(&f.config))
        .unwrap();
    f.until("native PNG panel background painted", || {
        f.pixel("DUMMY0", 320, 5) == [190, 40, 70]
    });
    std::fs::remove_file(&image).unwrap();
    f.until("missing image falls back to configured color", || {
        f.pixel("DUMMY0", 320, 5) == [0x24, 0x5b, 0x83]
    });
    f.until("missing image status note", || {
        f.panel("DUMMY0").unwrap()["customization"]["appearance"]["note"]
            .as_str()
            .is_some_and(|s| s.contains("unavailable"))
    });
}

#[test]
fn real_item_drag_moves_across_panels_preserves_provider_and_restart_order_and_honors_locks() {
    let f = Fixture::new_with_wm(true);
    let mut observer = f.x11();
    let root = observer.screen().root;
    let (focus, _) = observer
        .create_window(
            X11WindowGeometry {
                x: 100,
                y: 150,
                width: 160,
                height: 100,
            },
            X11EventMask::DEFAULT,
        )
        .unwrap();
    observer.map_window(focus).unwrap();
    observer.synchronize().unwrap();
    f.until("independent client active", || {
        words(&mut observer, root, b"_NET_ACTIVE_WINDOW") == [focus.id()]
    });
    let registry = PanelPluginRegistry::load(&PanelPluginRegistry::path_for(&f.config)).unwrap();
    let clock = registry
        .instances
        .iter()
        .find(|i| i.output == "DUMMY0" && i.kind == "clock")
        .unwrap()
        .id;
    let key = PanelItemId::Plugin(clock);
    let apps = PanelItemId::Builtin(BuiltinItem::Applications);
    let original_pid = f.read().unwrap()["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["instance_id"] == clock)
        .unwrap()["pid"]
        .as_u64()
        .unwrap();
    f.drag("DUMMY0", &key, "DUMMY0", &apps);
    let marker = f.server.tool_ok(
        "xdotool",
        &[
            "search",
            "--onlyvisible",
            "--name",
            "^Panel item drop position$",
        ],
    );
    assert!(!marker.trim().is_empty(), "drop marker must be visible");
    let marker_id = marker.trim().parse::<u32>().unwrap();
    assert!(!words(&mut observer, root, b"_NET_CLIENT_LIST").contains(&marker_id));
    assert_eq!(
        words(&mut observer, root, b"_NET_ACTIVE_WINDOW"),
        [focus.id()]
    );
    f.release();
    f.until("same-panel order saved", || {
        f.store().panels["DUMMY0"].items[0].id == key
    });
    f.until("same-panel order rendered", || {
        f.panel("DUMMY0").unwrap()["customization"]["items"][0]["id"] == key.key()
    });
    let mut store = f.store();
    store.panels.get_mut("DUMMY0").unwrap().locked = true;
    store
        .save(&PanelCustomizationStore::path_for(&f.config))
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let saved = std::fs::read(PanelCustomizationStore::path_for(&f.config)).unwrap();
    f.drag("DUMMY0", &key, "DUMMY1", &apps);
    f.release();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        std::fs::read(PanelCustomizationStore::path_for(&f.config)).unwrap(),
        saved
    );
    let mut store = f.store();
    store.panels.get_mut("DUMMY0").unwrap().locked = false;
    store
        .save(&PanelCustomizationStore::path_for(&f.config))
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    f.drag("DUMMY0", &key, "DUMMY1", &apps);
    f.release();
    f.until("cross-panel membership and order saved", || {
        f.store().panels["DUMMY1"].items[0].id == key
            && PanelPluginRegistry::load(&PanelPluginRegistry::path_for(&f.config))
                .unwrap()
                .instances
                .iter()
                .any(|i| i.id == clock && i.output == "DUMMY1")
    });
    f.until("cross-panel item rendered with same child process", || {
        f.item("DUMMY0", &key).is_none()
            && f.item("DUMMY1", &key).is_some()
            && f.read().unwrap()["extensions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["instance_id"] == clock && i["pid"] == original_pid)
    });
    let saved = std::fs::read(PanelCustomizationStore::path_for(&f.config)).unwrap();
    let mut bus = f.bus();
    let owner = bus.get_name_owner(PANEL_SERVICE).unwrap();
    let reply = bus
        .call(
            PANEL_SERVICE,
            PANEL_PATH,
            PANEL_SERVICE,
            "Terminate",
            vec![BusValue::Bool(true)],
        )
        .unwrap();
    assert_eq!(reply.kind, BusMessageKind::MethodReturn);
    f.until("item order restored after exec", || {
        bus.get_name_owner(PANEL_SERVICE)
            .is_ok_and(|value| value != owner)
            && f.read().is_some_and(|s| {
                s["panel_owner"]
                    .as_str()
                    .is_some_and(|value| value != owner)
            })
            && f.item("DUMMY1", &key).is_some()
    });
    assert_eq!(
        std::fs::read(PanelCustomizationStore::path_for(&f.config)).unwrap(),
        saved
    );
}

#[test]
fn per_item_full_row_spans_and_expansion_follow_live_panel_row_changes() {
    let f = Fixture::new();
    let path = PanelItems::path_for(&f.config);
    let mut panels = PanelItems::load(&path).unwrap();
    panels.panel_mut("DUMMY0").unwrap().layout.rows = 2;
    panels.save(&path).unwrap();
    let mut store = f.store();
    let tasks = PanelItemId::Builtin(BuiltinItem::Tasks);
    store
        .configure_item(
            "DUMMY0",
            &tasks,
            ItemPacking {
                expand: true,
                row_span: 0,
                minimum_size: 80,
            },
            true,
        )
        .unwrap();
    store
        .save(&PanelCustomizationStore::path_for(&f.config))
        .unwrap();
    f.until("full row span allocated at two rows", || {
        f.item("DUMMY0", &tasks)
            .is_some_and(|i| i["physical_bounds"][3].as_i64().is_some_and(|h| h >= 72))
            && f.panel("DUMMY0").unwrap()["panel_bounds"][3] == 72
    });
    let mut panels = PanelItems::load(&path).unwrap();
    panels.panel_mut("DUMMY0").unwrap().layout.rows = 3;
    panels.save(&path).unwrap();
    f.until("full row span follows new row count", || {
        f.item("DUMMY0", &tasks)
            .is_some_and(|i| i["physical_bounds"][3].as_i64().is_some_and(|h| h >= 108))
            && f.panel("DUMMY0").unwrap()["panel_bounds"][3] == 108
    });
}

#[test]
fn removing_an_item_or_locking_a_layout_during_drag_cancels_marker_and_never_resurrects_membership()
{
    let f = Fixture::new();
    let path = PanelPluginRegistry::path_for(&f.config);
    let mut registry = PanelPluginRegistry::load(&path).unwrap();
    let id = registry
        .instances
        .iter()
        .find(|i| i.kind == "clock" && i.output == "DUMMY0")
        .unwrap()
        .id;
    let key = PanelItemId::Plugin(id);
    let apps = PanelItemId::Builtin(BuiltinItem::Applications);
    let marker_visible = || {
        Command::new("xdotool")
            .env("DISPLAY", f.server.name())
            .args([
                "search",
                "--onlyvisible",
                "--name",
                "^Panel item drop position$",
            ])
            .output()
            .unwrap()
            .status
            .success()
    };
    f.drag("DUMMY0", &key, "DUMMY1", &apps);
    assert!(marker_visible());
    registry.remove(id).unwrap();
    registry.save(&path).unwrap();
    f.until("removed source retires marker immediately", || {
        !marker_visible() && f.item("DUMMY0", &key).is_none()
    });
    f.release();
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        !PanelPluginRegistry::load(&path)
            .unwrap()
            .instances
            .iter()
            .any(|i| i.id == id)
    );
    assert!(
        !f.store()
            .panels
            .values()
            .any(|p| p.items.iter().any(|i| i.id == key))
    );
    assert!(!marker_visible());
    let desktop = PanelItemId::Builtin(BuiltinItem::ShowDesktop);
    f.drag("DUMMY0", &apps, "DUMMY0", &desktop);
    assert!(marker_visible());
    let mut store = f.store();
    store.panels.get_mut("DUMMY0").unwrap().locked = true;
    store
        .save(&PanelCustomizationStore::path_for(&f.config))
        .unwrap();
    f.until("locking source retires pending drag", || !marker_visible());
    f.release();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(f.store().panels["DUMMY0"].items[0].id, apps);
    assert!(!marker_visible());
}

#[test]
fn native_typed_event_broadcast_exact_targets_and_disappearing_receivers_are_generation_scoped() {
    let f = Fixture::new();
    let mut bus = f.bus();
    let reply = bus
        .call(
            PANEL_SERVICE,
            PANEL_PATH,
            PANEL_SERVICE,
            "AddNewItem",
            vec![
                BusValue::String("clock".into()),
                BusValue::Array {
                    element_signature: "s".into(),
                    values: vec![],
                },
            ],
        )
        .unwrap();
    assert_eq!(reply.kind, BusMessageKind::MethodReturn);
    f.until("three clock providers live", || {
        f.read().unwrap()["extensions"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == "clock" && i["pid"].is_u64())
            .count()
            == 3
    });
    let payload = BusValue::Struct(vec![
        BusValue::U64(u64::MAX),
        BusValue::Variant(Box::new(BusValue::Array {
            element_signature: "s".into(),
            values: vec![BusValue::String("typed payload ✓".into())],
        })),
    ]);
    let event = |bus: &mut DesktopBusConnection, target: &str, name: &str, value: BusValue| {
        bus.call(
            PANEL_SERVICE,
            PANEL_PATH,
            PANEL_SERVICE,
            "PluginEvent",
            vec![
                BusValue::String(target.into()),
                BusValue::String(name.into()),
                BusValue::Variant(Box::new(value)),
            ],
        )
        .unwrap()
    };
    assert_eq!(
        event(&mut bus, "clock", "refresh", payload.clone()).body,
        [BusValue::Bool(true)]
    );
    f.until(
        "every matching provider decoded and acknowledged typed payload",
        || {
            f.read().unwrap()["extensions"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|i| i["kind"] == "clock")
                .all(|i| i["last_event"][0] == "refresh" && i["last_event"][1] == "(tv)")
        },
    );
    assert_eq!(
        event(&mut bus, "no-receiver", "refresh", payload.clone()).body,
        [BusValue::Bool(false)]
    );
    assert_eq!(
        event(
            &mut bus,
            "applicationsmenu",
            "popup",
            BusValue::String("invalid boolean".into())
        )
        .body,
        [BusValue::Bool(false)]
    );
    let id = f.read().unwrap()["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == "clock")
        .unwrap()["instance_id"]
        .as_u64()
        .unwrap();
    assert_eq!(
        event(&mut bus, &format!("clock-{id}"), "unknown", payload.clone()).body,
        [BusValue::Bool(false)]
    );
    let mut registry =
        PanelPluginRegistry::load(&PanelPluginRegistry::path_for(&f.config)).unwrap();
    registry.remove(id).unwrap();
    registry
        .save(&PanelPluginRegistry::path_for(&f.config))
        .unwrap();
    f.until("removed provider retired", || {
        f.read().unwrap()["extensions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["instance_id"] != id)
    });
    assert_eq!(
        event(&mut bus, &format!("clock-{id}"), "refresh", payload.clone()).body,
        [BusValue::Bool(false)]
    );
    assert_eq!(
        event(&mut bus, "clock", "refresh", payload).body,
        [BusValue::Bool(true)]
    );
}

fn task_property(x: &mut X11Connection, w: X11Window, name: &[u8], kind: &[u8], values: Vec<u32>) {
    let name = atom(x, name);
    let kind = atom(x, kind);
    x.change_property(w, name, kind, &X11PropertyData::from_words(values).unwrap())
        .unwrap();
}

fn task_button(f: &Fixture, id: u32) -> Option<serde_json::Value> {
    f.panel("DUMMY0")?["task_buttons"]
        .as_array()?
        .iter()
        .find(|b| b["id"] == id)
        .cloned()
}

fn click_task(f: &Fixture, id: u32) {
    // Wait for a stable allocation after the centering animation. Hidden
    // buttons can still have a 1x1 placeholder while the viewport resizes.
    let mut previous = None;
    let mut since = Instant::now();
    f.until("task button settled", || {
        let bounds = task_button(f, id).map(|b| b["bounds"].clone());
        if previous != bounds {
            previous = bounds;
            since = Instant::now();
        }
        previous.as_ref().is_some_and(|b| b[2].as_i64().is_some_and(|w| w > 1))
            && since.elapsed() >= Duration::from_millis(450)
    });
    let (panel, x, y) = task_control_point(f, "DUMMY0", &previous.unwrap());
    f.server.tool_ok(
        "xdotool",
        &["mousemove", "--window", &panel, &x, &y, "sleep", "0.1", "click", "1"],
    );
}

#[test]
fn native_task_buttons_filter_clients_toggle_active_restore_and_follow_sticky_workspaces() {
    let f = Fixture::new_with_wm(true);
    let mut x = f.x11();
    let root = x.screen().root;
    let mut windows = Vec::new();
    for _ in 0..4 {
        windows.push(
            x.create_window(
                X11WindowGeometry {
                    x: 100,
                    y: 150,
                    width: 160,
                    height: 100,
                },
                X11EventMask::DEFAULT,
            )
            .unwrap()
            .0,
        );
    }
    let normal = windows[0];
    let skip = windows[1];
    let dock = windows[2];
    let sticky = windows[3];
    // An optional malformed title must not suppress an otherwise eligible task.
    task_property(&mut x, normal, b"_NET_WM_NAME", b"CARDINAL", vec![1]);
    let skip_atom = atom(&mut x, b"_NET_WM_STATE_SKIP_TASKBAR").id();
    let dock_atom = atom(&mut x, b"_NET_WM_WINDOW_TYPE_DOCK").id();
    task_property(&mut x, skip, b"_NET_WM_STATE", b"ATOM", vec![skip_atom]);
    task_property(
        &mut x,
        dock,
        b"_NET_WM_WINDOW_TYPE",
        b"ATOM",
        vec![dock_atom],
    );
    task_property(
        &mut x,
        sticky,
        b"_NET_WM_DESKTOP",
        b"CARDINAL",
        vec![u32::MAX],
    );
    for window in &windows {
        x.map_window(*window).unwrap();
    }
    x.synchronize().unwrap();
    f.until(
        "normal and sticky tasks rendered, skip-taskbar and dock excluded",
        || {
            task_button(&f, normal.id()).is_some_and(|b| {
                b["bounds"][2].as_i64().is_some_and(|w| w > 1)
            }) && task_button(&f, sticky.id()).is_some()
                && task_button(&f, skip.id()).is_none()
                && task_button(&f, dock.id()).is_none()
        },
    );
    // The WM still owns the client when its skip-taskbar hint changes.
    // No remap, focus change or other application launch should be needed.
    let managed = words(&mut x, root, b"_NET_CLIENT_LIST");
    task_property(&mut x, skip, b"_NET_WM_STATE", b"ATOM", vec![]);
    x.synchronize().unwrap();
    f.until("clearing skip-taskbar exposes the existing window", || {
        task_button(&f, skip.id()).is_some()
    });
    assert_eq!(words(&mut x, root, b"_NET_CLIENT_LIST"), managed);
    task_property(&mut x, skip, b"_NET_WM_STATE", b"ATOM", vec![skip_atom]);
    x.synchronize().unwrap();
    f.until("setting skip-taskbar hides the button again", || {
        task_button(&f, skip.id()).is_none()
    });
    click_task(&f, normal.id());
    f.until("task click activates inactive client", || {
        words(&mut x, root, b"_NET_ACTIVE_WINDOW") == [normal.id()]
    });
    // Icon-only buttons expose the active state through styling. The
    // tooltip stays the plain window title even while minimized.
    f.until("active task highlighted with fallback title", || {
        task_button(&f, normal.id()).is_some_and(|b| {
            b["active"] == true && b["caption"] == format!("Window {}", normal.id())
        })
    });
    click_task(&f, normal.id());
    let hidden = atom(&mut x, b"_NET_WM_STATE_HIDDEN").id();
    f.until("second click minimizes active client", || {
        words(&mut x, normal.id(), b"_NET_WM_STATE").contains(&hidden)
    });
    f.until("minimized task remains available", || {
        task_button(&f, normal.id()).is_some_and(|b| {
            b["active"] == false && b["bounds"][2].as_i64().is_some_and(|w| w > 1)
        })
    });
    click_task(&f, normal.id());
    f.until("minimized task restores and activates", || {
        words(&mut x, root, b"_NET_ACTIVE_WINDOW") == [normal.id()]
            && !words(&mut x, normal.id(), b"_NET_WM_STATE").contains(&hidden)
    });
    f.server.tool_ok("xdotool", &["set_desktop", "1"]);
    f.until(
        "workspace selection hides normal and retains sticky tasks",
        || task_button(&f, normal.id()).is_none() && task_button(&f, sticky.id()).is_some(),
    );
    f.server.tool_ok("xdotool", &["set_desktop", "0"]);
    f.until("normal task restored on workspace return", || {
        task_button(&f, normal.id()).is_some()
    });
    let old = task_button(&f, normal.id()).unwrap();
    x.destroy_window(normal).unwrap();
    x.synchronize().unwrap();
    let panel = f.panel("DUMMY0").unwrap()["panel"]["id"]
        .as_u64()
        .unwrap()
        .to_string();
    let b = &old["bounds"];
    f.server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            "--window",
            &panel,
            &(b[0].as_i64().unwrap() + 2).to_string(),
            &(b[1].as_i64().unwrap() + 2).to_string(),
            "click",
            "1",
        ],
    );
    f.until("destroyed task retired safely", || {
        task_button(&f, normal.id()).is_none()
    });
    assert!(f.bus().get_name_owner(PANEL_SERVICE).is_ok());
}

#[test]
fn native_profile_import_updates_live_panels_and_survives_exec_with_opaque_source_retained() {
    let f = Fixture::new();
    let source = f.directory.join("upstream.xml");
    let xml = r#"<channel name="xfce4-panel" version="1.0"><property name="panels" type="array"><value type="int" value="7"/><property name="panel-7" type="empty"><property name="size" type="uint" value="48"/><property name="nrows" type="uint" value="2"/><property name="plugin-ids" type="array"><value type="int" value="8"/><value type="int" value="9"/></property></property></property><property name="plugins" type="empty"><property name="plugin-8" type="string" value="clock"><property name="digital-format" type="string" value="%F"/><property name="timezone" type="string" value="UTC"/></property><property name="plugin-9" type="string" value="unavailable-weather"><property name="opaque" type="string" value="preserve me"/></property></property></channel>"#;
    std::fs::write(&source, xml).unwrap();
    let plan = hexface::panel_profiles::ProfilePlan::preview(
        &f.config,
        &source,
        &["DUMMY0".into(), "DUMMY1".into()],
    )
    .unwrap();
    let backup = plan.apply().unwrap();
    assert_eq!(
        std::fs::read_to_string(backup.join("input.profile")).unwrap(),
        xml
    );
    f.until(
        "imported panel rows and provider preferences applied live",
        || {
            f.panel("DUMMY0").is_some_and(|p| p["layout"]["rows"] == 2)
                && f.read().unwrap()["extensions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|i| {
                        i["instance_id"] == 8
                            && i["settings"]["format"] == "%F"
                            && i["pid"].is_u64()
                    })
        },
    );
    let exported = f.directory.join("exported.json");
    hexface::panel_profiles::export_profile(&f.config, &exported).unwrap();
    assert!(
        std::fs::read_to_string(&exported)
            .unwrap()
            .contains("preserve me")
    );
    let mut bus = f.bus();
    let owner = bus.get_name_owner(PANEL_SERVICE).unwrap();
    let reply = bus
        .call(
            PANEL_SERVICE,
            PANEL_PATH,
            PANEL_SERVICE,
            "Terminate",
            vec![BusValue::Bool(true)],
        )
        .unwrap();
    assert_eq!(reply.kind, BusMessageKind::MethodReturn);
    f.until("imported profile restored after exec", || {
        bus.get_name_owner(PANEL_SERVICE).is_ok_and(|v| v != owner)
            && f.panel("DUMMY0").is_some_and(|p| p["layout"]["rows"] == 2)
    });
}

fn named_dialog(f: &Fixture, name: &str) -> Option<String> {
    let output = Command::new("xdotool")
        .env("DISPLAY", f.server.name())
        .env_remove("XAUTHORITY")
        .args(["search", "--onlyvisible", "--name", name])
        .output()
        .unwrap();
    output.status.success().then(|| {
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .to_owned()
    })
}

#[test]
fn native_profile_form_previews_applies_and_exports_through_real_input() {
    let f = Fixture::new_with_wm(true);
    let source = f.directory.join("form.xml");
    std::fs::write(&source,r#"<channel name="xfce4-panel" version="1.0"><property name="panels" type="array"><value type="int" value="4"/><property name="panel-4" type="empty"><property name="size" type="uint" value="44"/></property></property></channel>"#).unwrap();
    let mut bus = f.bus();
    let reply = bus
        .call(
            PANEL_SERVICE,
            PANEL_PATH,
            PANEL_SERVICE,
            "DisplayPreferencesDialog",
            vec![BusValue::U32(0), BusValue::U32(0)],
        )
        .unwrap();
    assert_eq!(reply.kind, BusMessageKind::MethodReturn);
    f.until("native per-panel preferences visible", || {
        named_dialog(&f, "^Panel Preferences — Hexface$").is_some()
    });
    let preferences = named_dialog(&f, "^Panel Preferences — Hexface$").unwrap();
    // Scale-one fixture: the profile button follows the two existing customization buttons.
    f.server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            "--window",
            &preferences,
            "150",
            "100",
            "click",
            "1",
        ],
    );
    f.until("profile form opens from preferences", || {
        named_dialog(&f, "^Panel profile migration — Hexface$").is_some()
    });
    let dialog = named_dialog(&f, "^Panel profile migration — Hexface$").unwrap();
    f.until("profile entry allocated", || {
        profile_widget(&f, "panel-profile-path")
            .is_some_and(|w| w["bounds"][2].as_i64().is_some_and(|n| n > 10))
    });
    f.server.tool_ok(
        "xdotool",
        &[
            "windowactivate",
            "--sync",
            &dialog,
            "windowfocus",
            "--sync",
            &dialog,
        ],
    );
    click_profile_widget(&f, &dialog, "panel-profile-path");
    f.server.tool_ok(
        "xdotool",
        &["type", "--clearmodifiers", source.to_str().unwrap()],
    );
    f.until("typed profile path acknowledged", || {
        profile_widget(&f, "panel-profile-path")
            .is_some_and(|w| w["text"] == source.to_str().unwrap())
    });
    click_profile_widget(&f, &dialog, "panel-profile-preview");
    f.until("native preview enables reviewed import", || {
        profile_widget(&f, "panel-profile-apply").is_some_and(|w| w["sensitive"] == true)
    });
    click_profile_widget(&f, &dialog, "panel-profile-apply");
    f.until("reviewed profile applied through native form", || {
        PanelItems::load(&PanelItems::path_for(&f.config)).is_ok_and(|p| {
            p.panels
                .get("DUMMY0")
                .is_some_and(|p| p.id == 4 && p.height == Some(44))
        })
    });
    let destination = f.directory.join("form-export.json");
    click_profile_widget(&f, &dialog, "panel-profile-path");
    f.server.tool_ok(
        "xdotool",
        &[
            "key",
            "ctrl+a",
            "type",
            "--clearmodifiers",
            destination.to_str().unwrap(),
        ],
    );
    click_profile_widget(&f, &dialog, "panel-profile-export");
    f.until("native export creates requested new file", || {
        destination.is_file()
    });
    let v: serde_json::Value =
        serde_json::from_slice(&std::fs::read(destination).unwrap()).unwrap();
    assert_eq!(v["format"], "hexface-panel-profile");
    f.server.tool_ok("xdotool", &["windowclose", &dialog]);
    f.until("editor reaped and preferences draft restored", || {
        f.read().is_some_and(|s| s["profile_editor_pid"].is_null())
            && named_dialog(&f, "^Panel Preferences — Hexface$").is_some()
    });
}

fn profile_widget(f: &Fixture, name: &str) -> Option<serde_json::Value> {
    serde_json::from_slice::<serde_json::Value>(
        &std::fs::read(f.status.with_extension("profile-editor-status.json")).ok()?,
    )
    .ok()?["dialogs"]
        .as_array()?
        .iter()
        .find(|d| d["title"] == "Panel profile migration — Hexface")?["widgets"]
        .as_array()?
        .iter()
        .find(|w| w["name"] == name)
        .cloned()
}

fn click_profile_widget(f: &Fixture, dialog: &str, name: &str) {
    let w = profile_widget(f, name).unwrap();
    let b = &w["bounds"];
    let x = (b[0].as_i64().unwrap() + b[2].as_i64().unwrap() / 2).to_string();
    let y = (b[1].as_i64().unwrap() + b[3].as_i64().unwrap() / 2).to_string();
    f.server.tool_ok(
        "xdotool",
        &["mousemove", "--window", dialog, &x, &y, "click", "1"],
    );
}

fn edit_task_settings(
    f: &Fixture,
    home: &str,
    edit: impl FnOnce(&mut hexface::panel_tasks::TaskSettings),
) {
    let mut store = f.store();
    edit(&mut store.panels.get_mut(home).unwrap().tasks);
    store
        .save(&PanelCustomizationStore::path_for(&f.config))
        .unwrap();
}

fn task_windows(f: &Fixture, home: &str) -> Vec<u32> {
    f.panel(home).unwrap()["task_policy"]["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| {
            g["windows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_u64().unwrap() as u32)
        })
        .collect()
}

fn create_task_client(
    x: &mut X11Connection,
    xpos: i16,
    title: &str,
    class: Option<&str>,
    workspace: u32,
) -> X11Window {
    let w = x
        .create_window(
            X11WindowGeometry {
                x: xpos,
                y: 180,
                width: 160,
                height: 100,
            },
            X11EventMask::DEFAULT,
        )
        .unwrap()
        .0;
    let name = atom(x, b"_NET_WM_NAME");
    let utf8 = atom(x, b"UTF8_STRING");
    x.change_property(
        w,
        name,
        utf8,
        &X11PropertyData::from_bytes(title.as_bytes().to_vec()).unwrap(),
    )
    .unwrap();
    if let Some(class) = class {
        let property = atom(x, b"WM_CLASS");
        let string = atom(x, b"STRING");
        x.change_property(
            w,
            property,
            string,
            &X11PropertyData::from_bytes(format!("fixture\0{class}\0").into_bytes()).unwrap(),
        )
        .unwrap();
    }
    task_property(x, w, b"_NET_WM_DESKTOP", b"CARDINAL", vec![workspace]);
    x.map_window(w).unwrap();
    x.synchronize().unwrap();
    w
}

fn task_policy_ready(f: &Fixture, home: &str, key: &str, value: serde_json::Value) {
    f.until("task preference applied live", || {
        f.panel(home)
            .is_some_and(|p| p["task_policy"]["settings"][key] == value)
    });
}

fn task_control_point(
    f: &Fixture,
    home: &str,
    bounds: &serde_json::Value,
) -> (String, String, String) {
    let p = f.panel(home).unwrap();
    let numerator = p["panel"]["scale"]["numerator"].as_i64().unwrap();
    let denominator = p["panel"]["scale"]["denominator"].as_i64().unwrap();
    (
        (p["panel"]["id"].as_u64().unwrap()).to_string(),
        ((bounds[0].as_i64().unwrap() + bounds[2].as_i64().unwrap() / 2) * numerator / denominator)
            .to_string(),
        ((bounds[1].as_i64().unwrap() + bounds[3].as_i64().unwrap() / 2) * numerator / denominator)
            .to_string(),
    )
}

#[test]
fn native_task_groups_filter_applications_outputs_workspaces_urgency_and_live_title_order() {
    use hexface::panel_tasks::TaskSort;
    let f = Fixture::new_with_wm(true);
    let mut x = f.x11();
    let a = create_task_client(&mut x, 100, "Zulu", Some("Editor"), 0);
    let b = create_task_client(&mut x, 760, "Alpha", Some("Editor"), 0);
    let c = create_task_client(&mut x, 300, "Beta", Some("Terminal"), 1);
    let d = create_task_client(&mut x, 360, "Delta", None, 0);
    f.server.tool_ok("xdotool", &["set_desktop", "0"]);
    f.until("all task clients observed", || {
        f.read().unwrap()["tasks"].as_array().unwrap().len() == 4
    });
    edit_task_settings(&f, "DUMMY0", |s| {
        s.grouping = true;
        s.all_monitors = true;
    });
    f.until("same application grouped across outputs", || {
        f.panel("DUMMY0").unwrap()["task_policy"]["groups"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["windows"] == serde_json::json!([a.id(), b.id()]))
    });
    edit_task_settings(&f, "DUMMY0", |s| s.all_monitors = false);
    f.until(
        "bound-monitor filtering preserves only local application windows",
        || task_windows(&f, "DUMMY0") == [a.id(), d.id()],
    );
    task_property(
        &mut x,
        c,
        b"WM_HINTS",
        b"WM_HINTS",
        vec![1 << 8, 0, 0, 0, 0, 0, 0, 0, 0],
    );
    x.synchronize().unwrap();
    edit_task_settings(&f, "DUMMY0", |s| s.include_urgent = true);
    f.until("urgent off-workspace window included", || {
        task_windows(&f, "DUMMY0").contains(&c.id())
    });
    edit_task_settings(&f, "DUMMY0", |s| {
        s.grouping = false;
        s.all_monitors = true;
        s.all_workspaces = true;
        s.sort = TaskSort::Title;
    });
    f.until("title sort controls visible task order", || {
        task_windows(&f, "DUMMY0") == [b.id(), c.id(), d.id(), a.id()]
    });
    let property = atom(&mut x, b"_NET_WM_NAME");
    let utf8 = atom(&mut x, b"UTF8_STRING");
    x.change_property(
        a,
        property,
        utf8,
        &X11PropertyData::from_bytes(b"Aardvark".to_vec()).unwrap(),
    )
    .unwrap();
    x.synchronize().unwrap();
    f.until("title change reorders live controls", || {
        task_windows(&f, "DUMMY0")[0] == a.id()
    });
    f.server
        .tool_ok("xdotool", &["windowminimize", &b.id().to_string()]);
    edit_task_settings(&f, "DUMMY0", |s| s.only_minimized = true);
    f.until("only minimized task remains", || {
        task_windows(&f, "DUMMY0") == [b.id()]
    });
    edit_task_settings(&f, "DUMMY0", |s| {
        s.only_minimized = false;
        s.grouping = true;
    });
    f.until("group restored with an allocated button beside overflow", || {
        let policy = &f.panel("DUMMY0").unwrap()["task_policy"];
        policy["groups"]
            .as_array()
            .unwrap()
            .iter()
            .take(policy["visible_groups"].as_u64().unwrap() as usize)
            .any(|g| {
                g["windows"].as_array().unwrap().len() == 2
                    && g["bounds"][2].as_i64().is_some_and(|w| w > 1)
                    && g["bounds"][3].as_i64().is_some_and(|h| h > 1)
            })
    });
    let group = f.panel("DUMMY0").unwrap()["task_policy"]["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["windows"].as_array().unwrap().len() == 2)
        .unwrap()
        .clone();
    let (panel, px, py) = task_control_point(&f, "DUMMY0", &group["bounds"]);
    f.server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            "--window",
            &panel,
            &px,
            &py,
            "click",
            "1",
            "sleep",
            "0.3",
            "key",
            "End",
            "Return",
        ],
    );
    f.until(
        "group menu activates a member on its current workspace",
        || {
            let root = x.screen().root;
            words(&mut x, root, b"_NET_ACTIVE_WINDOW") == [b.id()]
        },
    );
}

#[test]
fn native_task_overflow_at_double_density_supports_wheel_bounds_disable_and_keyboard_menu() {
    let f = Fixture::new_with_wm(true);
    let mut x = f.x11();
    let root = x.screen().root;
    let windows = (0..8)
        .map(|i| create_task_client(&mut x, 100, &format!("Task {i}"), None, 0))
        .collect::<Vec<_>>();
    let outputs = x.discover_outputs(&Default::default()).unwrap();
    let output = outputs
        .outputs
        .iter()
        .find(|o| o.name == "DUMMY0")
        .unwrap()
        .id;
    x.set_output_scale(output, hexface::ScaleFactor::new(2, 1).unwrap())
        .unwrap();
    x.synchronize().unwrap();
    edit_task_settings(&f, "DUMMY0", |s| s.wrap_cycle = true);
    f.until("overflow computed in logical units at 200 percent", || {
        f.panel("DUMMY0").is_some_and(|p| {
            p["panel"]["scale"]["numerator"] == 2
                && p["task_policy"]["overflow"]["visible"] == true
                && p["sections"][4][2].as_i64().is_some_and(|n| {
                    n >= p["task_policy"]["overflow"]["bounds"][2]
                        .as_i64()
                        .unwrap_or(1)
                })
                && p["task_policy"]["overflow"]["bounds"][2]
                    .as_i64()
                    .is_some_and(|n| n > 1)
                && p["task_policy"]["overflow"]["bounds"][3]
                    .as_i64()
                    .is_some_and(|n| n > 1)
                && p["task_policy"]["groups"]
                    .as_array()
                    .is_some_and(|g| g.len() == 8)
                && p["task_policy"]["visible_groups"]
                    .as_u64()
                    .is_some_and(|n| n < 8)
        })
    });
    let (panel, px, py) = task_control_point(
        &f,
        "DUMMY0",
        &f.panel("DUMMY0").unwrap()["task_policy"]["overflow"]["bounds"],
    );
    f.server.tool_ok(
        "xdotool",
        &[
            "windowactivate",
            "--sync",
            &windows[7].id().to_string(),
            "mousemove",
            "--window",
            &panel,
            &px,
            &py,
            "click",
            "5",
        ],
    );
    f.until("wheel wraps to first eligible window", || {
        words(&mut x, root, b"_NET_ACTIVE_WINDOW") == [windows[0].id()]
    });
    edit_task_settings(&f, "DUMMY0", |s| s.wrap_cycle = false);
    task_policy_ready(&f, "DUMMY0", "wrap_cycle", serde_json::json!(false));
    f.server.tool_ok(
        "xdotool",
        &["mousemove", "--window", &panel, &px, &py, "click", "4"],
    );
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        words(&mut x, root, b"_NET_ACTIVE_WINDOW"),
        [windows[0].id()]
    );
    edit_task_settings(&f, "DUMMY0", |s| s.wheel_cycle = false);
    task_policy_ready(&f, "DUMMY0", "wheel_cycle", serde_json::json!(false));
    f.server.tool_ok(
        "xdotool",
        &["mousemove", "--window", &panel, &px, &py, "click", "5"],
    );
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        words(&mut x, root, b"_NET_ACTIVE_WINDOW"),
        [windows[0].id()]
    );
    let (panel, px, py) = task_control_point(
        &f,
        "DUMMY0",
        &f.panel("DUMMY0").unwrap()["task_policy"]["overflow"]["bounds"],
    );
    f.server.tool_ok(
        "xdotool",
        &["mousemove", "--window", &panel, &px, &py, "click", "1"],
    );
    f.until("overflow menu open", || {
        f.panel("DUMMY0").unwrap()["task_policy"]["overflow"]["open"] == true
    });
    f.server.tool_ok("xdotool", &["key", "End"]);
    f.until("keyboard selects last overflow entry", || {
        f.panel("DUMMY0").unwrap()["task_policy"]["overflow"]["selected"]
            .as_str()
            .is_some_and(|s| s.ends_with("Task 7"))
    });
    f.server.tool_ok("xdotool", &["key", "Return"]);
    f.until("keyboard reaches last overflow entry", || {
        words(&mut x, root, b"_NET_ACTIVE_WINDOW") == [windows[7].id()]
    });
    f.server.tool_ok(
        "xdotool",
        &["mousemove", "--window", &panel, &px, &py, "click", "1"],
    );
    f.until("overflow menu reopened", || {
        f.panel("DUMMY0").unwrap()["task_policy"]["overflow"]["open"] == true
    });
    let incoming = create_task_client(&mut x, 100, "New task", None, 0);
    f.until("new task replaces stale overflow menu", || {
        f.panel("DUMMY0").unwrap()["task_policy"]["overflow"]["open"] == false
            && task_windows(&f, "DUMMY0").contains(&incoming.id())
    });
}

#[test]
fn native_foreign_drag_dwell_activates_once_and_cancels_removed_or_reconfigured_targets() {
    use hexface::panel_tasks::TaskSort;
    let f = Fixture::new_with_wm(true);
    let mut x = f.x11();
    let root = x.screen().root;
    let source = create_task_client(&mut x, 100, "Source", None, 0);
    let target = create_task_client(&mut x, 300, "Target", None, 0);
    edit_task_settings(&f, "DUMMY0", |s| s.dwell_ms = 700);
    task_policy_ready(&f, "DUMMY0", "dwell_ms", serde_json::json!(700));
    f.until("drag targets rendered", || {
        task_button(&f, target.id()).is_some()
    });
    let (panel, px, py) = task_control_point(
        &f,
        "DUMMY0",
        &task_button(&f, target.id()).unwrap()["bounds"],
    );
    f.server.tool_ok(
        "xdotool",
        &[
            "windowactivate",
            "--sync",
            &source.id().to_string(),
            "mousemove",
            "--window",
            &source.id().to_string(),
            "50",
            "50",
            "mousedown",
            "1",
            "mousemove",
            "--window",
            &panel,
            &px,
            &py,
        ],
    );
    f.until("foreign held drag activates hovered task", || {
        words(&mut x, root, b"_NET_ACTIVE_WINDOW") == [target.id()]
    });
    f.server.tool_ok("xdotool", &["mouseup", "1"]);
    f.server.tool_ok(
        "xdotool",
        &["windowactivate", "--sync", &source.id().to_string()],
    );
    edit_task_settings(&f, "DUMMY0", |s| s.drag_activate = false);
    task_policy_ready(&f, "DUMMY0", "drag_activate", serde_json::json!(false));
    f.server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            "--window",
            &source.id().to_string(),
            "50",
            "50",
            "mousedown",
            "1",
            "mousemove",
            "--window",
            &panel,
            &px,
            &py,
        ],
    );
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(words(&mut x, root, b"_NET_ACTIVE_WINDOW"), [source.id()]);
    f.server.tool_ok("xdotool", &["mouseup", "1"]);
    edit_task_settings(&f, "DUMMY0", |s| {
        s.drag_activate = true;
        s.dwell_ms = 1500;
    });
    task_policy_ready(&f, "DUMMY0", "dwell_ms", serde_json::json!(1500));
    f.server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            "--window",
            &source.id().to_string(),
            "50",
            "50",
            "mousedown",
            "1",
            "mousemove",
            "--window",
            &panel,
            &px,
            &py,
        ],
    );
    x.destroy_window(target).unwrap();
    x.synchronize().unwrap();
    edit_task_settings(&f, "DUMMY0", |s| s.sort = TaskSort::Title);
    std::thread::sleep(Duration::from_millis(1700));
    assert_eq!(words(&mut x, root, b"_NET_ACTIVE_WINDOW"), [source.id()]);
    f.server.tool_ok("xdotool", &["mouseup", "1"]);
    assert!(f.bus().get_name_owner(PANEL_SERVICE).is_ok());
}

#[test]
fn native_manual_task_control_drag_persists_order_across_panel_exec() {
    use hexface::panel_tasks::TaskSort;
    let f = Fixture::new_with_wm(true);
    let mut x = f.x11();
    let a = create_task_client(&mut x, 100, "First", Some("Editor"), 0);
    let b = create_task_client(&mut x, 300, "Second", None, 0);
    edit_task_settings(&f, "DUMMY0", |s| s.sort = TaskSort::Manual);
    task_policy_ready(&f, "DUMMY0", "sort", serde_json::json!("manual"));
    f.until("manual controls ready", || {
        task_button(&f, a.id()).is_some() && task_button(&f, b.id()).is_some()
    });
    let (panel, ax, ay) =
        task_control_point(&f, "DUMMY0", &task_button(&f, b.id()).unwrap()["bounds"]);
    let (_, bx, by) = task_control_point(&f, "DUMMY0", &task_button(&f, a.id()).unwrap()["bounds"]);
    f.server.tool_ok(
        "xdotool",
        &[
            "keydown",
            "Control_L",
            "mousemove",
            "--window",
            &panel,
            &ax,
            &ay,
            "mousedown",
            "1",
            "sleep",
            "0.2",
            "mousemove",
            "--window",
            &panel,
            &bx,
            &by,
            "sleep",
            "0.3",
            "mouseup",
            "1",
            "keyup",
            "Control_L",
        ],
    );
    f.until("manual drag commits order", || {
        f.store().panels["DUMMY0"].tasks.manual_order == [b.id(), a.id()]
    });
    let mut bus = f.bus();
    let owner = bus.get_name_owner(PANEL_SERVICE).unwrap();
    bus.call(
        PANEL_SERVICE,
        PANEL_PATH,
        PANEL_SERVICE,
        "Terminate",
        vec![BusValue::Bool(true)],
    )
    .unwrap();
    f.until("manual order survives exec", || {
        bus.get_name_owner(PANEL_SERVICE).is_ok_and(|v| v != owner)
            && task_windows(&f, "DUMMY0") == [b.id(), a.id()]
    });
    let c = create_task_client(&mut x, 400, "Third", Some("Editor"), 0);
    edit_task_settings(&f, "DUMMY0", |s| s.grouping = true);
    f.until("manual application group allocated", || {
        f.panel("DUMMY0").unwrap()["task_policy"]["groups"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| {
                g["windows"] == serde_json::json!([a.id(), c.id()])
                    && g["bounds"][2].as_i64().is_some_and(|n| n > 1)
            })
    });
    let group = f.panel("DUMMY0").unwrap()["task_policy"]["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["windows"].as_array().unwrap().len() == 2)
        .unwrap()
        .clone();
    let (panel, ax, ay) = task_control_point(&f, "DUMMY0", &group["bounds"]);
    let (_, bx, by) = task_control_point(&f, "DUMMY0", &task_button(&f, b.id()).unwrap()["bounds"]);
    f.server.tool_ok(
        "xdotool",
        &[
            "keydown",
            "Control_L",
            "mousemove",
            "--window",
            &panel,
            &ax,
            &ay,
            "mousedown",
            "1",
            "sleep",
            "0.2",
            "mousemove",
            "--window",
            &panel,
            &bx,
            &by,
            "sleep",
            "0.3",
            "mouseup",
            "1",
            "keyup",
            "Control_L",
        ],
    );
    f.until("manual drag moves whole application group", || {
        f.store().panels["DUMMY0"].tasks.manual_order == [a.id(), c.id(), b.id()]
            && task_windows(&f, "DUMMY0") == [a.id(), c.id(), b.id()]
    });
}

fn edit_navigation(
    f: &Fixture,
    edit: impl FnOnce(&mut hexface::panel_navigation::NavigationSettings),
) {
    let mut store = f.store();
    edit(&mut store.panels.get_mut("DUMMY0").unwrap().navigation);
    store
        .save(&PanelCustomizationStore::path_for(&f.config))
        .unwrap();
}

fn navigation_point(f: &Fixture, workspace: Option<u32>) -> (String, String, String) {
    let p = f.panel("DUMMY0").unwrap();
    let bounds = if let Some(id) = workspace {
        p["navigation"]["cells"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["workspace"] == id)
            .unwrap()["bounds"]
            .clone()
    } else {
        p["navigation"]["show_desktop"]["bounds"].clone()
    };
    task_control_point(f, "DUMMY0", &bounds)
}

fn navigation_click(f: &Fixture, workspace: Option<u32>, button: &str) {
    let (panel, x, y) = navigation_point(f, workspace);
    f.server.tool_ok(
        "xdotool",
        &["mousemove", "--window", &panel, &x, &y, "click", button],
    );
}

fn hidden(x: &mut X11Connection, id: u32) -> bool {
    let a = atom(x, b"_NET_WM_STATE_HIDDEN").id();
    words(x, id, b"_NET_WM_STATE").contains(&a)
}

#[test]
fn native_navigation_pager_updates_multicolumn_names_count_modes_scale_and_scroll_policy() {
    let f = Fixture::new_with_wm(true);
    let mut x = f.x11();
    let root = x.screen().root;
    let a = create_task_client(&mut x, 100, "Pager thumbnail", None, 0);
    f.server.tool_ok("xdotool", &["set_num_desktops", "5"]);
    let property = atom(&mut x, b"_NET_DESKTOP_NAMES");
    let utf8 = atom(&mut x, b"UTF8_STRING");
    let peer = x.peer_window(root).unwrap();
    x.change_peer_property(
        peer,
        property,
        utf8,
        &X11PropertyData::from_bytes(b"Code\0Web\0Mail\0Media\0Other\0".to_vec()).unwrap(),
    )
    .unwrap();
    x.synchronize().unwrap();
    edit_navigation(&f, |s| {
        s.rows = 2;
        s.miniature = false;
    });
    f.until("five named workspaces in two rows", || {
        f.panel("DUMMY0").is_some_and(|p| {
            p["navigation"]["cells"].as_array().is_some_and(|c| {
                c.len() == 5
                    && c[4]["name"] == "Other"
                    && c[4]["column"] == 1
                    && c[4]["row"] == 1
                    && c[4]["bounds"][2].as_i64().is_some_and(|n| n > 1)
            })
        })
    });
    navigation_click(&f, Some(4), "1");
    f.until("pager selects last workspace", || {
        words(&mut x, root, b"_NET_CURRENT_DESKTOP") == [4]
    });
    navigation_click(&f, Some(4), "5");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(words(&mut x, root, b"_NET_CURRENT_DESKTOP"), [4]);
    edit_navigation(&f, |s| s.wrap = true);
    f.until("pager wrapping preference observed", || {
        f.panel("DUMMY0").unwrap()["navigation"]["settings"]["wrap"] == true
    });
    navigation_click(&f, Some(4), "5");
    f.until("wheel wraps to first workspace", || {
        words(&mut x, root, b"_NET_CURRENT_DESKTOP") == [0]
    });
    edit_navigation(&f, |s| s.scrolling = false);
    f.until("pager scrolling disabled", || {
        f.panel("DUMMY0").unwrap()["navigation"]["settings"]["scrolling"] == false
    });
    navigation_click(&f, Some(0), "5");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(words(&mut x, root, b"_NET_CURRENT_DESKTOP"), [0]);
    let outputs = x.discover_outputs(&Default::default()).unwrap();
    let output = outputs
        .outputs
        .iter()
        .find(|o| o.name == "DUMMY0")
        .unwrap()
        .id;
    x.set_output_scale(output, hexface::ScaleFactor::new(2, 1).unwrap())
        .unwrap();
    x.synchronize().unwrap();
    edit_navigation(&f, |s| s.miniature = true);
    f.until(
        "graphical miniature uses current window geometry at 200 percent",
        || {
            f.panel("DUMMY0").is_some_and(|p| {
                p["panel"]["scale"]["numerator"] == 2
                    && p["navigation"]["settings"]["miniature"] == true
                    && p["navigation"]["thumbnails"]
                        .as_array()
                        .is_some_and(|t| t.iter().any(|w| w["id"] == a.id()))
                    && p["navigation"]["cells"][0]["bounds"][2]
                        .as_i64()
                        .is_some_and(|n| n > 1)
            })
        },
    );
    let cell = f.panel("DUMMY0").unwrap()["navigation"]["cells"][0]["bounds"].clone();
    let px = ((cell[0].as_i64().unwrap() + cell[2].as_i64().unwrap() / 2) * 2) as usize;
    let py = ((cell[1].as_i64().unwrap() + cell[3].as_i64().unwrap() / 2) * 2) as usize;
    let deadline = Instant::now() + DEADLINE;
    let mut color = f.pixel("DUMMY0", px, py);
    while !(color[0] < 20 && color[1] > 90 && color[2] > 90) && Instant::now() < deadline {
        std::thread::sleep(STEP);
        color = f.pixel("DUMMY0", px, py);
    }
    assert!(
        color[0] < 20 && color[1] > 90 && color[2] > 90,
        "pager at {px},{py}: {color:?}; cell={cell:?}"
    );
    navigation_click(&f, Some(1), "1");
    f.until("graphical pager selects workspace at 200 percent", || {
        words(&mut x, root, b"_NET_CURRENT_DESKTOP") == [1]
    });
    f.server.tool_ok("xdotool", &["set_num_desktops", "2"]);
    f.until("workspace removal reconciles graphical pager", || {
        f.panel("DUMMY0").unwrap()["navigation"]["cells"]
            .as_array()
            .unwrap()
            .len()
            == 2
    });
}

#[test]
fn native_navigation_show_desktop_restores_exact_set_focus_and_cancels_for_new_clients() {
    let f = Fixture::new_with_wm(true);
    let mut x = f.x11();
    let root = x.screen().root;
    let a = create_task_client(&mut x, 100, "Normal", None, 0);
    let b = create_task_client(&mut x, 300, "Minimized", None, 0);
    let c = create_task_client(&mut x, 350, "Sticky", None, u32::MAX);
    let d = create_task_client(&mut x, 400, "Other workspace", None, 1);
    f.server.tool_ok(
        "xdotool",
        &[
            "set_desktop",
            "0",
            "windowminimize",
            &b.id().to_string(),
            "windowactivate",
            "--sync",
            &a.id().to_string(),
        ],
    );
    f.until("initial minimized client acknowledged", || {
        hidden(&mut x, b.id())
    });
    navigation_click(&f, None, "1");
    f.until(
        "show desktop hides only eligible clients and clears focus",
        || {
            words(&mut x, root, b"_NET_SHOWING_DESKTOP") == [1]
                && hidden(&mut x, a.id())
                && hidden(&mut x, c.id())
                && words(&mut x, root, b"_NET_ACTIVE_WINDOW") == [0]
        },
    );
    f.until("show desktop button follows root state", || {
        f.panel("DUMMY0").unwrap()["navigation"]["show_desktop"]["active"] == true
    });
    navigation_click(&f, None, "1");
    f.until(
        "restoration preserves minimized client and previous focus",
        || {
            words(&mut x, root, b"_NET_SHOWING_DESKTOP") == [0]
                && !hidden(&mut x, a.id())
                && !hidden(&mut x, c.id())
                && !hidden(&mut x, d.id())
                && hidden(&mut x, b.id())
                && words(&mut x, root, b"_NET_ACTIVE_WINDOW") == [a.id()]
        },
    );
    navigation_click(&f, None, "1");
    f.until("second show desktop", || {
        words(&mut x, root, b"_NET_SHOWING_DESKTOP") == [1]
    });
    f.server.tool_ok("xdotool", &["set_desktop", "1"]);
    f.until(
        "workspace transitions keep pending restoration coherent",
        || words(&mut x, root, b"_NET_CURRENT_DESKTOP") == [1] && hidden(&mut x, d.id()),
    );
    x.destroy_window(a).unwrap();
    x.synchronize().unwrap();
    navigation_click(&f, None, "1");
    f.until(
        "destroyed previous focus falls back to surviving current-workspace client",
        || {
            words(&mut x, root, b"_NET_SHOWING_DESKTOP") == [0]
                && !hidden(&mut x, d.id())
                && hidden(&mut x, b.id())
                && words(&mut x, root, b"_NET_ACTIVE_WINDOW") == [d.id()]
        },
    );
    navigation_click(&f, None, "1");
    f.until("third show desktop", || {
        words(&mut x, root, b"_NET_SHOWING_DESKTOP") == [1]
    });
    let new = create_task_client(&mut x, 200, "New while showing desktop", None, 1);
    f.until(
        "new client cancels old restore set without unminimizing it",
        || {
            words(&mut x, root, b"_NET_SHOWING_DESKTOP") == [0]
                && words(&mut x, root, b"_NET_ACTIVE_WINDOW") == [new.id()]
                && hidden(&mut x, d.id())
                && hidden(&mut x, b.id())
        },
    );
    assert!(f.bus().get_name_owner(PANEL_SERVICE).is_ok());
}

#[test]
fn native_navigation_middle_click_shades_without_minimizing_or_corrupting_geometry() {
    let f = Fixture::new_with_wm(true);
    let mut x = f.x11();
    let root = x.screen().root;
    let a = create_task_client(&mut x, 100, "Shade A", None, 0);
    let b = create_task_client(&mut x, 300, "Shade B", None, 0);
    let c = create_task_client(&mut x, 400, "Off workspace", None, 1);
    f.server.tool_ok("xdotool", &["set_desktop", "0"]);
    f.until("shade workspace selected", || {
        words(&mut x, root, b"_NET_CURRENT_DESKTOP") == [0]
    });
    f.until("shade clients managed", || {
        f.read().unwrap()["tasks"].as_array().unwrap().len() == 3
    });
    let shade = atom(&mut x, b"_NET_WM_STATE_SHADED").id();
    let peer = x.peer_window(a.id()).unwrap();
    let parent = match x
        .desktop_operation(X11DesktopOperation::PeerTree { window: peer })
        .unwrap()
    {
        X11DesktopResult::Tree(tree) => tree.parent.unwrap(),
        _ => panic!("frame tree"),
    };
    let before = x.query_window_geometry(parent).unwrap().geometry.height;
    navigation_click(&f, None, "2");
    f.until("middle click shades only current workspace", || {
        words(&mut x, a.id(), b"_NET_WM_STATE").contains(&shade)
            && words(&mut x, b.id(), b"_NET_WM_STATE").contains(&shade)
            && !words(&mut x, c.id(), b"_NET_WM_STATE").contains(&shade)
    });
    assert!(x.query_window_geometry(parent).unwrap().geometry.height < before);
    assert!(!hidden(&mut x, a.id()));
    assert_eq!(words(&mut x, root, b"_NET_SHOWING_DESKTOP"), [0]);
    navigation_click(&f, None, "2");
    f.until("second middle click restores full frame geometry", || {
        !words(&mut x, a.id(), b"_NET_WM_STATE").contains(&shade)
            && x.query_window_geometry(parent).unwrap().geometry.height == before
    });
}

#[test]
fn native_navigation_hover_and_foreign_drag_obey_dwell_leave_and_adoption() {
    let f = Fixture::new_with_wm(true);
    let mut x = f.x11();
    let root = x.screen().root;
    let source = create_task_client(&mut x, 100, "Hover source", None, 0);
    edit_navigation(&f, |s| s.show_on_hover = true);
    f.until("show on hover enabled", || {
        f.panel("DUMMY0").unwrap()["navigation"]["settings"]["show_on_hover"] == true
    });
    let (panel, px, py) = navigation_point(&f, None);
    f.server
        .tool_ok("xdotool", &["mousemove", "--window", &panel, &px, &py]);
    f.until("pointer hover temporarily shows desktop", || {
        words(&mut x, root, b"_NET_SHOWING_DESKTOP") == [1]
            && f.panel("DUMMY0").unwrap()["navigation"]["show_desktop"]["hover_owned"] == true
    });
    f.server.tool_ok("xdotool", &["mousemove", "500", "300"]);
    f.until("leaving restores hover-owned desktop", || {
        words(&mut x, root, b"_NET_SHOWING_DESKTOP") == [0] && !hidden(&mut x, source.id())
    });
    f.server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            "--window",
            &panel,
            &px,
            &py,
            "sleep",
            "0.1",
            "mousemove",
            "500",
            "300",
        ],
    );
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(words(&mut x, root, b"_NET_SHOWING_DESKTOP"), [0]);
    f.server
        .tool_ok("xdotool", &["mousemove", "--window", &panel, &px, &py]);
    f.until("hover ready for explicit adoption", || {
        words(&mut x, root, b"_NET_SHOWING_DESKTOP") == [1]
    });
    navigation_click(&f, None, "1");
    f.until("explicit click ends hover", || {
        words(&mut x, root, b"_NET_SHOWING_DESKTOP") == [0]
    });
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(
        words(&mut x, root, b"_NET_SHOWING_DESKTOP"),
        [0],
        "hover cannot undo an explicit click during the same pointer visit"
    );
    f.server.tool_ok("xdotool", &["mousemove", "500", "300"]);
    edit_navigation(&f, |s| s.show_on_hover = false);
    f.until("hover disabled for foreign drag", || {
        f.panel("DUMMY0").unwrap()["navigation"]["settings"]["show_on_hover"] == false
    });
    f.server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            "--window",
            &source.id().to_string(),
            "50",
            "50",
            "mousedown",
            "1",
            "mousemove",
            "--window",
            &panel,
            &px,
            &py,
        ],
    );
    f.until("foreign drag toggles show desktop after dwell", || {
        words(&mut x, root, b"_NET_SHOWING_DESKTOP") == [1]
    });
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(words(&mut x, root, b"_NET_SHOWING_DESKTOP"), [1]);
    f.server
        .tool_ok("xdotool", &["mouseup", "1", "mousemove", "500", "300"]);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(words(&mut x, root, b"_NET_SHOWING_DESKTOP"), [1]);
    navigation_click(&f, None, "1");
    f.until("explicit click restores drag-shown desktop", || {
        words(&mut x, root, b"_NET_SHOWING_DESKTOP") == [0]
    });
}

fn application_fixture(f: &Fixture, id: &str, extra: &str) {
    let path = f.directory.join("data/applications");
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(
        path.join(id),
        format!("[Desktop Entry]\nType=Application\nName={id}\nExec=/bin/true\n{extra}\n"),
    )
    .unwrap();
}
fn application_menu_state(f: &Fixture) -> serde_json::Value {
    f.panel("DUMMY0").unwrap()["applications"].clone()
}
fn popup_applications(f: &Fixture) {
    let reply = f
        .bus()
        .call(
            PANEL_SERVICE,
            PANEL_PATH,
            PANEL_SERVICE,
            "PluginEvent",
            vec![
                BusValue::String("applicationsmenu".into()),
                BusValue::String("popup".into()),
                BusValue::Variant(Box::new(BusValue::Bool(false))),
            ],
        )
        .unwrap();
    assert_eq!(reply.kind, BusMessageKind::MethodReturn);
}
#[test]
fn native_start_scrolls_focused_categories_and_launches_with_keys() {
    let f = Fixture::new();
    let marker = f.directory.join("start-launch.txt");
    application_fixture(
        &f,
        "startfixture.desktop",
        &format!("Categories=Game;\nExec=/usr/bin/touch {}", marker.display()),
    );
    application_fixture(&f, "hidden.desktop", "Categories=Game;\nNoDisplay=true");
    // The popup holds its catalog until dismissed. Wait for this panel's rescan.
    f.until("Start indexes the new game", || {
        application_menu_state(&f)["menu"][0]["children"][0]["desktop_id"] == "startfixture.desktop"
    });
    popup_applications(&f);
    f.until("Start opens on pinned", || {
        application_menu_state(&f)["start"]["category"] == "Pinned"
    });
    // DUMMY0 has a 64 px top panel. Hover only fades the selected pill.
    f.server.tool_ok("xdotool", &["mousemove", "80", "204"]);
    f.until("glass fades on hover", || {
        application_menu_state(&f)["start"]["reflection"] == 0.0
    });
    f.server.tool_ok("xdotool", &["mousemove", "308", "288"]);
    f.until("glass returns on leave", || {
        application_menu_state(&f)["start"]["reflection"] == 1.0
    });
    // The pointer is over the grid, while the tab still has keyboard focus.
    f.server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            "308",
            "288",
            "click",
            "--repeat",
            "4",
            "--delay",
            "30",
            "5",
        ],
    );
    f.until("four wheel detents reach Games", || {
        let menu = application_menu_state(&f);
        menu["start"]["category"] == "Games" && menu["start"]["count"] == 1
    });
    f.server
        .tool_ok("xdotool", &["key", "Left", "Right", "Down"]);
    f.until("grid receives keyboard focus", || {
        application_menu_state(&f)["start"]["focused_tile"] == 0
    });
    f.server.tool_ok("xdotool", &["key", "Return"]);
    f.until("Start launches and dismisses", || {
        marker.is_file() && application_menu_state(&f)["open"] == false
    });
}

#[test]
fn native_applications_menu_tracks_custom_tree_live_visibility_and_remote_keyboard_launch() {
    let f = Fixture::new();
    let marker = f.directory.join("menu-launch.txt");
    application_fixture(
        &f,
        "fixture.desktop",
        &format!(
            "Categories=Fixture;\nExec=/usr/bin/touch {}",
            marker.display()
        ),
    );
    application_fixture(&f, "hidden.desktop", "Categories=Fixture;\nNoDisplay=true");
    let menu = f.directory.join("custom.menu");
    std::fs::write(&menu,"<Menu><Name>Root</Name><DefaultAppDirs/><Menu><Name>Fixture</Name><Include><Category>Fixture</Category></Include></Menu></Menu>").unwrap();
    let mut store = f.store();
    store
        .panels
        .get_mut("DUMMY0")
        .unwrap()
        .applications
        .custom_file = Some(menu.clone());
    store
        .save(&PanelCustomizationStore::path_for(&f.config))
        .unwrap();
    f.until("custom native menu hierarchy ready", || {
        application_menu_state(&f)["menu"][0]["children"][0]["desktop_id"] == "fixture.desktop"
    });
    popup_applications(&f);
    f.until("remote application menu mapped", || {
        application_menu_state(&f)["open"] == true
    });
    // Five native session actions precede the configured tree; End selects its single category.
    f.server.tool_ok("xdotool", &["key", "End"]);
    f.until("category selected", || {
        application_menu_state(&f)["selected"] == "Fixture"
    });
    f.server.tool_ok("xdotool", &["key", "Right"]);
    f.until("native submenu is mapped", || {
        application_menu_state(&f)["submenus"][0]["open"] == true
    });
    f.server.tool_ok("xdotool", &["key", "Home"]);
    f.until("native submenu entry is selected", || {
        application_menu_state(&f)["submenus"][0]["selected"] == "fixture.desktop"
    });
    f.server.tool_ok("xdotool", &["key", "Return"]);
    f.until("nested native menu launches selected desktop entry", || {
        marker.is_file()
    });
    application_fixture(&f, "new.desktop", "Categories=Fixture;");
    f.until("new desktop entry appears without panel restart", || {
        application_menu_state(&f)["menu"][0]["children"]
            .as_array()
            .is_some_and(|a| a.len() == 2)
    });
    application_fixture(&f, "fixture.desktop", "Categories=Fixture;\nHidden=true");
    std::fs::remove_file(f.directory.join("data/applications/new.desktop")).unwrap();
    f.until("hidden/deleted desktop entries disappear", || {
        application_menu_state(&f)["menu"]
            .as_array()
            .is_some_and(Vec::is_empty)
    });
    std::fs::write(&menu,"<Menu><Name>Root</Name><DefaultAppDirs/><Include><Filename>hidden.desktop</Filename></Include></Menu>").unwrap();
    application_fixture(&f, "hidden.desktop", "NoDisplay=false");
    f.until("changed custom file refreshes native menu", || {
        application_menu_state(&f)["menu"][0]["desktop_id"] == "hidden.desktop"
    });
    let old = application_menu_state(&f)["revision"].clone();
    std::fs::write(&menu, "<Menu><broken>").unwrap();
    f.until("malformed live menu reports error", || {
        application_menu_state(&f)["note"].is_string()
    });
    assert_eq!(application_menu_state(&f)["revision"], old);
}

fn launcher_bounds(f: &Fixture, id: u64) -> serde_json::Value {
    f.panel("DUMMY0")
        .and_then(|p| {
            p["customization"]["items"]
                .as_array()?
                .iter()
                .find(|i| i["id"] == format!("launcher:{id}"))
                .map(|i| i["physical_bounds"].clone())
        })
        .unwrap_or_default()
}
#[test]
fn native_launcher_group_menu_promotes_selected_entry_and_real_xdnd_preserves_file_arguments() {
    let f = Fixture::new_with_wm(true);
    let marker = f.directory.join("group-selected");
    let record = f.directory.join("drop-args.json");
    let script = f.directory.join("record.py");
    std::fs::write(
        &script,
        "import sys,json\nwith open(sys.argv[1],'w') as f: json.dump(sys.argv[2:],f)\n",
    )
    .unwrap();
    application_fixture(
        &f,
        "one.desktop",
        &format!(
            "Exec=/usr/bin/python3 \"{}\" \"{}\" \"fixed words\" %F",
            script.display(),
            record.display()
        ),
    );
    application_fixture(
        &f,
        "two.desktop",
        &format!("Exec=/usr/bin/touch {}", marker.display()),
    );
    let mut panels = PanelItems::load(&PanelItems::path_for(&f.config)).unwrap();
    panels.panels.get_mut("DUMMY0").unwrap().launchers = vec!["one.desktop".into()];
    panels.save(&PanelItems::path_for(&f.config)).unwrap();
    f.until("launcher bound", || {
        f.store().panels["DUMMY0"].launchers.len() == 1
    });
    let mut store = f.store();
    let stable = store.panels["DUMMY0"].launchers[0].id;
    store
        .panels
        .get_mut("DUMMY0")
        .unwrap()
        .launcher_settings
        .insert(
            stable,
            hexface::panel_applications::LauncherSettings {
                entries: vec!["two.desktop".into()],
                move_first: true,
                ..Default::default()
            },
        );
    store
        .save(&PanelCustomizationStore::path_for(&f.config))
        .unwrap();
    std::thread::sleep(Duration::from_millis(800));
    f.until("launcher group has physical allocation", || {
        let b = launcher_bounds(&f, stable);
        b[0].as_i64().is_some_and(|x| x >= 0) && b[2].as_i64().is_some_and(|w| w > 1)
    });
    let bounds = launcher_bounds(&f, stable);
    let x = (bounds[0].as_i64().unwrap() + bounds[2].as_i64().unwrap() / 2).to_string();
    let y = (bounds[1].as_i64().unwrap() + bounds[3].as_i64().unwrap() / 2).to_string();
    f.server
        .tool_ok("xdotool", &["mousemove", &x, &y, "click", "3"]);
    std::thread::sleep(Duration::from_millis(200));
    f.server
        .tool_ok("xdotool", &["key", "Home", "Down", "Return"]);
    f.until("group secondary launches and becomes primary", || {
        marker.is_file() && f.store().panels["DUMMY0"].launchers[0].desktop_id == "two.desktop"
    });
    // Restore a file-taking primary before dropping two independently encoded local URIs.
    let mut panels = PanelItems::load(&PanelItems::path_for(&f.config)).unwrap();
    panels.panels.get_mut("DUMMY0").unwrap().launchers[0] = "one.desktop".into();
    panels.save(&PanelItems::path_for(&f.config)).unwrap();
    f.until("file launcher restored", || {
        f.store().panels["DUMMY0"].launchers[0].desktop_id == "one.desktop"
    });
    let stable = f.store().panels["DUMMY0"].launchers[0].id;
    f.until("restored launcher has physical allocation", || {
        let b = launcher_bounds(&f, stable);
        b[0].as_i64().is_some_and(|x| x >= 0) && b[2].as_i64().is_some_and(|w| w > 1)
    });
    let bounds = launcher_bounds(&f, stable);
    let destination = (
        bounds[0].as_i64().unwrap() + bounds[2].as_i64().unwrap() / 2,
        bounds[1].as_i64().unwrap() + bounds[3].as_i64().unwrap() / 2,
    );
    let mut connection = f.x11();
    let panel = f.panel("DUMMY0").unwrap()["panel"]["id"].as_u64().unwrap() as u32;
    assert_eq!(
        words(&mut connection, panel, b"XdndAware"),
        [5],
        "native panel advertises XDND"
    );
    let display = f.server.name();
    let source = std::thread::spawn(move || {
        use hexface::gdk_drag::{
            GdkDragAction, GdkDragActions, GdkDragContext, GdkDragOffer, GdkDragPhase,
            GdkDragProtocol, drag_find_window_for_screen,
        };
        use hexface::{Label, OwnedWidget, Window};
        let runtime = hexface::application::ApplicationRuntime::default();
        let initialization = hexface::toolkit_init::GtkInitialization::new(&runtime);
        let mut arguments = vec![
            "hexface-private-drop-source".into(),
            "--display".into(),
            display,
        ];
        assert!(
            runtime
                .context()
                .wait_future(initialization.init_check(&mut arguments), DEADLINE)
                .unwrap()
        );
        let display = runtime.display_manager().get_default_display().unwrap();
        let window = Window::with_environment(&runtime.window_environment()).unwrap();
        window.set_title(Some("Private URI source")).unwrap();
        window.set_default_size(160, 80);
        window
            .set_child(Some(&OwnedWidget::new(Label::new("Private URI source"))))
            .unwrap();
        window.widget().show_all().unwrap();
        runtime
            .context()
            .wait_future(
                window.native_adapter().unwrap().set_physical_bounds(Some(
                    hexface::geometry::PixelRect::new(100, 180, 160, 80).unwrap(),
                )),
                DEADLINE,
            )
            .unwrap()
            .unwrap();
        let native = window.widget().get_window().unwrap();
        let pointer = display.get_default_seat().unwrap().get_pointer().unwrap();
        let mut atoms = hexface::gdk_values::GdkAtomTable::new();
        let target = atoms.intern("text/uri-list", false).unwrap();
        let offer = GdkDragOffer {
            target: target.clone(),
            property_type: target,
            data: X11PropertyData::from_bytes(
                b"file:///tmp/a%20file\r\nfile:///tmp/second\r\n".to_vec(),
            )
            .unwrap(),
        };
        let drag = runtime
            .context()
            .wait_future(
                GdkDragContext::begin(
                    &native,
                    &pointer,
                    vec![offer],
                    GdkDragActions::new([GdkDragAction::Copy]),
                    None,
                    0,
                ),
                DEADLINE,
            )
            .unwrap()
            .unwrap();
        runtime
            .context()
            .wait_future(
                drag.bind_event_runtime(&display, &runtime.event_runtime().unwrap()),
                DEADLINE,
            )
            .unwrap()
            .unwrap();
        let (source_drag, context) = (drag.clone(), runtime.context());
        native.connect_event(move |event| {
            let (drag, event) = (source_drag.clone(), event.clone());
            context.spawn_local(async move {
                drag.handle_event(&event).await.unwrap();
            });
        });
        let (peer, protocol) = runtime
            .context()
            .wait_future(
                drag_find_window_for_screen(
                    &drag,
                    None,
                    &display.get_default_screen(),
                    destination.0 as i32,
                    destination.1 as i32,
                ),
                DEADLINE,
            )
            .unwrap()
            .unwrap();
        assert_eq!(protocol, GdkDragProtocol::Xdnd);
        assert_eq!(peer.unwrap().id(), panel);
        runtime
            .context()
            .wait_future(
                drag.motion(
                    peer,
                    destination.0 as i16,
                    destination.1 as i16,
                    GdkDragAction::Copy,
                    0,
                ),
                DEADLINE,
            )
            .unwrap()
            .unwrap();
        let deadline = Instant::now() + DEADLINE;
        while drag.get_selected_action() != Some(GdkDragAction::Copy) {
            assert!(
                Instant::now() < deadline,
                "launcher did not accept XDND motion"
            );
            runtime.context().iteration().unwrap();
            std::thread::sleep(STEP);
        }
        runtime
            .context()
            .wait_future(drag.drop(0), DEADLINE)
            .unwrap()
            .unwrap();
        while drag.phase() != GdkDragPhase::Finished {
            assert!(
                Instant::now() < deadline,
                "launcher did not finish XDND transfer"
            );
            runtime.context().iteration().unwrap();
            std::thread::sleep(STEP);
        }
        assert_eq!(drag.drop_succeeded(), Some(true));
        window.widget().destroy();
    });
    source.join().unwrap();
    f.until("actual XDND delivers both files without a shell", || {
        std::fs::read(&record)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            == Some(serde_json::json!([
                "fixed words",
                "/tmp/a file",
                "/tmp/second"
            ]))
    });
}

fn add_tray(f: &Fixture) -> u64 {
    let path = PanelPluginRegistry::path_for(&f.config);
    let mut registry = PanelPluginRegistry::load(&path).unwrap();
    let id = registry.add("DUMMY0", "systray").unwrap();
    registry.save(&path).unwrap();
    f.until("tray native root and services ready", || {
        f.read()
            .is_some_and(|s| s["tray"]["owns_watcher"] == true && s["tray"]["legacy_owner"] == true)
            && f.item("DUMMY0", &PanelItemId::Plugin(id)).is_some()
    });
    id
}
fn plugin_pixels(f: &Fixture, home: &str, b: &serde_json::Value, color: [u8; 3]) -> usize {
    plugin_pixel_count(f, home, b, |pixel| {
        pixel == color
            || color == [32, 40, 48]
                && pixel[0] < 160
                && pixel[1] >= pixel[0] + 5
                && pixel[2] >= pixel[1] + 5
    })
}
fn plugin_pixel_count(
    f: &Fixture,
    home: &str,
    b: &serde_json::Value,
    predicate: impl Fn([u8; 3]) -> bool,
) -> usize {
    let _ = f.pixel(home, 0, 0);
    let data = std::fs::read(f.directory.join("capture.xwd")).unwrap();
    let word = |i: usize| u32::from_be_bytes(data[i * 4..i * 4 + 4].try_into().unwrap());
    let offset = word(0) as usize + word(19) as usize * 12;
    let bounds = b
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect::<Vec<_>>();
    let mut count = 0;
    for y in bounds[1].max(0)..(bounds[1] + bounds[3]).max(0) {
        for x in bounds[0].max(0)..(bounds[0] + bounds[2]).max(0) {
            let at = offset + y as usize * word(12) as usize + x as usize * 4;
            if at + 4 > data.len() {
                continue;
            }
            let p = u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
            let channel = |n| ((p & word(n)) >> word(n).trailing_zeros()) as u8;
            let pixel = [channel(14), channel(15), channel(16)];
            if predicate(pixel) {
                count += 1;
            }
        }
    }
    count
}
#[test]
fn native_clock_modes_paint_faces_live_preserve_provider_and_toggle_calendar() {
    use hexface::panel_clock::ClockMode;
    let f = Fixture::new();
    let path = PanelPluginRegistry::path_for(&f.config);
    let initial = PanelPluginRegistry::load(&path)
        .unwrap()
        .instances
        .into_iter()
        .find(|i| i.kind == "clock" && i.output == "DUMMY0")
        .unwrap();
    let pid = f.read().unwrap()["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["instance_id"] == initial.id)
        .unwrap()["pid"]
        .clone();
    let mut x = f.x11();
    let output = x
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs
        .into_iter()
        .find(|o| o.name == "DUMMY0")
        .unwrap()
        .id;
    x.set_output_scale(output, hexface::ScaleFactor::new(2, 1).unwrap())
        .unwrap();
    x.synchronize().unwrap();
    f.until("clock panel uses 200 percent scale", || {
        f.panel("DUMMY0").unwrap()["panel"]["scale"]["numerator"] == 2
    });
    for mode in [
        ClockMode::Analog,
        ClockMode::Binary,
        ClockMode::Lcd,
        ClockMode::Fuzzy,
        ClockMode::Digital,
    ] {
        let mut registry = PanelPluginRegistry::load(&path).unwrap();
        let mut settings = hexface::panel_plugins::ClockSettings::default();
        settings.mode = mode;
        settings.timezone = "America/New_York".into();
        settings.format = "%H:%M:%S %Z".into();
        registry
            .configure(initial.id, PluginSettings::Clock(settings))
            .unwrap();
        registry.save(&path).unwrap();
        f.until(
            "clock mode acknowledged without replacing its process",
            || {
                f.read().unwrap()["extensions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|i| {
                        i["instance_id"] == initial.id
                            && i["settings"]["mode"] == mode.key()
                            && i["acknowledged"] == true
                            && i["pid"] == pid
                    })
            },
        );
        if mode.graphical() {
            f.until("clock face pixels reach the native panel", || {
                let Some(item) = f.item("DUMMY0", &PanelItemId::Plugin(initial.id)) else {
                    return false;
                };
                let b = &item["physical_bounds"];
                b[0].as_i64().is_some_and(|x| x >= 0)
                    && plugin_pixels(&f, "DUMMY0", b, [32, 40, 48]) > 8
            });
        }
    }
    let reply = f
        .bus()
        .call(
            PANEL_SERVICE,
            PANEL_PATH,
            PANEL_SERVICE,
            "PluginEvent",
            vec![
                BusValue::String(format!("clock-{}", initial.id)),
                BusValue::String("popup-calendar".into()),
                BusValue::Variant(Box::new(BusValue::Bool(false))),
            ],
        )
        .unwrap();
    assert_eq!(reply.kind, BusMessageKind::MethodReturn);
    f.until("calendar popup is visible", || {
        named_dialog(&f, "Calendar — Hexface").is_some()
    });
    let reply = f
        .bus()
        .call(
            PANEL_SERVICE,
            PANEL_PATH,
            PANEL_SERVICE,
            "PluginEvent",
            vec![
                BusValue::String(format!("clock-{}", initial.id)),
                BusValue::String("popup-calendar".into()),
                BusValue::Variant(Box::new(BusValue::Bool(false))),
            ],
        )
        .unwrap();
    assert_eq!(reply.kind, BusMessageKind::MethodReturn);
    f.until("calendar toggles closed", || {
        named_dialog(&f, "Calendar — Hexface").is_none()
    });
}
fn tray_socket(f: &Fixture, window: u32) -> Option<u32> {
    f.panel("DUMMY0")?["tray"]["legacy"]
        .as_array()?
        .iter()
        .find(|i| i["window"] == window && i["embedded"] == true)?["socket"]
        .as_u64()
        .map(|n| n as u32)
}
fn dock_fixture(f: &Fixture, x: &mut X11Connection, window: X11Window) {
    let manager = f.read().unwrap()["tray"]["legacy_manager"]
        .as_u64()
        .unwrap() as u32;
    let owner = x.peer_window(manager).unwrap();
    let opcode = atom(x, b"_NET_SYSTEM_TRAY_OPCODE");
    x.desktop_operation(X11DesktopOperation::ClientMessage {
        destination: owner,
        window: owner,
        message_type: opcode,
        payload: [0, 0, window.id(), 0, 0],
    })
    .unwrap();
    x.synchronize().unwrap();
}
#[test]
fn native_xembed_tray_docks_validated_clients_rejects_conflicts_and_reconnects_after_restart_and_scale()
 {
    let f = Fixture::new();
    let tray = add_tray(&f);
    let mut x = f.x11();
    let root = x.screen().root;
    let (window, _) = x
        .create_window(
            X11WindowGeometry {
                x: 100,
                y: 180,
                width: 16,
                height: 16,
            },
            X11EventMask::STRUCTURE,
        )
        .unwrap();
    let info = atom(&mut x, b"_XEMBED_INFO");
    x.change_property(
        window,
        info,
        info,
        &X11PropertyData::from_words(vec![0, 1]).unwrap(),
    )
    .unwrap();
    let name = atom(&mut x, b"_NET_WM_NAME");
    let utf8 = atom(&mut x, b"UTF8_STRING");
    x.change_property(
        window,
        name,
        utf8,
        &X11PropertyData::from_bytes(b"Independent tray icon".to_vec()).unwrap(),
    )
    .unwrap();
    x.map_window(window).unwrap();
    x.synchronize().unwrap();
    dock_fixture(&f, &mut x, window);
    f.until("foreign icon embedded in a native socket", || {
        tray_socket(&f, window.id()).is_some()
    });
    let socket = tray_socket(&f, window.id()).unwrap();
    assert_eq!(
        x.query_window_tree(x.peer_window(window.id()).unwrap())
            .unwrap()
            .parent
            .unwrap()
            .id(),
        socket
    );
    let other = hexface::legacy_tray::LegacyTray::connect(&f.server.name()).unwrap();
    assert!(!other.owned());
    drop(other);
    assert_eq!(f.read().unwrap()["tray"]["legacy_owner"], true);
    dock_fixture(&f, &mut x, window);
    f.until("duplicate dock preserves the socket", || {
        tray_socket(&f, window.id()) == Some(socket)
    });
    let manager = f.read().unwrap()["tray"]["legacy_manager"]
        .as_u64()
        .unwrap() as u32;
    let owner = x.peer_window(manager).unwrap();
    let opcode = atom(&mut x, b"_NET_SYSTEM_TRAY_OPCODE");
    x.desktop_operation(X11DesktopOperation::ClientMessage {
        destination: owner,
        window: owner,
        message_type: opcode,
        payload: [0, 0, root, 0, 0],
    })
    .unwrap();
    x.synchronize().unwrap();
    f.until("malformed dock reports a bounded error", || {
        f.read().unwrap()["tray"]["legacy_error"].is_string()
    });
    assert_eq!(
        f.panel("DUMMY0").unwrap()["tray"]["legacy"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let outputs = x.discover_outputs(&Default::default()).unwrap();
    let output = outputs
        .outputs
        .iter()
        .find(|o| o.name == "DUMMY0")
        .unwrap()
        .id;
    x.set_output_scale(output, hexface::ScaleFactor::new(2, 1).unwrap())
        .unwrap();
    x.synchronize().unwrap();
    f.until("tray re-embeds at 200 percent", || {
        f.panel("DUMMY0").unwrap()["panel"]["scale"]["numerator"] == 2
            && tray_socket(&f, window.id()).is_some_and(|id| id != socket)
    });
    let previous = f.read().unwrap()["panel_owner"].clone();
    f.bus()
        .call(
            PANEL_SERVICE,
            PANEL_PATH,
            PANEL_SERVICE,
            "Terminate",
            vec![BusValue::Bool(true)],
        )
        .unwrap();
    f.until("replacement tray manager owns the screen", || {
        f.read()
            .is_some_and(|s| s["panel_owner"] != previous && s["tray"]["legacy_owner"] == true)
    });
    assert!(
        x.query_window_geometry(x.peer_window(window.id()).unwrap())
            .is_ok(),
        "save-set preserves a foreign client across host exec"
    );
    dock_fixture(&f, &mut x, window);
    f.until("client reconnects to replacement tray", || {
        tray_socket(&f, window.id()).is_some()
    });
    let mut registry =
        PanelPluginRegistry::load(&PanelPluginRegistry::path_for(&f.config)).unwrap();
    registry.remove(tray).unwrap();
    registry
        .save(&PanelPluginRegistry::path_for(&f.config))
        .unwrap();
    f.until(
        "removing the last tray releases selection and rescues the client",
        || f.read().unwrap()["tray"]["legacy_manager"].is_null(),
    );
    assert_eq!(
        x.query_window_tree(x.peer_window(window.id()).unwrap())
            .unwrap()
            .parent
            .unwrap()
            .id(),
        root
    );
    x.destroy_window(window).unwrap();
    x.synchronize().unwrap();
}

#[derive(Clone)]
struct NotifierFixtureState {
    status: String,
    title: String,
    bad_pixels: bool,
    density_variants: bool,
    revision: u32,
    actions: Vec<(String, Vec<BusValue>)>,
}
struct NotifierFixture {
    state: std::sync::Arc<std::sync::Mutex<NotifierFixtureState>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    owner: String,
}
fn notifier_dictionary(values: Vec<(&str, BusValue)>) -> BusValue {
    BusValue::Array {
        element_signature: "{sv}".into(),
        values: values
            .into_iter()
            .map(|(k, v)| {
                BusValue::DictEntry(
                    Box::new(BusValue::String(k.into())),
                    Box::new(BusValue::Variant(Box::new(v))),
                )
            })
            .collect(),
    }
}
fn notifier_layout() -> BusValue {
    BusValue::Struct(vec![
        BusValue::I32(0),
        notifier_dictionary(vec![]),
        BusValue::Array {
            element_signature: "v".into(),
            values: vec![BusValue::Variant(Box::new(BusValue::Struct(vec![
                BusValue::I32(7),
                notifier_dictionary(vec![
                    ("label", BusValue::String("Action".into())),
                    ("enabled", BusValue::Bool(true)),
                ]),
                BusValue::Array {
                    element_signature: "v".into(),
                    values: vec![],
                },
            ])))],
        },
    ])
}
impl NotifierFixture {
    fn new(f: &Fixture) -> Self {
        let state = std::sync::Arc::new(std::sync::Mutex::new(NotifierFixtureState {
            status: "Active".into(),
            title: "Independent notifier".into(),
            bad_pixels: false,
            density_variants: false,
            revision: 1,
            actions: Vec::new(),
        }));
        let shared = state.clone();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopping = stop.clone();
        let address = f.address.clone();
        let (ready, receiver) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let mut bus = DesktopBusConnection::connect_address(&address).unwrap();
            assert_eq!(
                bus.request_name("org.example.HexfaceTrayFixture", 4)
                    .unwrap(),
                1
            );
            for service in [
                "org.example.HexfaceTrayFixture",
                "/CustomItem",
                "org.example.HexfaceTrayFixture",
            ] {
                let reply = bus
                    .call(
                        hexface::panel_tray::WATCHERS[0],
                        hexface::panel_tray::WATCHER_PATH,
                        hexface::panel_tray::WATCHERS[0],
                        "RegisterStatusNotifierItem",
                        vec![BusValue::String(service.into())],
                    )
                    .unwrap();
                assert_eq!(reply.kind, BusMessageKind::MethodReturn);
            }
            ready.send(bus.unique_name().to_owned()).unwrap();
            let mut revision = 0;
            while !stopping.load(std::sync::atomic::Ordering::Relaxed) {
                let current = shared.lock().unwrap().clone();
                if current.revision != revision {
                    revision = current.revision;
                    for path in ["/StatusNotifierItem", "/CustomItem"] {
                        bus.signal(
                            path,
                            hexface::panel_tray::ITEM_INTERFACE,
                            "NewStatus",
                            vec![BusValue::String(current.status.clone())],
                        )
                        .unwrap();
                        bus.signal(path, hexface::panel_tray::ITEM_INTERFACE, "NewIcon", vec![])
                            .unwrap();
                    }
                }
                let mut messages = bus.take_pending();
                if let Some(message) = bus.receive(Duration::from_millis(10)).unwrap() {
                    messages.push(message);
                }
                for message in messages {
                    if message.kind != BusMessageKind::MethodCall {
                        continue;
                    }
                    let member = message.member.as_deref().unwrap_or("");
                    let body = match member {
                        "GetAll" => {
                            let bytes = if current.bad_pixels {
                                vec![255, 1, 2]
                            } else {
                                [255, 221, 48, 32].repeat(4)
                            };
                            let variants = if current.density_variants {
                                [
                                    (16, [255, 224, 0, 0]),
                                    (32, [255, 0, 224, 0]),
                                    (64, [255, 0, 0, 224]),
                                ]
                                .into_iter()
                                .map(|(edge, color)| {
                                    BusValue::Struct(vec![
                                        BusValue::I32(edge),
                                        BusValue::I32(edge),
                                        BusValue::ByteArray(
                                            color.repeat(edge as usize * edge as usize),
                                        ),
                                    ])
                                })
                                .collect()
                            } else {
                                vec![BusValue::Struct(vec![
                                    BusValue::I32(2),
                                    BusValue::I32(2),
                                    BusValue::ByteArray(bytes),
                                ])]
                            };
                            vec![notifier_dictionary(vec![
                                ("Title", BusValue::String(current.title.clone())),
                                ("Status", BusValue::String(current.status.clone())),
                                ("IconName", BusValue::String(String::new())),
                                (
                                    "IconPixmap",
                                    BusValue::Array {
                                        element_signature: "(iiay)".into(),
                                        values: variants,
                                    },
                                ),
                                ("Menu", BusValue::ObjectPath("/Menu".into())),
                                ("ItemIsMenu", BusValue::Bool(false)),
                                (
                                    "ToolTip",
                                    BusValue::Struct(vec![
                                        BusValue::String(String::new()),
                                        BusValue::Array {
                                            element_signature: "(iiay)".into(),
                                            values: Vec::new(),
                                        },
                                        BusValue::String("Fixture".into()),
                                        BusValue::String("Tooltip".into()),
                                    ]),
                                ),
                            ])]
                        }
                        "AboutToShow" => vec![BusValue::Bool(false)],
                        "GetLayout" => vec![BusValue::U32(current.revision), notifier_layout()],
                        "Activate" | "SecondaryActivate" | "ContextMenu" | "Scroll" | "Event" => {
                            shared
                                .lock()
                                .unwrap()
                                .actions
                                .push((member.into(), message.body.clone()));
                            vec![]
                        }
                        _ => vec![],
                    };
                    if message.flags & 1 == 0 {
                        bus.reply(&message, body).unwrap();
                    }
                }
            }
        });
        let owner = receiver.recv_timeout(DEADLINE).unwrap();
        Self {
            state,
            stop,
            thread: Some(thread),
            owner,
        }
    }
    fn update(&self, edit: impl FnOnce(&mut NotifierFixtureState)) {
        let mut state = self.state.lock().unwrap();
        edit(&mut state);
        state.revision += 1;
    }
}
impl Drop for NotifierFixture {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}
/// The icons behind the arrow of the panel, which this opens if necessary.
fn native_notifiers(f: &Fixture) -> Vec<serde_json::Value> {
    let Some(panel) = f.panel("DUMMY0") else {
        return Vec::new();
    };
    let arrow = &panel["tray"]["arrows"][0];
    if arrow["visible"] == true && arrow["open"] == false {
        let (panel, x, y) = task_control_point(f, "DUMMY0", &arrow["bounds"]);
        let place = ["mousemove", "--window", &panel, &x, &y, "click", "1"];
        f.server.tool_ok("xdotool", &place);
        std::thread::sleep(Duration::from_millis(300));
    }
    let panel = f.panel("DUMMY0");
    let items = panel.and_then(|panel| panel["tray"]["items"].as_array().cloned());
    items.unwrap_or_default()
}

/// The window with an icon, and the middle of the icon there in physical pixels.
fn notifier_place(f: &Fixture, item: &serde_json::Value) -> (String, usize, usize) {
    let panel = f.panel("DUMMY0").unwrap();
    let scale = &panel["panel"]["scale"];
    let scale = ["numerator", "denominator"].map(|part| scale[part].as_i64().unwrap());
    let window = item["window"].as_u64().unwrap().to_string();
    let bounds = &item["bounds"];
    let middle = |at: usize| {
        let middle = bounds[at].as_i64().unwrap() + bounds[at + 2].as_i64().unwrap() / 2;
        (middle * scale[0] / scale[1]) as usize
    };
    (window, middle(0), middle(1))
}

fn notifier_pixel(f: &Fixture, item: &serde_json::Value) -> [u8; 3] {
    let (window, x, y) = notifier_place(f, item);
    f.window_pixel(&window, x, y)
}

/// Clicks on the icon of a path, and thereby closes the popup.
fn click_notifier(f: &Fixture, path: &str, button: &str) {
    let mut item = None;
    f.until("an icon to click on", || {
        item = native_notifiers(f).into_iter().find(|i| i["path"] == path);
        item.is_some()
    });
    let (window, x, y) = notifier_place(f, &item.unwrap());
    let (x, y) = (x.to_string(), y.to_string());
    let place = ["mousemove", "--window", &window, &x, &y, "click", button];
    f.server.tool_ok("xdotool", &place);
}

#[test]
fn native_notifier_registers_both_forms_renders_argb_actions_menus_live_status_and_owner_loss() {
    let f = Fixture::new();
    add_tray(&f);
    let fixture = NotifierFixture::new(&f);
    f.until("two registration forms render once each", || {
        let items = native_notifiers(&f);
        items.len() == 2
            && items.iter().all(|i| {
                i["title"] == "Independent notifier"
                    && i["bounds"][0].as_i64().is_some_and(|n| n >= 0)
                    && i["bounds"][2].as_i64().is_some_and(|n| n > 1)
            })
    });
    assert!(
        native_notifiers(&f)
            .iter()
            .all(|i| i["owner"] == fixture.owner)
    );
    let mut connection = f.x11();
    let output = connection
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs
        .into_iter()
        .find(|o| o.name == "DUMMY0")
        .unwrap()
        .id;
    connection
        .set_output_scale(output, hexface::ScaleFactor::new(2, 1).unwrap())
        .unwrap();
    connection.synchronize().unwrap();
    f.until("notifier icon uses managed pixels at 200 percent", || {
        if f.panel("DUMMY0").unwrap()["panel"]["scale"]["numerator"] != 2 {
            return false;
        }
        let items = native_notifiers(&f);
        items.first().is_some_and(|i| {
            notifier_pixel(&f, i) == [221, 48, 32]
        })
    });
    let path = "/StatusNotifierItem";
    click_notifier(&f, path, "4");
    click_notifier(&f, path, "1");
    f.until("primary activation reaches the unique item owner", || {
        fixture
            .state
            .lock()
            .unwrap()
            .actions
            .iter()
            .any(|(m, _)| m == "Activate")
    });
    click_notifier(&f, path, "2");
    f.until("secondary and wheel actions reach the item", || {
        let s = fixture.state.lock().unwrap();
        s.actions.iter().any(|(m, _)| m == "SecondaryActivate")
            && s.actions.iter().any(|(m, _)| m == "Scroll")
    });
    click_notifier(&f, path, "3");
    f.until("DBusMenu opens as native menu", || {
        f.panel("DUMMY0").unwrap()["tray"]["menu_open"] == true
    });
    f.server.tool_ok("xdotool", &["key", "Home"]);
    f.until("native tray menu selects decoded action", || {
        f.panel("DUMMY0").unwrap()["tray"]["menu_selected"] == "Action"
    });
    f.server.tool_ok("xdotool", &["key", "Return"]);
    f.until(
        "native menu forwards a clicked event with the remote id",
        || {
            fixture
                .state
                .lock()
                .unwrap()
                .actions
                .iter()
                .any(|(m, b)| m == "Event" && b.first() == Some(&BusValue::I32(7)))
        },
    );
    fixture.update(|s| s.status = "Passive".into());
    f.until("Passive items leave the native tray", || {
        native_notifiers(&f).is_empty()
    });
    fixture.update(|s| {
        s.status = "NeedsAttention".into();
        s.title = "Changed notifier".into();
    });
    f.until("attention status and title update live", || {
        native_notifiers(&f).len() == 2
            && native_notifiers(&f)
                .iter()
                .all(|i| i["title"] == "Changed notifier" && i["status"] == "NeedsAttention")
    });
    fixture.update(|s| s.bad_pixels = true);
    f.until(
        "malformed pixmap is rejected without replacing the last good view",
        || f.read().unwrap()["tray"]["error"].is_string(),
    );
    assert_eq!(native_notifiers(&f).len(), 2);
    fixture.update(|s| s.bad_pixels = false);
    f.until("item remains usable after corrected data", || {
        native_notifiers(&f).len() == 2
    });
    drop(fixture);
    f.until("lost bus owner removes its icons and menus", || {
        native_notifiers(&f).is_empty()
    });
}

#[path = "support/session_fixture.rs"]
mod session_fixture;

fn click_panel_item(f: &Fixture, id: &PanelItemId) {
    let item = f.item("DUMMY0", id).unwrap();
    let b = &item["physical_bounds"];
    f.server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            &(b[0].as_i64().unwrap() + b[2].as_i64().unwrap() / 2).to_string(),
            &(b[1].as_i64().unwrap() + b[3].as_i64().unwrap() / 2).to_string(),
            "click",
            "1",
        ],
    );
}
fn dialog_widget(f: &Fixture, name: &str) -> Option<serde_json::Value> {
    f.read()?["dialogs"]
        .as_array()?
        .iter()
        .flat_map(|d| d["widgets"].as_array().into_iter().flatten())
        .find(|w| w["name"] == name)
        .cloned()
}
fn click_session_widget(f: &Fixture, name: &str) {
    let window = named_dialog(f, "^Session — Hexface$").unwrap();
    let w = dialog_widget(f, name).unwrap();
    let b = &w["bounds"];
    f.server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            "--window",
            &window,
            &(b[0].as_i64().unwrap() + b[2].as_i64().unwrap() / 2).to_string(),
            &(b[1].as_i64().unwrap() + b[3].as_i64().unwrap() / 2).to_string(),
            "click",
            "1",
        ],
    );
}
#[test]
fn native_session_actions_gate_capabilities_require_confirmation_and_report_rejection() {
    use hexface::session_actions::{ActionPolicy, SessionAction};
    let f = Fixture::new_with_wm(true);
    let service = session_fixture::SessionFixture::new(&f.address);
    service
        .state
        .lock()
        .unwrap()
        .deny
        .push("CanShutdown".into());
    assert!(f.item("DUMMY0", &PanelItemId::Builtin(BuiltinItem::PowerIndicator)).is_none());
    popup_applications(&f);
    f.until("Start opens on pinned", || {
        application_menu_state(&f)["start"]["category"] == "Pinned"
    });
    let start = named_dialog(&f, "^Hexface Start$").unwrap();
    // Power is the rightmost footer button on the 612 × 388 Start sheet.
    f.server.tool_ok(
        "xdotool",
        &["mousemove", "--window", &start, "578", "350", "click", "1"],
    );
    f.until("session capability controls are populated", || {
        dialog_widget(&f, "session-action-Restart").is_some_and(|w| w["access"]["focusable"] == true)
    });
    assert_eq!(
        dialog_widget(&f, "session-action-Shutdown").unwrap()["access"]["focusable"],
        false
    );
    // The glass sheet keeps disabled tiles hoverable. Activation still
    // requires permission, and a second press confirms on the same tile.
    click_session_widget(&f, "session-action-Shutdown");
    click_session_widget(&f, "session-action-Restart");
    f.until("native confirmation is required", || {
        dialog_widget(&f, "session-action-Restart")
            .is_some_and(|w| w["access"]["accessible_name"] == "Restart?")
    });
    assert!(service.state.lock().unwrap().calls.is_empty());
    service.state.lock().unwrap().fail = true;
    click_session_widget(&f, "session-action-Restart");
    f.until("native rejected action remains visible", || {
        dialog_widget(&f, "session-action-status")
            .is_some_and(|w| w["text"].as_str().is_some_and(|s| s.contains("Failed")))
    });
    assert_eq!(
        service.state.lock().unwrap().calls,
        vec![(
            SessionAction::Restart.method().into(),
            vec![BusValue::Bool(ActionPolicy::default().allow_save)]
        )]
    );
    service.state.lock().unwrap().inhibited = 4;
    f.until("live inhibitors disable sleep", || {
        dialog_widget(&f, "session-action-Suspend").is_some_and(|w| w["access"]["focusable"] == false)
    });
    assert_eq!(
        ActionPolicy::load(&ActionPolicy::path_for(&f.config)).unwrap(),
        ActionPolicy::default()
    );
    f.server.tool_ok("xdotool", &["key", "Escape"]);
    f.until(
        "session confirmation cancels without a second request",
        || named_dialog(&f, "^Session — Hexface$").is_none(),
    );
    assert_eq!(service.state.lock().unwrap().calls.len(), 1);
}
fn remote_auxiliary(f: &Fixture, id: u64) {
    let generation = f.read().unwrap()["auxiliary_menus"]["generation"]
        .as_u64()
        .unwrap();
    let reply = f
        .bus()
        .call(
            PANEL_SERVICE,
            PANEL_PATH,
            PANEL_SERVICE,
            "PluginEvent",
            vec![
                BusValue::String(format!("directorymenu-{id}")),
                BusValue::String("popup".into()),
                BusValue::Variant(Box::new(BusValue::Bool(false))),
            ],
        )
        .unwrap();
    assert_eq!(reply.body, vec![BusValue::Bool(true)], "{reply:?}");
    f.until("new auxiliary popup mapped before input", || {
        f.read().is_some_and(|s| {
            s["auxiliary_menus"]["generation"]
                .as_u64()
                .is_some_and(|g| g > generation)
                && s["auxiliary_menus"]["open"] == true
        })
    });
}
fn menu_selected(f: &Fixture, label: &str) -> bool {
    f.read()
        .is_some_and(|s| s["auxiliary_menus"]["selected"] == label)
}
fn add_menu(f: &Fixture, kind: &str, settings: PluginSettings) -> u64 {
    let path = PanelPluginRegistry::path_for(&f.config);
    let mut registry = PanelPluginRegistry::load(&path).unwrap();
    let id = registry.add("DUMMY0", kind).unwrap();
    registry.configure(id, settings).unwrap();
    registry.save(&path).unwrap();
    f.until("auxiliary menu provider and native button ready", || {
        f.item("DUMMY0", &PanelItemId::Plugin(id))
            .is_some_and(|i| i["sensitive"] == true)
            && f.read().unwrap()["extensions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["instance_id"] == id && e["label"].is_string())
    });
    id
}
#[test]
fn native_directory_and_window_menus_dispatch_and_revalidate_mutating_members() {
    use hexface::panel_menus::{DirectorySettings, WindowMenuSettings};
    let f = Fixture::new_with_wm(true);
    let directory = f.directory.join("menu");
    std::fs::create_dir(&directory).unwrap();
    let mark = f.directory.join("directory-launched");
    let desktop = directory.join("launch.desktop");
    std::fs::write(&desktop,format!("[Desktop Entry]\nType=Application\nName=Directory launch fixture\nExec=/usr/bin/touch {}\n",mark.display())).unwrap();
    std::fs::write(
        directory.join(".hidden.desktop"),
        "[Desktop Entry]\nType=Application\nName=Hidden\nExec=/bin/false\n",
    )
    .unwrap();
    let id = add_menu(
        &f,
        "directorymenu",
        PluginSettings::Directory(DirectorySettings {
            base: directory.clone(),
            pattern: "*.desktop".into(),
            hidden: false,
        }),
    );
    remote_auxiliary(&f, id);
    f.until("directory menu is mapped", || {
        f.read()
            .is_some_and(|s| s["auxiliary_menus"]["open"] == true)
    });
    f.server.tool_ok("xdotool", &["key", "Home", "Down"]);
    f.until("directory entry selected through native keyboard", || {
        menu_selected(&f, "Directory launch fixture")
    });
    f.server.tool_ok("xdotool", &["key", "Return"]);
    f.until("directory desktop entry dispatched", || mark.exists());
    std::fs::remove_file(&mark).unwrap();
    remote_auxiliary(&f, id);
    f.server.tool_ok("xdotool", &["key", "Home", "Down"]);
    f.until("stale file selected", || {
        menu_selected(&f, "Directory launch fixture")
    });
    std::fs::remove_file(&desktop).unwrap();
    f.server.tool_ok("xdotool", &["key", "Return"]);
    f.until("missing file shows failure", || {
        f.read().unwrap()["dialogs"]
            .as_array()
            .is_some_and(|d| !d.is_empty())
    });
    assert!(!mark.exists());
    if let Some(error) = named_dialog(&f, "^Desktop action$") {
        f.server.tool_ok("xdotool", &["windowclose", &error]);
    }
    let windows = add_menu(
        &f,
        "windowmenu",
        PluginSettings::Windows(WindowMenuSettings {
            all_workspaces: true,
            workspace_names: false,
            urgent: true,
        }),
    );
    let mut x = f.x11();
    let client = create_task_client(&mut x, 100, "A window menu fixture", Some("MenuFixture"), 0);
    f.until("independent window is managed", || {
        task_windows(&f, "DUMMY0").contains(&client.id())
    });
    let generation = f.read().unwrap()["auxiliary_menus"]["generation"]
        .as_u64()
        .unwrap();
    click_panel_item(&f, &PanelItemId::Plugin(windows));
    f.until("fresh window popup mapped", || {
        f.read().is_some_and(|s| {
            s["auxiliary_menus"]["generation"]
                .as_u64()
                .is_some_and(|g| g > generation)
                && s["auxiliary_menus"]["open"] == true
        })
    });
    f.until("window menu mapped", || {
        f.read()
            .is_some_and(|s| s["auxiliary_menus"]["open"] == true)
    });
    f.server.tool_ok("xdotool", &["key", "Home"]);
    f.until("window selected", || {
        menu_selected(&f, "A window menu fixture")
    });
    f.server.tool_ok("xdotool", &["key", "Return"]);
    let root = x.screen().root;
    f.until("window menu activated client", || {
        words(&mut x, root, b"_NET_ACTIVE_WINDOW") == [client.id()]
    });
    let generation = f.read().unwrap()["auxiliary_menus"]["generation"]
        .as_u64()
        .unwrap();
    click_panel_item(&f, &PanelItemId::Plugin(windows));
    f.until("fresh window popup mapped", || {
        f.read().is_some_and(|s| {
            s["auxiliary_menus"]["generation"]
                .as_u64()
                .is_some_and(|g| g > generation)
                && s["auxiliary_menus"]["open"] == true
        })
    });
    f.server.tool_ok("xdotool", &["key", "Home"]);
    f.until("soon-closed window selected", || {
        menu_selected(&f, "A window menu fixture")
    });
    x.destroy_window(client).unwrap();
    x.synchronize().unwrap();
    f.until("window removed from current scene", || {
        !words(&mut x, root, b"_NET_CLIENT_LIST").contains(&client.id())
    });
    f.server.tool_ok("xdotool", &["key", "Return"]);
    f.until("stale window menu closes harmlessly", || {
        f.read()
            .is_some_and(|s| s["auxiliary_menus"]["open"] == false)
    });
    assert!(f.bus().get_name_owner(PANEL_SERVICE).is_ok());
}
#[test]
fn native_separator_styles_negotiate_spans_visibility_and_fractional_orientations() {
    use hexface::desktop_panel::layout::{PanelEdge, PanelMode};
    let f = Fixture::new();
    let path = PanelPluginRegistry::path_for(&f.config);
    let mut plugins = PanelPluginRegistry::load(&path).unwrap();
    let id = plugins
        .instances
        .iter()
        .find(|p| p.kind == "separator" && p.output == "DUMMY0")
        .unwrap()
        .id;
    let mut x = f.x11();
    let output = x
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs
        .into_iter()
        .find(|o| o.name == "DUMMY0")
        .unwrap()
        .id;
    for (horizontal, scale) in [
        (true, hexface::ScaleFactor::new(5, 4).unwrap()),
        (false, hexface::ScaleFactor::new(3, 2).unwrap()),
    ] {
        x.set_output_scale(output, scale).unwrap();
        x.synchronize().unwrap();
        let mut panels = PanelItems::load(&PanelItems::path_for(&f.config)).unwrap();
        let p = panels.panels.get_mut("DUMMY0").unwrap();
        p.layout.rows = 3;
        p.layout.mode = if horizontal {
            PanelMode::Horizontal
        } else {
            PanelMode::Vertical
        };
        p.layout.edge = if horizontal {
            PanelEdge::Top
        } else {
            PanelEdge::Left
        };
        panels.save(&PanelItems::path_for(&f.config)).unwrap();
        for style in SeparatorStyle::ALL {
            plugins = PanelPluginRegistry::load(&path).unwrap();
            plugins
                .configure(
                    id,
                    PluginSettings::Separator(SeparatorSettings {
                        style,
                        expand: true,
                        size: 12,
                    }),
                )
                .unwrap();
            plugins.save(&path).unwrap();
            let mut store = f.store();
            store.synchronize(&panels, &plugins).unwrap();
            store
                .configure_item(
                    "DUMMY0",
                    &PanelItemId::Plugin(id),
                    ItemPacking {
                        row_span: 1,
                        expand: true,
                        minimum_size: 12,
                    },
                    true,
                )
                .unwrap();
            store
                .save(&PanelCustomizationStore::path_for(&f.config))
                .unwrap();
            f.until(
                "separator follows fractional panel orientation and one-row span",
                || {
                    f.panel("DUMMY0").is_some_and(|p| {
                        p["panel"]["scale"]["numerator"] == scale.numerator()
                            && p["layout"]["rows"] == 3
                    }) && f.item("DUMMY0", &PanelItemId::Plugin(id)).is_some_and(|i| {
                        i["row_span"] == 1
                            && i["bounds"][if horizontal { 3 } else { 2 }]
                                .as_i64()
                                .is_some_and(|n| n > 0 && n < 80)
                    })
                },
            );
            let expected = PluginSettings::Separator(SeparatorSettings {
                style,
                expand: true,
                size: 12,
            })
            .value();
            f.until(
                "separator style acknowledged and visible native marks follow its setting",
                || {
                    if !f.read().unwrap()["extensions"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|e| {
                            e["instance_id"] == id
                                && e["settings"] == expected
                                && e["acknowledged"] == true
                        })
                    {
                        return false;
                    }
                    let Some(item) = f.item("DUMMY0", &PanelItemId::Plugin(id)) else {
                        return false;
                    };
                    let ink = plugin_pixel_count(&f, "DUMMY0", &item["physical_bounds"], |p| {
                        p[0] < 210 && p[1] < 210 && p[2] < 210
                    });
                    if style == SeparatorStyle::Transparent {
                        ink == 0
                    } else {
                        ink > 0
                    }
                },
            );
        }
        let mut store = f.store();
        store
            .configure_item(
                "DUMMY0",
                &PanelItemId::Plugin(id),
                ItemPacking {
                    row_span: 0,
                    expand: false,
                    minimum_size: 12,
                },
                false,
            )
            .unwrap();
        store
            .save(&PanelCustomizationStore::path_for(&f.config))
            .unwrap();
        f.until("hidden separator releases its layout cell", || {
            f.item("DUMMY0", &PanelItemId::Plugin(id)).is_none()
        });
        let mut store = f.store();
        store
            .configure_item(
                "DUMMY0",
                &PanelItemId::Plugin(id),
                ItemPacking {
                    row_span: 0,
                    expand: false,
                    minimum_size: 12,
                },
                true,
            )
            .unwrap();
        store
            .save(&PanelCustomizationStore::path_for(&f.config))
            .unwrap();
        f.until("shown separator spans all rows again", || {
            f.item("DUMMY0", &PanelItemId::Plugin(id)).is_some_and(|i| {
                i["bounds"][if horizontal { 3 } else { 2 }]
                    .as_i64()
                    .is_some_and(|n| n >= 90)
            })
        });
    }
}

#[test]
fn native_notifier_selects_physical_variants_at_fractional_density_and_keeps_logical_allocation() {
    let f = Fixture::new();
    let id = add_tray(&f);
    let path = PanelPluginRegistry::path_for(&f.config);
    let mut registry = PanelPluginRegistry::load(&path).unwrap();
    if let PluginSettings::Tray(settings) = &mut registry
        .instances
        .iter_mut()
        .find(|p| p.id == id)
        .unwrap()
        .settings
    {
        settings.icon_size = 16;
    }
    registry.save(&path).unwrap();
    let mut store = f.store();
    for item in &mut store.panels.get_mut("DUMMY0").unwrap().items {
        item.enabled = item.id == PanelItemId::Plugin(id);
    }
    store
        .save(&PanelCustomizationStore::path_for(&f.config))
        .unwrap();
    let fixture = NotifierFixture::new(&f);
    fixture.update(|s| s.density_variants = true);
    let mut x = f.x11();
    let output = x
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs
        .into_iter()
        .find(|o| o.name == "DUMMY0")
        .unwrap()
        .id;
    let mut logical_width = None;
    for (n, d, color) in [
        (1, 1, [224, 0, 0]),
        (5, 4, [0, 224, 0]),
        (2, 1, [0, 224, 0]),
        (1, 1, [224, 0, 0]),
    ] {
        x.set_output_scale(output, hexface::ScaleFactor::new(n, d).unwrap())
            .unwrap();
        x.synchronize().unwrap();
        f.until(
            "adequate physical notifier variant rendered at unchanged logical size",
            || {
                let panel = f.panel("DUMMY0").unwrap();
                if panel["panel"]["scale"]["numerator"] != n
                    || panel["panel"]["scale"]["denominator"] != d
                {
                    return false;
                }
                let items = native_notifiers(&f);
                items.first().is_some_and(|item| {
                    notifier_pixel(&f, item) == color
                })
            },
        );
        let width = native_notifiers(&f)[0]["bounds"][2].as_i64().unwrap();
        if let Some(previous) = logical_width {
            assert_eq!(width, previous);
        } else {
            logical_width = Some(width);
        }
    }
}

#[test]
fn native_stationary_item_drag_rebinds_marker_density_and_output_removal_retires_it() {
    let f = Fixture::new_with_wm(true);
    let mut observer = f.x11();
    let registry = PanelPluginRegistry::load(&PanelPluginRegistry::path_for(&f.config)).unwrap();
    let clock = registry
        .instances
        .iter()
        .find(|p| p.output == "DUMMY0" && p.kind == "clock")
        .unwrap()
        .id;
    let original = f.store().panels["DUMMY0"].items.clone();
    f.drag(
        "DUMMY0",
        &PanelItemId::Plugin(clock),
        "DUMMY0",
        &PanelItemId::Builtin(BuiltinItem::Applications),
    );
    let marker = f
        .server
        .tool_ok(
            "xdotool",
            &[
                "search",
                "--onlyvisible",
                "--name",
                "^Panel item drop position$",
            ],
        )
        .trim()
        .parse::<u32>()
        .unwrap();
    let output = observer
        .discover_outputs(&Default::default())
        .unwrap()
        .outputs
        .into_iter()
        .find(|o| o.name == "DUMMY0")
        .unwrap()
        .id;
    for (n, d, width) in [(2, 1, 4), (5, 4, 3)] {
        observer
            .set_output_scale(output, hexface::ScaleFactor::new(n, d).unwrap())
            .unwrap();
        observer.synchronize().unwrap();
        f.until(
            "stationary marker follows output policy without another motion event",
            || {
                observer
                    .query_window_geometry(observer.peer_window(marker).unwrap())
                    .is_ok_and(|g| g.geometry.width == width)
            },
        );
    }
    f.server.tool_ok("xrandr", &["--output", "DUMMY0", "--off"]);
    f.until("removed target retires its in-flight preview", || {
        observer
            .query_window_attributes(observer.peer_window(marker).unwrap())
            .is_err()
    });
    std::thread::sleep(Duration::from_millis(600));
    assert!(
        observer
            .query_window_attributes(observer.peer_window(marker).unwrap())
            .is_err()
    );
    f.release();
    assert_eq!(f.store().panels["DUMMY0"].items, original);
}
