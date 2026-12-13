//! Module: hexface.tests.wm_contracts_support
//! Purpose: Own isolated WM protocol, focus and framebuffer observers.
//! Created: 2026-12-07
//! Architecture: A private Xorg and Xfconf bus run the built Hexface process; independent SDK
//! clients inspect server properties and events, while real input is injected only on that display.
#[path = "../../../../tests/verify_gdk/fakes.rs"]
pub mod fakes;
use hexface::PixelRect;
use hexface::desktop_bus::DesktopBusConnection;
use hexface::x11::*;
use hexface::xfconf::{XfconfChannel, XfconfValue as V};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
static NEXT: AtomicUsize = AtomicUsize::new(0);
pub const WAIT: Duration = Duration::from_secs(12);
const PROGRAM: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
pub struct Process(pub Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
pub struct Fixture {
    pub directory: PathBuf,
    pub server: fakes::FakeXorg,
    pub x: X11Connection,
    pub channel: XfconfChannel,
    address: String,
    _bus: Process,
    pub manager: Option<Process>,
}
impl Fixture {
    pub fn new() -> Self {
        let directory = std::env::temp_dir().join(format!(
            "hexface-wm-contracts-{}-{}",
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
                .stderr(std::fs::File::create(directory.join("bus.log")).unwrap())
                .spawn()
                .unwrap(),
        );
        let mut address = String::new();
        BufReader::new(bus.0.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        assert!(
            !address.trim().is_empty(),
            "Private bus startup: {}",
            std::fs::read_to_string(directory.join("bus.log")).unwrap_or_default()
        );
        let channel = XfconfChannel::connect(
            DesktopBusConnection::connect_address(address.trim()).unwrap(),
            "xfwm4",
        )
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
                "--fb",
                "1280x800",
            ],
        );
        let x =
            X11Connection::connect(X11Display::parse(&server.name()).unwrap(), None, WAIT).unwrap();
        Self {
            directory,
            server,
            x,
            channel,
            address: address.trim().into(),
            _bus: bus,
            manager: None,
        }
    }
    pub fn bus(&self) -> DesktopBusConnection {
        DesktopBusConnection::connect_address(&self.address).unwrap()
    }

    pub fn set(&mut self, name: &str, value: V) {
        self.channel
            .set(&format!("/general/{name}"), value)
            .unwrap();
    }
    pub fn application(&self, role: &str) -> Command {
        let mut c = Command::new(PROGRAM);
        environment(&mut c, &self.directory);
        c.env("DISPLAY", self.server.name())
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            .env("DBUS_SYSTEM_BUS_ADDRESS", &self.address)
            .args([role, "--display", &self.server.name(), "--config"])
            .arg(self.directory.join("scales.json"));
        c
    }
    pub fn command(&self) -> Command {
        self.application("--window-manager")
    }
    pub fn start(&mut self, seconds: u32) {
        let log = std::fs::File::create(self.directory.join("wm.log")).unwrap();
        self.manager = Some(Process(
            self.command()
                .args(["--duration", &seconds.to_string()])
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
                .unwrap(),
        ));
        self.until("WM owns root", |f| {
            !f.root_words(b"_NET_SUPPORTING_WM_CHECK").is_empty()
        });
    }
    pub fn until(&mut self, message: &str, mut condition: impl FnMut(&mut Self) -> bool) {
        let end = Instant::now() + WAIT;
        while !condition(self) {
            assert!(
                Instant::now() < end,
                "{message}\n{}",
                std::fs::read_to_string(self.directory.join("wm.log")).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    pub fn root(&self) -> X11PeerWindow {
        self.x.peer_window(self.x.screen().root).unwrap()
    }
    pub fn root_words(&mut self, name: &[u8]) -> Vec<u32> {
        let root = self.root();
        words(&mut self.x, root, name)
    }
    pub fn window(&mut self, x: i16, y: i16, override_redirect: bool) -> X11Window {
        let root = self.root();
        let (w, _, _) = self
            .x
            .create_output_window(
                root,
                X11WindowGeometry {
                    x,
                    y,
                    width: 280,
                    height: 160,
                },
                X11EventMask::DEFAULT,
                override_redirect,
            )
            .unwrap();
        self.x
            .set_title(
                w,
                &X11WindowTitle::new("Protocol café fixture".into()).unwrap(),
            )
            .unwrap();
        w
    }
    pub fn map(&mut self, w: X11Window) {
        self.x.map_window(w).unwrap();
        self.x.synchronize().unwrap();
        self.until("client managed", |f| {
            f.root_words(b"_NET_CLIENT_LIST").contains(&w.id())
        });
    }
    pub fn peer(&self, w: X11Window) -> X11PeerWindow {
        self.x.peer_window(w.id()).unwrap()
    }
    pub fn frame(&mut self, w: X11Window) -> X11PeerWindow {
        self.x
            .query_window_tree(self.peer(w))
            .unwrap()
            .parent
            .unwrap()
    }
    pub fn frame_bounds(&mut self, w: X11Window) -> PixelRect {
        let p = self.frame(w);
        let g = self.x.query_window_geometry(p).unwrap().geometry;
        PixelRect::new(
            i64::from(g.x),
            i64::from(g.y),
            u32::from(g.width),
            u32::from(g.height),
        )
        .unwrap()
    }
    pub fn words(&mut self, w: X11Window, name: &[u8]) -> Vec<u32> {
        let p = self.peer(w);
        words(&mut self.x, p, name)
    }
    pub fn put(&mut self, w: X11Window, name: &[u8], kind: &[u8], v: &[u32]) {
        let p = self.peer(w);
        put(&mut self.x, p, name, kind, v)
    }
    pub fn message(&mut self, w: X11Window, name: &[u8], payload: [u32; 5]) {
        let root = self.root();
        let p = self.peer(w);
        let a = atom(&mut self.x, name);
        self.x
            .desktop_operation(X11DesktopOperation::SelectedClientMessage {
                destination: root,
                window: p,
                message_type: a,
                payload,
                event_mask: X11EventMask::from_bits(
                    X11EventMask::SUBSTRUCTURE.bits() | X11EventMask::SUBSTRUCTURE_REDIRECT.bits(),
                )
                .unwrap(),
            })
            .unwrap();
        self.x.synchronize().unwrap();
    }
    pub fn activate(&mut self, w: X11Window) {
        self.message(w, b"_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0]);
        self.until("active client", |f| {
            f.root_words(b"_NET_ACTIVE_WINDOW") == [w.id()]
        });
    }
    pub fn focus(&mut self) -> Option<u32> {
        match self.x.get_input_focus().unwrap().focus {
            X11ObservedFocus::Window(w) => Some(w.id()),
            _ => None,
        }
    }
    pub fn tool(&self, args: &[&str]) {
        self.server.tool_ok("xdotool", args);
    }
    pub fn click_client(&mut self, w: X11Window) {
        let p = self.peer(w);
        let o = self
            .x
            .translate_window_coordinates(p, self.root(), 30, 30)
            .unwrap();
        self.tool(&[
            "mousemove",
            &o.x.to_string(),
            &o.y.to_string(),
            "click",
            "1",
        ]);
    }
    pub fn click_title(&mut self, w: X11Window, button: &str) {
        let b = self.frame_bounds(w);
        let ext = self.words(w, b"_NET_FRAME_EXTENTS");
        self.tool(&[
            "mousemove",
            &(b.x() + i64::from(b.width() / 2)).to_string(),
            &(b.y() + i64::from(ext[2] / 2)).to_string(),
            "click",
            button,
        ]);
    }
    pub fn tick(&self) {
        std::thread::sleep(Duration::from_millis(650));
    }
    pub fn time(&mut self) -> u32 {
        let w = self.window(0, 0, true);
        self.x
            .set_peer_event_mask(self.peer(w), X11EventMask::PROPERTY_CHANGED)
            .unwrap();
        let a = atom(&mut self.x, b"_HEXFACE_TEST_TIME");
        let kind = atom(&mut self.x, b"CARDINAL");
        let p = self.peer(w);
        self.x
            .change_peer_property(p, a, kind, &X11PropertyData::from_words(vec![1]).unwrap())
            .unwrap();
        self.x.synchronize().unwrap();
        let end = Instant::now() + WAIT;
        loop {
            assert!(Instant::now() < end);
            if let Some(X11ServerMessage::Event(X11Event {
                kind:
                    X11EventKind::PropertyChanged {
                        window,
                        atom,
                        time_ms,
                        ..
                    },
                ..
            })) = self.x.poll_message(Duration::from_millis(25)).unwrap()
            {
                if window == w.id() && atom == a.id() {
                    self.x.destroy_window(w).unwrap();
                    return time_ms;
                }
            }
        }
    }
    pub fn pixel(&self, window: u32, x: usize, y: usize) -> [u8; 3] {
        self.capture(window)(x, y)
    }
    pub fn capture(&self, window: u32) -> impl Fn(usize, usize) -> [u8; 3] + use<> {
        let p = self.directory.join("capture.xwd");
        self.server.tool_ok(
            "xwd",
            &[
                "-silent",
                "-id",
                &window.to_string(),
                "-out",
                p.to_str().unwrap(),
            ],
        );
        let b = std::fs::read(p).unwrap();
        move |x, y| {
            let word = |i: usize| u32::from_be_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
            let offset = word(0) as usize + word(19) as usize * 12 + y * word(12) as usize + x * 4;
            let pixel = u32::from_le_bytes(b[offset..offset + 4].try_into().unwrap());
            [14, 15, 16].map(|i| {
                let m = word(i);
                ((pixel & m) >> m.trailing_zeros()) as u8
            })
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.manager.take();
        if std::thread::panicking() {
            eprintln!(
                "WM log {}",
                std::fs::read_to_string(self.directory.join("wm.log")).unwrap_or_default()
            );
        }
        self._bus.0.kill().ok();
        let _ = self._bus.0.wait();
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}
fn environment(c: &mut Command, p: &std::path::Path) {
    for (k, v) in [
        ("HOME", "."),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_RUNTIME_DIR", "runtime"),
        ("XDG_CONFIG_DIRS", "system"),
        ("XDG_DATA_DIRS", "system"),
    ] {
        c.env(k, p.join(v));
    }
    c.env(
        "DBUS_SYSTEM_BUS_ADDRESS",
        "unix:path=/nonexistent-hexface-test-bus",
    )
    .env("LP_NUM_THREADS", "2")
    .env("VK_DRIVER_FILES", "/usr/share/vulkan/icd.d/lvp_icd.json")
    .env("LIBGL_ALWAYS_SOFTWARE", "1")
    .env_remove("XAUTHORITY")
    .env_remove("WAYLAND_DISPLAY");
}
pub fn atom(c: &mut X11Connection, name: &[u8]) -> X11Atom {
    c.intern_atom(&X11AtomName::new(name.to_vec()).unwrap(), false)
        .unwrap()
        .unwrap()
}
pub fn words(c: &mut X11Connection, w: X11PeerWindow, name: &[u8]) -> Vec<u32> {
    let a = atom(c, name);
    let p = c.get_property(w, a, None, 0, 4096, false).unwrap();
    if p.format != 32 {
        return Vec::new();
    }
    p.data
        .map(|d| {
            d.encoded()
                .chunks_exact(4)
                .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
                .collect()
        })
        .unwrap_or_default()
}
pub fn put(c: &mut X11Connection, w: X11PeerWindow, name: &[u8], kind: &[u8], v: &[u32]) {
    let a = atom(c, name);
    let k = atom(c, kind);
    c.change_peer_property(w, a, k, &X11PropertyData::from_words(v.to_vec()).unwrap())
        .unwrap();
    c.synchronize().unwrap();
}
