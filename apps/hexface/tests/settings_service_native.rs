//! Module: hexface.tests.settings_service_native
//! Purpose: Observe native settings and automatic display policy on isolated Xorg and D-Bus.
//! Created: 2026-12-07
//! Architecture: Real private xfconfd plus owned UPower/login fixtures supply independent changes;
//! no host display, settings daemon, system bus, lid or power operation is accessed.
extern crate hexface as hex_toolkit;
#[path = "../../../tests/verify_gdk/fakes.rs"]
mod fakes;
use hexface::desktop_bus::{BusMessageKind, BusValue as V, DesktopBusConnection};
use hexface::display_modes::{Randr, plan};
use hexface::display_policy::LidObserver;
use hexface::display_profiles::{DisplayProfile, DisplayProfiles, NewDisplay};
use hexface::x11::*;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
const PROGRAM: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
const WAIT: Duration = Duration::from_secs(15);
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
struct Fixture {
    directory: PathBuf,
    address: String,
    bus: Process,
    server: fakes::FakeXorg,
}
impl Fixture {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!(
            "hexface-settings-service-{}-{}",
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
        let defaults = directory.join("system/xfce4/xfconf/xfce-perchannel-xml");
        std::fs::create_dir_all(&defaults).unwrap();
        std::fs::write(defaults.join("xsettings.xml"),r#"<?xml version="1.0"?><channel name="xsettings" version="1.0"><property name="Net" type="empty"><property name="ThemeName" type="string" value="HexfaceFixture"/></property><property name="Xft" type="empty"><property name="DPI" type="int" value="120"/></property></channel>"#).unwrap();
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
        assert!(!address.trim().is_empty());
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
        Self {
            directory,
            address: address.trim().into(),
            bus,
            server,
        }
    }
    fn bus(&self) -> DesktopBusConnection {
        DesktopBusConnection::connect_address(&self.address).unwrap()
    }
    fn config(&self) -> PathBuf {
        self.directory.join("scale.json")
    }
    fn snapshot(&self) -> hexface::display_modes::Snapshot {
        Randr::connect(&self.server.name())
            .unwrap()
            .snapshot()
            .unwrap()
    }
    fn command(&self) -> Command {
        let mut c = Command::new(PROGRAM);
        environment(&mut c, &self.directory);
        c.env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            .env("DBUS_SYSTEM_BUS_ADDRESS", &self.address)
            .env("DISPLAY", self.server.name())
            .env_remove("WAYLAND_DISPLAY")
            .env("XDG_SESSION_TYPE", "x11");
        c
    }
    fn start(&self) -> Process {
        self.start_session("x11")
    }
    fn start_session(&self, session: &str) -> Process {
        let log = std::fs::File::create(self.directory.join("native.log")).unwrap();
        Process(
            self.command()
                .env("XDG_SESSION_TYPE", session)
                .args([
                    "--settings-daemon",
                    "--duration",
                    "60",
                    "--display",
                    &self.server.name(),
                    "--config",
                ])
                .arg(self.config())
                .arg("--status-file")
                .arg(self.directory.join("status.json"))
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
                .unwrap(),
        )
    }
    fn until(&self, message: &str, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + WAIT;
        while !f() {
            assert!(
                Instant::now() < end,
                "{message}: {}\nGUI: {}\nState: {:?}\nShortcuts: {:?}",
                std::fs::read_to_string(self.directory.join("native.log")).unwrap_or_default(),
                std::fs::read_to_string(self.directory.join("gui.log")).unwrap_or_default(),
                gui_state(self),
                std::fs::read(self.directory.join("status.json")).ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                    .map(|v| v["application_shortcuts"].clone())
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = &self.bus;
        if std::thread::panicking() {
            eprintln!(
                "native log: {}\nGUI: {}",
                std::fs::read_to_string(self.directory.join("native.log")).unwrap_or_default(),
                std::fs::read_to_string(self.directory.join("gui.log")).unwrap_or_default()
            );
        }
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}
fn environment(c: &mut Command, dir: &std::path::Path) {
    for (key, sub) in [
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_RUNTIME_DIR", "runtime"),
        ("XDG_CONFIG_DIRS", "system"),
    ] {
        c.env(key, dir.join(sub));
    }
    c.env("LP_NUM_THREADS", "2")
        .env("VK_DRIVER_FILES", "/usr/share/vulkan/icd.d/lvp_icd.json")
        .env("VK_ICD_FILENAMES", "/usr/share/vulkan/icd.d/lvp_icd.json")
        .env("LIBGL_ALWAYS_SOFTWARE", "1")
        .env("GALLIUM_DRIVER", "llvmpipe");
}

struct Power {
    closed: Arc<AtomicBool>,
    resume: Arc<AtomicBool>,
    bad: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Power {
    fn new(f: &Fixture) -> Self {
        let mut bus = f.bus();
        assert_eq!(bus.request_name("org.freedesktop.UPower", 4).unwrap(), 1);
        assert_eq!(bus.request_name("org.freedesktop.login1", 4).unwrap(), 1);
        let closed = Arc::new(AtomicBool::new(false));
        let resume = Arc::new(AtomicBool::new(false));
        let bad = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (c, r, b, s) = (closed.clone(), resume.clone(), bad.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                if r.swap(false, Ordering::Relaxed) {
                    bus.signal(
                        "/org/freedesktop/login1",
                        "org.freedesktop.login1.Manager",
                        "PrepareForSleep",
                        vec![V::Bool(false)],
                    )
                    .unwrap();
                }
                if let Some(m) = bus.receive(Duration::from_millis(20)).unwrap() {
                    if m.kind == BusMessageKind::MethodCall {
                        let value = if b.load(Ordering::Relaxed) {
                            V::String("invalid".into())
                        } else {
                            V::Bool(
                                m.body.get(1) == Some(&V::String("LidIsPresent".into()))
                                    || c.load(Ordering::Relaxed),
                            )
                        };
                        bus.reply(&m, vec![V::Variant(Box::new(value))]).unwrap();
                    }
                }
            }
        });
        Self {
            closed,
            resume,
            bad,
            stop,
            thread: Some(thread),
        }
    }
}
impl Drop for Power {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}

#[test]
fn native_lid_observer_rechecks_typed_state_and_accepts_only_real_login_resume_owner() {
    let f = Fixture::new();
    let power = Power::new(&f);
    let mut observer = LidObserver::with_connection(f.bus()).unwrap();
    assert_eq!(observer.observe().unwrap(), Some(false));
    power.closed.store(true, Ordering::Relaxed);
    assert_eq!(observer.observe().unwrap(), Some(true));
    let mut stranger = f.bus();
    stranger
        .signal(
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
            vec![V::Bool(false)],
        )
        .unwrap();
    assert_eq!(observer.observe().unwrap(), Some(true));
    assert_eq!(observer.resume, 0);
    power.resume.store(true, Ordering::Relaxed);
    f.until("real resume observed", || {
        observer.observe().unwrap();
        observer.resume == 1
    });
    power.bad.store(true, Ordering::Relaxed);
    assert!(observer.observe().is_err());
}

#[test]
fn native_service_applies_saved_profile_tracks_xfconf_updates_and_refuses_a_competing_owner() {
    let f = Fixture::new();
    let _power = Power::new(&f);
    let mut snapshot = f.snapshot();
    for crtc in &mut snapshot.crtcs {
        if crtc.mode != 0 {
            crtc.x = 0;
        }
    }
    snapshot.width = 640;
    let profile = DisplayProfile::capture("Dock mirror", &snapshot).unwrap();
    DisplayProfiles::edit(&f.config(), |c| {
        c.profiles.push(profile.clone());
        c.automatic = true;
        Ok(())
    })
    .unwrap();
    let mut process = f.start();
    f.until("saved profile applied", || f.snapshot().width == 640);
    let mut x =
        X11Connection::connect(X11Display::parse(&f.server.name()).unwrap(), None, WAIT).unwrap();
    f.until("native typed settings published", || {
        let s = x.desktop_settings(0);
        s.stable_owner
            && s.error.is_none()
            && s.entries.iter().any(|e| {
                e.name == "Net/ThemeName"
                    && e.value
                        == hexface::x11::xsettings::X11SettingValue::String(
                            b"HexfaceFixture".as_slice().into(),
                        )
            })
    });
    let mut query = Command::new("xfconf-query");
    environment(&mut query, &f.directory);
    let output = query
        .env("DBUS_SESSION_BUS_ADDRESS", &f.address)
        .args([
            "-c",
            "xsettings",
            "-p",
            "/Net/ThemeName",
            "-s",
            "UpdatedFixture",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    f.until("live native appearance update", || {
        x.desktop_settings(0).entries.iter().any(|e| {
            e.name == "Net/ThemeName"
                && e.value
                    == hexface::x11::xsettings::X11SettingValue::String(
                        b"UpdatedFixture".as_slice().into(),
                    )
        })
    });
    let competing = f
        .command()
        .args([
            "--settings-daemon",
            "--display",
            &f.server.name(),
            "--config",
        ])
        .arg(f.config())
        .output()
        .unwrap();
    assert!(!competing.status.success());
    assert!(String::from_utf8_lossy(&competing.stderr).contains("handoff"));
    // Simulate a later dock transition by changing policy and disabling an output independently.
    DisplayProfiles::edit(&f.config(), |c| {
        c.automatic = false;
        c.new_display = NewDisplay::Mirror;
        Ok(())
    })
    .unwrap();
    f.server.tool_ok("xrandr", &["--output", "DUMMY1", "--off"]);
    f.until(
        "configured mirror reconciles saved preference change",
        || {
            let s = f.snapshot();
            s.outputs
                .iter()
                .filter(|o| o.connected)
                .all(|o| o.crtc != 0)
        },
    );
    assert!(process.0.try_wait().unwrap().is_none());
    process.0.kill().unwrap();
    process.0.wait().unwrap();
    f.until("publisher released on service death", || {
        x.desktop_settings(0).manager.is_none()
    });
    assert!(!hexface::display_transaction::journal_path(&f.config()).exists());
}

#[test]
fn native_service_refuses_retained_settings_before_touching_display_or_selections() {
    let f = Fixture::new();
    let mut retained = f.bus();
    assert_eq!(
        retained.request_name("org.xfce.SettingsDaemon", 4).unwrap(),
        1
    );
    let before = f.snapshot();
    let result = f
        .command()
        .args([
            "--settings-daemon",
            "--display",
            &f.server.name(),
            "--config",
        ])
        .arg(f.config())
        .output()
        .unwrap();
    assert!(!result.status.success());
    let after = f.snapshot();
    assert!(after.matches(&plan(&before, &before.choices()).unwrap()));
    let mut x =
        X11Connection::connect(X11Display::parse(&f.server.name()).unwrap(), None, WAIT).unwrap();
    assert!(x.desktop_settings(0).manager.is_none());
}

#[test]
fn native_service_propagates_decoration_and_external_font_changes_without_feedback() {
    let f = Fixture::new();
    let _power = Power::new(&f);
    let _process = f.start();
    let run = |tool: &str, args: &[&str]| {
        let mut command = Command::new(tool);
        environment(&mut command, &f.directory);
        let output = command
            .env("DBUS_SESSION_BUS_ADDRESS", &f.address)
            .env("DISPLAY", f.server.name())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{tool}: {:?}", output);
        String::from_utf8(output.stdout).unwrap()
    };
    f.until("native GTK publisher ready", || {
        f.directory.join("status.json").exists()
    });
    run(
        "xfconf-query",
        &[
            "-c",
            "xfwm4",
            "-p",
            "/general/button_layout",
            "-n",
            "-t",
            "string",
            "-s",
            "CMH|O",
        ],
    );
    let mut x =
        X11Connection::connect(X11Display::parse(&f.server.name()).unwrap(), None, WAIT).unwrap();
    f.until("external decoration consumer updated", || {
        x.desktop_settings(0).entries.iter().any(|e| {
            e.name == "Gtk/DecorationLayout"
                && e.value
                    == hexface::x11::xsettings::X11SettingValue::String(
                        b"close,maximize,minimize:menu,icon".as_slice().into(),
                    )
        })
    });
    f.until("GSettings decoration updated", || {
        run(
            "gsettings",
            &["get", "org.gnome.desktop.wm.preferences", "button-layout"],
        )
        .contains("close,maximize,minimize:menu,icon")
    });
    run(
        "gsettings",
        &[
            "set",
            "org.gnome.desktop.interface",
            "font-name",
            "'Sans Bold 13'",
        ],
    );
    f.until("external font edit reached XSETTINGS", || {
        x.desktop_settings(0).entries.iter().any(|e| {
            e.name == "Gtk/FontName"
                && e.value
                    == hexface::x11::xsettings::X11SettingValue::String(
                        b"Sans Bold 13".as_slice().into(),
                    )
        })
    });
    let gtk = run("gtk-query-settings", &["gtk-font-name"]);
    assert!(gtk.contains("Sans Bold 13"), "{gtk}");
    let before = x.desktop_settings(0).serial;
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(x.desktop_settings(0).serial, before);
}

#[test]
fn native_keyboard_service_persists_user_numlock_and_restores_only_when_enabled() {
    use hexface::keyboard_policy::KeyboardControl;
    let f = Fixture::new();
    let _power = Power::new(&f);
    let query = |args: &[&str]| {
        let mut c = Command::new("xfconf-query");
        environment(&mut c, &f.directory);
        let o = c
            .env("DBUS_SESSION_BUS_ADDRESS", &f.address)
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{:?}", o);
        String::from_utf8(o.stdout).unwrap()
    };
    query(&[
        "-c",
        "keyboards",
        "-p",
        "/Default/KeyRepeat/Rate",
        "-n",
        "-t",
        "int",
        "-s",
        "25",
    ]);
    query(&[
        "-c",
        "keyboards",
        "-p",
        "/Default/KeyRepeat/Delay",
        "-n",
        "-t",
        "int",
        "-s",
        "321",
    ]);
    let mut control = KeyboardControl::connect(&f.server.name()).unwrap();
    let mut process = f.start();
    f.until("native repeat applied", || {
        control
            .snapshot()
            .is_ok_and(|s| s.delay == 321 && s.interval == 40)
    });
    let old = control.snapshot().unwrap().numlock.unwrap();
    f.server.tool_ok("xdotool", &["key", "Num_Lock"]);
    f.until("user NumLock persisted", || {
        query(&["-c", "keyboards", "-p", "/Default/Numlock"]).trim()
            == if old { "false" } else { "true" }
    });
    process.0.kill().unwrap();
    process.0.wait().unwrap();
    f.server.tool_ok("xdotool", &["key", "Num_Lock"]);
    assert_eq!(control.snapshot().unwrap().numlock, Some(old));
    let mut process = f.start();
    f.until("saved NumLock restored at next startup", || {
        control.snapshot().is_ok_and(|s| s.numlock == Some(!old))
    });
    query(&[
        "-c",
        "keyboards",
        "-p",
        "/Default/RestoreNumlock",
        "-n",
        "-t",
        "bool",
        "-s",
        "false",
    ]);
    process.0.kill().unwrap();
    process.0.wait().unwrap();
    f.server.tool_ok("xdotool", &["key", "Num_Lock"]);
    let current = control.snapshot().unwrap().numlock;
    let _process = f.start();
    f.until("restoration-disabled service started", || {
        f.directory.join("status.json").exists()
    });
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(control.snapshot().unwrap().numlock, current);
}

#[test]
fn native_appearance_mapping_preflights_types_and_resets_only_owned_preferences() {
    use hexface::appearance_policy::AppearanceExtras;
    use hexface::xfconf::{XfconfChannel, XfconfValue as Value};
    let f = Fixture::new();
    let mut channel = XfconfChannel::connect(f.bus(), "xsettings").unwrap();
    channel.refresh().unwrap();
    channel
        .set("/Fixture/Unrelated", Value::String("preserve".into()))
        .unwrap();
    channel
        .set("/Xft/Antialias", Value::String("wrong type".into()))
        .unwrap();
    let extra = AppearanceExtras {
        theme: Some("TestTheme".into()),
        antialias: Some(1),
        ..Default::default()
    };
    assert!(extra.publish(&Default::default(), &mut channel).is_err());
    channel.refresh().unwrap();
    assert_eq!(
        channel.cached("/Net/ThemeName"),
        Some(&Value::String("HexfaceFixture".into()))
    );
    channel.reset("/Xft/Antialias", false).unwrap();
    channel.refresh().unwrap();
    let backend_default = channel.cached("/Xft/Antialias").cloned();
    extra.publish(&Default::default(), &mut channel).unwrap();
    channel.refresh().unwrap();
    assert_eq!(
        channel.cached("/Net/ThemeName"),
        Some(&Value::String("TestTheme".into()))
    );
    AppearanceExtras::default()
        .publish(&extra, &mut channel)
        .unwrap();
    channel.refresh().unwrap();
    assert_eq!(
        channel.cached("/Net/ThemeName"),
        Some(&Value::String("HexfaceFixture".into()))
    );
    assert_eq!(
        channel.cached("/Fixture/Unrelated"),
        Some(&Value::String("preserve".into()))
    );
    assert_eq!(channel.cached("/Xft/Antialias"), backend_default.as_ref());
}

#[test]
fn native_input_service_applies_layout_commands_pointer_profiles_and_reloads_configuration() {
    use hexface::device_policy::DeviceInventory;
    use hexface::keyboard_layout::LayoutConfig;
    use hexface::pointer_policy::PointerControl;
    use hexface::xfconf::{XfconfChannel, XfconfValue as Value};
    let f = Fixture::new();
    let _power = Power::new(&f);
    let display = f.server.name();
    let mut inventory = DeviceInventory::connect(&display).unwrap();
    let device = inventory
        .refresh()
        .unwrap()
        .devices
        .into_iter()
        .find(|d| d.name == "Fake mouse")
        .unwrap();
    let id = device.id.to_string();
    f.server.tool_ok(
        "xinput",
        &[
            "set-prop",
            "--type=int",
            "--format=8",
            &id,
            "libinput Left Handed Enabled",
            "0",
        ],
    );
    let mut layout = XfconfChannel::connect(f.bus(), "keyboard-layout").unwrap();
    for (key, value) in [
        ("XkbDisable", Value::Bool(false)),
        ("XkbLayout", Value::String("us,br".into())),
        ("XkbVariant", Value::String(",".into())),
        (
            "XkbOptions/Group",
            Value::String("grp:alt_shift_toggle".into()),
        ),
    ] {
        layout.set(&format!("/Default/{key}"), value).unwrap();
    }
    let mut pointers = XfconfChannel::connect(f.bus(), "pointers").unwrap();
    pointers
        .set("/Fake_mouse/RightHanded", Value::Bool(false))
        .unwrap();
    let file = f.directory.join("command literal $HOME; file");
    let mut shortcuts = XfconfChannel::connect(f.bus(), "xfce4-keyboard-shortcuts").unwrap();
    shortcuts
        .set("/commands/custom/override", Value::Bool(true))
        .unwrap();
    shortcuts
        .set(
            "/commands/custom/<Primary><Shift>F9",
            Value::String(format!("/usr/bin/touch '{}'", file.display())),
        )
        .unwrap();
    shortcuts
        .set("/xfwm4/custom/override", Value::Bool(true))
        .unwrap();
    shortcuts
        .set(
            "/xfwm4/custom/<Super>Left",
            Value::String("tile_left_key".into()),
        )
        .unwrap();
    let wm_log = std::fs::File::create(f.directory.join("wm-input.log")).unwrap();
    let _wm = Process(
        f.command()
            .args(["--window-manager", "--duration", "60", "--config"])
            .arg(f.config())
            .stdout(Stdio::null())
            .stderr(wm_log)
            .spawn()
            .unwrap(),
    );
    f.until("WM snap support advertised", || {
        f.server
            .tool_ok("xprop", &["-root", "_NET_SUPPORTED"])
            .contains("_HEXTK_WM_SNAP")
    });
    shortcuts
        .set(
            "/commands/custom/<Super>Left",
            Value::String("/bin/true".into()),
        )
        .unwrap();
    let _native = f.start();
    let mut read = PointerControl::connect(&display).unwrap();
    f.until("pointer applied", || {
        read.property(device.id, "libinput Left Handed Enabled")
            .unwrap()
            .is_some_and(|p| p.data == [1])
    });
    f.until("layout applied", || {
        LayoutConfig::query(&display).is_ok_and(|c| c.layouts == "us,br")
    });
    f.until("shortcut dispatcher launched literal argv", || {
        f.server.tool_ok("xdotool", &["key", "ctrl+shift+F9"]);
        file.exists()
    });
    f.until("application binding preserved WM ownership", || {
        std::fs::read(f.directory.join("status.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .is_some_and(|j| {
                j["application_shortcuts"]
                    .to_string()
                    .contains("already owned")
            })
    });
    pointers
        .set("/Fake_mouse/RightHanded", Value::Bool(true))
        .unwrap();
    f.until("pointer profile changed", || {
        read.property(device.id, "libinput Left Handed Enabled")
            .unwrap()
            .unwrap()
            .data
            == [0]
    });
    pointers.reset("/Fake_mouse/RightHanded", false).unwrap();
    layout
        .set(
            "/Default/XkbVariant",
            Value::String(",not_a_variant".into()),
        )
        .unwrap();
    f.until("invalid layout diagnosed", || {
        std::fs::read(f.directory.join("status.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .is_some_and(|j| j["input_diagnostics"].to_string().contains("variant"))
    });
    assert_eq!(LayoutConfig::query(&display).unwrap().layouts, "us,br");
    layout
        .set("/Default/XkbDisable", Value::Bool(true))
        .unwrap();
    shortcuts
        .set(
            "/commands/custom/<Primary><Shift>F9",
            Value::String(String::new()),
        )
        .unwrap();
    std::thread::sleep(Duration::from_secs(2));
    std::fs::remove_file(&file).unwrap();
    f.server.tool_ok("xdotool", &["key", "ctrl+shift+F9"]);
    std::thread::sleep(Duration::from_millis(200));
    assert!(!file.exists());
}

#[test]
fn native_typing_worker_restores_temporary_state_after_settings_process_is_killed() {
    use hexface::device_policy::DeviceInventory;
    use hexface::pointer_policy::PointerControl;
    use hexface::xfconf::{XfconfChannel, XfconfValue as Value};
    let f = Fixture::new();
    let _power = Power::new(&f);
    let display = f.server.name();
    let device = DeviceInventory::connect(&display)
        .unwrap()
        .refresh()
        .unwrap()
        .devices
        .into_iter()
        .find(|d| d.name == "Fake mouse")
        .unwrap();
    let id = device.id.to_string();
    f.server.tool_ok(
        "xinput",
        &[
            "set-prop",
            "--type=int",
            "--format=8",
            &id,
            "Synaptics Off",
            "0",
        ],
    );
    let mut channel = XfconfChannel::connect(f.bus(), "pointers").unwrap();
    channel
        .set("/DisableTouchpadWhileTyping", Value::Bool(true))
        .unwrap();
    channel
        .set("/DisableTouchpadDuration", Value::Double(5.0))
        .unwrap();
    let mut native = f.start();
    let mut read = PointerControl::connect(&display).unwrap();
    f.until("typing guard suppressed the private touchpad", || {
        f.server.with_device(fakes::FakeXorgDevice::Keyboard, |k| {
            k.key(38, true);
            k.key(38, false);
        });
        read.property(device.id, "Synaptics Off")
            .unwrap()
            .unwrap()
            .data
            == [1]
    });
    native.0.kill().unwrap();
    native.0.wait().unwrap();
    f.until("owner death restored touchpad and cleared marker", || {
        read.property(device.id, "Synaptics Off")
            .unwrap()
            .unwrap()
            .data
            == [0]
            && read
                .property(device.id, "_HEXFACE_TYPING_RESTORE")
                .unwrap()
                .is_none()
    });
}

#[test]
fn native_accessibility_service_observes_timeout_without_reenabling_unchanged_preferences() {
    use hexface::keyboard_accessibility::{AccessibilityControl, BOUNCE, STICKY};
    use hexface::xfconf::{XfconfChannel, XfconfValue as Value};
    let f = Fixture::new();
    let _power = Power::new(&f);
    let mut channel = XfconfChannel::connect(f.bus(), "accessibility").unwrap();
    channel.set("/StickyKeys", Value::Bool(true)).unwrap();
    channel.set("/AccessXTimeout", Value::I32(1)).unwrap();
    let _native = f.start();
    let mut read = AccessibilityControl::connect(&f.server.name()).unwrap();
    f.until("native sticky keys applied", || {
        read.snapshot().is_ok_and(|s| s.enabled & STICKY != 0)
    });
    f.server.with_device(fakes::FakeXorgDevice::Keyboard, |k| {
        k.key(38, true);
        k.key(38, false);
    });
    f.until("idle timeout observed", || {
        read.snapshot().is_ok_and(|s| s.enabled & STICKY == 0)
    });
    std::thread::sleep(Duration::from_millis(650));
    assert_eq!(read.snapshot().unwrap().enabled & STICKY, 0);
    assert_eq!(channel.get("/StickyKeys").unwrap(), Some(Value::Bool(true)));
    channel.set("/BounceKeys", Value::Bool(true)).unwrap();
    f.until("new configuration applies requested modes", || {
        read.snapshot()
            .is_ok_and(|s| s.enabled & (STICKY | BOUNCE) == STICKY | BOUNCE)
    });
}

#[test]
fn accessibility_save_preflights_locked_and_stale_values_without_publishing_a_prefix() {
    use hexface::keyboard_accessibility::{owned, save};
    use hexface::xfconf::{XfconfChannel, XfconfValue as Value};
    let f = Fixture::new();
    let mut channel = XfconfChannel::connect(f.bus(), "accessibility").unwrap();
    channel.set("/StickyKeys", Value::Bool(false)).unwrap();
    let original = owned(channel.cached_properties());
    let mut next = original.clone();
    next.insert("/StickyKeys".into(), Value::Bool(true));
    channel.set("/SlowKeys", Value::Bool(true)).unwrap();
    assert!(save(&mut channel, &original, &next).is_err());
    assert_eq!(
        channel.get("/StickyKeys").unwrap(),
        Some(Value::Bool(false))
    );
    let f2_path = f
        .directory
        .join("system/xfce4/xfconf/xfce-perchannel-xml/accessibility-locked.xml");
    std::fs::write(f2_path,"<?xml version=\"1.0\"?><channel name=\"accessibility-locked\" version=\"1.0\" unlocked=\"root\"><property name=\"StickyKeys\" type=\"bool\" value=\"false\"/></channel>").unwrap();
    let mut locked = XfconfChannel::connect(f.bus(), "accessibility-locked").unwrap();
    let before = owned(locked.cached_properties());
    let mut next = before.clone();
    next.insert("/StickyKeys".into(), Value::Bool(true));
    assert!(save(&mut locked, &before, &next).is_err());
    assert_eq!(locked.get("/StickyKeys").unwrap(), Some(Value::Bool(false)));
}

fn gui_state(f: &Fixture) -> Option<serde_json::Value> {
    serde_json::from_slice(&std::fs::read(f.directory.join("gui-status.json")).ok()?).ok()
}
fn gui_widget(f: &Fixture, name: &str) -> Option<serde_json::Value> {
    gui_state(f)?["dialogs"]
        .as_array()?
        .iter()
        .flat_map(|d| d["widgets"].as_array().into_iter().flatten())
        .find(|w| w["name"] == name)
        .cloned()
}
fn gui_start(f: &Fixture, role: &str) -> Process {
    let log = std::fs::File::create(f.directory.join("gui.log")).unwrap();
    let mut command = f.command();
    if role == "--default-applications" {
        command.env("XDG_DATA_DIRS", f.directory.join("system"));
    }
    Process(
        command
            .args([role, "--duration", "60", "--config"])
            .arg(f.config())
            .arg("--status-file")
            .arg(f.directory.join("gui-status.json"))
            .env("LANG", "C.UTF-8")
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    )
}
fn gui_key(f: &Fixture, keys: &[&str]) {
    f.server.tool_ok("xdotool", keys);
}
fn gui_focus(f: &Fixture) {
    f.until("native GUI mapped", || {
        gui_state(f).is_some_and(|v| v["dialogs"].as_array().is_some_and(|d| !d.is_empty()))
    });
    let id = gui_state(f).unwrap()["dialogs"][0]["id"]
        .as_u64()
        .unwrap()
        .to_string();
    gui_key(f, &["windowfocus", "--sync", &id]);
}
fn gui_tab_to(f: &Fixture, name: &str) {
    for _ in 0..80 {
        if gui_state(f).is_some_and(|s| {
            s["dialogs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["focus"] == name || d["focus_owner"] == name)
        }) {
            return;
        }
        let before = gui_state(f).unwrap()["dialogs"][0]["focus"].clone();
        gui_key(f, &["key", "Tab"]);
        let end = Instant::now() + Duration::from_millis(400);
        while Instant::now() < end {
            if gui_state(f).is_some_and(|v| v["dialogs"][0]["focus"] != before) {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    panic!(
        "Control {name} was not reachable with Tab: {:?}\n{}",
        gui_state(f),
        std::fs::read_to_string(f.directory.join("gui.log")).unwrap_or_default()
    );
}
fn gui_small_double_density(f: &Fixture) {
    f.server.tool_ok(
        "xrandr",
        &[
            "--output", "DUMMY1", "--off", "--output", "DUMMY0", "--mode", "640x480", "--pos",
            "0x0", "--fb", "640x480",
        ],
    );
    let mut x =
        X11Connection::connect(X11Display::parse(&f.server.name()).unwrap(), None, WAIT).unwrap();
    let outputs = x.discover_outputs(&Default::default()).unwrap().outputs;
    for output in outputs {
        x.set_output_scale(output.id, hexface::ScaleFactor::new(2, 1).unwrap())
            .unwrap();
    }
    x.synchronize().unwrap();
}

#[test]
fn native_accessibility_editor_applies_checked_controls_by_keyboard_at_double_density() {
    use hexface::xfconf::{XfconfChannel, XfconfValue as Value};
    let f = Fixture::new();
    gui_small_double_density(&f);
    let mut process = gui_start(&f, "--accessibility-settings");
    gui_focus(&f);
    f.until("accessibility editor available", || {
        gui_widget(&f, "accessibility-apply").is_some_and(|w| w["sensitive"] == true)
    });
    gui_tab_to(&f, "accessibility-StickyKeys");
    gui_key(&f, &["key", "space"]);
    gui_tab_to(&f, "accessibility-apply");
    gui_key(&f, &["key", "space"]);
    let mut channel = XfconfChannel::connect(f.bus(), "accessibility").unwrap();
    f.until("keyboard accessibility preference persisted", || {
        channel.get("/StickyKeys").unwrap() == Some(Value::Bool(true))
    });
    gui_key(&f, &["key", "Escape"]);
    f.until("accessibility editor closed", || {
        process.0.try_wait().unwrap().is_some()
    });
}

#[test]
fn native_default_application_editor_changes_and_resets_associations_by_keyboard() {
    use hexface::uri_launcher::{DesktopAppRegistry, DesktopDirectories};
    let f = Fixture::new();
    gui_small_double_density(&f);
    std::fs::create_dir_all(f.directory.join("data/applications")).unwrap();
    std::fs::write(f.directory.join("data/applications/native-choice.desktop"),"[Desktop Entry]\nType=Application\nName=Native choice café\nExec=/usr/bin/true %u\nMimeType=text/plain;\n").unwrap();
    let mut process = gui_start(&f, "--default-applications");
    gui_focus(&f);
    f.until("MIME editor available", || {
        gui_widget(&f, "default-applications-apply").is_some_and(|w| w["sensitive"] == true)
    });
    gui_tab_to(&f, "default-applications-choice");
    gui_key(&f, &["key", "Down"]);
    f.until("application selected by arrow", || {
        gui_widget(&f, "default-applications-choice")
            .is_some_and(|w| w["text"] == "Native choice café")
    });
    gui_tab_to(&f, "default-applications-apply");
    gui_key(&f, &["key", "space"]);
    let dirs = DesktopDirectories {
        config: vec![f.directory.join("config"), f.directory.join("system")],
        data: vec![f.directory.join("data")],
        desktops: vec!["hexface".into()],
    };
    f.until("native association saved", || {
        DesktopAppRegistry::new(&dirs)
            .default_for_type("text/plain")
            .as_deref()
            == Some("native-choice.desktop")
            && std::fs::read_to_string(f.directory.join("config/mimeapps.list"))
                .unwrap_or_default()
                .contains("text/plain=native-choice.desktop;")
    });
    gui_tab_to(&f, "default-applications-reset");
    gui_key(&f, &["key", "space"]);
    f.until("native association reset", || {
        !std::fs::read_to_string(f.directory.join("config/mimeapps.list"))
            .unwrap_or_default()
            .contains("text/plain=")
    });
    gui_key(&f, &["key", "Escape"]);
    f.until("default editor closed", || {
        process.0.try_wait().unwrap().is_some()
    });
}

#[test]
fn every_native_settings_dialog_fits_small_double_density_and_exposes_keyboard_close() {
    let f = Fixture::new();
    gui_small_double_density(&f);
    for role in [
        "--settings-manager",
        "--accessibility-settings",
        "--default-applications",
        "--appearance",
        "--appearance-themes",
        "--display-settings",
        "--settings",
        "--configuration-editor",
        "--input-devices",
        "--workspace-preferences",
        "--panel-preferences",
        "--desktop-preferences",
        "--panel-profile",
    ] {
        let _ = std::fs::remove_file(f.directory.join("gui-status.json"));
        let mut process = gui_start(&f, role);
        gui_focus(&f);
        f.until("accessible control labels loaded", || {
            gui_widget(&f, "settings-dialog-close").is_some_and(|w| {
                w["access"]["accessible_name"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
            })
        });
        let s = gui_state(&f).unwrap();
        let dialog = &s["dialogs"][0];
        assert_eq!(dialog["scale"]["numerator"], 2, "{role}: {s}");
        let mut x =
            X11Connection::connect(X11Display::parse(&f.server.name()).unwrap(), None, WAIT)
                .unwrap();
        let peer = x
            .peer_window(dialog["id"].as_u64().unwrap() as u32)
            .unwrap();
        let geometry = x.query_window_geometry(peer).unwrap().geometry;
        assert!(
            geometry.width <= 640 && geometry.height <= 480,
            "{role}: {geometry:?}"
        );
        gui_tab_to(&f, "settings-dialog-close");
        let close = gui_widget(&f, "settings-dialog-close").unwrap();
        let y = close["bounds"][1].as_i64().unwrap();
        let height = close["bounds"][3].as_i64().unwrap();
        assert!(
            y >= -4 && y + height <= i64::from(geometry.height) / 2 + 4,
            "Focused control is outside {role}: {close}"
        );
        gui_key(&f, &["key", "shift+Tab"]);
        gui_key(&f, &["key", "Escape"]);
        f.until("native dialog closes by Escape", || {
            process.0.try_wait().unwrap().is_some()
        });
    }
}

#[test]
fn workspace_editor_inserts_deletes_and_preserves_unsaved_names_before_topology_actions() {
    use hexface::workspaces::WorkspaceClient;
    let f = Fixture::new();
    let log = std::fs::File::create(f.directory.join("workspace-wm.log")).unwrap();
    let _wm = Process(
        f.command()
            .args(["--window-manager", "--duration", "120", "--config"])
            .arg(f.config())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let display = f.server.name();
    f.until("workspace service available", || {
        WorkspaceClient::connect(f.bus(), &display)
            .and_then(|mut c| c.get())
            .is_ok()
    });
    let mut client = WorkspaceClient::connect(f.bus(), &display).unwrap();
    // A fresh session starts at the workspace limit. Leave room for the insert.
    let mut initial = client.get().unwrap();
    if initial.settings.count == hexface::workspaces::ACTIVE_WORKSPACE_LIMIT {
        initial = client.delete(initial.revision, initial.settings.count - 1).unwrap();
    }
    let mut process = gui_start(&f, "--workspace-preferences");
    gui_focus(&f);
    f.until("workspace editor loaded", || {
        gui_widget(&f, "workspace-insert").is_some_and(|w| w["sensitive"] == true)
    });
    gui_tab_to(&f, "workspace-insert");
    gui_key(&f, &["key", "space"]);
    f.until("workspace inserted and editor synchronized", || {
        client
            .get()
            .is_ok_and(|s| s.settings.count == initial.settings.count + 1)
            && gui_widget(&f, "workspace-name-1").is_some_and(|w| w["text"] == "New workspace")
    });
    gui_tab_to(&f, "workspace-delete");
    gui_key(&f, &["key", "space"]);
    f.until("workspace deleted and names restored", || {
        client
            .get()
            .is_ok_and(|s| s.settings.count == initial.settings.count)
            && gui_widget(&f, "workspace-name-1")
                .is_some_and(|w| w["text"] == initial.settings.names[0])
    });
    gui_tab_to(&f, "workspace-name-1");
    gui_key(&f, &["key", "ctrl+a"]);
    gui_key(&f, &["type", "Unsaved name"]);
    gui_tab_to(&f, "workspace-insert");
    gui_key(&f, &["key", "space"]);
    f.until("unsaved names require apply or reload", || {
        gui_widget(&f, "workspace-status").is_some_and(|w| {
            w["text"]
                .as_str()
                .is_some_and(|s| s.contains("Apply or reload"))
        })
    });
    assert_eq!(client.get().unwrap().settings, initial.settings);
    assert_eq!(
        gui_widget(&f, "workspace-name-1").unwrap()["text"],
        "Unsaved name"
    );
    gui_key(&f, &["key", "Escape"]);
    f.until("workspace editor closed", || {
        process.0.try_wait().unwrap().is_some()
    });
}

#[test]
fn wayland_session_does_not_grab_xwayland() {
    let f = Fixture::new();
    let _power = Power::new(&f);
    let mut keys =
        hexface::xfconf::XfconfChannel::connect(f.bus(), "xfce4-keyboard-shortcuts").unwrap();
    let file = f.directory.join("unapproved");
    keys.set(
        "/commands/custom/<Primary>y",
        hexface::xfconf::XfconfValue::String(format!("/usr/bin/touch '{}'", file.display())),
    )
    .unwrap();
    let _native = f.start_session("wayland");
    f.until("Unavailable global shortcut portal reported", || {
        std::fs::read(f.directory.join("status.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .is_some_and(|j| {
                j["application_shortcuts"]
                    .to_string()
                    .contains("Global shortcuts unavailable")
            })
    });
    f.server.tool_ok("xdotool", &["key", "ctrl+y"]);
    std::thread::sleep(Duration::from_millis(250));
    assert!(!file.exists());
}
