//! Module: hexface.tests.hex_desktop_wayland
//! Purpose: Observe native background buffers and recovery with no X11 connection.
//! Created: 2026-12-10
//! Architecture: Pure capability gates run ordinarily. Explicit private-compositor tests use
//! headless Sway/Grim and a disposable session bus/XDG profile; no host desktop is a fixture.
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};
const PROGRAM: &str = env!("CARGO_BIN_EXE_hex-desktop");
const WAIT: Duration = Duration::from_secs(15);
#[test]
fn wayland_capabilities_are_headless_and_do_not_claim_unimplemented_seat_or_workspace_paths() {
    let output = Command::new(PROGRAM)
        .args(["--backend", "wayland", "--capabilities"])
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent-wayland-query",
        )
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: Value = serde_json::from_slice(&output.stdout).unwrap();
    let feature = |id: &str| {
        v["features"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()
    };
    assert_eq!(feature("wayland")["implemented"], true);
    assert_eq!(feature("wayland")["enabled"], true);
    assert!(feature("wayland")["available"].is_null());
    for id in [
        "file-icons",
        "window-icons",
        "drag-drop",
        "clipboard",
        "output-color",
    ] {
        assert_eq!(feature(id)["implemented"], false, "{id}");
    }
}
#[test]
fn wayland_unimplemented_required_actions_fail_before_display_or_bus_acquisition() {
    let output = Command::new(PROGRAM)
        .args(["--backend", "wayland", "--require-feature", "file-icons"])
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent-wayland-query",
        )
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("XD60–XD64"));
    for args in [
        ["--backend", "wayland", "--menu"].as_slice(),
        ["--backend", "wayland", "--display", ":0"].as_slice(),
    ] {
        let output = Command::new(PROGRAM)
            .args(args)
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/nonexistent-wayland-query",
            )
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("Wayland") && !error.contains("D-Bus"),
            "{error}"
        );
    }
}
struct Desktop {
    child: Child,
    status: PathBuf,
}
impl Desktop {
    fn new(name: &str) -> Self {
        assert_eq!(std::env::var("HEXTK_WAYLAND_PRIVATE").as_deref(), Ok("1"));
        assert!(std::env::var_os("DISPLAY").is_none());
        let root = private_runtime();
        let status = root.join(format!("{name}.json"));
        let config = root.join("scales.json");
        let log = std::fs::File::create(root.join(format!("{name}.log"))).unwrap();
        let child = Command::new(PROGRAM)
            .args(["--backend", "wayland", "--config"])
            .arg(config)
            .arg("--status-file")
            .arg(&status)
            .args(["--duration", "60"])
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        Self { child, status }
    }
    fn state(&self) -> Option<Value> {
        serde_json::from_slice(&std::fs::read(&self.status).ok()?).ok()
    }
    fn until(&mut self, predicate: impl Fn(&Value) -> bool) -> Value {
        let until = Instant::now() + WAIT;
        loop {
            if let Some(v) = self.state() {
                if predicate(&v) {
                    return v;
                }
            }
            assert!(
                self.child.try_wait().unwrap().is_none(),
                "Desktop exited: {:?}",
                self.state()
            );
            assert!(
                Instant::now() < until,
                "Desktop condition timeout: {:?}",
                self.state()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn quit(&mut self) {
        let output = Command::new(PROGRAM).arg("--quit").output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let until = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn sway(args: &[&str]) {
    let output = Command::new(std::env::var("HEXTK_SWAYMSG").unwrap())
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
fn private_runtime() -> PathBuf {
    assert_eq!(std::env::var("HEXTK_WAYLAND_PRIVATE").as_deref(), Ok("1"));
    assert!(std::env::var_os("DISPLAY").is_none());
    PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap())
}
fn screenshot(path: &Path) -> hexface::png::DecodedPng {
    output_screenshot(path, "HEADLESS-1", "1")
}
fn output_screenshot(path: &Path, name: &str, observer_scale: &str) -> hexface::png::DecodedPng {
    let output = Command::new(std::env::var("HEXTK_GRIM").unwrap())
        .args(["-o", name, "-s", observer_scale])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    hexface::png::decode_png_rgba(
        &std::fs::read(path).unwrap(),
        hexface::png::PngDecodeOptions::pixbuf(),
    )
    .unwrap()
}
#[test]
#[ignore = "requires the explicitly provisioned private headless compositor fixture"]
fn native_wayland_background_pixels_fractional_scales_and_rotations_use_installed_sdk_receipts() {
    let root = private_runtime();
    let image = root.join("pattern.png");
    use hexface::{
        color::RgbProfile,
        geometry::PixelDimensions,
        png::{PngEncodeOptions, encode_png_rgba},
        surface::RgbaPixel,
    };
    std::fs::write(
        &image,
        encode_png_rgba(
            PixelDimensions::new(2, 1).unwrap(),
            &[
                RgbaPixel::new(255, 0, 0, 255),
                RgbaPixel::new(0, 255, 0, 255),
            ],
            RgbProfile::Srgb,
            PngEncodeOptions::default(),
        )
        .unwrap()
        .bytes(),
    )
    .unwrap();
    std::fs::write(root.join("scales.hex-desktop.json"),json!({"version":1,"backdrops":{"HEADLESS-1":{"enabled":true,"images":[image],"current":image}}}).to_string()).unwrap();
    let mut desktop = Desktop::new("wayland-pixels");
    desktop.until(|s| {
        s["surfaces"].as_array().is_some_and(|a| a.len() == 2)
            && s["commits"].as_u64().is_some_and(|n| n >= 2)
    });
    for (scale, transform, wanted) in [
        ("1", "normal", 120),
        ("1.25", "normal", 150),
        ("1.5", "90", 180),
        ("1.75", "180", 210),
        ("2", "270", 240),
        ("1.25", "flipped-90", 150),
    ] {
        sway(&[
            "output",
            "HEADLESS-1",
            "scale",
            scale,
            "transform",
            transform,
        ]);
        let state = desktop.until(|s| {
            s["surfaces"].as_array().is_some_and(|a| {
                a.iter()
                    .any(|t| t["scale_120"] == wanted && t["fractional"] == true)
            })
        });
        assert_eq!(state["backend"], "wayland");
        assert_eq!(state["display_dependency"], false);
        let until = Instant::now() + WAIT;
        loop {
            let png = screenshot(&root.join("desktop.png"));
            let d = png.dimensions();
            let p = png.pixels();
            let left = p[(d.height() / 2 * d.width() + d.width() / 4) as usize];
            let right = p[(d.height() / 2 * d.width() + d.width() * 3 / 4) as usize];
            if [left.red, left.green, left.blue] == [255, 0, 0]
                && [right.red, right.green, right.blue] == [0, 255, 0]
            {
                break;
            }
            assert!(
                Instant::now() < until,
                "Wrong compositor pixels at {scale}/{transform}: {left:?}/{right:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let original = std::fs::read(&image).unwrap();
    std::fs::write(&image, b"unsupported or corrupt image metadata").unwrap();
    desktop.until(|s| s["image_errors"].as_array().is_some_and(|a| !a.is_empty()));
    std::fs::write(&image, original).unwrap();
    desktop.until(|s| s["image_errors"].as_array().is_some_and(|a| a.is_empty()));
    desktop.quit();
    assert_eq!(
        desktop.state().unwrap()["lifecycle"]["owned_shutdown"],
        true
    );
    if let Ok(evidence) = std::env::var("HEXTK_WAYLAND_EVIDENCE") {
        std::fs::copy(
            &desktop.status,
            Path::new(&evidence).join("desktop-status.json"),
        )
        .unwrap();
    }
}
#[test]
#[ignore = "requires the explicitly provisioned private headless compositor fixture"]
fn native_wayland_output_removal_resumes_with_new_surface_receipts_and_remote_quit_is_headless() {
    let mut desktop = Desktop::new("wayland-reconnect");
    let before = desktop.until(|s| s["surfaces"].as_array().is_some_and(|a| a.len() == 2));
    let old = before["surfaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_u64().unwrap())
        .collect::<Vec<_>>();
    sway(&["output", "HEADLESS-1", "disable"]);
    sway(&["output", "HEADLESS-2", "disable"]);
    desktop.until(|s| s["surfaces"].as_array().is_some_and(|a| a.is_empty()));
    sway(&[
        "output",
        "HEADLESS-1",
        "enable",
        "scale",
        "1",
        "transform",
        "normal",
    ]);
    let after = desktop.until(|s| s["surfaces"].as_array().is_some_and(|a| a.len() == 1));
    assert!(
        after["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| !old.contains(&s["id"].as_u64().unwrap()))
    );
    desktop.quit();
    assert_eq!(desktop.state().unwrap()["phase"], "stopped");
    sway(&["output", "HEADLESS-2", "enable"]);
}

#[test]
#[ignore = "requires the explicitly provisioned private headless compositor fixture"]
fn native_wayland_buffer_backpressure_does_not_starve_later_large_outputs() {
    private_runtime();
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            if let Ok(program) = std::env::var("HEXTK_SWAYMSG") {
                for args in [
                    vec!["output", "HEADLESS-3", "disable"],
                    vec!["output", "HEADLESS-4", "disable"],
                    vec![
                        "output",
                        "HEADLESS-1",
                        "mode",
                        "640x320",
                        "scale",
                        "1",
                        "transform",
                        "normal",
                    ],
                    vec![
                        "output",
                        "HEADLESS-2",
                        "mode",
                        "800x600",
                        "scale",
                        "1.5",
                        "transform",
                        "normal",
                    ],
                ] {
                    let _ = Command::new(&program).args(args).output();
                }
            }
        }
    }
    let _restore = Restore;
    sway(&["create_output"]);
    sway(&["create_output"]);
    for name in ["HEADLESS-1", "HEADLESS-2", "HEADLESS-3", "HEADLESS-4"] {
        sway(&[
            "output",
            name,
            "mode",
            "3072x1830",
            "scale",
            "1",
            "transform",
            "normal",
        ]);
    }
    let mut desktop = Desktop::new("wayland-backpressure");
    desktop.until(|s| {
        s["surfaces"].as_array().is_some_and(|a| a.len() == 4)
            && s["commits"].as_u64().is_some_and(|n| n >= 4)
    });
    let root = private_runtime();
    let image = root.join("backpressure-blue.png");
    let blue = hexface::png::encode_png_rgba(
        hexface::geometry::PixelDimensions::new(1, 1).unwrap(),
        &[hexface::surface::RgbaPixel::new(0, 0, 255, 255)],
        hexface::color::RgbProfile::Srgb,
        hexface::png::PngEncodeOptions::default(),
    )
    .unwrap();
    std::fs::write(&image, blue.bytes()).unwrap();
    std::fs::write(root.join("scales.hex-desktop.json"),json!({"version":1,"backdrops":{"HEADLESS-4":{"enabled":true,"images":[image],"current":image}}}).to_string()).unwrap();
    let reload = Command::new(PROGRAM).arg("--reload").output().unwrap();
    assert!(reload.status.success());
    let until = Instant::now() + WAIT;
    loop {
        let png = output_screenshot(&root.join("fourth-output.png"), "HEADLESS-4", "0.25");
        let d = png.dimensions();
        let pixel = png.pixels()[(d.height() / 2 * d.width() + d.width() / 2) as usize];
        if [pixel.red, pixel.green, pixel.blue] == [0, 0, 255] {
            break;
        }
        assert!(
            Instant::now() < until,
            "Fourth output starved by earlier committed buffers: {pixel:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    desktop.quit();
}
