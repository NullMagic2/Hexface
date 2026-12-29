//! Module: hexface.tests.color_render_native
//! Purpose: Observe final desktop pixels, output transitions and exclusive calibration handoff.
//! Created: 2026-12-08
//! Architecture: Private Xorg/D-Bus fixtures expose raw working windows, composed scanout and
//! independent RandR readback. GPU checks use only the explicitly selected software Vulkan ICD.
extern crate hexface as hex_toolkit;
#[path = "support/color_fixture.rs"]
mod data;
#[path = "support/color_gamma.rs"]
mod gamma;
mod wm_contracts_support;
use hexface::PixelDimensions;
use hexface::color_policy::*;
use hexface::compositor::*;
use hexface::surface::{CpuSurface, RgbaPixel};
use hexface::x11::*;
use std::{
    fs,
    time::{Duration, Instant},
};
use wm_contracts_support::*;
fn color_cli(f: &Fixture, arguments: &[&str]) -> serde_json::Value {
    let environment = f.application("--panel");
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_hextk-desktop-session"));
    for (key, value) in environment.get_envs() {
        if let Some(value) = value {
            command.env(key, value);
        }
    }
    let result = command
        .args(["--display", &f.server.name(), "--config"])
        .arg(f.directory.join("scales.json"))
        .args(arguments)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}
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
fn import(f: &Fixture, bytes: Vec<u8>) -> u32 {
    let p = f.directory.join("source.icc");
    fs::write(&p, bytes).unwrap();
    store(f).import(&p, "Test").unwrap()
}
fn assign(f: &Fixture, p: &mut ColorPublisher, name: &str, id: u32, mode: CalibrationMode) {
    let live = p.outputs().unwrap();
    store(f)
        .edit(|c| {
            let d = c.device_for_edit(&live, name)?;
            c.assign(d, id, true)?;
            c.devices
                .iter_mut()
                .find(|d0| d0.id == d)
                .unwrap()
                .calibration = mode;
            Ok(())
        })
        .unwrap();
    p.reconcile().unwrap();
}
fn preferences() -> CompositorPreferences {
    CompositorPreferences {
        enabled: true,
        vblank: Vblank::Off,
        frame_shadow: false,
        dock_shadow: false,
        popup_shadow: false,
        unredirect: false,
        ..Default::default()
    }
}
fn fill(f: &mut Fixture, w: X11Window, pixel: RgbaPixel) {
    let d = f.x.query_window_geometry(f.peer(w)).unwrap().geometry;
    let pixels = CpuSurface::new(
        PixelDimensions::new(d.width.into(), d.height.into()).unwrap(),
        pixel,
    )
    .unwrap();
    let (gc, _) = f.x.create_graphics_context(w).unwrap();
    f.x.upload_surface(w, gc, &pixels, X11ImagePosition::default())
        .unwrap();
    f.x.free_graphics_context(gc).unwrap();
    f.x.synchronize().unwrap();
}
fn pixel(f: &mut Fixture, w: u32, x: i16, y: i16) -> RgbaPixel {
    let peer = f.x.peer_window(w).unwrap();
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
fn marker(f: &mut Fixture) -> serde_json::Value {
    let root = f.root();
    let a = atom(&mut f.x, b"_HEXFACE_COLOR_PRESENTATION");
    let t = atom(&mut f.x, b"UTF8_STRING");
    f.x.get_property(root, a, Some(t), 0, 4096, false)
        .ok()
        .and_then(|r| r.data)
        .and_then(|d| serde_json::from_slice(d.encoded()).ok())
        .unwrap_or(serde_json::Value::Null)
}
fn settle(
    f: &mut Fixture,
    c: &mut DesktopCompositor,
    mut condition: impl FnMut(&mut Fixture, &DesktopCompositor) -> bool,
) {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        c.tick(&preferences()).unwrap();
        if condition(f, c) {
            break;
        }
        assert!(
            Instant::now() < end,
            "color did not converge: {}",
            marker(f)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn ready(f: &mut Fixture, c: &mut DesktopCompositor, token: PolicyToken) {
    settle(f, c, |f, _| {
        marker(f)["token"] == serde_json::json!(token.words()) && marker(f)["state"] == "complete"
    });
}
fn expect(actual: u8, target: u8) {
    assert!(
        (i16::from(actual) - i16::from(target)).abs() <= 2,
        "actual {actual}, expected {target}"
    );
}
/// The longest time that a gauge stays. No other notice has a window.
const GAUGE_MS: i32 = 10_000;

fn gauge_hints() -> Vec<hexface::desktop_bus::BusValue> {
    use hexface::desktop_bus::BusValue as V;
    [("transient", V::Bool(true)), ("value", V::I32(40))]
        .map(|(name, value)| {
            let value = Box::new(V::Variant(Box::new(value)));
            V::DictEntry(Box::new(V::String(name.into())), value)
        })
        .into()
}

#[test]
fn desktop_final_pixels_match_one_cpu_conversion_and_never_modify_working_drawables() {
    let mut f = setup();
    let id = import(&f, data::profile(None, 0));
    let mut p = publisher(&f);
    assign(&f, &mut p, "DUMMY0", id, CalibrationMode::External);
    let w = f.window(30, 40, true);
    f.x.map_window(w).unwrap();
    fill(&mut f, w, RgbaPixel::new(128, 128, 128, 255));
    let mut c = DesktopCompositor::connect(&f.server.name()).unwrap();
    ready(&mut f, &mut c, p.token.unwrap());
    expect(pixel(&mut f, c.output_window(), 50, 60).red, 55);
    assert_eq!(pixel(&mut f, w.id(), 10, 10).red, 128);
    for _ in 0..3 {
        fill(&mut f, w, RgbaPixel::new(128, 128, 128, 255));
        settle(&mut f, &mut c, |f, c| {
            pixel(f, c.output_window(), 50, 60).red < 60
        });
        expect(pixel(&mut f, c.output_window(), 50, 60).red, 55);
    }
    assert_eq!(marker(&mut f)["execution"], serde_json::json!(["cpu"]));
    f.put(w, b"_NET_WM_WINDOW_OPACITY", b"CARDINAL", &[0x80000000]);
    settle(&mut f, &mut c, |f, c| {
        pixel(f, c.output_window(), 50, 60).red.abs_diff(13) <= 2
    });
    expect(pixel(&mut f, c.output_window(), 50, 60).red, 13);
    assert_eq!(pixel(&mut f, w.id(), 10, 10).red, 128);
}
#[test]
fn required_vulkan_final_encodes_real_compositor_tiles_with_the_same_profile() {
    let mut f = setup();
    let id = import(&f, data::profile(None, 0));
    let mut p = publisher(&f);
    assign(&f, &mut p, "DUMMY0", id, CalibrationMode::External);
    assert_eq!(
        color_cli(&f, &["--color-renderer", "gpu"])["renderer"],
        "gpu"
    );
    p.reconcile().unwrap();
    let w = f.window(30, 40, true);
    f.x.map_window(w).unwrap();
    fill(&mut f, w, RgbaPixel::new(128, 128, 128, 255));
    let mut c = DesktopCompositor::connect(&f.server.name()).unwrap();
    ready(&mut f, &mut c, p.token.unwrap());
    expect(pixel(&mut f, c.output_window(), 50, 60).red, 55);
    assert_eq!(marker(&mut f)["execution"], serde_json::json!(["vulkan"]));
    assert_eq!(
        color_cli(&f, &["--color-status"])["presentation"]["execution"],
        serde_json::json!(["vulkan"])
    );
}
#[test]
fn straddled_pixels_use_physical_outputs_and_defer_stale_scale_geometry_and_profile_revisions() {
    let mut f = setup();
    f.server
        .tool_ok("xrandr", &["--addmode", "DUMMY1", "640x480"]);
    f.server.tool_ok(
        "xrandr",
        &[
            "--output", "DUMMY1", "--mode", "640x480", "--pos", "640x0", "--fb", "1280x480",
        ],
    );
    let a = import(&f, data::profile(None, 0));
    let b = import(&f, data::profile(Some(512), 0));
    let mut p = publisher(&f);
    assign(&f, &mut p, "DUMMY0", a, CalibrationMode::External);
    assign(&f, &mut p, "DUMMY1", b, CalibrationMode::External);
    let w = f.window(600, 40, true);
    f.x.map_window(w).unwrap();
    fill(&mut f, w, RgbaPixel::new(128, 128, 128, 255));
    let mut c = DesktopCompositor::connect(&f.server.name()).unwrap();
    ready(&mut f, &mut c, p.token.unwrap());
    expect(pixel(&mut f, c.output_window(), 620, 60).red, 55);
    expect(pixel(&mut f, c.output_window(), 660, 60).red, 119);
    let id = p
        .outputs()
        .unwrap()
        .into_iter()
        .find(|o| o.name == "DUMMY1")
        .unwrap()
        .id;
    let native_id =
        f.x.discover_outputs(&Default::default())
            .unwrap()
            .outputs
            .into_iter()
            .find(|o| o.id.native_id() == id)
            .unwrap()
            .id;
    f.x.set_output_scale(native_id, hexface::ScaleFactor::new(2, 1).unwrap())
        .unwrap();
    f.x.synchronize().unwrap();
    fill(&mut f, w, RgbaPixel::new(129, 129, 129, 255));
    let frames = c.frame_count();
    settle(&mut f, &mut c, |f, _| marker(f)["state"] == "deferred");
    assert_eq!(c.frame_count(), frames);
    p.reconcile().unwrap();
    ready(&mut f, &mut c, p.token.unwrap());
    assert!(c.frame_count() > frames);
    assign(&f, &mut p, "DUMMY1", a, CalibrationMode::External);
    ready(&mut f, &mut c, p.token.unwrap());
    expect(pixel(&mut f, c.output_window(), 660, 60).red, 56);
    f.server.tool_ok(
        "xrandr",
        &["--output", "DUMMY1", "--off", "--fb", "640x480"],
    );
    fill(&mut f, w, RgbaPixel::new(129, 129, 129, 255));
    p.reconcile().unwrap();
    ready(&mut f, &mut c, p.token.unwrap());
    expect(pixel(&mut f, c.output_window(), 620, 60).red, 56);
}
#[test]
fn calibration_uses_absolute_readback_once_relinquishes_external_changes_and_restores_on_release() {
    let f = setup();
    let curve = data::calibration_table(&[0, 12000, 65535]);
    let id = import(&f, data::with_calibration(data::profile(None, 0), curve));
    let mut p = publisher(&f);
    let topology = hexface::display_modes::Randr::connect(&f.server.name())
        .unwrap()
        .snapshot()
        .unwrap();
    let crtc = topology
        .outputs
        .iter()
        .find(|o| o.name == "DUMMY0")
        .unwrap()
        .crtc;
    let mut probe = gamma::GammaProbe::new(&f.server.name());
    let original = probe.read(crtc);
    assign(&f, &mut p, "DUMMY0", id, CalibrationMode::External);
    color_cli(&f, &["--color-calibration", "DUMMY0", "native"]);
    p.reconcile().unwrap();
    let expected = CalibrationCurve::parse(&data::calibration_table(&[0, 12000, 65535]))
        .unwrap()
        .resample(original[0].len())
        .unwrap()
        .channels;
    assert_eq!(probe.read(crtc), expected);
    assert!(!p.reconcile().unwrap());
    assert_eq!(probe.read(crtc), expected);
    let foreign: [Vec<u16>; 3] = std::array::from_fn(|_| {
        (0..original[0].len())
            .map(|n| ((n as u64 * 50000) / (original[0].len() - 1) as u64) as u16)
            .collect()
    });
    probe.write(crtc, &foreign);
    p.reconcile().unwrap();
    assert_eq!(probe.read(crtc), foreign);
    assert!(format!("{:?}", store(&f).load().unwrap()).contains("Native"));
    assign(&f, &mut p, "DUMMY0", id, CalibrationMode::External);
    assert_eq!(probe.read(crtc), foreign);
    assign(&f, &mut p, "DUMMY0", id, CalibrationMode::Native);
    assert_eq!(probe.read(crtc), expected);
    drop(p);
    assert_eq!(probe.read(crtc), foreign);
}
#[test]
fn foreign_calibration_selection_prevents_native_ramp_writes() {
    let mut f = setup();
    let id = import(
        &f,
        data::with_calibration(
            data::profile(None, 0),
            data::calibration_table(&[0, 10000, 65535]),
        ),
    );
    let mut p = publisher(&f);
    let crtc = hexface::display_modes::Randr::connect(&f.server.name())
        .unwrap()
        .snapshot()
        .unwrap()
        .outputs
        .iter()
        .find(|o| o.name == "DUMMY0")
        .unwrap()
        .crtc;
    let mut probe = gamma::GammaProbe::new(&f.server.name());
    let before = probe.read(crtc);
    let selection = atom(&mut f.x, b"_HEXFACE_CALIBRATION_S0");
    let w = f.window(0, 0, true);
    f.x.set_selection_owner(selection, Some(w), 0).unwrap();
    f.x.synchronize().unwrap();
    assign(&f, &mut p, "DUMMY0", id, CalibrationMode::Native);
    assert_eq!(probe.read(crtc), before);
    drop(p);
    assert_eq!(
        f.x.get_selection_owner(selection)
            .unwrap()
            .window
            .unwrap()
            .id(),
        w.id()
    );
    assert_eq!(probe.read(crtc), before);
}
#[test]
fn active_color_policy_starts_final_composition_even_when_effects_are_disabled() {
    let mut f = setup();
    f.set("use_compositing", hexface::xfconf::XfconfValue::Bool(false));
    f.set("popup_opacity", hexface::xfconf::XfconfValue::I32(10));
    let id = import(&f, data::profile(None, 0));
    let mut p = publisher(&f);
    assign(&f, &mut p, "DUMMY0", id, CalibrationMode::External);
    f.start(90);
    let w = f.window(50, 80, false);
    f.map(w);
    fill(&mut f, w, RgbaPixel::new(128, 128, 128, 255));
    f.until(
        "final color stage overrides bypass without changing saved effects preference",
        |f| {
            marker(f)["token"] == serde_json::json!(p.token.unwrap().words())
                && marker(f)["state"] == "complete"
        },
    );
    let selection = atom(&mut f.x, b"_NET_WM_CM_S0");
    assert!(f.x.get_selection_owner(selection).unwrap().window.is_some());
    assert_eq!(
        f.channel.get("/general/use_compositing").unwrap(),
        Some(hexface::xfconf::XfconfValue::Bool(false))
    );
    assert_eq!(pixel(&mut f, w.id(), 10, 10).red, 128);
    let popup = f.window(350, 300, true);
    f.x.map_window(popup).unwrap();
    fill(&mut f, popup, RgbaPixel::new(128, 128, 128, 255));
    f.until(
        "color-only composition does not enable disabled opacity effects",
        |f| {
            let status = f.root_words(STATUS);
            status
                .get(3)
                .is_some_and(|id| pixel(f, *id, 370, 320).red.abs_diff(55) <= 2)
        },
    );
}

#[test]
fn scanout_bypass_is_refused_for_active_profiles_and_restored_after_native_assignment_reset() {
    let mut f = setup();
    let id = import(&f, data::profile(None, 0));
    let mut p = publisher(&f);
    assign(&f, &mut p, "DUMMY0", id, CalibrationMode::External);
    let w = f.window(0, 0, true);
    f.x.configure_window(
        w,
        X11WindowGeometry {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
        },
    )
    .unwrap();
    f.put(w, b"_NET_WM_BYPASS_COMPOSITOR", b"CARDINAL", &[1]);
    f.x.map_window(w).unwrap();
    fill(&mut f, w, RgbaPixel::new(128, 128, 128, 255));
    let mut c = DesktopCompositor::connect(&f.server.name()).unwrap();
    let mut config = preferences();
    config.unredirect = true;
    c.tick(&config).unwrap();
    assert_eq!(f.root_words(STATUS).get(8), Some(&0));
    expect(pixel(&mut f, c.output_window(), 40, 40).red, 55);
    let outputs = p.outputs().unwrap();
    store(&f)
        .edit(|cat| {
            let device = cat.device_for_edit(&outputs, "DUMMY0")?;
            cat.reset(device)
        })
        .unwrap();
    p.reconcile().unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        c.tick(&config).unwrap();
        if f.root_words(STATUS).get(8) == Some(&1) {
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(20));
    }
    assign(&f, &mut p, "DUMMY0", id, CalibrationMode::External);
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        c.tick(&config).unwrap();
        if f.root_words(STATUS).get(8) == Some(&0) {
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(20));
    }
    fill(&mut f, w, RgbaPixel::new(128, 128, 128, 255));
    settle(&mut f, &mut c, |f, c| {
        pixel(f, c.output_window(), 40, 40).red.abs_diff(55) <= 2
    });
}

fn reference_profile(name: &str) -> serde_json::Value {
    let reference: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/color-reference.json")).unwrap();
    reference["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["name"] == name)
        .unwrap()
        .clone()
}

fn reference_bytes(record: &serde_json::Value) -> Vec<u8> {
    record["profile_hex"]
        .as_str()
        .unwrap()
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn reference_pixel(value: &serde_json::Value) -> RgbaPixel {
    RgbaPixel::new(
        value[0].as_u64().unwrap() as u8,
        value[1].as_u64().unwrap() as u8,
        value[2].as_u64().unwrap() as u8,
        255,
    )
}

#[test]
fn desktop_panel_window_dialog_notification_menu_and_tooltip_pixels_match_cmm_golden_strips() {
    let mut f = setup();
    let mut p = publisher(&f);
    let mut c = DesktopCompositor::connect(&f.server.name()).unwrap();
    for target in ["linear", "gamma2", "gamma1"] {
        let reference = reference_profile(target);
        let id = import(&f, reference_bytes(&reference));
        assign(&f, &mut p, "DUMMY0", id, CalibrationMode::External);
        let samples = reference["sources"][0]["samples"].as_array().unwrap();
        let dimensions = PixelDimensions::new(samples.len() as u32, 1).unwrap();
        let mut strip = CpuSurface::new(dimensions, RgbaPixel::BLACK).unwrap();
        for (index, sample) in samples.iter().enumerate() {
            strip
                .set_pixel(index as u32, 0, reference_pixel(&sample["input"]))
                .unwrap();
        }
        for role in [
            "DESKTOP",
            "DOCK",
            "NORMAL",
            "DIALOG",
            "NOTIFICATION",
            "MENU",
            "TOOLTIP",
        ] {
            let window = f.window(20, 40, true);
            f.x.configure_window(
                window,
                X11WindowGeometry {
                    x: 20,
                    y: 40,
                    width: dimensions.width() as u16,
                    height: 1,
                },
            )
            .unwrap();
            let kind = atom(&mut f.x, format!("_NET_WM_WINDOW_TYPE_{role}").as_bytes());
            f.put(window, b"_NET_WM_WINDOW_TYPE", b"ATOM", &[kind.id()]);
            f.x.map_window(window).unwrap();
            let (gc, _) = f.x.create_graphics_context(window).unwrap();
            f.x.upload_surface(window, gc, &strip, X11ImagePosition::default())
                .unwrap();
            f.x.free_graphics_context(gc).unwrap();
            f.x.synchronize().unwrap();
            let before = c.frame_count();
            settle(&mut f, &mut c, |f, c| {
                c.frame_count() > before && marker(f)["state"] == "complete"
            });
            let output = f.x.peer_window(c.output_window()).unwrap();
            let actual =
                f.x.read_image(
                    output,
                    X11WindowGeometry {
                        x: 20,
                        y: 40,
                        width: dimensions.width() as u16,
                        height: 1,
                    },
                )
                .unwrap();
            for (index, sample) in samples.iter().enumerate() {
                let expected = reference_pixel(&sample["expected"]);
                let actual = actual.pixel(index as u32, 0).unwrap();
                for (a, b) in [actual.red, actual.green, actual.blue].into_iter().zip([
                    expected.red,
                    expected.green,
                    expected.blue,
                ]) {
                    assert!(
                        a.abs_diff(b) <= COLOR_SAMPLE_TOLERANCE_RGB8,
                        "{role}/{target} {}: {actual:?} != {expected:?}",
                        sample["input"]
                    );
                }
            }
            let working =
                f.x.read_image(
                    f.peer(window),
                    X11WindowGeometry {
                        x: 0,
                        y: 0,
                        width: dimensions.width() as u16,
                        height: 1,
                    },
                )
                .unwrap();
            assert_eq!(
                working.pixels(),
                strip.pixels(),
                "{role} remains working-space content"
            );
            assert_eq!(marker(&mut f)["capture_stage"], COLOR_CAPTURE_STAGE);
            f.x.destroy_window(window).unwrap();
            f.x.synchronize().unwrap();
        }
    }
}

#[test]
fn same_size_profile_revision_backend_scale_and_owner_loss_retire_live_final_caches() {
    let mut f = setup();
    let original = reference_profile("gamma2");
    let replacement = reference_bytes(&reference_profile("gamma1"));
    assert_eq!(reference_bytes(&original).len(), replacement.len());
    let id = import(&f, reference_bytes(&original));
    let mut p = publisher(&f);
    assign(&f, &mut p, "DUMMY0", id, CalibrationMode::External);
    let window = f.window(30, 40, true);
    f.x.map_window(window).unwrap();
    fill(&mut f, window, RgbaPixel::new(128, 128, 128, 255));
    let mut c = DesktopCompositor::connect(&f.server.name()).unwrap();
    ready(&mut f, &mut c, p.token.unwrap());
    expect(pixel(&mut f, c.output_window(), 50, 60).red, 119);
    let generation = marker(&mut f)["cache"]["generation"].as_u64().unwrap();
    let revision = store(&f).load().unwrap().revision;
    fs::write(store(&f).profile_path(id), replacement).unwrap();
    assert!(
        p.reconcile().unwrap(),
        "same-size exact bytes trigger a native revision"
    );
    assert_eq!(
        store(&f).load().unwrap().revision,
        revision,
        "catalog ID/revision unchanged"
    );
    ready(&mut f, &mut c, p.token.unwrap());
    expect(pixel(&mut f, c.output_window(), 50, 60).red, 55);
    assert!(marker(&mut f)["cache"]["generation"].as_u64().unwrap() > generation);
    color_cli(&f, &["--color-renderer", "gpu"]);
    p.reconcile().unwrap();
    ready(&mut f, &mut c, p.token.unwrap());
    assert_eq!(marker(&mut f)["execution"], serde_json::json!(["vulkan"]));
    assert!(marker(&mut f)["cache"]["packed_profiles"].as_u64().unwrap() > 0);
    color_cli(&f, &["--color-renderer", "cpu"]);
    p.reconcile().unwrap();
    ready(&mut f, &mut c, p.token.unwrap());
    assert_eq!(marker(&mut f)["cache"]["packed_profiles"], 0);
    let output =
        f.x.discover_outputs(&Default::default())
            .unwrap()
            .outputs
            .into_iter()
            .find(|o| o.name == "DUMMY0")
            .unwrap();
    f.x.set_output_scale(output.id, hexface::ScaleFactor::new(2, 1).unwrap())
        .unwrap();
    f.x.synchronize().unwrap();
    fill(&mut f, window, RgbaPixel::new(128, 128, 128, 255));
    settle(&mut f, &mut c, |f, _| marker(f)["state"] == "deferred");
    assert_eq!(marker(&mut f)["cache"]["colors"], 0);
    assert_eq!(marker(&mut f)["cache"]["retained_profile"], false);
    p.reconcile().unwrap();
    ready(&mut f, &mut c, p.token.unwrap());
    expect(pixel(&mut f, c.output_window(), 50, 60).red, 55);
    fs::remove_file(store(&f).profile_path(id)).unwrap();
    p.reconcile().unwrap();
    ready(&mut f, &mut c, p.token.unwrap());
    expect(pixel(&mut f, c.output_window(), 50, 60).red, 128);
    assert_eq!(marker(&mut f)["cache"]["colors"], 0);
    assert!(!marker(&mut f)["warnings"].as_array().unwrap().is_empty());
    drop(p);
    settle(&mut f, &mut c, |f, _| marker(f)["state"] == "working-srgb");
    assert_eq!(marker(&mut f)["cache"]["colors"], 0);
    assert_eq!(marker(&mut f)["cache"]["packed_profiles"], 0);
    assert_eq!(marker(&mut f)["cache"]["retained_profile"], false);
}

fn composed_surface(f: &mut Fixture) -> CpuSurface {
    let output = f.root_words(STATUS)[3];
    let peer = f.x.peer_window(output).unwrap();
    f.x.read_image(
        peer,
        X11WindowGeometry {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
        },
    )
    .unwrap()
}

#[test]
fn real_panel_desktop_notification_settings_and_wm_scene_receive_one_final_encode() {
    native_scene_encode(false);
}
#[test]
fn native_xd52_hex_desktop_icons_wallpaper_and_preferences_receive_one_final_encode() {
    native_scene_encode(true);
}
fn native_scene_encode(hex_desktop: bool) {
    use hexface::desktop_bus::BusValue as V;
    use std::process::Stdio;
    let mut f = setup();
    f.set("use_compositing", hexface::xfconf::XfconfValue::Bool(true));
    let mut registry = hexface::panel_plugins::PanelPluginRegistry::default();
    registry.add("DUMMY0", "separator").unwrap();
    registry
        .save(&hexface::panel_plugins::PanelPluginRegistry::path_for(
            &f.directory.join("scales.json"),
        ))
        .unwrap();
    let mut p = publisher(&f);
    p.reconcile().unwrap();
    f.start(90);
    let mut roles = Vec::new();
    for role in ["--panel", "--desktop", "--notifications", "--appearance"]
        .into_iter()
        .filter(|r| !hex_desktop || *r != "--desktop")
    {
        roles.push(Process(
            f.application(role)
                .args(["--duration", "90"])
                .stdout(Stdio::null())
                .stderr(fs::File::create(f.directory.join(format!("{role}.log"))).unwrap())
                .spawn()
                .unwrap(),
        ));
    }
    if hex_desktop {
        use hexface::xfconf::{XfconfChannel, XfconfValue as V};
        let path = f.directory.join("wallpaper.png");
        fs::write(&path, include_bytes!("fixtures/hex-desktop-linear-icc.png")).unwrap();
        let desktop = f.directory.join("Desktop");
        fs::create_dir_all(&desktop).unwrap();
        let art = f.directory.join("icon.svg");
        fs::write(&art,br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#80c040"/></svg>"##).unwrap();
        fs::write(
            desktop.join("Color.desktop"),
            format!(
                "[Desktop Entry]\nType=Application\nName=Color asset\nIcon={}\nExec=true\n",
                art.display()
            ),
        )
        .unwrap();
        let mut channel = XfconfChannel::connect(f.bus(), "xfce4-desktop").unwrap();
        channel
            .set(
                "/backdrop/screen0/monitorDUMMY0/workspace0/last-image",
                V::String(path.to_str().unwrap().into()),
            )
            .unwrap();
        channel
            .set(
                "/backdrop/screen0/monitorDUMMY0/workspace0/image-style",
                V::I32(3),
            )
            .unwrap();
        for (binary, label) in [
            (env!("CARGO_BIN_EXE_hex-desktop"), "Hex-desktop"),
            (
                env!("CARGO_BIN_EXE_hex-desktop-settings"),
                "Hex-desktop Settings",
            ),
        ] {
            let environment = f.application("--panel");
            let mut command = std::process::Command::new(binary);
            for (k, v) in environment.get_envs() {
                if let Some(v) = v {
                    command.env(k, v);
                } else {
                    command.env_remove(k);
                }
            }
            command.env("XDG_SESSION_TYPE", "x11");
            command
                .args([
                    "--display",
                    &f.server.name(),
                    "--duration",
                    "90",
                    "--status-file",
                ])
                .arg(f.directory.join(format!("{label}.json")));
            if label == "Hex-desktop" {
                command
                    .args(["--config"])
                    .arg(f.directory.join("scales.json"))
                    .arg("--disable-wm-check");
            }
            roles.push(Process(
                command
                    .stdout(Stdio::null())
                    .stderr(fs::File::create(f.directory.join(format!("{label}.log"))).unwrap())
                    .spawn()
                    .unwrap(),
            ));
        }
        let wait = Instant::now();
        let mut diagnosed = false;
        f.until("Desktop decoded ICC wallpaper and visible icon", |f| {
            if wait.elapsed() > Duration::from_secs(8) && !diagnosed {
                diagnosed = true;
                eprintln!(
                    "Desktop log: {}\nSettings log: {}\nStatus: {}",
                    fs::read_to_string(f.directory.join("Hex-desktop.log")).unwrap_or_default(),
                    fs::read_to_string(f.directory.join("Hex-desktop Settings.log"))
                        .unwrap_or_default(),
                    fs::read_to_string(f.directory.join("Hex-desktop.json")).unwrap_or_default()
                );
            }
            fs::read(f.directory.join("Hex-desktop.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .is_some_and(|s| {
                    s["desktop_actions"]["wallpaper"]["images"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|i| i["state"] == "loaded"))
                        && s["desktop_actions"]["icons"].as_array().is_some_and(|a| {
                            a.iter()
                                .any(|v| v["items"].as_array().is_some_and(|i| !i.is_empty()))
                        })
                })
        });
        f.until("Preferences decoded color-managed preview", |f| {
            fs::read(f.directory.join("Hex-desktop Settings.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .is_some_and(|s| s["preview"]["ready"] == true)
        });
    }
    f.until("notification service", |f| {
        f.bus()
            .get_name_owner("org.freedesktop.Notifications")
            .is_ok()
    });
    let reply = f
        .bus()
        .call(
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "Notify",
            vec![
                V::String("Color correctness".into()),
                V::U32(0),
                V::String(String::new()),
                V::String("Native color fixture".into()),
                V::String("".into()),
                V::Array {
                    element_signature: "s".into(),
                    values: vec![],
                },
                V::Array {
                    element_signature: "{sv}".into(),
                    values: gauge_hints(),
                },
                V::I32(GAUGE_MS),
            ],
        )
        .unwrap();
    let [V::U32(id)] = reply.body.as_slice() else {
        panic!("{reply:?}")
    };
    for title in [
        "Hexface Panel".to_string(),
        if hex_desktop {
            "Hex-desktop".to_string()
        } else {
            "Hexface Desktop".to_string()
        },
        "Appearance — Hexface".to_string(),
        format!("Notification {id} — Hexface"),
    ] {
        f.until(&format!("visible {title}"), |f| {
            std::process::Command::new("xdotool")
                .env("DISPLAY", f.server.name())
                .args(["search", "--onlyvisible", "--name", &title])
                .output()
                .unwrap()
                .status
                .success()
        });
    }
    let mut previous = None;
    let mut baseline = None;
    let mut stable_since = Instant::now();
    f.until("stable composed native UI", |f| {
        if marker(f)["state"] != "complete" {
            return false;
        }
        let pixels = composed_surface(f);
        let colors: std::collections::BTreeSet<_> = pixels
            .pixels()
            .iter()
            .map(|p| [p.red, p.green, p.blue])
            .collect();
        if colors.len() <= 16 {
            previous = None;
            stable_since = Instant::now();
            return false;
        }
        if previous
            .as_ref()
            .is_some_and(|old: &CpuSurface| old.pixels() == pixels.pixels())
        {
            if stable_since.elapsed() >= Duration::from_millis(300) {
                baseline = Some(pixels);
                true
            } else {
                false
            }
        } else {
            previous = Some(pixels);
            stable_since = Instant::now();
            false
        }
    });
    // Freeze only these private fixture applications after their first settled raster. This
    // separates final-pass correctness from later asynchronous icon/layout/notification work.
    for role in &roles {
        assert!(
            std::process::Command::new("kill")
                .args(["-STOP", &role.0.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
    }
    let mut baseline = baseline.unwrap();
    f.until("frozen working scene drained", |f| {
        let pixels = composed_surface(f);
        let stable = pixels.pixels() == baseline.pixels();
        baseline = pixels;
        stable
    });
    let colors: std::collections::BTreeSet<_> = baseline
        .pixels()
        .iter()
        .map(|p| [p.red, p.green, p.blue])
        .collect();
    assert!(
        colors.len() > 16,
        "scene contains real glyph/edge/control colors"
    );
    let id = import(&f, reference_bytes(&reference_profile("linear")));
    assign(&f, &mut p, "DUMMY0", id, CalibrationMode::External);
    let mut mismatches = 0;
    f.until("every stable native scene pixel is encoded once", |f| {
        if marker(f)["token"] != serde_json::json!(p.token.unwrap().words())
            || marker(f)["state"] != "complete"
        {
            return false;
        }
        let actual = composed_surface(f);
        // Independent standard sRGB EOTF. The rounded D50 target matrix contributes less
        // than one RGB8 code here; the fixed external-CMM strip checks include that matrix.
        let linear = |n: u8| {
            let value = f64::from(n) / 255.0;
            let value = if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            };
            (value * 255.0).round() as u8
        };
        mismatches = actual
            .pixels()
            .iter()
            .zip(baseline.pixels())
            .filter(|(a, b)| {
                [
                    a.red.abs_diff(linear(b.red)),
                    a.green.abs_diff(linear(b.green)),
                    a.blue.abs_diff(linear(b.blue)),
                ]
                .into_iter()
                .any(|delta| delta > COLOR_SAMPLE_TOLERANCE_RGB8)
            })
            .count();
        mismatches == 0
    });
    assert_eq!(mismatches, 0);
    assert_eq!(marker(&mut f)["capture_stage"], COLOR_CAPTURE_STAGE);
    assert_eq!(marker(&mut f)["execution"], serde_json::json!(["cpu"]));
    drop(roles);
}
