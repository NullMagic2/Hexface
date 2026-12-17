//! Module: hexface.tests.desktop_ui_native
//! Purpose: Exercise every native dialog role, desktop surfaces and compatibility observation.
//! Created: 2026-12-08
//! Architecture: A private Xorg/Xfconf bus runs the real installed-SDK binaries. One explicit
//! test policy owner supplies five exact scales; independent clients inspect actual bounds/pixels.
extern crate hexface as hex_toolkit;
mod wm_contracts_support;
use hexface::desktop_scale_bridge::DesktopScaleBridgeProfile;
use hexface::display_scaling::OutputScaleConfig;
use hexface::scale_policy::{DisplayPolicy, ScalePolicyCommand};
use hexface::x11::*;
use hexface::{PixelRect, ScaleFactor};
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;
use wm_contracts_support::{Fixture, Process, atom};
const SCALES: [(u32, u32); 6] = [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1), (1, 1)];
const CONTROLLER: &str = env!("CARGO_BIN_EXE_hextk-display-scaling");
fn read(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}
fn spawn(f: &Fixture, role: &str, path: &Path) -> Process {
    let log = std::fs::File::create(path.with_extension("log")).unwrap();
    let mut command = f.application(role);
    if role == "--applications" {
        // The normal finder service stays alive after the window closes.
        command.arg("--disable-server");
    }
    Process(
        command
            .args(["--duration", "180", "--status-file"])
            .arg(path)
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    )
}
fn policy(f: &Fixture, native: &wm_contracts_support::fakes::FakeSession, n: u32, d: u32) -> u32 {
    let path = f.directory.join("scales.json");
    let mut config = OutputScaleConfig::load(&path).unwrap();
    config
        .set("DUMMY0", Some(ScaleFactor::new(n, d).unwrap()))
        .unwrap();
    config.save(&path).unwrap();
    native
        .run(
            native
                .display
                .desktop_scale_policy(ScalePolicyCommand::Reconcile { path, claim: true }),
        )
        .unwrap()
        .owner
        .unwrap()
}
fn scale(value: &Value, n: u32, d: u32) -> bool {
    value["scale"]["numerator"] == n && value["scale"]["denominator"] == d
}
fn frame(f: &mut Fixture, id: u32) -> PixelRect {
    let p = f.x.peer_window(id).unwrap();
    let parent = f.x.query_window_tree(p).unwrap().parent.unwrap();
    // Override-redirect sheets have no WM frame. Their parent is the whole screen.
    let frame = if parent == f.root() { p } else { parent };
    let g = f.x.query_window_geometry(frame).unwrap().geometry;
    PixelRect::new(g.x.into(), g.y.into(), g.width.into(), g.height.into()).unwrap()
}
fn controller(f: &Fixture) -> Command {
    let source = f.application("--desktop");
    let mut c = Command::new(CONTROLLER);
    for (k, v) in source.get_envs() {
        if let Some(v) = v {
            c.env(k, v);
        } else {
            c.env_remove(k);
        }
    }
    c.args(["--display", &f.server.name(), "--config"])
        .arg(f.directory.join("scales.json"));
    c
}
#[test]
fn glass_session_sheet_follows_live_density_and_releases_input() {
    check_dialog_roles(["--logout-dialog"]);
}

#[test]
fn managed_dialog_roles_follow_one_policy_at_five_densities_with_reachable_frames_and_pixels() {
    check_dialog_roles([
        "--applications",
        "--appearance",
        "--settings",
        "--settings-manager",
        "--appearance-themes",
        "--display-settings",
        "--configuration-editor",
        "--input-devices",
        "--accessibility-settings",
        "--default-applications",
        "--workspace-preferences",
        "--panel-preferences",
        "--panel-profile",
        "--desktop-preferences",
    ]);
}

fn check_dialog_roles<const N: usize>(roles: [&str; N]) {
    let mut f = Fixture::new();
    f.start(180);
    let native = wm_contracts_support::fakes::FakeSession::open_name(&f.server.name());
    let owner = policy(&f, &native, 1, 1);
    let config = f.directory.join("scales.json");
    let mut coverage = Vec::new();
    for (index, role) in roles.into_iter().enumerate() {
        policy(&f, &native, 1, 1);
        let path = f.directory.join(format!("role-{index}.json"));
        let mut app = spawn(&f, role, &path);
        let mut original = None;
        for (n, d) in SCALES {
            assert_eq!(policy(&f, &native, n, d), owner);
            f.until(&format!("{role}: {n}/{d} current dialog"), |f| {
                assert!(
                    app.0.try_wait().unwrap().is_none(),
                    "{role}: {}",
                    std::fs::read_to_string(path.with_extension("log")).unwrap_or_default()
                );
                let Some(record) = read(&path) else {
                    return false;
                };
                let Some(dialog) = record["dialogs"].as_array().and_then(|a| a.first()) else {
                    return false;
                };
                if !scale(dialog, n, d) {
                    return false;
                }
                let Some(id) = dialog["id"].as_u64() else {
                    return false;
                };
                let p = f.x.peer_window(id as u32).unwrap();
                let g = f.x.query_window_geometry(p).unwrap().geometry;
                if n == 1 && original.is_some_and(|before| before != (g.width, g.height)) {
                    eprintln!(
                        "{role} expected {original:?}; observed {}x{}",
                        g.width, g.height
                    );
                    return false;
                }
                let b = frame(f, id as u32);
                if role == "--logout-dialog" {
                    assert_eq!(f.x.query_window_tree(p).unwrap().parent, Some(f.root()));
                    assert!(dialog["widgets"].as_array().unwrap().iter()
                        .any(|w| w["name"] == "hexface-session-sheet"));
                }
                b.x() >= 0 && b.y() >= 0 && b.right() <= 1280 && b.bottom() <= 800
            });
            let record = read(&path).unwrap();
            let dialog = &record["dialogs"][0];
            let id = dialog["id"].as_u64().unwrap() as u32;
            let p = f.x.peer_window(id).unwrap();
            let g = f.x.query_window_geometry(p).unwrap().geometry;
            let pixels =
                f.x.read_image(
                    p,
                    X11WindowGeometry {
                        x: 0,
                        y: 0,
                        width: g.width.min(16),
                        height: g.height.min(16),
                    },
                )
                .unwrap();
            assert!(pixels.dimensions().width() > 0);
            if n == 1 {
                let size = (g.width, g.height);
                if let Some(before) = original {
                    assert_eq!(size, before, "{role} accumulated density drift");
                } else {
                    original = Some(size);
                }
            }
            assert_eq!(
                native
                    .run(
                        native
                            .display
                            .desktop_scale_policy(ScalePolicyCommand::Inspect {
                                path: config.clone()
                            })
                    )
                    .unwrap()
                    .owner
                    .unwrap(),
                owner
            );
            coverage.push(serde_json::json!({"role":role,"scale":[n,d],"frame":[frame(&mut f,id).x(),frame(&mut f,id).y(),frame(&mut f,id).width(),frame(&mut f,id).height()]}));
        }
        f.server.tool_ok(
            "xdotool",
            &[
                "windowfocus",
                &read(&path).unwrap()["dialogs"][0]["id"]
                    .as_u64()
                    .unwrap()
                    .to_string(),
                "key",
                "Escape",
            ],
        );
        f.until(&format!("{role} escape releases its process"), |_| {
            app.0.try_wait().unwrap().is_some()
        });
    }
    assert_eq!(coverage.len(), N * SCALES.len());
    std::fs::write(
        f.directory.join("coverage.json"),
        serde_json::to_vec(&coverage).unwrap(),
    )
    .unwrap();
}
#[test]
fn bridge_json_is_read_only_with_a_foreign_publisher_and_mixed_native_outputs() {
    let mut f = Fixture::new();
    let path = f.directory.join("scales.json");
    f.server
        .tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    f.server.tool_ok(
        "xrandr",
        &[
            "--output", "DUMMY0", "--mode", "640x480", "--pos", "0x0", "--output", "DUMMY1",
            "--mode", "640x480", "--pos", "640x0", "--fb", "1280x480",
        ],
    );
    let mut config = OutputScaleConfig::default();
    config
        .set("DUMMY0", Some(ScaleFactor::new(5, 4).unwrap()))
        .unwrap();
    config
        .set("DUMMY1", Some(ScaleFactor::new(2, 1).unwrap()))
        .unwrap();
    config.save(&path).unwrap();
    DesktopScaleBridgeProfile {
        enabled: true,
        ..Default::default()
    }
    .save(&DesktopScaleBridgeProfile::path_for(&path))
    .unwrap();
    let mut publisher =
        hexface::settings_publication::SettingsPublisher::connect(&f.server.name()).unwrap();
    let values = std::collections::BTreeMap::from([
        (
            "Gdk/WindowScalingFactor".into(),
            hexface::x11::xsettings::X11SettingValue::Integer(2),
        ),
        (
            "Xft/DPI".into(),
            hexface::x11::xsettings::X11SettingValue::Integer(96 * 1024),
        ),
    ]);
    publisher.publish(&values).unwrap();
    let before = f.x.desktop_settings(0);
    let file = std::fs::read(&path).unwrap();
    let result = controller(&f).arg("--bridge-status-json").output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["mode"], "restricted");
    assert_eq!(report["external_per_output_fractional"], false);
    assert_eq!(report["shared_appearance_available"], true);
    let after = f.x.desktop_settings(0);
    assert_eq!(after.manager, before.manager);
    assert_eq!(after.serial, before.serial);
    assert_eq!(std::fs::read(&path).unwrap(), file);
    assert!(!publisher.publish(&values).unwrap());
    assert_eq!(
        f.x.discover_outputs(&Default::default())
            .unwrap()
            .outputs
            .len(),
        2
    );
}

fn visible(f: &Fixture, title: &str) -> Option<u32> {
    let result = Command::new("xdotool")
        .env("DISPLAY", f.server.name())
        .args(["search", "--onlyvisible", "--name", title])
        .output()
        .unwrap();
    result
        .status
        .success()
        .then(|| {
            String::from_utf8_lossy(&result.stdout)
                .lines()
                .next()
                .and_then(|s| s.parse().ok())
        })
        .flatten()
}
#[test]
fn panel_plugins_desktop_notifications_and_wm_frames_share_five_exact_scales_and_real_workareas() {
    use hexface::desktop_bus::BusValue as V;
    use hexface::panel_plugins::PanelPluginRegistry;
    let mut f = Fixture::new();
    f.start(180);
    let native = wm_contracts_support::fakes::FakeSession::open_name(&f.server.name());
    let owner = policy(&f, &native, 1, 1);
    let path = f.directory.join("scales.json");
    let mut registry = PanelPluginRegistry::default();
    for kind in [
        "clock",
        "separator",
        "systray",
        "directorymenu",
        "windowmenu",
    ] {
        registry.add("DUMMY0", kind).unwrap();
    }
    registry
        .save(&PanelPluginRegistry::path_for(&path))
        .unwrap();
    let status = f.directory.join("session.json");
    let _host = spawn(&f, "--session", &status);
    let panel = status.with_extension("panel-status.json");
    let client = f.window(200, 180, false);
    f.map(client);
    f.until("notification service", |f| {
        f.bus()
            .get_name_owner("org.freedesktop.Notifications")
            .is_ok()
    });
    let mut bus = f.bus();
    let reply = bus
        .call(
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "Notify",
            vec![
                V::String("Density fixture".into()),
                V::U32(0),
                V::String(String::new()),
                V::String("Live density".into()),
                V::String("Pixels and current usable output".into()),
                V::Array {
                    element_signature: "s".into(),
                    values: vec![],
                },
                V::Array {
                    element_signature: "{sv}".into(),
                    values: vec![],
                },
                V::I32(0),
            ],
        )
        .unwrap();
    let [V::U32(id)] = reply.body.as_slice() else {
        panic!("{reply:?}")
    };
    let title = format!("Notification {id} — Hexface");
    for (n, d) in SCALES {
        assert_eq!(policy(&f, &native, n, d), owner);
        f.until("panel, desktop and plugins follow scale", |_| {
            let Some(session) = read(&status) else {
                return false;
            };
            let Some(panel) = read(&panel) else {
                return false;
            };
            let desktop = &session["components"][0]["desktop"];
            let panel = &panel["components"][0];
            scale(desktop, n, d)
                && scale(&panel["panel"], n, d)
                && panel["plugins"].as_array().is_some_and(|p| p.len() >= 5)
        });
        let mut last_diagnostic = None;
        f.until("notification stays within actual usable area", |f| {
            let Some(id) = visible(f, &title) else {
                return false;
            };
            let p = f.x.peer_window(id).unwrap();
            let g = f.x.query_window_geometry(p).unwrap().geometry;
            let root = f.root();
            let origin = f.x.translate_window_coordinates(p, root, 0, 0).unwrap();
            let bounds = PixelRect::new(
                origin.x.into(),
                origin.y.into(),
                g.width.into(),
                g.height.into(),
            )
            .unwrap();
            let work = hexface::desktop_wm::published_workarea(
                &f.root_words(b"_HEXTK_OUTPUT_WORKAREAS"),
                PixelRect::new(0, 0, 1280, 800).unwrap(),
            );
            let factor = ScaleFactor::new(n, d).unwrap();
            let expected = factor.snap_edge(340).unwrap() as u32;
            if last_diagnostic != Some((bounds, work)) {
                eprintln!(
                    "notification {n}/{d}: {bounds:?}, workarea {work:?}, expected width {expected}"
                );
                last_diagnostic = Some((bounds, work));
            }
            work.is_some_and(|area| area.intersection(bounds) == Some(bounds))
                && u32::from(g.width) == expected
        });
        let id = visible(&f, &title).unwrap();
        // X11 exposes the new geometry before the first native paint completes.
        f.until("notification paints after the scale change", |f| {
            f.pixel(id, 2, 2) != [0, 0, 0]
        });
        let extents = f.words(client, b"_NET_FRAME_EXTENTS");
        assert!(extents.len() == 4 && extents[2] > 0);
        let geometry = f.x.query_window_geometry(f.peer(client)).unwrap().geometry;
        assert!(geometry.width > 0 && geometry.height > 0);
    }
    let before = f.root_words(b"_HEXTK_OUTPUT_WORKAREAS");
    assert_eq!(before.len(), 9);
}

#[test]
fn moved_scrolled_launcher_keeps_input_and_reaches_surviving_workarea_after_output_removal() {
    let mut f = Fixture::new();
    f.server
        .tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    f.server.tool_ok(
        "xrandr",
        &[
            "--output", "DUMMY1", "--mode", "640x480", "--pos", "1280x0", "--fb", "1920x800",
        ],
    );
    f.start(90);
    let native = wm_contracts_support::fakes::FakeSession::open_name(&f.server.name());
    let path = f.directory.join("scales.json");
    let mut config = OutputScaleConfig::default();
    config
        .set("DUMMY0", Some(ScaleFactor::new(5, 4).unwrap()))
        .unwrap();
    config
        .set("DUMMY1", Some(ScaleFactor::new(2, 1).unwrap()))
        .unwrap();
    config.save(&path).unwrap();
    policy(&f, &native, 5, 4);
    let state = f.directory.join("launcher.json");
    let _app = spawn(&f, "--applications", &state);
    f.until("launcher at 125 percent", |_| {
        read(&state).is_some_and(|v| scale(&v["dialogs"][0], 5, 4))
    });
    let id = read(&state).unwrap()["dialogs"][0]["id"].as_u64().unwrap() as u32;
    f.server
        .tool_ok("xdotool", &["windowfocus", "--sync", &id.to_string()]);
    let v = read(&state).unwrap();
    let entry = v["dialogs"][0]["widgets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["name"] == "application-search")
        .unwrap();
    let peer = f.x.peer_window(id).unwrap();
    let root = f.root();
    let origin = f.x.translate_window_coordinates(peer, root, 0, 0).unwrap();
    let factor = ScaleFactor::new(5, 4).unwrap();
    let x = i64::from(origin.x)
        + factor
            .snap_edge(
                entry["bounds"][0].as_i64().unwrap() + entry["bounds"][2].as_i64().unwrap() / 2,
            )
            .unwrap();
    let y = i64::from(origin.y)
        + factor
            .snap_edge(
                entry["bounds"][1].as_i64().unwrap() + entry["bounds"][3].as_i64().unwrap() / 2,
            )
            .unwrap();
    f.server.tool_ok(
        "xdotool",
        &["mousemove", &x.to_string(), &y.to_string(), "click", "1"],
    );
    f.until("launcher search focus", |_| {
        read(&state).is_some_and(|v| v["dialogs"][0]["focus_owner"] == "application-search")
    });
    f.server
        .tool_ok("xdotool", &["type", "--clearmodifiers", "before-move"]);
    let entered = |v: &Value, text: &str| {
        v["dialogs"][0]["widgets"].as_array().is_some_and(|a| {
            a.iter()
                .any(|w| w["name"] == "application-search" && w["text"] == text)
        })
    };
    let mut last_query = None;
    f.until("typed query before movement", |_| {
        let v = read(&state).unwrap();
        let query = v["dialogs"][0]["widgets"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| w["name"] == "application-search")
            .cloned()
            .collect::<Vec<_>>();
        if last_query.as_ref() != Some(&query) {
            eprintln!(
                "Query observation {query:?}, focus {}",
                v["dialogs"][0]["focus_owner"]
            );
            last_query = Some(query);
        }
        entered(&v, "before-move")
    });
    f.server
        .tool_ok("xdotool", &["windowmove", &id.to_string(), "1380", "100"]);
    f.until("scaled small output fitting", |f| {
        let Some(v) = read(&state) else { return false };
        if !scale(&v["dialogs"][0], 2, 1) {
            return false;
        }
        let b = frame(f, id);
        b.x() >= 1280 && b.y() >= 0 && b.right() <= 1920 && b.bottom() <= 480
    });
    f.server
        .tool_ok("xdotool", &["type", "--clearmodifiers", "--", "-after"]);
    f.until("entry retained focus across movement", |_| {
        read(&state).is_some_and(|v| entered(&v, "before-move-after"))
    });
    f.server.tool_ok(
        "xrandr",
        &["--output", "DUMMY1", "--off", "--fb", "1280x800"],
    );
    policy(&f, &native, 5, 4);
    f.until("removed output restores reachable scaled input", |f| {
        let Some(v) = read(&state) else { return false };
        let b = frame(f, id);
        scale(&v["dialogs"][0], 5, 4)
            && entered(&v, "before-move-after")
            && b.x() >= 0
            && b.right() <= 1280
            && b.y() >= 0
            && b.bottom() <= 800
    });
    let p = f.x.peer_window(id).unwrap();
    let root = f.root();
    let property = atom(&mut f.x, b"_NET_WM_STATE");
    let full = atom(&mut f.x, b"_NET_WM_STATE_FULLSCREEN");
    let send = |f: &mut Fixture, enable| {
        f.x.desktop_operation(X11DesktopOperation::SelectedClientMessage {
            destination: root,
            window: p,
            message_type: property,
            payload: [enable, full.id(), 0, 1, 0],
            event_mask: X11EventMask::from_bits(
                X11EventMask::SUBSTRUCTURE.bits() | X11EventMask::SUBSTRUCTURE_REDIRECT.bits(),
            )
            .unwrap(),
        })
        .unwrap();
        f.x.synchronize().unwrap();
    };
    send(&mut f, 1);
    let began = std::time::Instant::now();
    f.until(
        "fullscreen remains WM owned across dialog fitting ticks",
        |f| {
            frame(f, id) == PixelRect::new(0, 0, 1280, 800).unwrap()
                && began.elapsed() >= std::time::Duration::from_millis(600)
        },
    );
    send(&mut f, 0);
    f.until("fullscreen exit returns to reachable input", |f| {
        let Some(v) = read(&state) else { return false };
        let b = frame(f, id);
        entered(&v, "before-move-after")
            && b.x() >= 0
            && b.right() <= 1280
            && b.y() >= 0
            && b.bottom() <= 800
            && b.height() < 800
    });
}

#[test]
fn session_saved_and_general_forms_follow_mixed_outputs_removal_and_profile_replacement() {
    use hexface::application::ApplicationRuntime;
    use hexface::session_manager::*;
    use hexface::toolkit_init::GtkInitialization;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::{Duration, Instant};
    struct Manager {
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }
    impl Drop for Manager {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            self.thread.take().unwrap().join().unwrap();
        }
    }
    let mut f = Fixture::new();
    f.server
        .tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    f.server.tool_ok(
        "xrandr",
        &[
            "--output", "DUMMY1", "--mode", "640x480", "--pos", "1280x0", "--fb", "1920x800",
        ],
    );
    f.start(120);
    let native = wm_contracts_support::fakes::FakeSession::open_name(&f.server.name());
    let path = f.directory.join("scales.json");
    let mut scales = OutputScaleConfig::load(&path).unwrap();
    scales
        .set("DUMMY1", Some(ScaleFactor::new(2, 1).unwrap()))
        .unwrap();
    scales.save(&path).unwrap();
    policy(&f, &native, 5, 4);
    let source = f.application("--panel");
    let address = source
        .get_envs()
        .find(|(k, _)| *k == std::ffi::OsStr::new("DBUS_SESSION_BUS_ADDRESS"))
        .unwrap()
        .1
        .unwrap()
        .to_str()
        .unwrap();
    let config = f.directory.join("scales.session-manager.json");
    std::fs::write(
        &config,
        serde_json::to_vec(&SessionConfig::default().value()).unwrap(),
    )
    .unwrap();
    let admission = SessionAdmission::load_with_kiosk(
        &config,
        &f.server.name(),
        address,
        KioskSource::new(
            f.directory.join("kiosk"),
            PolicyIdentity {
                user: "fixture".into(),
                groups: Default::default(),
            },
        ),
    )
    .unwrap();
    let mut service = ManagerService::acquire(admission, f.bus(), None).unwrap();
    service.transition(ManagerState::Idle).unwrap();
    let store = service.session_store().unwrap();
    store
        .save(SavedSession {
            name: "Mixed display session".into(),
            revision: 0,
            last_access: 1,
            workspaces: vec![0],
            clients: vec![],
            legacy: vec![],
            preview: None,
            wm_layout: None,
        })
        .unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let _manager = Manager {
        stop,
        thread: Some(std::thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                service.poll().unwrap();
            }
        })),
    };
    let runtime = ApplicationRuntime::default();
    let mut args = vec![
        "session-mixed-test".into(),
        "--display".into(),
        f.server.name(),
    ];
    assert!(
        runtime
            .context()
            .wait_future(
                GtkInitialization::new(&runtime).init_check(&mut args),
                wm_contracts_support::WAIT
            )
            .unwrap()
    );
    let saved =
        SavedPreferences::new(&runtime, SessionSettingsEditor::new(f.bus()).unwrap()).unwrap();
    let general =
        GeneralPreferences::new(&runtime, SessionSettingsEditor::new(f.bus()).unwrap()).unwrap();
    let wait = |window: &hexface::Window, n: u32, d: u32, left: i32, right: i32, bottom: i32| {
        let end = Instant::now() + wm_contracts_support::WAIT;
        loop {
            runtime.main_loop().main_iteration_do(false).unwrap();
            if let Some(w) = window.widget().get_window() {
                let origin = runtime
                    .context()
                    .wait_future(w.get_origin(), wm_contracts_support::WAIT)
                    .unwrap()
                    .unwrap();
                let b = runtime
                    .context()
                    .wait_future(w.get_geometry(), wm_contracts_support::WAIT)
                    .unwrap()
                    .unwrap()
                    .native
                    .geometry;
                if w.get_scale_factor() == ScaleFactor::new(n, d).unwrap()
                    && i32::from(origin.native_x) >= left
                    && i32::from(origin.native_x) + i32::from(b.width) <= right
                    && origin.native_y >= 0
                    && i32::from(origin.native_y) + i32::from(b.height) <= bottom
                {
                    break;
                }
            }
            assert!(
                Instant::now() < end,
                "session form failed to follow output {n}/{d}: {:?}",
                window.widget().get_window().map(|w| (
                    w.get_scale_factor(),
                    runtime
                        .context()
                        .wait_future(w.get_origin(), wm_contracts_support::WAIT),
                    runtime
                        .context()
                        .wait_future(w.get_geometry(), wm_contracts_support::WAIT)
                ))
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    for window in [&saved.window, &general.window] {
        window.widget().show_all().unwrap();
        wait(window, 5, 4, 0, 1280, 800);
        let settle = Instant::now() + Duration::from_millis(650);
        while Instant::now() < settle {
            runtime.main_loop().main_iteration_do(false).unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
        let id = window.widget().get_window().unwrap().native_window().id();
        f.server
            .tool_ok("xdotool", &["windowmove", &id.to_string(), "1380", "80"]);
        wait(window, 2, 1, 1280, 1920, 480);
        f.server.tool_ok(
            "xrandr",
            &["--output", "DUMMY1", "--off", "--fb", "1280x800"],
        );
        policy(&f, &native, 5, 4);
        wait(window, 5, 4, 0, 1280, 800);
        assert!(window.take_native_error().is_none());
        window.widget().hide().unwrap();
        f.server.tool_ok(
            "xrandr",
            &[
                "--output", "DUMMY1", "--mode", "640x480", "--pos", "1280x0", "--fb", "1920x800",
            ],
        );
        policy(&f, &native, 5, 4);
    }
    let mut publisher =
        hexface::color_policy::ColorPublisher::connect(&f.server.name(), &path).unwrap();
    publisher.reconcile().unwrap();
    let initial = publisher.token.clone();
    let outputs = publisher.outputs().unwrap();
    let colors = hexface::color_policy::ColorStore::for_config(&path);
    #[path = "support/color_fixture.rs"]
    mod data;
    let profile = f.directory.join("session-display.icc");
    std::fs::write(&profile, data::profile(Some(0x0100), 0)).unwrap();
    let id = colors.import(&profile, "Session display profile").unwrap();
    colors
        .edit(|catalog| {
            let device = catalog.device_for_edit(&outputs, "DUMMY0")?;
            catalog.assign(device, id, true)
        })
        .unwrap();
    publisher.reconcile().unwrap();
    assert_ne!(initial, publisher.token);
    saved.show().unwrap();
    wait(&saved.window, 5, 4, 0, 1280, 800);
    assert!(
        saved
            .choices
            .get_active_text()
            .unwrap()
            .unwrap()
            .contains("Mixed display session")
    );
    general.show().unwrap();
    wait(&general.window, 5, 4, 0, 1280, 800);
    assert!(general.window.take_native_error().is_none());
    assert!(saved.window.take_native_error().is_none());
}

fn menu_text_pixels(f: &Fixture, window: u32, factor: ScaleFactor) -> usize {
    let path = f.directory.join("menu-text.xwd");
    f.server.tool_ok(
        "xwd",
        &[
            "-silent",
            "-id",
            &window.to_string(),
            "-out",
            path.to_str().unwrap(),
        ],
    );
    let bytes = std::fs::read(path).unwrap();
    let word = |i: usize| u32::from_be_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
    assert_eq!(word(11), 32);
    let offset = word(0) as usize + word(19) as usize * 12;
    let stride = word(12) as usize;
    let left = factor.snap_edge(48).unwrap() as usize;
    let right = (word(4) as usize).saturating_sub(factor.snap_edge(8).unwrap() as usize);
    let top = factor.snap_edge(8).unwrap() as usize;
    let bottom = (word(5) as usize)
        .saturating_sub(top)
        .min(factor.snap_edge(160).unwrap() as usize);
    let mut dark = 0;
    for y in top..bottom {
        for x in left..right {
            let i = offset + y * stride + x * 4;
            let pixel = u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
            if [14, 15, 16].into_iter().all(|n| {
                let mask = word(n);
                ((pixel & mask) >> mask.trailing_zeros()) < 128
            }) {
                dark += 1;
            }
        }
    }
    dark
}

#[test]
fn fresh_bottom_panel_has_readable_scaled_menus_and_preserves_saved_panel_choices() {
    use hexface::desktop_bus::BusValue as V;
    use hexface::desktop_panel::{PanelItems, layout::PanelEdge};
    let mut f = Fixture::new();
    f.start(180);
    let native = wm_contracts_support::fakes::FakeSession::open_name(&f.server.name());
    let status = f.directory.join("presentation.json");
    let config = f.directory.join("scales.json");
    let panel_status = status.with_extension("panel-status.json");
    let _host = spawn(&f, "--session", &status);
    f.until("new default panel is ready", |_| {
        read(&panel_status).is_some_and(|v| v["components"][0]["layout"]["edge"] == "bottom")
    });
    for (n, d) in SCALES.into_iter().take(5) {
        policy(&f, &native, n, d);
        let factor = ScaleFactor::new(n, d).unwrap();
        let thickness = factor.snap_edge(56).unwrap();
        f.until(
            "bottom panel preserves logical size at current density",
            |f| {
                let Some(v) = read(&panel_status) else {
                    return false;
                };
                let c = &v["components"][0];
                if !scale(&c["panel"], n, d)
                    || c["layout"]["edge"] != "bottom"
                    || c["layout"]["icon_size"] != 32
                {
                    return false;
                }
                // The final section contains Hide and the panel drag handle.
                // The panel window can have the right size while clipping both.
                let Some(edge) = c["sections"].as_array().and_then(|s| s.last()) else {
                    return false;
                };
                let right =
                    edge[0].as_i64().unwrap_or_default() + edge[2].as_i64().unwrap_or_default();
                // Widget allocations cover the final partial logical pixel.
                let logical_width = (1280 * d).div_ceil(n);
                if right <= 1 || right > i64::from(logical_width) {
                    return false;
                }
                let Some(id) = c["panel"]["id"].as_u64() else {
                    return false;
                };
                let peer = f.x.peer_window(id as u32).unwrap();
                let g = f.x.query_window_geometry(peer).unwrap().geometry;
                let origin =
                    f.x.translate_window_coordinates(peer, f.root(), 0, 0)
                        .unwrap();
                i64::from(g.height) == thickness && i64::from(origin.y) + i64::from(g.height) == 800
            },
        );
        let root = f.root();
        let children = f.x.query_window_tree(root).unwrap().children;
        let before: std::collections::BTreeSet<_> = children
            .into_iter()
            .filter_map(|peer| {
                f.x.query_window_attributes(peer)
                    .ok()
                    .filter(|a| a.map_state == X11WindowMapState::Viewable)
                    .map(|_| peer.id())
            })
            .collect();
        let reply = f
            .bus()
            .call(
                "org.xfce.Panel",
                "/org/xfce/Panel",
                "org.xfce.Panel",
                "PluginEvent",
                vec![
                    V::String("applicationsmenu".into()),
                    V::String("popup".into()),
                    V::Variant(Box::new(V::Bool(false))),
                ],
            )
            .unwrap();
        assert_eq!(
            reply.kind,
            hexface::desktop_bus::BusMessageKind::MethodReturn
        );
        let mut popup = None;
        f.until("large native menu has visible caption pixels", |f| {
            for peer in f.x.query_window_tree(f.root()).unwrap().children {
                if before.contains(&peer.id())
                    || !f.x.query_window_attributes(peer).is_ok_and(|a| {
                        a.map_state == X11WindowMapState::Viewable
                            && a.override_redirect
                            && !a.input_only
                    })
                {
                    continue;
                }
                if let Ok(g) = f.x.query_window_geometry(peer) {
                    if g.geometry.width > 100 && g.geometry.height > 100 {
                        popup = Some(peer.id());
                        return true;
                    }
                }
            }
            false
        });
        let popup = popup.unwrap();
        let peer = f.x.peer_window(popup).unwrap();
        let panel_top = 800 - thickness;
        // Compare actual X11 pixels, including when the menu must scroll to fit.
        // A logical workarea used directly here leaves a gap below the menu.
        f.until(&format!("Start menu touches the panel at {n}/{d}"), |f| {
            let g = f.x.query_window_geometry(peer).unwrap().geometry;
            let origin =
                f.x.translate_window_coordinates(peer, f.root(), 0, 0)
                    .unwrap();
            origin.y >= 0 && i64::from(origin.y) + i64::from(g.height) == panel_top
        });
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            menu_text_pixels(&f, popup, factor) > 100,
            "menu captions not visible at {n}/{d}"
        );
        f.server.tool_ok("xdotool", &["key", "Escape"]);
        f.until("menu closes before density changes", |_| {
            read(&panel_status).is_some_and(|v| v["components"][0]["applications"]["open"] == false)
        });
    }
    // With a non-default scale policy, a double-click on Computer still
    // launches one file manager using the desktop's config.
    f.server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            "108",
            "148",
            "click",
            "--repeat",
            "2",
            "--delay",
            "95",
            "1",
        ],
    );
    f.until("Computer opens at 200%", |f| {
        visible(f, "Hexface Thunar").is_some()
    });
    f.server.tool_ok("xdotool", &["key", "alt+F4"]);
    f.until("a single close dismisses Thunar", |f| {
        visible(f, "Hexface Thunar").is_none()
    });
    // Explicit user choices remain independent of defaults for newly created panel records.
    let path = PanelItems::path_for(&config);
    let mut items = PanelItems::load(&path).unwrap();
    let panel = items.panel_mut("DUMMY0").unwrap();
    panel.layout.edge = PanelEdge::Top;
    panel.layout.icon_size = 18;
    panel.height = Some(32);
    items.save(&path).unwrap();
    f.until("saved user panel placement and sizes are retained", |_| {
        read(&panel_status).is_some_and(|v| {
            let c = &v["components"][0];
            c["layout"]["edge"] == "top"
                && c["layout"]["icon_size"] == 18
                && c["panel_bounds"][1] == 0
                && c["panel_bounds"][3] == 64
        })
    });
}

#[test]
fn notifications_follow_output_policy_hotplug_and_shared_dismissal() {
    use hexface::desktop_bus::BusValue as V;
    use hexface::xfconf::{XfconfChannel, XfconfValue};
    const NAME: &str = "org.freedesktop.Notifications";
    fn copies(f: &Fixture) -> Vec<(u32, i32)> {
        let output = wm_contracts_support::fakes::tool_on(
            &f.server.name(),
            "xdotool",
            &["search", "--onlyvisible", "--name", "Output fixture"],
        );
        let mut windows = vec![];
        for xid in String::from_utf8_lossy(&output.stdout).lines() {
            let info = wm_contracts_support::fakes::tool_on(
                &f.server.name(),
                "xdotool",
                &["getwindowgeometry", "--shell", xid],
            );
            if let Some(x) = String::from_utf8_lossy(&info.stdout)
                .lines()
                .find_map(|l| l.strip_prefix("X=")?.parse::<i32>().ok())
            {
                windows.push((xid.parse().unwrap(), x));
            }
        }
        windows.sort_by_key(|w| w.1);
        windows
    }
    let mut f = Fixture::new();
    let attach = [
        "--output", "DUMMY1", "--mode", "640x480", "--pos", "1280x0", "--fb", "1920x800",
    ];
    f.server
        .tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    f.server.tool_ok("xrandr", &attach);
    f.server
        .tool_ok("xrandr", &["--output", "DUMMY0", "--primary"]);
    f.start(90);
    let _host = spawn(&f, "--notifications", &f.directory.join("alerts.json"));
    f.until("service ready", |f| f.bus().get_name_owner(NAME).is_ok());
    let mut settings = XfconfChannel::connect(f.bus(), "xfce4-notifyd").unwrap();
    let mut target = |name: &str| {
        settings
            .set("/show-notifications-on", XfconfValue::String(name.into()))
            .unwrap()
    };
    let mut bus = f.bus();
    let mut notify = |id| {
        let reply = bus
            .call(
                NAME,
                "/org/freedesktop/Notifications",
                NAME,
                "Notify",
                vec![
                    V::String("Fixture".into()),
                    V::U32(id),
                    V::String(String::new()),
                    V::String("Output fixture".into()),
                    V::String("Moving".into()),
                    V::Array {
                        element_signature: "s".into(),
                        values: vec![],
                    },
                    V::Array {
                        element_signature: "{sv}".into(),
                        values: vec![],
                    },
                    V::I32(0),
                ],
            )
            .unwrap();
        let [V::U32(id)] = reply.body.as_slice() else {
            panic!("{reply:?}")
        };
        *id
    };
    f.server.tool_ok("xdotool", &["mousemove", "1450", "200"]);
    let id = notify(0);
    f.until(
        "secondary active",
        |f| matches!(&copies(f)[..],[(_,x)] if *x>=1280),
    );
    target("primary-monitor");
    f.until(
        "primary only",
        |f| matches!(&copies(f)[..],[(_,x)] if *x<1280),
    );
    let dock = f.window(0, 0, false);
    let kind = atom(&mut f.x, b"_NET_WM_WINDOW_TYPE_DOCK").id();
    f.put(dock, b"_NET_WM_WINDOW_TYPE", b"ATOM", &[kind]);
    let xid = copies(&f)[0].0;
    for height in [42, 76, 0] {
        f.put(
            dock,
            b"_NET_WM_STRUT_PARTIAL",
            b"CARDINAL",
            &[0, 0, height, 0, 0, 0, 0, 0, 0, 1279, 0, 0],
        );
        if height == 42 {
            // Docks reserve space but do not join the normal task list.
            f.x.map_window(dock).unwrap();
            f.x.synchronize().unwrap();
        }
        f.until("live bubble follows the changing dock", |f| {
            let p = f.x.peer_window(xid).unwrap();
            let root = f.root();
            let origin = f.x.translate_window_coordinates(p, root, 0, 0).unwrap();
            i32::from(origin.y) == height as i32 + 8
        });
    }
    target("all-monitors");
    let both = |f: &mut Fixture| matches!(&copies(f)[..],[(_,x),(_,y)] if *x<1280 && *y>=1280);
    f.until("both monitors", both);
    f.server.tool_ok(
        "xrandr",
        &["--output", "DUMMY1", "--off", "--fb", "1280x800"],
    );
    assert_eq!(notify(id), id);
    f.until(
        "primary survives replacement",
        |f| matches!(&copies(f)[..],[(_,x)] if *x<1280),
    );
    f.server.tool_ok("xrandr", &attach);
    f.until("cloned again", both);
    let second = copies(&f)[1].0;
    f.server.tool_ok(
        "xdotool",
        &[
            "mousemove",
            "--window",
            &second.to_string(),
            "50",
            "20",
            "click",
            "1",
        ],
    );
    f.until("one dismissal removes both copies", |f| {
        copies(f).is_empty()
    });
}
