//! Module: hex_toolkit.tests.verify_gdk.fakes
//! Purpose: Start private fake X servers and X client tools for the GDK verification batches.
//! Created: 2026-11-21
//! Architecture: FakeX runs its own Xvfb child (-displayfd, -nolisten tcp, -noreset) with the
//! screens, depths, DPI, colour class, Xinerama, disabled extensions and fake frame rate a test
//! asks for; Drop kills and reaps it, and a process-wide count keeps three or fewer alive.
//! FakeXorg runs one dummy-video Xorg with inputtest devices in a bubblewrap sandbox (no /dev,
//! GPU, input, udev or system bus) and InputTest feeds its device sockets. Tools (xrandr,
//! xinput, xdotool ...) run with DISPLAY set to the fake server only and a time bound.
//! FakeSession opens a HexTk display on a session; FakeWm runs xfwm4 in its own process group.

use hex_toolkit::gdk_desktop::{GdkNativeDesktopError, GdkNativeDisplay, GdkNativeDisplayManager};
use hex_toolkit::gdk_window::{GdkNativeWindowType, GdkWindowAttr};
use hex_toolkit::x11::{X11Atom, X11AtomName, X11NativeDesktopOperation, X11PropertyData};
use hex_toolkit::x11_worker::{X11Operation, X11OperationResult};
use hex_toolkit::{GdkWindow, GdkWindowDisplay, MainContext};
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Upper bound for a fake server to report its display number.
pub const SERVER_START_TIMEOUT: Duration = Duration::from_secs(5);
/// Upper bound for one client tool and for one native request of a session.
pub const TOOL_TIMEOUT: Duration = Duration::from_secs(5);
pub const NATIVE_TIMEOUT: Duration = Duration::from_secs(5);
/// The most fake servers one test may keep alive at once.
pub const MAX_LIVE_SERVERS: usize = 3;
/// Fake screens stay small; larger ones only cost memory.
pub const MAX_FAKE_EDGE: u32 = 1280;
const MAX_FAKE_HEIGHT: u32 = 1024;
const POLL_STEP: Duration = Duration::from_millis(5);
const XVFB: &str = "Xvfb";
const ENVIRONMENT_DISPLAYS: [&str; 2] = ["DISPLAY", "WAYLAND_DISPLAY"];

static LIVE_SERVERS: AtomicUsize = AtomicUsize::new(0);

/// One -screen argument: pixel size and root depth.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FakeScreen {
    pub width: u32,
    pub height: u32,
    pub depth: u8,
}

impl FakeScreen {
    pub const fn new(width: u32, height: u32, depth: u8) -> Self {
        Self {
            width,
            height,
            depth,
        }
    }
}

/// Core visual classes accepted by Xvfb's -cc option, numbered as in the X protocol.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FakeColorClass {
    StaticGray = 0,
    GrayScale = 1,
    StaticColor = 2,
    PseudoColor = 3,
    TrueColor = 4,
    DirectColor = 5,
}

/// Server options; the default is one 640x480 depth-24 screen with every extension enabled.
#[derive(Clone, Debug)]
pub struct FakeXOptions {
    pub screens: Vec<FakeScreen>,
    pub dpi: Option<u32>,
    pub color_class: Option<FakeColorClass>,
    pub xinerama: Option<bool>,
    pub disabled_extensions: Vec<&'static str>,
    pub fake_screen_fps: Option<u32>,
}

impl Default for FakeXOptions {
    fn default() -> Self {
        Self {
            screens: vec![FakeScreen::new(640, 480, 24)],
            dpi: None,
            color_class: None,
            xinerama: None,
            disabled_extensions: Vec::new(),
            fake_screen_fps: None,
        }
    }
}

impl FakeXOptions {
    pub fn screen(width: u32, height: u32, depth: u8) -> Self {
        Self {
            screens: vec![FakeScreen::new(width, height, depth)],
            ..Self::default()
        }
    }

    pub fn with_screen(mut self, width: u32, height: u32, depth: u8) -> Self {
        self.screens.push(FakeScreen::new(width, height, depth));
        self
    }

    pub fn dpi(mut self, dpi: u32) -> Self {
        self.dpi = Some(dpi);
        self
    }

    pub fn color_class(mut self, class: FakeColorClass) -> Self {
        self.color_class = Some(class);
        self
    }

    pub fn xinerama(mut self, enabled: bool) -> Self {
        self.xinerama = Some(enabled);
        self
    }

    pub fn without_extension(mut self, name: &'static str) -> Self {
        self.disabled_extensions.push(name);
        self
    }

    pub fn fake_screen_fps(mut self, fps: u32) -> Self {
        self.fake_screen_fps = Some(fps);
        self
    }

    fn arguments(&self) -> Vec<String> {
        let mut arguments: Vec<String> = ["-displayfd", "1", "-nolisten", "tcp", "-noreset"]
            .iter()
            .map(|argument| (*argument).to_owned())
            .collect();
        for (index, screen) in self.screens.iter().enumerate() {
            assert!(
                screen.width <= MAX_FAKE_EDGE && screen.height <= MAX_FAKE_HEIGHT,
                "fake screens stay small"
            );
            arguments.push("-screen".to_owned());
            arguments.push(index.to_string());
            arguments.push(format!(
                "{}x{}x{}",
                screen.width, screen.height, screen.depth
            ));
        }
        if let Some(dpi) = self.dpi {
            arguments.extend(["-dpi".to_owned(), dpi.to_string()]);
        }
        if let Some(class) = self.color_class {
            arguments.extend(["-cc".to_owned(), (class as u8).to_string()]);
        }
        match self.xinerama {
            Some(true) => arguments.push("+xinerama".to_owned()),
            Some(false) => arguments.push("-xinerama".to_owned()),
            None => {}
        }
        for name in &self.disabled_extensions {
            arguments.extend(["-extension".to_owned(), (*name).to_owned()]);
        }
        if let Some(fps) = self.fake_screen_fps {
            arguments.extend(["-fakescreenfps".to_owned(), fps.to_string()]);
        }
        arguments
    }
}

/// A private Xvfb child; dropping it kills and reaps the server.
pub struct FakeX {
    child: Child,
    // Held so the server never writes into a closed pipe.
    _stdout: ChildStdout,
    number: u32,
    options: FakeXOptions,
}

impl FakeX {
    pub fn start(options: FakeXOptions) -> Self {
        let live = LIVE_SERVERS.fetch_add(1, Ordering::SeqCst);
        if live >= MAX_LIVE_SERVERS {
            LIVE_SERVERS.fetch_sub(1, Ordering::SeqCst);
            panic!("a test keeps at most {MAX_LIVE_SERVERS} fake servers alive");
        }
        let mut command = Command::new(XVFB);
        command
            .args(options.arguments())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for name in ENVIRONMENT_DISPLAYS {
            command.env_remove(name);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                LIVE_SERVERS.fetch_sub(1, Ordering::SeqCst);
                panic!("Xvfb starts: {error}");
            }
        };
        let stdout = child.stdout.take().expect("Xvfb stdout is piped");
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let read = reader.read_line(&mut line);
            let _ = sender.send((read.map(|_| line), reader.into_inner()));
        });
        let started = receiver.recv_timeout(SERVER_START_TIMEOUT);
        let (line, stdout) = match started {
            Ok((Ok(line), stdout)) => (line, stdout),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                LIVE_SERVERS.fetch_sub(1, Ordering::SeqCst);
                panic!("Xvfb reports its display within {SERVER_START_TIMEOUT:?}");
            }
        };
        let number = match line.trim().parse() {
            Ok(number) => number,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                LIVE_SERVERS.fetch_sub(1, Ordering::SeqCst);
                panic!("Xvfb display number {line:?}");
            }
        };
        Self {
            child,
            _stdout: stdout,
            number,
            options,
        }
    }

    /// The default fake: one 640x480 depth-24 screen.
    pub fn plain() -> Self {
        Self::start(FakeXOptions::default())
    }

    /// Run one nonblocking operation while this private server is stopped. The guard always
    /// resumes it, including after a failed assertion; no caller timing or worker-speed race.
    pub fn while_paused<T>(&self, operation: impl FnOnce() -> T) -> T {
        struct Resume(u32);
        impl Drop for Resume {
            fn drop(&mut self) {
                let _ = Command::new("kill")
                    .args(["-CONT", &self.0.to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        let pid = self.child.id();
        self.tool_ok("kill", &["-STOP", &pid.to_string()]);
        let resume = Resume(pid);
        let started = Instant::now();
        loop {
            let status = std::fs::read_to_string(format!("/proc/{pid}/status"))
                .expect("private server status remains readable");
            if status.lines().any(|line| line.starts_with("State:\tT")) {
                break;
            }
            assert!(
                started.elapsed() < TOOL_TIMEOUT,
                "private server did not stop"
            );
            std::thread::sleep(POLL_STEP);
        }
        let result = operation();
        drop(resume);
        result
    }

    pub fn number(&self) -> u32 {
        self.number
    }

    /// The display name without a screen suffix, as ":N".
    pub fn name(&self) -> String {
        format!(":{}", self.number)
    }

    pub fn screen_name(&self, screen: usize) -> String {
        format!(":{}.{screen}", self.number)
    }

    pub fn options(&self) -> &FakeXOptions {
        &self.options
    }

    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Runs an X client tool against this server only, bounded by TOOL_TIMEOUT.
    pub fn tool(&self, program: &str, arguments: &[&str]) -> Output {
        let mut command = Command::new(program);
        command.args(arguments);
        for name in ENVIRONMENT_DISPLAYS {
            command.env_remove(name);
        }
        command.env("DISPLAY", self.name());
        run_bounded(command, program)
    }

    /// Runs a tool and returns its standard output; a failed tool panics with its error text.
    pub fn tool_ok(&self, program: &str, arguments: &[&str]) -> String {
        let output = self.tool(program, arguments);
        assert!(
            output.status.success(),
            "{program} {arguments:?} fails: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    pub fn xrandr(&self, arguments: &[&str]) -> String {
        self.tool_ok("xrandr", arguments)
    }

    /// Adds a RandR monitor owning the screen's only output; a leading '*' marks it primary.
    pub fn set_monitor(&self, name: &str, monitor: FakeMonitor) {
        let geometry = format!(
            "{}/{}x{}/{}+{}+{}",
            monitor.width,
            monitor.width_mm,
            monitor.height,
            monitor.height_mm,
            monitor.x,
            monitor.y
        );
        self.xrandr(&["--setmonitor", name, &geometry, XVFB_OUTPUT]);
    }

    pub fn delete_monitor(&self, name: &str) {
        self.xrandr(&["--delmonitor", name]);
    }

    /// Adds the named mode to Xvfb's output once and switches the output to it; the frame
    /// buffer follows when framebuffer is true.
    pub fn switch_mode(&self, mode: &FakeMode, framebuffer: bool) {
        let listed = self.xrandr(&["--query"]);
        if !listed.contains(mode.name) {
            let mut line = vec!["--newmode".to_owned(), mode.name.to_owned()];
            line.extend(mode.modeline.split_whitespace().map(str::to_owned));
            let line: Vec<&str> = line.iter().map(String::as_str).collect();
            self.xrandr(&line);
            self.xrandr(&["--addmode", XVFB_OUTPUT, mode.name]);
        }
        let size = format!("{}x{}", mode.width, mode.height);
        if framebuffer {
            self.xrandr(&["--output", XVFB_OUTPUT, "--mode", mode.name, "--fb", &size]);
        } else {
            self.xrandr(&["--output", XVFB_OUTPUT, "--mode", mode.name]);
        }
    }

    /// Sets a root window property with xprop; format is an xprop format such as "32c".
    pub fn set_root_property(&self, name: &str, format: &str, value: &str) {
        self.tool_ok("xprop", &["-root", "-f", name, format, "-set", name, value]);
    }

    pub fn remove_root_property(&self, name: &str) {
        self.tool_ok("xprop", &["-root", "-remove", name]);
    }

    pub fn root_property(&self, name: &str) -> String {
        self.tool_ok("xprop", &["-root", name])
    }

    /// Loads X resources (RESOURCE_MANAGER) with xrdb.
    pub fn load_resources(&self, resources: &str) {
        let mut command = Command::new("xrdb");
        command.args(["-nocpp", "-load"]);
        for name in ENVIRONMENT_DISPLAYS {
            command.env_remove(name);
        }
        command.env("DISPLAY", self.name()).stdin(Stdio::piped());
        command.stdout(Stdio::null()).stderr(Stdio::null());
        let mut child = command.spawn().expect("xrdb starts");
        {
            use std::io::Write;
            let mut input = child.stdin.take().expect("xrdb stdin");
            input.write_all(resources.as_bytes()).expect("xrdb input");
        }
        let status = wait_bounded(&mut child, "xrdb");
        assert!(status.success(), "xrdb loads resources");
    }

    /// Starts xev on the root window for the given event classes; the watcher is killed on drop.
    pub fn watch_root(&self, events: &[&str]) -> RootWatch {
        let mut command = Command::new("xev");
        command.args(["-root", "-1"]);
        for event in events {
            command.args(["-event", event]);
        }
        for name in ENVIRONMENT_DISPLAYS {
            command.env_remove(name);
        }
        command
            .env("DISPLAY", self.name())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().expect("xev starts");
        let stdout = child.stdout.take().expect("xev stdout");
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            while matches!(reader.read_line(&mut line), Ok(read) if read > 0) {
                if sender.send(std::mem::take(&mut line)).is_err() {
                    break;
                }
            }
        });
        RootWatch {
            child,
            lines: receiver,
            seen: Vec::new(),
        }
    }
}

impl Drop for FakeX {
    // SIGTERM first so Xvfb removes its socket and lock; SIGKILL after a short bound.
    fn drop(&mut self) {
        let _ = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let deadline = Instant::now() + XVFB_STOP_TIMEOUT;
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
            std::thread::sleep(POLL_STEP);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        LIVE_SERVERS.fetch_sub(1, Ordering::SeqCst);
    }
}

const XVFB_STOP_TIMEOUT: Duration = Duration::from_secs(2);

/// Counts another private server, such as a protocol proxy, against MAX_LIVE_SERVERS until
/// dropped; reserving past the limit panics like FakeX::start.
pub struct LiveServerSlot(());

impl LiveServerSlot {
    pub fn reserve() -> Self {
        if LIVE_SERVERS.fetch_add(1, Ordering::SeqCst) >= MAX_LIVE_SERVERS {
            LIVE_SERVERS.fetch_sub(1, Ordering::SeqCst);
            panic!("a test keeps at most {MAX_LIVE_SERVERS} fake servers alive");
        }
        Self(())
    }
}

impl Drop for LiveServerSlot {
    fn drop(&mut self) {
        LIVE_SERVERS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The single RandR output Xvfb creates for every screen.
pub const XVFB_OUTPUT: &str = "screen";

/// A RandR monitor rectangle in pixels with its physical size.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FakeMonitor {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub width_mm: u32,
    pub height_mm: u32,
}

impl FakeMonitor {
    pub const fn new(
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        width_mm: u32,
        height_mm: u32,
    ) -> Self {
        Self {
            x,
            y,
            width,
            height,
            width_mm,
            height_mm,
        }
    }
}

/// A RandR mode: name, pixel size and the xrandr --newmode timing line.
#[derive(Clone, Copy, Debug)]
pub struct FakeMode {
    pub name: &'static str,
    pub width: u32,
    pub height: u32,
    pub modeline: &'static str,
}

/// VESA 1024x768 at 60 Hz: 65 MHz over 1344x806 totals, 60003 mHz as RandR reports it.
pub const MODE_1024X768: FakeMode = FakeMode {
    name: "fake1024x768",
    width: 1024,
    height: 768,
    modeline: "65.00 1024 1048 1184 1344 768 771 777 806 -hsync -vsync",
};
pub const MODE_1024X768_MILLIHZ: i32 = 60_003;

/// VESA 640x480 at 60 Hz: 25.175 MHz over 800x525 totals.
pub const MODE_640X480: FakeMode = FakeMode {
    name: "fake640x480",
    width: 640,
    height: 480,
    modeline: "25.175 640 656 752 800 480 490 492 525 -hsync -vsync",
};
pub const MODE_640X480_MILLIHZ: i32 = 59_940;

/// Lines printed by an xev root watcher; the process is killed and reaped on drop.
pub struct RootWatch {
    child: Child,
    lines: mpsc::Receiver<String>,
    seen: Vec<String>,
}

impl RootWatch {
    /// Waits until a printed line contains the needle; false after the timeout.
    pub fn wait_for(&mut self, needle: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.seen.iter().any(|line| line.contains(needle)) {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            match self.lines.recv_timeout(left.min(POLL_STEP * 20)) {
                Ok(line) => self.seen.push(line),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return self.seen.iter().any(|line| line.contains(needle));
                }
            }
        }
    }

    pub fn text(&mut self) -> String {
        while let Ok(line) = self.lines.try_recv() {
            self.seen.push(line);
        }
        self.seen.concat()
    }
}

impl Drop for RootWatch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn run_bounded(mut command: Command, program: &str) -> Output {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .unwrap_or_else(|error| panic!("{program} starts: {error}"));
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let readers = std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        let _ = stderr.read_to_end(&mut err);
        (out, err)
    });
    let status = wait_bounded(&mut child, program);
    let (stdout, stderr) = readers.join().expect("tool output reader");
    Output {
        status,
        stdout,
        stderr,
    }
}

fn wait_bounded(child: &mut Child, program: &str) -> std::process::ExitStatus {
    let deadline = Instant::now() + TOOL_TIMEOUT;
    loop {
        if let Some(status) = child.try_wait().expect("tool status") {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{program} finishes within {TOOL_TIMEOUT:?}");
        }
        std::thread::sleep(POLL_STEP);
    }
}

/// Runs an X client tool against the named fake display only, bounded by TOOL_TIMEOUT.
pub fn tool_on(display: &str, program: &str, arguments: &[&str]) -> Output {
    let mut command = Command::new(program);
    command.args(arguments);
    for name in ENVIRONMENT_DISPLAYS {
        command.env_remove(name);
    }
    command.env("DISPLAY", display);
    run_bounded(command, program)
}

/// Upper bound for the dummy Xorg to report its display and to exit after SIGTERM.
pub const XORG_START_TIMEOUT: Duration = Duration::from_secs(10);
const XORG_STOP_TIMEOUT: Duration = Duration::from_secs(5);
const XORG: &str = "/usr/lib/xorg/Xorg";
const SANDBOX: &str = "bwrap";
const FIRST_XORG_DISPLAY: u32 = 87;
const LAST_XORG_DISPLAY: u32 = 160;
const XORG_TREE: &str = "fake-xorg";
static LIVE_XORG: AtomicUsize = AtomicUsize::new(0);

/// The inputtest devices of the dummy Xorg: section identifier (the XI2 device name), socket
/// file, inputtest DeviceType and extra driver options.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FakeXorgDevice {
    Keyboard,
    Mouse,
    Touchscreen,
    PenStylus,
    PenEraser,
    PenCursor,
    TabletPad,
    SecondKeyboard,
    /// A relative pointer whose name GDK classifies as GDK_SOURCE_TRACKPOINT (smooth-scroll
    /// valuators 2 and 3); not in ALL, so start() keeps the original device set.
    TrackPoint,
}

/// Maximum simultaneous touches of the fake touchscreen and button counts of the pointers.
pub const FAKE_TOUCHES: u32 = 5;
pub const FAKE_MOUSE_BUTTONS: u32 = 7;
pub const FAKE_PAD_BUTTONS: u32 = 11;

impl FakeXorgDevice {
    pub const ALL: [Self; 8] = [
        Self::Keyboard,
        Self::Mouse,
        Self::Touchscreen,
        Self::PenStylus,
        Self::PenEraser,
        Self::PenCursor,
        Self::TabletPad,
        Self::SecondKeyboard,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Keyboard => "Fake keyboard",
            Self::Mouse => "Fake mouse",
            Self::Touchscreen => "Fake touchscreen",
            Self::PenStylus => "Fake Pen stylus",
            Self::PenEraser => "Fake Pen eraser",
            Self::PenCursor => "Fake Pen cursor",
            Self::TabletPad => "Fake Tablet pad",
            Self::SecondKeyboard => "Fake second keyboard",
            Self::TrackPoint => "Fake TrackPoint",
        }
    }

    const fn socket(self) -> &'static str {
        match self {
            Self::Keyboard => "keyboard",
            Self::Mouse => "mouse",
            Self::Touchscreen => "touch",
            Self::PenStylus => "pen",
            Self::PenEraser => "eraser",
            Self::PenCursor => "cursor",
            Self::TabletPad => "pad",
            Self::SecondKeyboard => "keyboard2",
            Self::TrackPoint => "trackpoint",
        }
    }

    fn options(self) -> String {
        match self {
            Self::Keyboard | Self::SecondKeyboard => "    Option \"DeviceType\" \"Keyboard\"\n".to_owned(),
            Self::Mouse | Self::TrackPoint => format!(
                "    Option \"DeviceType\" \"Pointer\"\n    Option \"PointerButtonCount\" \"{FAKE_MOUSE_BUTTONS}\"\n"
            ),
            Self::Touchscreen => format!(
                "    Option \"DeviceType\" \"Touch\"\n    Option \"TouchCount\" \"{FAKE_TOUCHES}\"\n"
            ),
            Self::PenStylus | Self::PenEraser => "    Option \"DeviceType\" \"PointerAbsoluteProximity\"\n    Option \"PointerHasPressure\" \"true\"\n".to_owned(),
            Self::PenCursor => "    Option \"DeviceType\" \"PointerAbsoluteProximity\"\n".to_owned(),
            Self::TabletPad => format!(
                "    Option \"DeviceType\" \"PointerAbsolute\"\n    Option \"PointerButtonCount\" \"{FAKE_PAD_BUTTONS}\"\n"
            ),
        }
    }

    const fn layout_role(self) -> &'static str {
        match self {
            Self::Keyboard => "CoreKeyboard",
            Self::Mouse => "CorePointer",
            _ => "SendCoreEvents",
        }
    }
}

/// The server flags and sections every dummy Xorg config carries: no hotplugged input or
/// GPU, no VT switching, no screen blanking, no GLX, and only the dummy video driver.
const XORG_BASE_CONFIG: &str = "Section \"ServerFlags\"
    Option \"AutoAddDevices\" \"false\"
    Option \"AutoEnableDevices\" \"false\"
    Option \"AutoAddGPU\" \"false\"
    Option \"AutoBindGPU\" \"false\"
    Option \"DontVTSwitch\" \"true\"
    Option \"BlankTime\" \"0\"
    Option \"StandbyTime\" \"0\"
    Option \"SuspendTime\" \"0\"
    Option \"OffTime\" \"0\"
EndSection
Section \"Module\"
    Disable \"glx\"
EndSection
Section \"Device\"
    Identifier \"FakeCard\"
    Driver \"dummy\"
    VideoRam 16384
EndSection
Section \"Monitor\"
    Identifier \"FakeMonitor\"
    HorizSync 5.0 - 1000.0
    VertRefresh 5.0 - 200.0
EndSection
Section \"Screen\"
    Identifier \"FakeScreen\"
    Device \"FakeCard\"
    Monitor \"FakeMonitor\"
    DefaultDepth 24
    SubSection \"Display\"
        Depth 24
        Virtual 640 480
    EndSubSection
EndSection
";

/// A dummy-driver Xorg child with inputtest devices, run as the user inside a bubblewrap
/// sandbox that hides /dev, PCI/DRM/input sysfs, udev and the system bus. Drop stops it.
pub struct FakeXorg {
    child: Child,
    _stdout: ChildStdout,
    number: u32,
    directory: std::path::PathBuf,
    server_pid: Option<u32>,
    devices: std::cell::RefCell<Vec<(FakeXorgDevice, InputTest)>>,
}

impl FakeXorg {
    /// Starts a server with every FakeXorgDevice.
    pub fn start() -> Self {
        Self::start_with(&FakeXorgDevice::ALL)
    }

    pub fn start_with(devices: &[FakeXorgDevice]) -> Self {
        let home = std::env::var_os("HOME").expect("the runner sets HOME under V");
        Self::start_with_root(devices, &std::path::PathBuf::from(home).join(XORG_TREE))
    }

    /// Stores all server files below the caller's root.
    pub fn start_with_root(devices: &[FakeXorgDevice], root: &std::path::Path) -> Self {
        assert!(
            devices.contains(&FakeXorgDevice::Keyboard) && devices.contains(&FakeXorgDevice::Mouse),
            "the core keyboard and pointer are always configured"
        );
        if LIVE_XORG.fetch_add(1, Ordering::SeqCst) != 0 {
            LIVE_XORG.fetch_sub(1, Ordering::SeqCst);
            panic!("a test keeps at most one fake Xorg alive");
        }
        let number = (FIRST_XORG_DISPLAY..=LAST_XORG_DISPLAY)
            .find(|number| {
                !std::path::Path::new(&format!("/tmp/.X{number}-lock")).exists()
                    && !std::path::Path::new(&format!("/tmp/.X11-unix/X{number}")).exists()
            })
            .expect("a free display number for the fake Xorg");
        let directory = root.join(number.to_string());
        let sockets = directory.join("sock");
        let configs = directory.join("conf.d");
        std::fs::create_dir_all(&sockets).expect("fake Xorg socket directory");
        std::fs::create_dir_all(&configs).expect("fake Xorg config directory");
        std::fs::write(configs.join("00-empty.conf"), "# Intentionally empty.\n")
            .expect("fake Xorg config directory entry");
        let mut config = XORG_BASE_CONFIG.to_owned();
        let mut layout = String::from(
            "Section \"ServerLayout\"\n    Identifier \"FakeLayout\"\n    Screen \"FakeScreen\"\n",
        );
        for device in devices {
            let socket = sockets.join(device.socket());
            config.push_str(&format!(
                "Section \"InputDevice\"\n    Identifier \"{}\"\n    Driver \"inputtest\"\n    Option \"SocketPath\" \"{}\"\n{}EndSection\n",
                device.name(),
                socket.display(),
                device.options()
            ));
            layout.push_str(&format!(
                "    InputDevice \"{}\" \"{}\"\n",
                device.name(),
                device.layout_role()
            ));
        }
        layout.push_str("EndSection\n");
        config.push_str(&layout);
        let config_path = directory.join("xorg.conf");
        std::fs::write(&config_path, config).expect("fake Xorg config");
        let log = directory.join(format!("Xorg.{number}.log"));
        let directory_text = directory.to_str().expect("UTF-8 fake Xorg directory");
        let mut command = Command::new(SANDBOX);
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &directory)
            .env(
                "DBUS_SYSTEM_BUS_ADDRESS",
                format!("unix:path={directory_text}/no-system-bus"),
            );
        command.args([
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--bind",
            "/tmp",
            "/tmp",
        ]);
        command.args(["--bind", directory_text, directory_text]);
        for hidden in [
            "/sys/bus/pci",
            "/sys/class/drm",
            "/sys/class/graphics",
            "/sys/class/input",
            "/sys/class/tty",
            "/sys/class/vtconsole",
            "/run/udev",
            "/run/dbus",
            "/run/systemd",
        ] {
            command.args(["--tmpfs", hidden]);
        }
        command.args(["--die-with-parent", "--new-session", XORG]);
        command.arg(format!(":{number}"));
        command.args(["-config", config_path.to_str().expect("UTF-8 config path")]);
        command.args([
            "-configdir",
            configs.to_str().expect("UTF-8 config directory"),
        ]);
        command.args(["-logfile", log.to_str().expect("UTF-8 log path")]);
        command.args([
            "-noreset",
            "-nolisten",
            "tcp",
            "-displayfd",
            "1",
            "-novtswitch",
        ]);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                LIVE_XORG.fetch_sub(1, Ordering::SeqCst);
                panic!("the sandboxed Xorg starts: {error}");
            }
        };
        let stdout = child.stdout.take().expect("Xorg stdout is piped");
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let read = reader.read_line(&mut line);
            let _ = sender.send((read.map(|_| line), reader.into_inner()));
        });
        let ready = receiver.recv_timeout(XORG_START_TIMEOUT);
        let stdout = match ready {
            Ok((Ok(line), stdout)) if line.trim() == number.to_string() => stdout,
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                LIVE_XORG.fetch_sub(1, Ordering::SeqCst);
                panic!("the fake Xorg reports :{number} within {XORG_START_TIMEOUT:?}");
            }
        };
        // Without a PID namespace the server is the sandbox monitor's only child.
        let monitor = child.id();
        let server_pid =
            std::fs::read_to_string(format!("/proc/{monitor}/task/{monitor}/children"))
                .ok()
                .and_then(|text| text.split_whitespace().next()?.parse::<u32>().ok())
                .filter(|pid| {
                    std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|line| {
                        line.windows(XORG.len()).any(|part| part == XORG.as_bytes())
                    })
                });
        let server = Self {
            child,
            _stdout: stdout,
            number,
            directory,
            server_pid,
            devices: std::cell::RefCell::new(Vec::new()),
        };
        assert!(
            server.server_pid.is_some(),
            "the sandboxed Xorg process is found"
        );
        server
    }

    pub fn name(&self) -> String {
        format!(":{}", self.number)
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.directory.join(format!("Xorg.{}.log", self.number)))
            .unwrap_or_default()
    }

    pub fn tool_ok(&self, program: &str, arguments: &[&str]) -> String {
        let output = tool_on(&self.name(), program, arguments);
        assert!(
            output.status.success(),
            "{program} {arguments:?} fails: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        // The dummy driver has no hotplug. A query makes Xorg detect its outputs again,
        // which a real driver does on its own after a change.
        if program == "xrandr" {
            tool_on(&self.name(), "xrandr", &["--query"]);
        }
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// Runs one action on the device's inputtest connection, opened on first use; the driver
    /// accepts one client per device for the server's lifetime.
    pub fn with_device<T>(
        &self,
        device: FakeXorgDevice,
        action: impl FnOnce(&mut InputTest) -> T,
    ) -> T {
        let mut devices = self.devices.borrow_mut();
        if !devices.iter().any(|(known, _)| *known == device) {
            let socket = self.directory.join("sock").join(device.socket());
            devices.push((device, InputTest::connect(&socket)));
        }
        let (_, connection) = devices
            .iter_mut()
            .find(|(known, _)| *known == device)
            .expect("connected device");
        action(connection)
    }
}

impl Drop for FakeXorg {
    fn drop(&mut self) {
        self.devices.get_mut().clear();
        // SIGTERM lets the server remove its lock and socket; bwrap exits with it.
        if let Some(pid) = self.server_pid {
            let _ = Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let deadline = Instant::now() + XORG_STOP_TIMEOUT;
        while self.server_pid.is_some()
            && matches!(self.child.try_wait(), Ok(None))
            && Instant::now() < deadline
        {
            std::thread::sleep(POLL_STEP);
        }
        if let Some(pid) = self.server_pid {
            if matches!(self.child.try_wait(), Ok(None)) {
                let _ = Command::new("kill")
                    .args(["-KILL", &pid.to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        LIVE_XORG.fetch_sub(1, Ordering::SeqCst);
    }
}

const INPUTTEST_MAJOR: u16 = 1;
const INPUTTEST_MINOR: u16 = 1;
const INPUTTEST_VALUATORS: usize = 64;
const INPUTTEST_HEADER_BYTES: u32 = 8;
const INPUTTEST_VERSION_REPLY_BYTES: usize = 12;
const INPUTTEST_SYNC_REPLY_BYTES: usize = 8;

/// xf86-input-inputtest-protocol.h event types, in protocol order.
#[derive(Clone, Copy)]
enum InputTestEvent {
    ClientVersion = 0,
    WaitForSync = 1,
    Motion = 2,
    Button = 4,
    Key = 5,
    Touch = 6,
}

/// XI2 touch event types used by the inputtest touch event.
pub const TOUCH_BEGIN: u32 = 18;
pub const TOUCH_END: u32 = 20;

/// One client connection to an inputtest device socket. Every send ends with WaitForSync, so
/// the server has processed the event before the call returns.
pub struct InputTest {
    stream: std::os::unix::net::UnixStream,
}

impl InputTest {
    fn connect(path: &std::path::Path) -> Self {
        use std::io::Write;
        let stream = std::os::unix::net::UnixStream::connect(path)
            .unwrap_or_else(|error| panic!("inputtest socket {}: {error}", path.display()));
        stream
            .set_read_timeout(Some(TOOL_TIMEOUT))
            .expect("socket timeout");
        stream
            .set_write_timeout(Some(TOOL_TIMEOUT))
            .expect("socket timeout");
        let mut connection = Self { stream };
        let mut body = INPUTTEST_MAJOR.to_le_bytes().to_vec();
        body.extend(INPUTTEST_MINOR.to_le_bytes());
        connection.send(InputTestEvent::ClientVersion, &body);
        let mut reply = [0; INPUTTEST_VERSION_REPLY_BYTES];
        connection
            .stream
            .read_exact(&mut reply)
            .expect("inputtest version reply");
        connection.stream.flush().expect("inputtest flush");
        connection
    }

    fn send(&mut self, event: InputTestEvent, body: &[u8]) {
        use std::io::Write;
        let length = INPUTTEST_HEADER_BYTES + u32::try_from(body.len()).expect("event size");
        let mut bytes = length.to_le_bytes().to_vec();
        bytes.extend((event as u32).to_le_bytes());
        bytes.extend(body);
        self.stream.write_all(&bytes).expect("inputtest event");
    }

    fn sync(&mut self) {
        self.send(InputTestEvent::WaitForSync, &[]);
        let mut reply = [0; INPUTTEST_SYNC_REPLY_BYTES];
        self.stream
            .read_exact(&mut reply)
            .expect("inputtest sync reply");
    }

    // xf86ITValuatorData: has_unaccelerated, an 8-byte mask, padding, then 64 values and 64
    // unaccelerated values as doubles.
    fn valuators(values: &[(usize, f64)]) -> Vec<u8> {
        let mut mask = [0u8; INPUTTEST_VALUATORS / 8];
        let mut data = [0f64; INPUTTEST_VALUATORS];
        for (index, value) in values {
            mask[index / 8] |= 1 << (index % 8);
            data[*index] = *value;
        }
        let mut bytes = 0u32.to_le_bytes().to_vec();
        bytes.extend(mask);
        bytes.extend([0; 4]);
        for value in data.iter().chain([0f64; INPUTTEST_VALUATORS].iter()) {
            bytes.extend(value.to_le_bytes());
        }
        bytes
    }

    // Motion and proximity: a 32-bit flag, padding to 8 bytes, then valuators.
    fn flagged(flag: u32, values: &[(usize, f64)]) -> Vec<u8> {
        let mut body = flag.to_le_bytes().to_vec();
        body.extend([0; 4]);
        body.extend(Self::valuators(values));
        body
    }

    /// Relative motion for Pointer devices, absolute device units for absolute ones.
    pub fn motion(&mut self, absolute: bool, values: &[(usize, f64)]) {
        self.send(
            InputTestEvent::Motion,
            &Self::flagged(u32::from(absolute), values),
        );
        self.sync();
    }

    pub fn button(&mut self, button: i32, pressed: bool) {
        let mut body = 0i32.to_le_bytes().to_vec();
        body.extend(button.to_le_bytes());
        body.extend(u32::from(pressed).to_le_bytes());
        body.extend([0; 4]);
        body.extend(Self::valuators(&[]));
        self.send(InputTestEvent::Button, &body);
        self.sync();
    }

    pub fn key(&mut self, keycode: i32, pressed: bool) {
        let mut body = keycode.to_le_bytes().to_vec();
        body.extend(u32::from(pressed).to_le_bytes());
        self.send(InputTestEvent::Key, &body);
        self.sync();
    }

    pub fn touch(&mut self, touch: u32, kind: u32, values: &[(usize, f64)]) {
        let mut body = touch.to_le_bytes().to_vec();
        body.extend(kind.to_le_bytes());
        body.extend(Self::valuators(values));
        self.send(InputTestEvent::Touch, &body);
        self.sync();
    }
}

/// A HexTk display manager, main context and opened display on one fake server.
pub struct FakeSession {
    pub manager: GdkNativeDisplayManager,
    pub context: MainContext,
    pub display: GdkNativeDisplay,
}

impl FakeSession {
    pub fn open(fake: &FakeX) -> Self {
        Self::open_name(&fake.name())
    }

    pub fn open_name(name: &str) -> Self {
        let manager = GdkNativeDisplayManager::new();
        let context = MainContext::new();
        let display = context
            .wait_future(
                manager.open_display(name, None, NATIVE_TIMEOUT),
                NATIVE_TIMEOUT,
            )
            .expect("display opening finishes")
            .unwrap_or_else(|error| panic!("fake display {name} opens: {error:?}"));
        Self {
            manager,
            context,
            display,
        }
    }

    /// Opens the display with gdk_disable_multidevice: core events only, no XI2 devices.
    pub fn open_core(fake: &FakeX) -> Self {
        let manager = GdkNativeDisplayManager::new();
        assert!(manager.program().disable_multidevice());
        let context = MainContext::new();
        let display = context
            .wait_future(
                manager.open_display(&fake.name(), None, NATIVE_TIMEOUT),
                NATIVE_TIMEOUT,
            )
            .expect("display opening finishes")
            .unwrap_or_else(|error| panic!("core display {} opens: {error:?}", fake.name()));
        Self {
            manager,
            context,
            display,
        }
    }

    /// Opens another display on the same manager.
    pub fn open_more(&self, name: &str) -> GdkNativeDisplay {
        self.run(self.manager.open_display(name, None, NATIVE_TIMEOUT))
            .unwrap_or_else(|error| panic!("fake display {name} opens: {error:?}"))
    }

    /// Drives a native future on the session context, bounded by NATIVE_TIMEOUT.
    pub fn run<T>(&self, future: impl std::future::Future<Output = T>) -> T {
        self.context
            .wait_future(future, NATIVE_TIMEOUT)
            .expect("native request finishes in time")
    }

    /// Interns an atom on this session's connection.
    pub fn atom(&self, name: &str) -> X11Atom {
        let name = X11AtomName::new(name.as_bytes().to_vec()).expect("atom name");
        let operation = X11Operation::InternAtom {
            name,
            only_if_exists: false,
        };
        let pending = self
            .display
            .worker()
            .submit(operation)
            .expect("intern submits");
        match self.run(pending) {
            Ok(X11OperationResult::AtomInterned(Some(atom))) => atom,
            other => panic!("atom interns: {other:?}"),
        }
    }

    /// Replaces a 32-bit property of the default root window with words of the named type.
    pub fn set_root_words(&self, name: &str, type_name: &str, words: &[u32]) {
        let operation = X11NativeDesktopOperation::PeerPropertyChange {
            window: self.display.get_default_screen().get_root_window(),
            property: self.atom(name),
            property_type: self.atom(type_name),
            data: X11PropertyData::from_words(words.to_vec()).expect("property words"),
        };
        self.run(self.display.native_operation(operation))
            .expect("root property changes");
        self.run(self.display.sync())
            .expect("server applies the property");
    }

    /// Makes the root window pose as an EWMH window manager supporting the given hints: it
    /// names itself in _NET_SUPPORTING_WM_CHECK and lists the hints in _NET_SUPPORTED.
    pub fn pose_as_window_manager(&self, hints: &[&str]) {
        let root = self.display.get_default_screen().get_root_window().id();
        self.set_root_words("_NET_SUPPORTING_WM_CHECK", "WINDOW", &[root]);
        let atoms: Vec<u32> = hints.iter().map(|hint| self.atom(hint).id()).collect();
        self.set_root_words("_NET_SUPPORTED", "ATOM", &atoms);
    }

    /// Creates an unmapped toplevel GdkWindow at a root position on this session's display.
    pub fn toplevel(&self, x: i32, y: i32, width: i32, height: i32) -> GdkWindow {
        let windows = GdkWindowDisplay::from_native(&self.display).expect("window registry");
        let attributes = GdkWindowAttr {
            x: Some(x),
            y: Some(y),
            width,
            height,
            window_type: GdkNativeWindowType::Toplevel,
            ..GdkWindowAttr::default()
        };
        self.run(GdkWindow::new(&windows, None, &attributes))
            .expect("toplevel window is created")
    }

    /// Re-reads RandR outputs and monitors and returns the outcome.
    pub fn refresh_result(&self) -> Result<(), GdkNativeDesktopError> {
        self.run(
            self.display
                .refresh_outputs(hex_toolkit::x11::outputs::X11OutputOptions::default()),
        )
    }

    /// Re-reads RandR outputs and monitors, as GDK does on RRScreenChangeNotify.
    pub fn refresh(&self) {
        self.run(
            self.display
                .refresh_outputs(hex_toolkit::x11::outputs::X11OutputOptions::default()),
        )
        .expect("output refresh succeeds");
    }
}

/// Upper bound for the window manager to announce itself and to exit after SIGTERM.
pub const WM_START_TIMEOUT: Duration = Duration::from_secs(5);
const WM_STOP_TIMEOUT: Duration = Duration::from_secs(2);
/// Hard lifetime of one window manager child; the test binary bounds the test sooner.
const WM_LIFETIME: &str = "120";
const WM_POLL: Duration = Duration::from_millis(50);
const WM_TREE: &str = "fake-wm";
const WINDOW_MANAGER: &str = "xfwm4";
/// Root properties xfwm4 publishes once it manages the screen: the check window comes first,
/// the work area after the workspaces are set up.
const WM_READY_PROPERTIES: [&str; 2] = ["_NET_SUPPORTING_WM_CHECK", "_NET_WORKAREA"];
/// Session services the window manager must not start: accessibility bus, GVfs, dconf.
const WM_QUIET_ENVIRONMENT: [(&str, &str); 4] = [
    ("NO_AT_BRIDGE", "1"),
    ("GIO_USE_VFS", "local"),
    ("GVFS_DISABLE_FUSE", "1"),
    ("GSETTINGS_BACKEND", "memory"),
];
static LIVE_WMS: AtomicUsize = AtomicUsize::new(0);

/// xfwm4 (compositor off, no session client) in its own process group and D-Bus session, so
/// xfconfd starts on that bus with files under V/home/fake-wm/<name>; Drop stops the group.
pub struct FakeWm {
    child: Child,
    group: u32,
    directory: std::path::PathBuf,
}

impl FakeWm {
    /// Starts xfwm4 on the fake display; the name (the calling test) selects a fresh home.
    pub fn start(fake: &FakeX, name: &str) -> Self {
        assert_eq!(
            LIVE_WMS.fetch_add(1, Ordering::SeqCst),
            0,
            "a test runs at most one window manager"
        );
        let home = std::env::var_os("HOME").expect("the runner sets HOME under V");
        let leaf: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let directory = std::path::PathBuf::from(home).join(WM_TREE).join(leaf);
        let _ = std::fs::remove_dir_all(&directory);
        let tree = ["config", "cache", "data", "run"].map(|part| directory.join(part));
        for path in &tree {
            std::fs::create_dir_all(path).expect("fake window manager directories");
        }
        {
            use std::os::unix::fs::PermissionsExt;
            let private = std::fs::Permissions::from_mode(0o700);
            std::fs::set_permissions(&tree[3], private).expect("private runtime directory");
        }
        let log = std::fs::File::create(directory.join("log")).expect("window manager log");
        let mut command = Command::new("timeout");
        command
            .args(["-k", "2", WM_LIFETIME, "dbus-run-session", "--"])
            .arg(WINDOW_MANAGER)
            .args(["--display", &fake.name()])
            .args(["--compositor=off", "--sm-client-disable"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("DISPLAY", fake.name())
            .env("HOME", &directory)
            .env("XDG_CONFIG_HOME", &tree[0])
            .env("XDG_CACHE_HOME", &tree[1])
            .env("XDG_DATA_HOME", &tree[2])
            .env("XDG_RUNTIME_DIR", &tree[3])
            .envs(WM_QUIET_ENVIRONMENT)
            .stdin(Stdio::null())
            .stdout(log.try_clone().expect("log handle"))
            .stderr(log);
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                LIVE_WMS.fetch_sub(1, Ordering::SeqCst);
                panic!("{WINDOW_MANAGER} starts: {error}");
            }
        };
        let group = child.id();
        let wm = Self {
            child,
            group,
            directory,
        };
        let deadline = Instant::now() + WM_START_TIMEOUT;
        while !WM_READY_PROPERTIES.iter().all(|name| {
            let output = fake.tool("xprop", &["-root", name]);
            output.status.success() && !String::from_utf8_lossy(&output.stdout).contains("no such")
        }) {
            assert!(
                Instant::now() < deadline,
                "{WINDOW_MANAGER} manages the screen within {WM_START_TIMEOUT:?}: {}",
                wm.log()
            );
            std::thread::sleep(WM_POLL);
        }
        wm
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.directory.join("log")).unwrap_or_default()
    }

    fn signal_group(&self, signal: &str) -> bool {
        Command::new("kill")
            .args([signal, "--", &format!("-{}", self.group)])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}

impl Drop for FakeWm {
    // The whole process group (timeout, dbus-run-session, its bus, xfwm4, xfconfd and image
    // loaders) gets SIGTERM, then SIGKILL after a short bound; the direct child is reaped here.
    fn drop(&mut self) {
        self.signal_group("-TERM");
        let deadline = Instant::now() + WM_STOP_TIMEOUT;
        while self.signal_group("-0") && Instant::now() < deadline {
            let _ = self.child.try_wait();
            std::thread::sleep(POLL_STEP);
        }
        self.signal_group("-KILL");
        let _ = self.child.kill();
        let _ = self.child.wait();
        LIVE_WMS.fetch_sub(1, Ordering::SeqCst);
    }
}
