//! Module: hex_toolkit.tests.verify_hidpi_bridge
//! Purpose: Verify capability gating and live Xfce/GTK publication without touching the host session.
//! Created: 2026-11-26
//! Architecture: Profiles and plans are checked independently. One private X server and a PID,
//! network, filesystem and session-bus sandbox run real xfsettingsd and a retained GTK client.

#[path = "verify_gdk/fakes.rs"]
mod fakes;

#[path = "hidpi_bridge/cursor_probe.rs"]
mod cursor_probe;

use hex_toolkit::ScaleFactor;
use hex_toolkit::desktop_bus::BusValue;
use hex_toolkit::desktop_scale_bridge::{
    DesktopScaleBridgeBlocker as Blocker, DesktopScaleBridgePlan as Plan,
    DesktopScaleBridgeProfile as Profile, XfceScaleBridge, XfceScaleSettings,
};
use hex_toolkit::display_scaling::OutputScaleConfig;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const CONTROLLER: &str = env!("CARGO_BIN_EXE_hextk-display-scaling");
const ISOLATED: &str = "HEXTK_D03_ISOLATED";
const DEADLINE: Duration = Duration::from_secs(12);
const STEP: Duration = Duration::from_millis(25);
const LOGICAL_DPI: i32 = 96;
const XSETTINGS_DPI_UNITS: i32 = 1024;
const LOGICAL_CURSOR: i32 = 24;

struct Directory(PathBuf);
impl Directory {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("hextk-d03-{}-{name}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn enabled() -> Profile {
    Profile {
        enabled: true,
        cursor_size: LOGICAL_CURSOR as u32,
        ..Profile::default()
    }
}
fn preferences(outputs: &[(&str, u32, u32)]) -> OutputScaleConfig {
    let mut config = OutputScaleConfig::default();
    for (name, numerator, denominator) in outputs {
        config
            .set(
                name,
                Some(ScaleFactor::new(*numerator, *denominator).unwrap()),
            )
            .unwrap();
    }
    config
}
fn settings(profile: &Profile, config: &OutputScaleConfig, names: &[&str]) -> XfceScaleSettings {
    let Plan::Publish(settings) = profile.plan(config, names, 1).unwrap() else {
        panic!("compatible plan expected");
    };
    settings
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

#[test]
fn missing_profile_is_disabled_and_strict_profiles_round_trip_atomically() {
    let directory = Directory::new("profile");
    let path = Profile::path_for(&directory.0.join("scales.json"));
    assert_eq!(Profile::load(&path).unwrap(), Profile::default());
    let profile = Profile {
        font_name: Some("Sans 11".into()),
        cursor_theme: Some("Adwaita".into()),
        ..enabled()
    };
    profile.save(&path).unwrap();
    assert_eq!(Profile::load(&path).unwrap(), profile);
    let original = std::fs::read(&path).unwrap();
    let mut invalid = profile.clone();
    invalid.cursor_size = 0;
    assert!(invalid.save(&path).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(std::fs::read_dir(&directory.0).unwrap().count(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn profile_rejects_unknown_fields_versions_types_names_and_oversized_input() {
    let original: serde_json::Value = serde_json::from_slice(&enabled().encode().unwrap()).unwrap();
    for (key, value) in [
        ("version", serde_json::json!(2)),
        ("unknown", serde_json::json!(true)),
        ("enabled", serde_json::json!("true")),
        ("cursor_size", serde_json::json!(-1)),
        ("font_dpi", serde_json::json!(0)),
        ("font_name", serde_json::json!("line\nname")),
        ("cursor_theme", serde_json::json!(" ")),
        ("monospace_font", serde_json::json!(42)),
    ] {
        let mut invalid = original.clone();
        invalid[key] = value;
        assert!(
            Profile::parse(&serde_json::to_vec(&invalid).unwrap()).is_err(),
            "{key}"
        );
    }
    let mut missing = original.clone();
    missing.as_object_mut().unwrap().remove("cursor_size");
    assert!(Profile::parse(&serde_json::to_vec(&missing).unwrap()).is_err());
    assert!(Profile::parse(&vec![b' '; 8192]).is_err());
}

#[test]
fn integer_plans_keep_fonts_logical_and_cursors_physical_and_optional_choices_unowned() {
    for factor in [1, 2, 3] {
        let config = preferences(&[("DP-1", factor, 1), ("eDP-1", factor, 1)]);
        let plan = settings(&enabled(), &config, &["DP-1", "eDP-1"]);
        let values: std::collections::BTreeMap<_, _> = plan.properties().collect();
        assert_eq!(values.len(), 3);
        assert_eq!(
            values["/Gdk/WindowScalingFactor"],
            &BusValue::I32(factor as i32)
        );
        assert_eq!(values["/Xft/DPI"], &BusValue::I32(LOGICAL_DPI));
        assert_eq!(
            values["/Gtk/CursorThemeSize"],
            &BusValue::I32(LOGICAL_CURSOR * factor as i32)
        );
    }
    let profile = Profile {
        font_name: Some("Sans 11".into()),
        monospace_font: Some("Monospace 11".into()),
        cursor_theme: Some("Adwaita".into()),
        ..enabled()
    };
    let config = preferences(&[("DP-1", 2, 1)]);
    assert_eq!(
        settings(&profile, &config, &["DP-1"]).properties().count(),
        6
    );
}

#[test]
fn unsupported_layouts_never_produce_global_settings_or_change_saved_scales() {
    let cases = [
        (
            preferences(&[("DP-1", 5, 4)]),
            vec!["DP-1"],
            1,
            Blocker::FractionalScale,
        ),
        (
            preferences(&[("DP-1", 3, 2)]),
            vec!["DP-1"],
            1,
            Blocker::FractionalScale,
        ),
        (
            preferences(&[("DP-1", 1, 1), ("eDP-1", 2, 1)]),
            vec!["DP-1", "eDP-1"],
            1,
            Blocker::MixedScales,
        ),
        (
            preferences(&[("DP-1", 2, 1)]),
            vec!["DP-1", "eDP-1"],
            1,
            Blocker::UnmanagedOutput,
        ),
        (
            preferences(&[("DP-1", 2, 1)]),
            vec!["DP-1"],
            2,
            Blocker::MultipleScreens,
        ),
        (preferences(&[]), vec![], 1, Blocker::NoOutputs),
        (
            preferences(&[("DP-1", u32::MAX, 1)]),
            vec!["DP-1"],
            1,
            Blocker::OutOfRange,
        ),
    ];
    for (config, names, screens, blocker) in cases {
        let before = config.encode().unwrap();
        assert_eq!(
            enabled().plan(&config, &names, screens).unwrap(),
            Plan::Blocked(blocker)
        );
        assert_eq!(config.encode().unwrap(), before);
    }
    let mut reset = preferences(&[]);
    reset.set("DP-1", None).unwrap();
    assert_eq!(
        enabled().plan(&reset, &["DP-1"], 1).unwrap(),
        Plan::Blocked(Blocker::UnmanagedOutput)
    );
    assert_eq!(
        Profile::default().plan(&reset, &["DP-1"], 1).unwrap(),
        Plan::Disabled
    );
}

#[test]
fn appearance_plans_preserve_gtk_window_scaling_and_validate_physical_cursor_limits() {
    let profile = Profile {
        font_name: Some("Sans 12".into()),
        monospace_font: Some("Monospace 12".into()),
        cursor_theme: Some("Adwaita".into()),
        ..enabled()
    };
    for existing_scale in [1, 2] {
        let plan = profile.appearance_plan(existing_scale).unwrap();
        let properties: std::collections::BTreeMap<_, _> = plan.properties().collect();
        assert!(!properties.contains_key("/Gdk/WindowScalingFactor"));
        assert_eq!(
            properties["/Gtk/CursorThemeSize"],
            &BusValue::I32(LOGICAL_CURSOR * existing_scale as i32)
        );
        assert_eq!(properties["/Xft/DPI"], &BusValue::I32(LOGICAL_DPI));
        assert_eq!(properties.len(), 5);
    }
    assert!(profile.appearance_plan(0).is_err());
    assert!(profile.appearance_plan(u32::MAX).is_err());
    assert!(Profile::default().appearance_plan(1).is_err());
}

fn native_command(program: &str, args: &[&str]) -> Output {
    Command::new(program).args(args).output().unwrap()
}
fn xfconf(property: &str, value: &str, kind: &str) {
    success(native_command(
        "xfconf-query",
        &[
            "-c",
            "xsettings",
            "-p",
            property,
            "-n",
            "-t",
            kind,
            "-s",
            value,
        ],
    ));
}
fn manager(
    native: &fakes::FakeSession,
) -> std::rc::Rc<hex_toolkit::x11::xsettings::X11DesktopSettings> {
    native
        .run(native.display.get_default_screen().read_native_settings())
        .unwrap()
}
fn wait_settings(
    native: &fakes::FakeSession,
    factor: i32,
) -> std::rc::Rc<hex_toolkit::x11::xsettings::X11DesktopSettings> {
    use hex_toolkit::x11::xsettings::X11SettingValue;
    let start = Instant::now();
    loop {
        let snapshot = manager(native);
        let get = |name| {
            snapshot
                .entries
                .iter()
                .find(|entry| entry.name == name)
                .map(|entry| &entry.value)
        };
        if snapshot.stable_owner
            && snapshot.manager.is_some()
            && get("Gdk/WindowScalingFactor") == Some(&X11SettingValue::Integer(factor))
            && get("Xft/DPI") == Some(&X11SettingValue::Integer(LOGICAL_DPI * XSETTINGS_DPI_UNITS))
            && get("Gtk/CursorThemeSize")
                == Some(&X11SettingValue::Integer(LOGICAL_CURSOR * factor))
        {
            return snapshot;
        }
        assert!(
            start.elapsed() < DEADLINE,
            "settings not published: {snapshot:?}"
        );
        std::thread::sleep(STEP);
    }
}
fn geometry(id: &str) -> (u32, u32) {
    let output = success(native_command("xwininfo", &["-id", id]));
    let text = String::from_utf8(output.stdout).unwrap();
    let field = |name| {
        text.lines()
            .find_map(|line| line.trim().strip_prefix(name))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    };
    (field("Width:"), field("Height:"))
}
fn wait_geometry(id: &str, original: (u32, u32), doubled: bool) -> (u32, u32) {
    let start = Instant::now();
    loop {
        let size = geometry(id);
        if if doubled {
            size.0 == original.0 * 2 && size.1 == original.1 * 2
        } else {
            size == original
        } {
            return size;
        }
        assert!(
            start.elapsed() < DEADLINE,
            "GTK geometry {size:?}, original {original:?}, doubled={doubled}"
        );
        std::thread::sleep(STEP);
    }
}

fn mapped_window(app: &mut Process) -> String {
    let start = Instant::now();
    loop {
        let output = native_command(
            "xdotool",
            &["search", "--onlyvisible", "--pid", &app.0.id().to_string()],
        );
        if output.status.success() {
            return String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .next()
                .unwrap()
                .to_owned();
        }
        assert!(app.0.try_wait().unwrap().is_none());
        assert!(start.elapsed() < DEADLINE, "GTK application did not map");
        std::thread::sleep(STEP);
    }
}

#[test]
fn native_multi_screen_layout_is_blocked_before_any_session_bus_connection() {
    let directory = Directory::new("multi-screen");
    let server = fakes::FakeX::start(fakes::FakeXOptions {
        screens: vec![
            fakes::FakeScreen::new(640, 480, 24),
            fakes::FakeScreen::new(640, 480, 24),
        ],
        ..Default::default()
    });
    let native = fakes::FakeSession::open(&server);
    let connector = native.display.get_monitor(0).unwrap().snapshot().plug_name;
    let path = directory.0.join("scales.json");
    let config = preferences(&[(&connector, 2, 1)]);
    config.save(&path).unwrap();
    let before = std::fs::read(&path).unwrap();
    let output = success(
        Command::new(CONTROLLER)
            .arg("--config")
            .arg(&path)
            .args(["--display", &server.name(), "--bridge-xfce"])
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/nonexistent-hextk-d03-bus",
            )
            .output()
            .unwrap(),
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("global across X screens"));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(manager(&native).manager.is_none());
}

#[test]
fn native_xfce_bridge_publication() {
    if std::env::var_os(ISOLATED).is_none() {
        run_isolated("native_xfce_bridge_publication", false);
        return;
    }
    // Only the parent launches this branch, inside an isolated bus and filesystem. All child
    // commands inherit the private display, XDG directories and network/PID namespaces.
    let native = fakes::FakeSession::open_name(&std::env::var("DISPLAY").unwrap());
    let connector = native.display.get_monitor(0).unwrap().snapshot().plug_name;
    xfconf("/Net/DoubleClickTime", "321", "int");
    xfconf("/Gtk/FontName", "Sans 11", "string");
    xfconf("/Gtk/MonospaceFontName", "Monospace 11", "string");
    xfconf("/Gtk/CursorThemeName", "Adwaita", "string");
    let mut daemon = Process(
        Command::new("xfsettingsd")
            .arg("--disable-wm-check")
            .spawn()
            .unwrap(),
    );
    let start = Instant::now();
    while manager(&native).manager.is_none() {
        assert!(daemon.0.try_wait().unwrap().is_none());
        assert!(
            start.elapsed() < DEADLINE,
            "xfsettingsd did not become settings manager"
        );
        std::thread::sleep(STEP);
    }
    let owner = manager(&native).manager.unwrap();
    let config_path =
        PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap()).join("hextk/scales.json");
    let config = preferences(&[(&connector, 1, 1)]);
    config.save(&config_path).unwrap();
    let profile = enabled();
    Profile {
        enabled: false,
        ..profile.clone()
    }
    .save(&Profile::path_for(&config_path))
    .unwrap();
    let mut bridge = XfceScaleBridge::connect_session().unwrap();
    let plan = settings(&profile, &config, &[&connector]);
    bridge.publish(&plan).unwrap();
    wait_settings(&native, 1);
    assert_eq!(bridge.publish(&plan).unwrap(), 0);
    let mut app = Process(Command::new("xfce4-about").spawn().unwrap());
    let id = mapped_window(&mut app);
    let original = geometry(&id);
    let doubled = preferences(&[(&connector, 2, 1)]);
    // The real session controller reads the separate opt-in profile, persists the explicit scale,
    // and publishes through native D-Bus. It is not linked against GTK or libxfconf.
    let controller = std::env::current_dir().unwrap().join("controller");
    let output = success(
        Command::new(&controller)
            .arg("--config")
            .arg(&config_path)
            .args([
                "--set",
                &connector,
                "200",
                "--bridge-xfce",
                "--bridge-status",
            ])
            .output()
            .unwrap(),
    );
    println!("{}", String::from_utf8_lossy(&output.stdout));
    let snapshot = wait_settings(&native, 2);
    assert_eq!(
        snapshot.manager,
        Some(owner),
        "bridge must not replace xfsettingsd"
    );
    assert_eq!(
        bridge
            .publish(&settings(&profile, &doubled, &[&connector]))
            .unwrap(),
        0
    );
    let scaled = wait_geometry(&id, original, true);
    println!("Retained xfce4-about GTK geometry: {original:?} -> {scaled:?}");
    let mut new_app = Process(Command::new("xfce4-about").spawn().unwrap());
    let new_id = mapped_window(&mut new_app);
    assert_eq!(wait_geometry(&new_id, original, true), scaled);
    drop(new_app);
    let resource = native.run(native.display.read_cursor_resources()).unwrap();
    assert_eq!(resource.cursor_size.as_deref(), Some(b"48".as_slice()));
    assert_eq!(resource.font_dpi.as_deref(), Some(b"96".as_slice()));
    let snapshot_serial = snapshot.serial;
    assert_eq!(
        bridge
            .publish(&settings(&profile, &doubled, &[&connector]))
            .unwrap(),
        0
    );
    assert_eq!(
        manager(&native).serial,
        snapshot_serial,
        "unchanged pass must not republish"
    );
    let output = success(native_command(
        "xfconf-query",
        &["-c", "xsettings", "-p", "/Net/DoubleClickTime"],
    ));
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "321");
    for (key, expected) in [
        ("/Gtk/FontName", "Sans 11"),
        ("/Gtk/MonospaceFontName", "Monospace 11"),
        ("/Gtk/CursorThemeName", "Adwaita"),
    ] {
        let output = success(native_command(
            "xfconf-query",
            &["-c", "xsettings", "-p", key],
        ));
        assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), expected);
    }
    // An unsupported fractional request retains the exact HexTk preference and leaves GTK's
    // last explicit global setting untouched. Status itself never writes either file/service.
    let output = success(
        Command::new(&controller)
            .arg("--config")
            .arg(&config_path)
            .args(["--set", &connector, "125"])
            .output()
            .unwrap(),
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("fractional"));
    assert_eq!(
        OutputScaleConfig::load(&config_path)
            .unwrap()
            .preference(&connector),
        Some(Some(ScaleFactor::new(5, 4).unwrap()))
    );
    assert_eq!(manager(&native).serial, snapshot_serial);
    let before = std::fs::read(&config_path).unwrap();
    success(
        Command::new(&controller)
            .arg("--config")
            .arg(&config_path)
            .arg("--bridge-status")
            .output()
            .unwrap(),
    );
    assert_eq!(std::fs::read(&config_path).unwrap(), before);
    assert_eq!(manager(&native).serial, snapshot_serial);
    // Watch mode restores the bridge after the actual settings manager restarts.
    doubled.save(&config_path).unwrap();
    daemon.0.kill().unwrap();
    daemon.0.wait().unwrap();
    daemon = Process(
        Command::new("xfsettingsd")
            .arg("--disable-wm-check")
            .spawn()
            .unwrap(),
    );
    success(
        Command::new(&controller)
            .arg("--config")
            .arg(&config_path)
            .args(["--watch", "--duration", "2"])
            .output()
            .unwrap(),
    );
    wait_settings(&native, 2);
    bridge.publish(&plan).unwrap();
    wait_settings(&native, 1);
    let restored = wait_geometry(&id, original, false);
    println!("Retained GTK geometry restored: {restored:?}");
    let named = Profile {
        font_name: Some("Sans 12".into()),
        monospace_font: Some("Monospace 12".into()),
        cursor_theme: Some("default".into()),
        ..enabled()
    };
    bridge
        .publish(&settings(&named, &config, &[&connector]))
        .unwrap();
    let start = Instant::now();
    loop {
        use hex_toolkit::x11::xsettings::X11SettingValue;
        let snapshot = manager(&native);
        let all = [("Gtk/FontName", "Sans 12"), ("Gtk/MonospaceFontName", "Monospace 12"),
            ("Gtk/CursorThemeName", "default")].into_iter().all(|(key, value)| {
                snapshot.entries.iter().any(|entry| entry.name == key && matches!(
                    &entry.value, X11SettingValue::String(bytes) if bytes.as_ref() == value.as_bytes()))
            });
        if all {
            break;
        }
        assert!(
            start.elapsed() < DEADLINE,
            "named settings were not published"
        );
        std::thread::sleep(STEP);
    }
    assert_eq!(
        bridge
            .publish(&settings(&named, &config, &[&connector]))
            .unwrap(),
        0
    );
    // Disabled publication leaves the user's current desktop choices intact.
    success(
        Command::new(&controller)
            .arg("--config")
            .arg(&config_path)
            .arg("--bridge-off")
            .output()
            .unwrap(),
    );
    assert!(
        !Profile::load(&Profile::path_for(&config_path))
            .unwrap()
            .enabled
    );
    wait_settings(&native, 1);
    assert!(daemon.0.try_wait().unwrap().is_none());
}

#[test]
fn native_mixed_appearance_and_cursor_density_follow_exact_output_scales() {
    if std::env::var_os(ISOLATED).is_none() {
        run_isolated(
            "native_mixed_appearance_and_cursor_density_follow_exact_output_scales",
            true,
        );
        return;
    }
    use hex_toolkit::gdk_desktop::{GdkCursor, GdkCursorTheme};
    use hex_toolkit::settings::SettingValue;
    use std::cell::Cell;
    use std::rc::Rc;
    let display = std::env::var("DISPLAY").unwrap();
    xfconf("/Gdk/WindowScalingFactor", "2", "int");
    xfconf("/Xft/DPI", "96", "int");
    xfconf("/Gtk/CursorThemeSize", "48", "int");
    xfconf("/Gtk/CursorThemeName", "hextk-d03", "string");
    let mut daemon = Process(
        Command::new("xfsettingsd")
            .arg("--disable-wm-check")
            .spawn()
            .unwrap(),
    );
    let observer = fakes::FakeSession::open_name(&display);
    let owner = wait_settings(&observer, 2)
        .manager
        .map(|manager| manager.id());
    let path = PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap()).join("scales.json");
    let config = preferences(&[("DUMMY0", 5, 4), ("DUMMY1", 2, 1)]);
    config.save(&path).unwrap();
    let mut profile = Profile {
        font_name: Some("Sans 11".into()),
        cursor_theme: Some("hextk-d03".into()),
        ..enabled()
    };
    profile.save(&Profile::path_for(&path)).unwrap();
    let controller = std::env::current_dir().unwrap().join("controller");
    let reconcile = || {
        success(
            Command::new(&controller)
                .arg("--config")
                .arg(&path)
                .args(["--watch", "--duration", "1"])
                .output()
                .unwrap(),
        )
    };
    let output = reconcile();
    assert!(
        String::from_utf8_lossy(&output.stdout)
            .contains("shared appearance reconciled at existing GTK scale 2")
    );
    // Open after the exact output policy exists. The source's GTK density must be read at
    // bootstrap rather than inferred from DUMMY0's unrelated fractional monitor scale.
    let native = fakes::FakeSession::open_name(&display);
    native
        .run(native.display.refresh_native_settings())
        .unwrap();
    native.display.watch_native_settings(&native.context);
    assert_eq!(
        native.display.get_monitor(0).unwrap().get_scale_factor(),
        ScaleFactor::new(5, 4).unwrap()
    );
    assert_eq!(
        native
            .display
            .get_settings()
            .unwrap()
            .get("gtk-font-name")
            .unwrap(),
        SettingValue::Text(Some("Sans 11".into()))
    );
    let environment = hex_toolkit::WindowEnvironment::new();
    environment.set_native_services(Some(hex_toolkit::WindowNativeServices {
        displays: native.manager.clone(),
        events: hex_toolkit::EventRuntime::new(native.context.clone()),
    }));
    let owner_window = hex_toolkit::Window::with_environment(&environment).unwrap();
    owner_window.set_default_size(100, 100).unwrap();
    owner_window.widget().show().unwrap();
    assert!(owner_window.take_native_error().is_none());
    let window = owner_window.widget().get_window().unwrap();
    native.run(window.move_window(40.0, 40.0)).unwrap();
    let cursor = GdkCursor::new_from_name(
        &native.display.identity(),
        "left_ptr",
        &GdkCursorTheme::default(),
    )
    .unwrap();
    assert_eq!(
        cursor.get_image().unwrap().unwrap().surface.dimensions(),
        hex_toolkit::geometry::PixelDimensions::new(24, 24).unwrap()
    );
    native.run(window.set_cursor(Some(&cursor))).unwrap();
    let notifications = Rc::new(Cell::new(0));
    let sink = notifications.clone();
    window.connect_cursor_notify(move |_| sink.set(sink.get() + 1));
    let point = |x: &str| {
        success(native_command("xdotool", &["mousemove", x, "70"]));
    };
    let wait_cursor = |expected| {
        let start = Instant::now();
        loop {
            native.run(native.display.sync()).unwrap();
            native.context.iteration().unwrap();
            let queues = native.manager.event_queues();
            for _ in 0..64 {
                if !native.run(native.display.has_pending()).unwrap() {
                    break;
                }
                match native.run(native.display.translate_next_native(&queues)) {
                    Ok(_) | Err(hex_toolkit::gdk_desktop::GdkNativeDesktopError::Stale) => (),
                    Err(error) => panic!("native setting event: {error:?}"),
                }
                native.context.iteration().unwrap();
            }
            let image = cursor_probe::capture(&display);
            if image.dimensions == [expected; 2] {
                return image;
            }
            assert!(
                start.elapsed() < DEADLINE,
                "physical cursor {:?}, expected {expected}",
                image
            );
            std::thread::sleep(STEP);
        }
    };
    point("70");
    let fractional = wait_cursor(30);
    assert_eq!(fractional.hotspot, [5, 3]);
    native.run(window.move_window(700.0, 40.0)).unwrap();
    point("730");
    assert_eq!(
        (wait_cursor(48).first_argb >> 16) & 0xff,
        48,
        "200% uses the 48px theme raster"
    );
    assert_eq!(
        (fractional.first_argb >> 16) & 0xff,
        32,
        "125% uses the 32px theme raster"
    );
    println!("Shared 24-logical-pixel cursor: 30 physical pixels at 125%, 48 at 200%");
    profile.cursor_size = 32;
    profile.font_name = Some("Sans 12".into());
    profile.save(&Profile::path_for(&path)).unwrap();
    reconcile();
    assert_eq!(
        (wait_cursor(64).first_argb >> 16) & 0xff,
        64,
        "logical cursor size 32 uses the 64px theme raster at 200%"
    );
    assert_eq!(
        native
            .display
            .get_settings()
            .unwrap()
            .get("gtk-font-name")
            .unwrap(),
        SettingValue::Text(Some("Sans 12".into()))
    );
    native.run(window.move_window(40.0, 40.0)).unwrap();
    point("70");
    wait_cursor(40);
    assert_eq!(manager(&native).manager.map(|manager| manager.id()), owner);
    // A source-density-only notification must invalidate cached themed cursors even when
    // their raw size/theme properties have not changed. Explicit output policy stays exact.
    xfconf("/Gdk/WindowScalingFactor", "1", "int");
    let start = Instant::now();
    loop {
        if manager(&native).window_scale == Some(ScaleFactor::default()) {
            break;
        }
        assert!(start.elapsed() < DEADLINE);
        std::thread::sleep(STEP);
    }
    wait_cursor(80); // Raw physical size 64 is now logical 64 at the external GTK factor 1.
    reconcile(); // Restore the shared 32-logical-pixel preference without changing GTK factor 1.
    wait_cursor(40);
    assert_eq!(manager(&native).window_scale, Some(ScaleFactor::default()));
    // Explicit scales survive output removal/reconnect; WM placement recovery is separate.
    success(native_command(
        "xrandr",
        &["--output", "DUMMY1", "--off", "--fb", "640x480"],
    ));
    native.refresh();
    assert_eq!(native.display.get_n_monitors(), 1);
    native.run(window.move_window(40.0, 40.0)).unwrap();
    point("70");
    wait_cursor(40);
    success(native_command(
        "xrandr",
        &[
            "--output", "DUMMY1", "--mode", "640x480", "--pos", "640x0", "--fb", "1280x480",
        ],
    ));
    reconcile();
    native.refresh();
    assert_eq!(native.display.get_n_monitors(), 2);
    native.run(window.move_window(700.0, 40.0)).unwrap();
    point("730");
    assert_eq!(
        (wait_cursor(64).first_argb >> 16) & 0xff,
        64,
        "logical cursor size 32 uses the 64px theme raster at 200%"
    );
    assert_eq!(
        notifications.get(),
        0,
        "refresh must preserve cursor property identity"
    );
    assert_eq!(OutputScaleConfig::load(&path).unwrap(), config);
    assert!(daemon.0.try_wait().unwrap().is_none());
    // Stop the native publisher before installing deliberately invalid service state. The
    // bridge must reject that state before changing any selected appearance property.
    daemon.0.kill().unwrap();
    daemon.0.wait().unwrap();
    xfconf("/Gdk/WindowScalingFactor", "0", "int");
    let mut rejected = profile.clone();
    rejected.cursor_size = 40;
    rejected.font_name = Some("Sans 99".into());
    let error = XfceScaleBridge::connect_session()
        .unwrap()
        .publish_appearance(&rejected)
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("invalid existing GTK window scale")
    );
    for (key, expected) in [("/Gtk/CursorThemeSize", "32"), ("/Gtk/FontName", "Sans 12")] {
        let output = success(native_command(
            "xfconf-query",
            &["-c", "xsettings", "-p", key],
        ));
        assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), expected);
    }
    owner_window.widget().destroy();
}

fn run_isolated(test: &str, mixed: bool) {
    let selected_test = module_path!().split_once("::").map_or_else(
        || test.to_owned(),
        |(_, module)| format!("{module}::{test}"),
    );
    let directory = Directory::new(test);
    let xvfb = (!mixed).then(|| fakes::FakeX::start(fakes::FakeXOptions::screen(1280, 1024, 24)));
    let xorg = mixed.then(|| {
        fakes::FakeXorg::start_with_root(
            &[
                fakes::FakeXorgDevice::Keyboard,
                fakes::FakeXorgDevice::Mouse,
            ],
            &directory.0.join("xserver"),
        )
    });
    if let Some(server) = &xorg {
        server.tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
        server.tool_ok(
            "xrandr",
            &[
                "--output", "DUMMY0", "--mode", "640x480", "--pos", "0x0", "--output", "DUMMY1",
                "--mode", "640x480", "--pos", "640x0", "--fb", "1280x480",
            ],
        );
    }
    let display = xvfb
        .as_ref()
        .map(fakes::FakeX::name)
        .or_else(|| xorg.as_ref().map(fakes::FakeXorg::name))
        .unwrap();
    let icons = directory.0.join("icons");
    cursor_probe::install_theme(&icons);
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
        directory.0.join("bridge-tests"),
    )
    .unwrap();
    std::fs::copy(CONTROLLER, directory.0.join("controller")).unwrap();
    let bus_config = directory.0.join("bus.conf");
    // This private bus has no host services. Its AppArmor policy lookup needs writable host
    // securityfs; disable only this bus's mediation while the sandbox keeps host mounts read-only.
    std::fs::write(&bus_config, r#"<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen><auth>EXTERNAL</auth><apparmor mode="disabled"/><standard_session_servicedirs/><policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>"#).unwrap();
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
        .arg(bus_config)
        .arg("--")
        .arg(directory.0.join("bridge-tests"))
        .args(["--exact", &selected_test, "--nocapture", "--test-threads=1"])
        // The private Xorg dummy server has no GPU device. Keep this cursor
        // and settings probe independent of the host graphics driver.
        .env("HEXTK_GPU", "cpu")
        .env(ISOLATED, "1")
        .env("DISPLAY", display)
        .env("XDG_CONFIG_HOME", directory.0.join("config"))
        .env("XDG_CONFIG_DIRS", directory.0.join("empty-config"))
        .env("XDG_DATA_HOME", directory.0.join("data"))
        .env("XDG_CACHE_HOME", directory.0.join("cache"))
        .env("XDG_RUNTIME_DIR", directory.0.join("runtime"))
        .env("GDK_BACKEND", "x11")
        .env("XDG_SESSION_TYPE", "x11")
        .env("XDG_CURRENT_DESKTOP", "XFCE")
        .env(
            "XCURSOR_PATH",
            format!("{}:/usr/share/icons", icons.display()),
        )
        .env_remove("XCURSOR_SIZE")
        .env_remove("XCURSOR_THEME")
        .env_remove("XCURSOR_RESIZED")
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
    println!("{}", String::from_utf8_lossy(&output.stdout));
    println!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("running 1 test"),
        "private test selection did not execute its scenario"
    );
    success(output);
}
