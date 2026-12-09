//! Module: hexface.tests.window_magnetism_native
//! Purpose: Observe magnetic movement, live options and active-edge resize through real X11 input.
//! Created: 2026-12-07
//! Architecture: A private Xorg, D-Bus and Xfconf sandbox runs the installed-SDK Hexface binary;
//! an independent SDK client measures outer frames. Only fixture files/devices are changed.
extern crate hexface as hex_toolkit;
#[path = "../../../tests/verify_gdk/fakes.rs"]
mod fakes;
use hexface::desktop_bus::DesktopBusConnection;
use hexface::geometry::PixelRect;
use hexface::scaling::ScaleFactor;
use hexface::x11::*;
use hexface::xfconf::{XfconfChannel, XfconfValue as V};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
const WAIT: Duration = Duration::from_secs(12);
const STEP: Duration = Duration::from_millis(25);
const CONFIG_SETTLE: Duration = Duration::from_millis(750);
const INPUT_SETTLE: Duration = Duration::from_millis(100);
const GESTURE_GAP: Duration = Duration::from_millis(350);
const RELEASE_SETTLE: Duration = Duration::from_millis(350);
static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn environment(command: &mut Command, directory: &Path) {
    for (key, sub) in [
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_RUNTIME_DIR", "runtime"),
        ("XDG_CONFIG_DIRS", "system"),
        ("XDG_DATA_DIRS", "system"),
    ] {
        command.env(key, directory.join(sub));
    }
    command
        .env("LP_NUM_THREADS", "2")
        .env("VK_DRIVER_FILES", "/usr/share/vulkan/icd.d/lvp_icd.json")
        .env("VK_ICD_FILENAMES", "/usr/share/vulkan/icd.d/lvp_icd.json")
        .env("LIBGL_ALWAYS_SOFTWARE", "1")
        .env("GALLIUM_DRIVER", "llvmpipe")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("SESSION_MANAGER")
        .env(
            "DBUS_SYSTEM_BUS_ADDRESS",
            "unix:path=/nonexistent-hexface-magnetic-system",
        );
}

struct Fixture {
    manager: Option<Process>,
    channel: XfconfChannel,
    x: X11Connection,
    server: fakes::FakeXorg,
    bus: Process,
    directory: PathBuf,
    address: String,
}

impl Fixture {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!(
            "hexface-magnetic-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        for name in ["config", "data", "cache", "runtime", "system"] {
            std::fs::create_dir_all(directory.join(name)).unwrap();
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            directory.join("runtime"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let conf = directory.join("bus.conf");
        std::fs::write(&conf,format!(r#"<busconfig><type>session</type><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth><apparmor mode="disabled"/><standard_session_servicedirs/><policy context="default"><allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/></policy></busconfig>"#,directory.display())).unwrap();
        let mut command = Command::new("dbus-daemon");
        environment(&mut command, &directory);
        let mut bus = Process(
            command
                .args(["--nofork", "--print-address=1"])
                .arg(format!("--config-file={}", conf.display()))
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let mut address = String::new();
        BufReader::new(bus.0.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let server = fakes::FakeXorg::start_with_root(
            &[
                fakes::FakeXorgDevice::Keyboard,
                fakes::FakeXorgDevice::Mouse,
            ],
            &directory.join("server"),
        );
        server.tool_ok(
            "xrandr",
            &[
                "--newmode",
                "hexface1280x800",
                "83.5",
                "1280",
                "1352",
                "1480",
                "1680",
                "800",
                "803",
                "809",
                "831",
                "-hsync",
                "+vsync",
            ],
        );
        server.tool_ok("xrandr", &["--addmode", "DUMMY0", "hexface1280x800"]);
        server.tool_ok(
            "xrandr",
            &[
                "--output",
                "DUMMY1",
                "--off",
                "--output",
                "DUMMY0",
                "--mode",
                "hexface1280x800",
                "--pos",
                "0x0",
                "--fb",
                "1280x800",
            ],
        );
        let x =
            X11Connection::connect(X11Display::parse(&server.name()).unwrap(), None, WAIT).unwrap();
        let mut channel = XfconfChannel::connect(
            DesktopBusConnection::connect_address(address.trim()).unwrap(),
            "xfwm4",
        )
        .unwrap();
        channel
            .set("/general/snap_to_border", V::Bool(false))
            .unwrap();
        channel
            .set("/general/snap_to_windows", V::Bool(true))
            .unwrap();
        channel.set("/general/snap_width", V::I32(10)).unwrap();
        Self {
            manager: None,
            channel,
            x,
            server,
            bus,
            directory,
            address: address.trim().into(),
        }
    }

    fn start(&mut self, scale: ScaleFactor) {
        for output in self
            .x
            .discover_outputs(&Default::default())
            .unwrap()
            .outputs
        {
            self.x.set_output_scale(output.id, scale).unwrap();
        }
        self.x.synchronize().unwrap();
        let log = std::fs::File::create(self.directory.join("wm.log")).unwrap();
        let mut command = Command::new(PROGRAM);
        environment(&mut command, &self.directory);
        self.manager = Some(Process(
            command
                .args([
                    "--window-manager",
                    "--display",
                    &self.server.name(),
                    "--duration",
                    "120",
                    "--config",
                ])
                .arg(self.directory.join("scales.json"))
                .env("DISPLAY", self.server.name())
                .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
                .env("XAUTHORITY", self.directory.join("absent"))
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
                .unwrap(),
        ));
        let root = self.x.peer_window(self.x.screen().root).unwrap();
        let check = self
            .x
            .intern_atom(
                &X11AtomName::new(b"_NET_SUPPORTING_WM_CHECK".to_vec()).unwrap(),
                false,
            )
            .unwrap()
            .unwrap();
        let end = Instant::now() + WAIT;
        loop {
            if self
                .x
                .get_property(root, check, None, 0, 1, false)
                .unwrap()
                .data
                .is_some()
            {
                break;
            }
            assert!(Instant::now() < end, "WM ownership was not published");
            std::thread::sleep(STEP);
        }
        std::thread::sleep(CONFIG_SETTLE);
    }

    fn client(&mut self, x: i16, y: i16, width: u16, height: u16) -> X11Window {
        let (window, _) = self
            .x
            .create_window(
                X11WindowGeometry {
                    x,
                    y,
                    width,
                    height,
                },
                X11EventMask::DEFAULT,
            )
            .unwrap();
        self.x
            .set_title(
                window,
                &X11WindowTitle::new("Magnetic fixture".into()).unwrap(),
            )
            .unwrap();
        self.x.map_window(window).unwrap();
        self.x.synchronize().unwrap();
        let _ = self.frame(window);
        std::thread::sleep(INPUT_SETTLE);
        window
    }

    fn frame(&mut self, window: X11Window) -> PixelRect {
        let peer = self.x.peer_window(window.id()).unwrap();
        let root = self.x.screen().root;
        let end = Instant::now() + WAIT;
        loop {
            if let Some(parent) = self.x.query_window_tree(peer).unwrap().parent {
                if parent.id() != root {
                    let g = self.x.query_window_geometry(parent).unwrap().geometry;
                    return PixelRect::new(
                        i64::from(g.x),
                        i64::from(g.y),
                        u32::from(g.width),
                        u32::from(g.height),
                    )
                    .unwrap();
                }
            }
            assert!(
                Instant::now() < end,
                "Client did not acquire an outer frame"
            );
            std::thread::sleep(STEP);
        }
    }

    fn reset(&mut self, window: X11Window) {
        self.x
            .configure_window(
                window,
                X11WindowGeometry {
                    x: 80,
                    y: 300,
                    width: 400,
                    height: 200,
                },
            )
            .unwrap();
        self.x.synchronize().unwrap();
        let extents = self.x.peer_window(window.id()).unwrap();
        let end = Instant::now() + WAIT;
        loop {
            let b = self.frame(window);
            let child = self.x.query_window_geometry(extents).unwrap().geometry;
            if b.x() + i64::from(child.x) == 80 && b.y() + i64::from(child.y) == 300 {
                std::thread::sleep(GESTURE_GAP);
                break;
            }
            assert!(Instant::now() < end, "Window did not reset: {b:?}");
            std::thread::sleep(STEP);
        }
    }

    fn option(&mut self, name: &str, value: V) {
        self.channel
            .set(&format!("/general/{name}"), value)
            .unwrap();
        std::thread::sleep(CONFIG_SETTLE);
    }

    fn snap(&mut self, window: X11Window, request: hexface::desktop_snap::DesktopSnapRequest) {
        let atom = self
            .x
            .intern_atom(
                &X11AtomName::new(hexface::desktop_snap::SNAP_REQUEST_PROPERTY.to_vec()).unwrap(),
                false,
            )
            .unwrap()
            .unwrap();
        let destination = self.x.peer_window(self.x.screen().root).unwrap();
        let window = self.x.peer_window(window.id()).unwrap();
        self.x
            .desktop_operation(X11DesktopOperation::SelectedClientMessage {
                destination,
                window,
                message_type: atom,
                payload: request.words().unwrap(),
                event_mask: X11EventMask::from_bits(
                    X11EventMask::SUBSTRUCTURE.bits() | X11EventMask::SUBSTRUCTURE_REDIRECT.bits(),
                )
                .unwrap(),
            })
            .unwrap();
        self.x.synchronize().unwrap();
    }

    fn press_move(&mut self, window: X11Window) -> (i64, i64) {
        let b = self.frame(window);
        let peer = self.x.peer_window(window.id()).unwrap();
        let title = self.x.query_window_geometry(peer).unwrap().geometry.y;
        let point = (
            b.x() + i64::from(title) * 3 / 2,
            b.y() + i64::from(title) / 2,
        );
        self.server.tool_ok(
            "xdotool",
            &[
                "mousemove",
                "--sync",
                &point.0.to_string(),
                &point.1.to_string(),
            ],
        );
        std::thread::sleep(INPUT_SETTLE);
        self.server.tool_ok("xdotool", &["mousedown", "1"]);
        std::thread::sleep(INPUT_SETTLE);
        point
    }

    fn move_pointer(&self, x: i64, y: i64) {
        self.server.tool_ok(
            "xdotool",
            &["mousemove", "--sync", &x.to_string(), &y.to_string()],
        );
    }

    fn release(&self) {
        self.server.tool_ok("xdotool", &["mouseup", "1"]);
        std::thread::sleep(RELEASE_SETTLE);
    }

    fn expect_x(&mut self, window: X11Window, expected: i64) {
        let end = Instant::now() + WAIT;
        loop {
            let b = self.frame(window);
            if b.x() == expected {
                return;
            }
            assert!(
                Instant::now() < end,
                "Expected outer x={expected}, observed {b:?}"
            );
            std::thread::sleep(STEP);
        }
    }

    fn drag_to(&mut self, window: X11Window, x: i64) {
        let b = self.frame(window);
        let press = self.press_move(window);
        self.move_pointer(press.0 + x - b.x(), press.1);
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "Magnetic WM log: {}",
                std::fs::read_to_string(self.directory.join("wm.log")).unwrap_or_default()
            );
        }
        self.manager.take();
        let _ = &self.bus;
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

#[test]
fn native_window_magnetism_reloads_options_resists_crossing_and_drops_removed_neighbors() {
    let mut f = Fixture::new();
    f.start(ScaleFactor::default());
    let subject = f.client(80, 300, 400, 200);
    let neighbor = f.client(700, 290, 300, 220);
    let target = f.frame(neighbor).x();
    let size = i64::from(f.frame(subject).width());
    f.drag_to(subject, target - size - 5);
    f.expect_x(subject, target - size);
    f.release();
    f.option("snap_to_windows", V::Bool(false));
    f.reset(subject);
    f.drag_to(subject, target - size - 5);
    f.expect_x(subject, target - size - 5);
    f.release();
    f.option("snap_to_windows", V::Bool(true));
    f.option("snap_resist", V::Bool(true));
    f.reset(subject);
    let b = f.frame(subject);
    let press = f.press_move(subject);
    let touch = target - size;
    f.move_pointer(press.0 + touch - 5 - b.x(), press.1);
    f.expect_x(subject, touch - 5);
    f.move_pointer(press.0 + touch + 3 - b.x(), press.1);
    f.expect_x(subject, touch);
    f.move_pointer(press.0 + touch + 15 - b.x(), press.1);
    f.expect_x(subject, touch + 15);
    f.release();
    f.option("snap_resist", V::Bool(false));
    f.option("snap_width", V::String("invalid".into()));
    f.reset(subject);
    f.drag_to(subject, target - size - 5);
    f.expect_x(subject, touch);
    f.release();
    f.x.destroy_window(neighbor).unwrap();
    f.x.synchronize().unwrap();
    f.reset(subject);
    f.drag_to(subject, target - size - 5);
    f.expect_x(subject, touch - 5);
    f.release();
}

#[test]
fn native_resize_attraction_keeps_opposite_anchor_at_fractional_and_double_density() {
    for (n, d) in [(5, 4), (2, 1)] {
        let mut f = Fixture::new();
        let scale = ScaleFactor::new(n, d).unwrap();
        f.start(scale);
        let subject = f.client(80, 300, 400, 200);
        let neighbor = f.client(700, 290, 300, 220);
        let before = f.frame(subject);
        let target = f.frame(neighbor).x();
        let press = (
            before.right() - 2,
            before.y() + i64::from(before.height()) / 2,
        );
        f.server.tool_ok(
            "xdotool",
            &[
                "mousemove",
                "--sync",
                &press.0.to_string(),
                &press.1.to_string(),
            ],
        );
        std::thread::sleep(INPUT_SETTLE);
        f.server.tool_ok("xdotool", &["mousedown", "1"]);
        std::thread::sleep(INPUT_SETTLE);
        let gap = scale.snap_edge(8).unwrap();
        f.move_pointer(press.0 + target - gap - before.right(), press.1);
        let end = Instant::now() + WAIT;
        loop {
            let actual = f.frame(subject);
            if actual.right() == target {
                assert_eq!(actual.x(), before.x());
                break;
            }
            assert!(
                Instant::now() < end,
                "Resize did not attract at {n}/{d}: {actual:?}, expected right {target}"
            );
            std::thread::sleep(STEP);
        }
        f.release();
    }
}

#[test]
fn native_detached_snapped_and_maximized_frames_keep_magnetism_after_release() {
    use hexface::desktop_snap::DesktopSnapRequest;
    for maximized in [false, true] {
        let mut f = Fixture::new();
        f.start(ScaleFactor::default());
        let subject = f.client(80, 300, 400, 200);
        let neighbor = f.client(700, 290, 300, 220);
        let normal_width = f.frame(subject).width();
        f.snap(
            subject,
            if maximized {
                DesktopSnapRequest::ToggleMaximize
            } else {
                DesktopSnapRequest::Place(PixelRect::new(80, 100, 600, 400).unwrap())
            },
        );
        let end = Instant::now() + WAIT;
        loop {
            let placed = f.frame(subject);
            if placed.width() > normal_width {
                break;
            }
            assert!(Instant::now() < end, "Explicit placement not observed");
            std::thread::sleep(STEP);
        }
        let _ = f.press_move(subject);
        let detached_pointer = (230, 220);
        f.move_pointer(detached_pointer.0, detached_pointer.1);
        let end = Instant::now() + WAIT;
        let detached = loop {
            let actual = f.frame(subject);
            if actual.width() == normal_width {
                break actual;
            }
            assert!(
                Instant::now() < end,
                "Snapped frame did not detach: {actual:?}"
            );
            std::thread::sleep(STEP);
        };
        let touch = f.frame(neighbor).x() - i64::from(normal_width);
        f.move_pointer(
            detached_pointer.0 + touch - 5 - detached.x(),
            detached_pointer.1,
        );
        f.expect_x(subject, touch);
        f.release();
        f.expect_x(subject, touch);
        assert_eq!(f.frame(subject).width(), normal_width);
    }
}
