//! Module: hexface.tests.hidpi_settings
//! Purpose: Verify native scaling settings, editable drafts, shared files and login controls.
//! Created: 2026-11-24
//! Architecture: The actual component uses its public show method on a private Xvfb. One
//! explicit controller owns policy; widget traversal and XTEST exercise ordinary UI dispatch.

extern crate hexface as hex_toolkit;

#[path = "../../../tests/verify_gdk/fakes.rs"]
mod fakes;
#[path = "../../display_scaling/settings.rs"]
mod settings;

use fakes::{FakeX, FakeXOptions};
use hex_toolkit::application::ApplicationRuntime;
use hex_toolkit::display_scaling::{OutputScaleConfig, OutputScaleStartup};
use hex_toolkit::toolkit_init::GtkInitialization;
use hex_toolkit::{Button, CheckButton, Label, OwnedWidget, ScaleFactor, SpinButton};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const DEADLINE: Duration = Duration::from_secs(10);
const STACK_BYTES: usize = 8 * 1024 * 1024;
const REFRESH_WAIT: Duration = Duration::from_millis(1_200);
const PUMP_STEP: Duration = Duration::from_millis(2);

fn scenario(action: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(action)
        .unwrap();
    if let Err(error) = thread.join() {
        std::panic::resume_unwind(error);
    }
}

struct Scene {
    server: FakeX,
    controller: Child,
    runtime: ApplicationRuntime,
    dialog: settings::ScalingSettings,
    _initialization: GtkInitialization,
    directory: PathBuf,
    preferences: PathBuf,
    startup: OutputScaleStartup,
    name: String,
}

impl Scene {
    fn new(label: &str) -> Self {
        let directory = std::env::temp_dir().join(format!(
            "hextk-scaling-settings-{}-{label}",
            std::process::id()
        ));
        std::fs::create_dir(&directory).unwrap();
        let preferences = directory.join("scales.json");
        let startup = OutputScaleStartup::new(
            directory.join("autostart/scale.desktop"),
            std::env::current_exe().unwrap(),
            preferences.clone(),
            None,
        )
        .unwrap();
        let server = FakeX::start(FakeXOptions::screen(1280, 1024, 24));
        let runtime = ApplicationRuntime::default();
        let initialization = GtkInitialization::new(&runtime);
        let mut arguments = vec![
            "verify_hidpi_settings".to_owned(),
            "--display".to_owned(),
            server.name(),
        ];
        assert!(
            runtime
                .context()
                .wait_future(initialization.init_check(&mut arguments), DEADLINE)
                .unwrap()
        );
        let display = runtime.display_manager().get_default_display().unwrap();
        let name = display.get_monitor(0).unwrap().snapshot().plug_name;
        let dialog = settings::ScalingSettings::new(
            &runtime,
            &display,
            preferences.clone(),
            startup.clone(),
            &initialization.style_environment(),
        )
        .unwrap();
        dialog.show().unwrap();
        let controller_log = std::fs::File::create(directory.join("controller.log")).unwrap();
        let controller = Command::new(env!("CARGO_BIN_EXE_hextk-display-scaling"))
            .args(["--watch", "--display", &server.name(), "--config"])
            .arg(&preferences)
            .args(["--duration", "60"])
            .stdout(Stdio::null())
            .stderr(controller_log)
            .spawn()
            .unwrap();
        let scene = Self {
            server,
            controller,
            runtime,
            dialog,
            _initialization: initialization,
            directory,
            preferences,
            startup,
            name,
        };
        scene.until(|| scene.dialog.window.widget().get_mapped());
        scene
    }

    #[track_caller]
    fn until(&self, condition: impl Fn() -> bool) {
        let start = Instant::now();
        while !condition() {
            assert!(
                start.elapsed() < DEADLINE,
                "settings operation timed out: status={}, text={}, draw={:?}",
                self.status(),
                self.input().entry().get_text().unwrap(),
                self.dialog.window.widget().take_native_draw_error()
            );
            self.runtime.main_loop().main_iteration_do(false).unwrap();
            std::thread::sleep(PUMP_STEP);
        }
    }

    fn wait_refresh(&self) {
        let start = Instant::now();
        self.until(|| start.elapsed() >= REFRESH_WAIT);
    }

    fn find(&self, name: &str) -> OwnedWidget {
        let mut pending = vec![self.dialog.window.child().unwrap()];
        while let Some(object) = pending.pop() {
            if &*object.widget_state().get_name() == name {
                return object;
            }
            pending.extend(object.all_children().unwrap());
        }
        panic!("missing settings widget {name}");
    }

    fn input(&self) -> SpinButton {
        self.find(&format!("scale-{}", self.name))
            .downcast_ref::<SpinButton>()
            .unwrap()
            .clone()
    }

    fn click(&self, button: &Button) {
        self.until(|| {
            button
                .get_event_window()
                .is_some_and(|window| window.is_logically_viewable().unwrap_or(false))
        });
        let window = button.get_event_window().unwrap();
        let geometry = self
            .runtime
            .context()
            .wait_future(window.get_geometry(), DEADLINE)
            .unwrap()
            .unwrap()
            .native
            .geometry;
        self.server.tool_ok(
            "xdotool",
            &[
                "mousemove",
                "--window",
                &window.native_window().id().to_string(),
                &(geometry.width / 2).to_string(),
                &(geometry.height / 2).to_string(),
                "click",
                "1",
            ],
        );
    }

    fn click_named(&self, name: &str) {
        let button = self.find(name).downcast_ref::<Button>().unwrap().clone();
        self.click(&button);
    }

    fn preference(&self) -> Option<Option<ScaleFactor>> {
        OutputScaleConfig::load(&self.preferences)
            .unwrap()
            .preference(&self.name)
    }

    fn native_scale(&self) -> ScaleFactor {
        self.dialog
            .window
            .widget()
            .get_window()
            .unwrap()
            .get_scale_factor()
    }

    fn status(&self) -> String {
        self.find("scaling-status")
            .downcast_ref::<Label>()
            .unwrap()
            .text()
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        self.dialog.window.widget().destroy();
        let _ = self.controller.kill();
        let _ = self.controller.wait();
        std::fs::remove_dir_all(&self.directory).unwrap();
    }
}

#[test]
fn native_fractional_percentages_apply_exactly_and_preserve_logical_window_size() {
    scenario(|| {
        let scene = Scene::new("apply");
        let input = scene.input();
        input.widget().grab_focus().unwrap();
        let native = scene.dialog.window.widget().get_window().unwrap();
        let before = scene.dialog.window.widget().allocation();
        for (percent, numerator, denominator) in [
            (125, 5, 4),
            (150, 3, 2),
            (175, 7, 4),
            (200, 2, 1),
            (133, 133, 100),
        ] {
            let percent = percent.to_string();
            input.widget().grab_focus().unwrap();
            scene.server.tool_ok(
                "xdotool",
                &[
                    "windowfocus",
                    &native.native_window().id().to_string(),
                    "key",
                    "--clearmodifiers",
                    "ctrl+a",
                    "type",
                    "--clearmodifiers",
                    &percent,
                ],
            );
            scene.until(|| input.entry().get_text().unwrap() == percent);
            scene.click_named(&format!("apply-{}", scene.name));
            let expected = ScaleFactor::new(numerator, denominator).unwrap();
            scene.until(|| {
                scene.preference() == Some(Some(expected)) && scene.native_scale() == expected
            });
            assert_eq!(scene.dialog.window.widget().allocation(), before);
            let paint = scene.dialog.window.widget().take_native_draw_error();
            assert!(paint.is_none(), "native drawing error: {paint:?}");
            assert!(
                scene.status().contains(&format!("{percent}% saved")),
                "status: {}",
                scene.status()
            );
        }
        scene.click_named(&format!("default-{}", scene.name));
        scene.until(|| {
            scene.preference() == Some(None) && scene.native_scale() == ScaleFactor::default()
        });
        assert!(scene.dialog.window.take_native_error().is_none());
    });
}

#[test]
fn refresh_preserves_typed_drafts_and_unrelated_preferences() {
    scenario(|| {
        let scene = Scene::new("draft");
        let input = scene.input();
        input.entry().set_text("175").unwrap();
        let mut external = OutputScaleConfig::default();
        external
            .set(&scene.name, Some(ScaleFactor::new(5, 4).unwrap()))
            .unwrap();
        external
            .set("DISCONNECTED", Some(ScaleFactor::new(2, 1).unwrap()))
            .unwrap();
        external.save(&scene.preferences).unwrap();
        scene.until(|| scene.native_scale() == ScaleFactor::new(5, 4).unwrap());
        scene.wait_refresh();
        assert_eq!(input.entry().get_text().unwrap(), "175");
        scene.click_named(&format!("apply-{}", scene.name));
        scene.until(|| scene.preference() == Some(Some(ScaleFactor::new(7, 4).unwrap())));
        let current = OutputScaleConfig::load(&scene.preferences).unwrap();
        assert_eq!(
            current.preference("DISCONNECTED"),
            Some(Some(ScaleFactor::new(2, 1).unwrap()))
        );
        assert!(
            scene
                .find("scale-DISCONNECTED")
                .downcast_ref::<SpinButton>()
                .is_some()
        );
        let login = scene
            .find("restore-at-login")
            .downcast_ref::<CheckButton>()
            .unwrap()
            .clone();
        scene.click(&login.button());
        scene.until(|| scene.startup.is_enabled().unwrap());
        scene.click(&login.button());
        scene.until(|| !scene.startup.is_enabled().unwrap());
        assert!(
            std::fs::read_to_string(scene.startup.entry_path())
                .unwrap()
                .contains("Hidden=true")
        );
    });
}

#[test]
fn malformed_preferences_are_reported_and_preserved_until_repaired() {
    scenario(|| {
        let scene = Scene::new("invalid");
        std::fs::write(&scene.preferences, "{").unwrap();
        scene.until(|| scene.status().starts_with("Could not update scaling:"));
        scene.input().entry().set_text("150").unwrap();
        scene.click_named(&format!("apply-{}", scene.name));
        scene.wait_refresh();
        assert_eq!(std::fs::read_to_string(&scene.preferences).unwrap(), "{");
        assert_eq!(scene.native_scale(), ScaleFactor::default());
        let mut repaired = OutputScaleConfig::default();
        repaired
            .set(&scene.name, Some(ScaleFactor::new(5, 4).unwrap()))
            .unwrap();
        repaired.save(&scene.preferences).unwrap();
        scene.until(|| scene.native_scale() == ScaleFactor::new(5, 4).unwrap());
        assert!(
            !scene.status().starts_with("Could not update scaling:"),
            "status: {}",
            scene.status()
        );
        assert_eq!(scene.input().entry().get_text().unwrap(), "150");
    });
}
