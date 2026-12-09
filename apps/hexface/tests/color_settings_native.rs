//! Module: hexface.tests.color_settings_native
//! Purpose: Observe owned external metadata, native editing and actual managed/unmanaged pixels.
//! Created: 2026-12-08
//! Architecture: Private Xorg/D-Bus and temporary configuration use independent SDK/protocol readers.
extern crate hexface as hex_toolkit;
#[path = "support/color_fixture.rs"]
mod data;
#[path = "support/color_gamma.rs"]
mod wire;
mod wm_contracts_support;
use hexface::color_policy::*;
use hexface::surface::{CpuSurface, RgbaPixel};
use hexface::x11::*;
use std::{
    fs,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};
use wm_contracts_support::*;
fn setup() -> Fixture {
    let f = Fixture::new();
    f.server.tool_ok(
        "xrandr",
        &["--output", "DUMMY0", "--mode", "640x480", "--fb", "640x480"],
    );
    f
}
fn store(f: &Fixture) -> ColorStore {
    ColorStore::for_config(&f.directory.join("scales.json"))
}
fn publisher(f: &Fixture) -> ColorPublisher {
    ColorPublisher::connect(&f.server.name(), &f.directory.join("scales.json")).unwrap()
}
fn publication(f: &Fixture, p: &mut ColorPublisher, value: bool) {
    let base = f.application("--panel");
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_hextk-desktop-session"));
    for (key, value) in base.get_envs() {
        if let Some(value) = value {
            command.env(key, value);
        }
    }
    let result = command
        .args([
            "--color-publication",
            if value { "true" } else { "false" },
            "--display",
            &f.server.name(),
            "--config",
        ])
        .arg(f.directory.join("scales.json"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let receipt: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(receipt["external_metadata"], value);
    p.reconcile().unwrap();
}

fn state(f: &Fixture) -> serde_json::Value {
    let mut c = ColorClient::connect(&f.server.name(), "metadata-fixture").unwrap();
    c.refresh().unwrap();
    c.current.unwrap().plan.external_status.clone()
}
fn root_bytes(f: &mut Fixture, name: &[u8], kind: &[u8]) -> Option<Vec<u8>> {
    let root = f.root();
    let property = atom(&mut f.x, name);
    let kind = atom(&mut f.x, kind);
    f.x.get_property(root, property, Some(kind), 0, 4096, false)
        .unwrap()
        .data
        .map(|d| d.encoded().to_vec())
}
fn import(f: &Fixture, name: &str, bytes: Vec<u8>) -> u32 {
    let path = f.directory.join(name);
    fs::write(&path, bytes).unwrap();
    store(f).import(&path, name).unwrap()
}
fn assign(f: &Fixture, p: &mut ColorPublisher, id: u32) {
    let live = p.outputs().unwrap();
    store(f)
        .edit(|c| {
            let d = c.device_for_edit(&live, "DUMMY0")?;
            c.assign(d, id, true)
        })
        .unwrap();
    p.reconcile().unwrap();
}
#[test]
fn publishes_typed_root_and_randr_working_targets_with_xinerama_indices_and_noop_suppression() {
    let mut f = setup();
    f.server
        .tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    f.server.tool_ok(
        "xrandr",
        &[
            "--output", "DUMMY1", "--mode", "640x480", "--pos", "640x0", "--fb", "1280x480",
        ],
    );
    let mut p = publisher(&f);
    publication(&f, &mut p, true);
    assert_eq!(state(&f)["state"], "published");
    let expected = working_srgb_icc();
    assert_eq!(
        root_bytes(&mut f, b"_ICC_PROFILE", b"CARDINAL").unwrap(),
        expected
    );
    assert_eq!(
        root_bytes(&mut f, b"_ICC_PROFILE_1", b"CARDINAL").unwrap(),
        expected
    );
    assert!(root_bytes(&mut f, b"_ICC_PROFILE_0", b"CARDINAL").is_none());
    assert_eq!(
        root_bytes(&mut f, b"_ICC_PROFILE_IN_X_VERSION", b"STRING").unwrap(),
        b"4"
    );
    let outputs = f.x.discover_outputs(&Default::default()).unwrap().outputs;
    assert_eq!(outputs.len(), 2);
    for output in outputs {
        assert_eq!(output.icc.bytes.as_ref(), expected);
    }
    let token = p.token;
    assert!(!p.reconcile().unwrap());
    assert_eq!(p.token, token);
    f.server.tool_ok(
        "xrandr",
        &["--output", "DUMMY1", "--off", "--fb", "640x480"],
    );
    p.reconcile().unwrap();
    assert!(root_bytes(&mut f, b"_ICC_PROFILE_1", b"CARDINAL").is_none());
    publication(&f, &mut p, false);
    assert!(root_bytes(&mut f, b"_ICC_PROFILE", b"CARDINAL").is_none());
    assert!(root_bytes(&mut f, b"_ICC_PROFILE_IN_X_VERSION", b"STRING").is_none());
}
#[test]
fn foreign_invalid_root_metadata_is_preserved_and_recovery_requires_explicit_handoff() {
    let mut f = setup();
    let root = f.root();
    let prop = atom(&mut f.x, b"_ICC_PROFILE");
    let cardinal = atom(&mut f.x, b"CARDINAL");
    f.x.change_peer_property(
        root,
        prop,
        cardinal,
        &X11PropertyData::from_bytes(b"invalid ICC".to_vec()).unwrap(),
    )
    .unwrap();
    f.x.synchronize().unwrap();
    let mut p = publisher(&f);
    publication(&f, &mut p, true);
    assert_eq!(state(&f)["state"], "blocked");
    assert!(state(&f).to_string().contains("foreign-rejected-profile"));
    assert_eq!(
        root_bytes(&mut f, b"_ICC_PROFILE", b"CARDINAL").unwrap(),
        b"invalid ICC"
    );
    f.x.delete_property(root, prop).unwrap();
    f.x.synchronize().unwrap();
    p.reconcile().unwrap();
    assert_eq!(state(&f)["state"], "blocked");
    publication(&f, &mut p, false);
    publication(&f, &mut p, true);
    assert_eq!(state(&f)["state"], "published");
    let foreign = b"changed by external manager".to_vec();
    f.x.change_peer_property(
        root,
        prop,
        cardinal,
        &X11PropertyData::from_bytes(foreign.clone()).unwrap(),
    )
    .unwrap();
    f.x.synchronize().unwrap();
    p.reconcile().unwrap();
    assert_eq!(state(&f)["state"], "blocked");
    drop(p);
    assert_eq!(
        root_bytes(&mut f, b"_ICC_PROFILE", b"CARDINAL").unwrap(),
        foreign
    );
}
#[test]
fn foreign_randr_profile_and_foreign_selection_are_never_overwritten() {
    let mut f = setup();
    let mut p = publisher(&f);
    let id = p.outputs().unwrap()[0].id;
    let mut probe = wire::GammaProbe::new(&f.server.name());
    probe.output_icc(id, b"bad RandR ICC");
    publication(&f, &mut p, true);
    assert_eq!(state(&f)["state"], "blocked");
    assert!(state(&f).to_string().contains("foreign-rejected-profile"));
    assert!(root_bytes(&mut f, b"_ICC_PROFILE", b"CARDINAL").is_none());
    let selection = atom(&mut f.x, b"_HEXFACE_ICC_PUBLICATION_S0");
    let window = f.window(0, 0, true);
    f.x.set_selection_owner(selection, Some(window), 0).unwrap();
    f.x.synchronize().unwrap();
    p.reconcile().unwrap();
    assert_eq!(state(&f)["state"], "foreign-owner");
    drop(p);
    assert_eq!(
        f.x.get_selection_owner(selection)
            .unwrap()
            .window
            .unwrap()
            .id(),
        window.id()
    );
    assert_eq!(
        f.x.discover_outputs(&Default::default()).unwrap().outputs[0]
            .icc
            .bytes
            .as_ref(),
        b"bad RandR ICC"
    );
}
#[test]
fn invalid_native_assignment_is_not_published_as_a_successful_fallback() {
    let mut f = setup();
    let id = import(&f, "display.icc", data::profile(None, 0));
    let mut p = publisher(&f);
    assign(&f, &mut p, id);
    publication(&f, &mut p, true);
    assert!(root_bytes(&mut f, b"_ICC_PROFILE", b"CARDINAL").is_some());
    fs::remove_file(store(&f).profile_path(id)).unwrap();
    p.reconcile().unwrap();
    assert_eq!(state(&f)["invalid_outputs"].as_array().unwrap().len(), 1);
    assert!(root_bytes(&mut f, b"_ICC_PROFILE", b"CARDINAL").is_none());
    let mut client = ColorClient::connect(&f.server.name(), "rejected").unwrap();
    client.refresh().unwrap();
    assert!(
        client.current.unwrap().plan.outputs[0]
            .state
            .starts_with("unavailable:")
    );
}
#[test]
fn editor_rejects_stale_catalog_changed_output_and_assigned_deletion_without_mutation() {
    let mut f = setup();
    let editor = ColorEditor::new(&f.server.name(), &f.directory.join("scales.json")).unwrap();
    let baseline = editor.observe().unwrap();
    let id = import(&f, "one.icc", data::profile(None, 0));
    let bytes = fs::read(&store(&f).catalog).unwrap();
    assert!(
        editor
            .apply(&baseline, &ColorEdit::Reset("DUMMY0".into()))
            .unwrap_err()
            .to_string()
            .contains("changed")
    );
    assert_eq!(fs::read(&store(&f).catalog).unwrap(), bytes);
    let baseline = editor.observe().unwrap();
    editor
        .apply(
            &baseline,
            &ColorEdit::Assign {
                output: "DUMMY0".into(),
                profile: id,
                default: true,
            },
        )
        .unwrap();
    let before = editor.observe().unwrap();
    assert!(
        editor
            .apply(&before, &ColorEdit::DeleteProfile(id))
            .is_err()
    );
    let output = f.x.discover_outputs(&Default::default()).unwrap().outputs[0].id;
    f.x.set_output_scale(output, hexface::ScaleFactor::new(2, 1).unwrap())
        .unwrap();
    f.x.synchronize().unwrap();
    assert!(
        editor
            .apply(&before, &ColorEdit::Reset("DUMMY0".into()))
            .unwrap_err()
            .to_string()
            .contains("scale")
    );
}
fn read(path: &Path) -> serde_json::Value {
    fs::read(path)
        .ok()
        .and_then(|v| serde_json::from_slice(&v).ok())
        .unwrap_or_default()
}
fn widget(path: &Path, name: &str) -> serde_json::Value {
    read(path)["dialogs"][0]["widgets"]
        .as_array()
        .and_then(|a| a.iter().find(|w| w["name"] == name))
        .cloned()
        .unwrap_or_default()
}
fn focus(f: &mut Fixture, path: &Path, name: &str) {
    for _ in 0..40 {
        let before = read(path)["dialogs"][0]["focus_owner"].clone();
        if before == name {
            return;
        }
        f.server.tool_ok("xdotool", &["key", "Tab"]);
        let end = Instant::now() + Duration::from_secs(3);
        while read(path)["dialogs"][0]["focus_owner"] == before {
            assert!(
                Instant::now() < end,
                "Tab did not advance from {before}: {}",
                read(path)
            );
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    panic!("Cannot focus {name}: {}", read(path));
}

fn activate(f: &mut Fixture, path: &Path, name: &str) {
    focus(f, path, name);
    f.server.tool_ok("xdotool", &["key", "Return"]);
}
fn wait_text(f: &mut Fixture, path: &Path, name: &str, text: &str) {
    f.until(text, |_| {
        widget(path, name)["text"]
            .as_str()
            .is_some_and(|s| s.contains(text))
    });
}
#[test]
fn native_keyboard_import_default_remove_delete_and_restart_preserve_intent_at_double_density() {
    let mut f = setup();
    f.start(180);
    let mut scales = hexface::display_scaling::OutputScaleConfig::default();
    scales
        .set("DUMMY0", Some(hexface::ScaleFactor::new(2, 1).unwrap()))
        .unwrap();
    scales.save(&f.directory.join("scales.json")).unwrap();
    let output = f.x.discover_outputs(&Default::default()).unwrap().outputs[0].id;
    f.x.set_output_scale(output, hexface::ScaleFactor::new(2, 1).unwrap())
        .unwrap();
    f.x.synchronize().unwrap();
    let mut p = publisher(&f);
    p.reconcile().unwrap();
    let source = f.directory.join("import.icc");
    fs::write(&source, b"unsupported ICC").unwrap();
    let path = f.directory.join("color-ui.json");
    let mut process = Process(
        f.application("--color-settings")
            .args(["--duration", "150", "--status-file"])
            .arg(&path)
            .stdout(Stdio::null())
            .stderr(fs::File::create(f.directory.join("color-ui.log")).unwrap())
            .spawn()
            .unwrap(),
    );
    wait_text(&mut f, &path, "color-status", "Loaded");
    let id = read(&path)["dialogs"][0]["id"]
        .as_u64()
        .unwrap()
        .to_string();
    f.server.tool_ok("xdotool", &["windowfocus", "--sync", &id]);
    focus(&mut f, &path, "color-file");
    f.server.tool_ok(
        "xdotool",
        &[
            "type",
            "--clearmodifiers",
            "--delay",
            "20",
            source.to_str().unwrap(),
        ],
    );
    let end = Instant::now() + Duration::from_secs(10);
    while widget(&path, "color-file")["text"] != source.to_str().unwrap() {
        if Instant::now() >= end {
            panic!(
                "Typed path not captured: {}; log {}",
                read(&path),
                fs::read_to_string(f.directory.join("color-ui.log")).unwrap_or_default()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    activate(&mut f, &path, "color-import");
    wait_text(&mut f, &path, "color-status", "Reload to retry");
    assert!(!store(&f).catalog.exists());
    assert_eq!(
        widget(&path, "color-file")["text"],
        source.to_str().unwrap()
    );
    fs::write(&source, data::profile(None, 0)).unwrap();
    activate(&mut f, &path, "color-import");
    wait_text(&mut f, &path, "color-status", "Saved revision");
    activate(&mut f, &path, "color-default");
    f.until("assigned default saved", |f| {
        store(f)
            .load()
            .is_ok_and(|c| c.devices.first().is_some_and(|d| d.default.is_some()))
    });
    p.reconcile().unwrap();
    wait_text(
        &mut f,
        &path,
        "color-status",
        "observed by the policy owner",
    );
    assert_eq!(read(&path)["dialogs"][0]["scale"]["numerator"], 2);
    f.server.tool_ok("xdotool", &["key", "Escape"]);
    f.until("color window closed", |_| {
        process.0.try_wait().unwrap().is_some()
    });
    let mut restarted = Process(
        f.application("--color-settings")
            .args(["--duration", "90", "--status-file"])
            .arg(&path)
            .stdout(Stdio::null())
            .stderr(fs::File::create(f.directory.join("color-ui-restart.log")).unwrap())
            .spawn()
            .unwrap(),
    );
    wait_text(&mut f, &path, "color-status", "Loaded");
    assert!(
        widget(&path, "color-details")["text"]
            .as_str()
            .unwrap()
            .contains("default")
    );
    let id = read(&path)["dialogs"][0]["id"]
        .as_u64()
        .unwrap()
        .to_string();
    f.server.tool_ok("xdotool", &["windowfocus", "--sync", &id]);
    activate(&mut f, &path, "color-remove");
    f.until("assignment removed", |f| {
        store(f)
            .load()
            .is_ok_and(|c| c.devices[0].profiles.is_empty())
    });
    wait_text(&mut f, &path, "color-status", "Saved revision");
    activate(&mut f, &path, "color-delete");
    wait_text(&mut f, &path, "color-status", "Confirm deletion");
    activate(&mut f, &path, "color-delete");
    f.until("import deleted", |f| {
        store(f).load().is_ok_and(|c| c.profiles.is_empty())
    });
    f.server.tool_ok("xdotool", &["key", "Escape"]);
    f.until("restarted dialog closed", |_| {
        restarted.0.try_wait().unwrap().is_some()
    });
}

fn paint(f: &mut Fixture, w: X11Window, pixel: RgbaPixel) {
    let dimensions = hexface::PixelDimensions::new(280, 160).unwrap();
    let surface = CpuSurface::new(dimensions, pixel).unwrap();
    let (gc, _) = f.x.create_graphics_context(w).unwrap();
    f.x.upload_surface(w, gc, &surface, X11ImagePosition::default())
        .unwrap();
    f.x.free_graphics_context(gc).unwrap();
    f.x.synchronize().unwrap();
}
fn pixel(f: &mut Fixture, id: u32, x: i16, y: i16) -> RgbaPixel {
    let peer = f.x.peer_window(id).unwrap();
    f.x.read_image(
        peer,
        X11WindowGeometry {
            x,
            y,
            width: 1,
            height: 1,
        },
    )
    .unwrap()
    .pixel(0, 0)
    .unwrap()
}
#[test]
fn aware_and_unaware_external_clients_remain_distinct_under_one_native_final_stage() {
    let mut f = setup();
    let device = import(&f, "device.icc", data::profile(None, 0));
    let mut p = publisher(&f);
    assign(&f, &mut p, device);
    publication(&f, &mut p, true);
    let target =
        hexface::icc::IccProfile::parse(&root_bytes(&mut f, b"_ICC_PROFILE", b"CARDINAL").unwrap())
            .unwrap();
    let source = hexface::color::ProfiledColor::from_pixel(
        RgbaPixel::new(100, 180, 100, 255),
        hexface::color::RgbProfile::DisplayP3,
    );
    let expected = store(&f)
        .load_profile(&store(&f).load().unwrap().profiles[0])
        .unwrap()
        .profile()
        .from_color(source)
        .unwrap()
        .channels
        .map(|v| (v * 255.0).round() as u8);
    let normalized = target
        .from_color(source)
        .unwrap()
        .channels
        .map(|v| (v * 255.0).round() as u8);
    f.start(90);
    let aware = f.window(30, 50, true);
    let unaware = f.window(340, 50, true);
    f.x.map_window(aware).unwrap();
    f.x.map_window(unaware).unwrap();
    paint(
        &mut f,
        aware,
        RgbaPixel::new(normalized[0], normalized[1], normalized[2], 255),
    );
    paint(&mut f, unaware, RgbaPixel::new(100, 180, 100, 255));
    let mut result = None;
    f.until(
        "external target normalized once before native device encoding",
        |f| {
            let status = f.root_words(hexface::compositor::STATUS);
            let Some(output) = status.get(3) else {
                return false;
            };
            let a = pixel(f, *output, 50, 70);
            let b = pixel(f, *output, 360, 70);
            if a.red.abs_diff(expected[0]) <= 2
                && a.green.abs_diff(expected[1]) <= 2
                && a.blue.abs_diff(expected[2]) <= 2
                && a.red.abs_diff(b.red) >= 3
            {
                result = Some((a, b));
                true
            } else {
                false
            }
        },
    );
    assert!(result.is_some());
    assert!(
        state(&f)["application_awareness"]
            .as_str()
            .unwrap()
            .contains("unknown")
    );
}
#[test]
fn foreign_policy_owner_makes_editor_read_only_and_restores_access_after_release() {
    let mut f = setup();
    let mut foreign =
        ColorPublisher::connect(&f.server.name(), &f.directory.join("other.json")).unwrap();
    foreign.reconcile().unwrap();
    let editor = ColorEditor::new(&f.server.name(), &f.directory.join("scales.json")).unwrap();
    let before = editor.observe().unwrap();
    assert!(!before.writable);
    assert!(
        editor
            .apply(
                &before,
                &ColorEdit::Import(f.directory.join("anything.icc"))
            )
            .unwrap_err()
            .to_string()
            .contains("Another configuration")
    );
    assert!(!store(&f).catalog.exists());
    let path = f.directory.join("readonly.json");
    let _app = Process(
        f.application("--color-settings")
            .args(["--duration", "60", "--status-file"])
            .arg(&path)
            .stdout(Stdio::null())
            .stderr(fs::File::create(f.directory.join("readonly.log")).unwrap())
            .spawn()
            .unwrap(),
    );
    wait_text(&mut f, &path, "color-status", "Read only");
    assert_eq!(widget(&path, "color-import")["sensitive"], false);
    drop(foreign);
    f.until(
        "color edit access recovered after foreign owner exit",
        |_| widget(&path, "color-import")["sensitive"] == true,
    );
}
#[test]
fn deletion_refuses_a_replaced_profile_directory_and_keeps_catalog_and_foreign_file() {
    let f = setup();
    let id = import(&f, "one.icc", data::profile(None, 0));
    let editor = ColorEditor::new(&f.server.name(), &f.directory.join("scales.json")).unwrap();
    let before = editor.observe().unwrap();
    let s = store(&f);
    let moved = f.directory.join("moved-assets");
    fs::rename(&s.assets, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &s.assets).unwrap();
    assert!(
        editor
            .apply(&before, &ColorEdit::DeleteProfile(id))
            .is_err()
    );
    assert!(moved.join(format!("profile-{id}.icc")).exists());
    assert_eq!(s.load().unwrap(), before.catalog);
}
