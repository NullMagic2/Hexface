//! Module: hexface.tests.display_modes
//! Purpose: Verify mode planning and actual RandR mutation through independent private observers.
//! Created: 2026-12-07
//! Architecture: Pure capabilities exercise invalid plans; dummy Xorg confines native changes.
extern crate hexface as hex_toolkit;
#[path = "../../../tests/verify_gdk/fakes.rs"]
mod fakes;
use hexface::display_modes::*;
#[path = "support/display_fixture.rs"]
mod display_fixture;
use display_fixture::fixture;

#[test]
fn plans_normalize_negative_coordinates_rotate_and_reflect_with_exact_primary() {
    let s = fixture();
    let mut c = s.choices();
    c[0].x = -640;
    c[0].primary = false;
    c[1].x = 0;
    c[1].rotation = ROTATE_LEFT | REFLECT_X;
    c[1].primary = true;
    let p = plan(&s, &c).unwrap();
    assert_eq!(p.offset, [640, 0]);
    assert_eq!((p.width, p.height, p.primary), (1120, 640, 11));
    assert!(
        p.crtcs
            .iter()
            .any(|c| c.rotation == ROTATE_LEFT | REFLECT_X)
    );
}

#[test]
fn plans_assign_clones_disable_outputs_and_reject_black_or_unsupported_layouts() {
    let s = fixture();
    let mut c = s.choices();
    c[1].x = 0;
    let p = plan(&s, &c).unwrap();
    assert_eq!(p.crtcs.len(), 1);
    assert_eq!(p.crtcs[0].outputs.len(), 2);
    c[1].mode = None;
    assert_eq!(plan(&s, &c).unwrap().crtcs.len(), 1);
    c[0].mode = None;
    assert!(plan(&s, &c).is_err());
    let mut c = s.choices();
    c[0].mode = Some(99);
    assert!(plan(&s, &c).is_err());
    let mut c = s.choices();
    c[0].rotation = 3;
    assert!(plan(&s, &c).is_err());
    let mut c = s.choices();
    c[0].x = i32::MIN;
    assert!(plan(&s, &c).is_err());
}

#[test]
fn plans_respect_crtc_matching_rotation_transform_and_framebuffer_constraints() {
    let mut s = fixture();
    s.outputs[0].crtcs = vec![20, 21];
    s.outputs[1].crtcs = vec![20];
    let p = plan(&s, &s.choices()).unwrap();
    assert_eq!(p.crtcs.iter().find(|c| c.outputs == [10]).unwrap().crtc, 21);
    s.crtcs[1].transform_identity = false;
    assert!(plan(&s, &s.choices()).is_err());
    let mut s = fixture();
    s.maximum = [1000, 1000];
    assert!(plan(&s, &s.choices()).is_err());
}

#[test]
fn recovery_skips_unplugged_outputs_and_recovers_a_usable_supported_mode() {
    let before = fixture().choices();
    let mut now = fixture();
    now.outputs[0].connected = false;
    now.outputs[1].modes = vec![2];
    let c = recovery_choices(&before, &now);
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].mode, Some(2));
    assert!(plan(&now, &c).is_ok());
}

#[test]
fn native_randr_queries_applies_mirrors_primary_and_restores_on_private_xorg() {
    let directory = std::env::temp_dir().join(format!("hexface-randr-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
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
    let mut r = Randr::connect(&server.name()).unwrap();
    let before = r.snapshot().unwrap();
    assert_eq!(before.outputs.iter().filter(|o| o.connected).count(), 2);
    r.acquire().unwrap();
    let mut second = Randr::connect(&server.name()).unwrap();
    assert!(second.acquire().is_err());
    let mut c = before.choices();
    let a = c
        .iter()
        .position(|c| {
            before
                .outputs
                .iter()
                .any(|o| o.id == c.output && o.name == "DUMMY0")
        })
        .unwrap();
    let b = c
        .iter()
        .position(|c| {
            before
                .outputs
                .iter()
                .any(|o| o.id == c.output && o.name == "DUMMY1")
        })
        .unwrap();
    c[a].x = -640;
    c[a].primary = false;
    c[b].x = 0;
    c[b].primary = true;
    let p = plan(&before, &c).unwrap();
    let after = r.apply(&before, &p, None).unwrap();
    assert!(after.matches(&p));
    c[a].x = 0;
    c[b].x = 0;
    let p = plan(&after, &c).unwrap();
    let mirror = r.apply(&after, &p, None).unwrap();
    assert_eq!(mirror.width, 640);
    assert_eq!(mirror.primary, c[b].output);
    let restore = plan(&mirror, &before.choices()).unwrap();
    let restored = r
        .apply(&mirror, &restore, Some([before.width_mm, before.height_mm]))
        .unwrap();
    assert!(restored.matches(&restore));
    drop(r);
    drop(second);
    drop(server);
    std::fs::remove_dir_all(directory).unwrap();
}

const PROGRAM: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
struct Server {
    directory: std::path::PathBuf,
    server: fakes::FakeXorg,
}

impl Server {
    fn new(tag: &str) -> Self {
        let directory =
            std::env::temp_dir().join(format!("hexface-display-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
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
        Self { directory, server }
    }

    fn snapshot(&self) -> Snapshot {
        Randr::connect(&self.server.name())
            .unwrap()
            .snapshot()
            .unwrap()
    }

    fn mirror(&self) -> Vec<Choice> {
        let mut options = self.snapshot().choices();
        for c in &mut options {
            c.x = 0;
            c.y = 0;
            c.primary = false;
        }
        options[0].primary = true;
        options
    }

    fn start(&self) -> hexface::display_transaction::DisplayWatchdog {
        let snapshot = self.snapshot();
        hexface::display_transaction::DisplayWatchdog::start(
            std::path::Path::new(PROGRAM),
            &self.server.name(),
            &self.directory.join("scales.json"),
            &snapshot,
            &self.mirror(),
        )
        .unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn completed(w: &mut hexface::display_transaction::DisplayWatchdog) -> serde_json::Value {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        match w.poll() {
            Ok(Some(v)) => return v,
            Ok(None) => (),
            Err(e) => panic!("guardian poll: {e}"),
        };
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

#[test]
fn native_watchdog_reverts_cancel_timeout_and_editor_disconnect_and_keeps_only_confirmed_changes() {
    let s = Server::new("watchdog");
    let original = s.snapshot();
    let config = s.directory.join("scales.json");
    let mut w = s.start();
    assert_eq!(w.initial["phase"], "pending", "{:?}", w.initial);
    assert_eq!(s.snapshot().width, 640);
    w.revert().unwrap();
    assert_eq!(completed(&mut w)["phase"], "reverted");
    drop(w);
    assert_eq!(s.snapshot().choices(), original.choices());
    assert!(!hexface::display_transaction::journal_path(&config).exists());
    let mut w = s.start();
    assert_eq!(w.initial["phase"], "pending");
    let start = std::time::Instant::now();
    assert_eq!(completed(&mut w)["phase"], "reverted");
    assert!(start.elapsed() >= std::time::Duration::from_secs(9));
    drop(w);
    assert_eq!(s.snapshot().choices(), original.choices());
    let w = s.start();
    assert_eq!(w.initial["phase"], "pending");
    drop(w);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while s.snapshot().width != original.width {
        assert!(
            std::time::Instant::now() < deadline,
            "editor disconnect did not restore"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let mut w = s.start();
    assert_eq!(w.initial["phase"], "pending");
    w.keep().unwrap();
    assert_eq!(completed(&mut w)["phase"], "kept");
    drop(w);
    assert_eq!(s.snapshot().width, 640);
    assert!(!hexface::display_transaction::journal_path(&config).exists());
}

#[test]
fn native_guardian_crash_leaves_journal_and_next_transaction_recovers_before_new_apply() {
    let s = Server::new("guardian-crash");
    let original = s.snapshot();
    let w = s.start();
    assert_eq!(w.initial["phase"], "pending");
    let pid = w.process_id().unwrap();
    assert!(
        std::process::Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status()
            .unwrap()
            .success()
    );
    drop(w);
    std::thread::sleep(std::time::Duration::from_millis(200));
    let recovered = s.start();
    assert_eq!(
        recovered.initial["phase"], "reverted",
        "{:?}",
        recovered.initial
    );
    assert_eq!(s.snapshot().choices(), original.choices());
    assert!(!hexface::display_transaction::journal_path(&s.directory.join("scales.json")).exists());
}

#[test]
fn native_pending_output_loss_preserves_a_usable_surviving_output() {
    let s = Server::new("output-loss");
    let before = s.snapshot();
    let mut w = s.start();
    assert_eq!(w.initial["phase"], "pending");
    s.server.tool_ok("xrandr", &["--output", "DUMMY1", "--off"]);
    let result = completed(&mut w);
    assert!(
        matches!(result["phase"].as_str(), Some("reverted" | "superseded")),
        "{result:?}"
    );
    let after = s.snapshot();
    assert!(after.usable());
    let a = before.outputs.iter().find(|o| o.name == "DUMMY0").unwrap();
    let now = after.outputs.iter().find(|o| o.id == a.id).unwrap();
    let old = before.crtcs.iter().find(|c| c.id == a.crtc).unwrap();
    let current = after.crtcs.iter().find(|c| c.id == now.crtc).unwrap();
    assert_eq!(
        (current.mode, current.x, current.y),
        (old.mode, old.x, old.y)
    );
}

#[test]
fn native_profile_controller_saves_confirmed_layout_and_applies_saved_intent_through_confirmation()
{
    use hexface::display_profiles::DisplayProfiles;
    use hexface::display_transaction::DisplayController;
    use std::time::{Duration, Instant};
    let server = Server::new("profile-controller");
    let config = server.directory.join("scales.json");
    let controller =
        DisplayController::connect(PROGRAM.into(), server.server.name(), config.clone()).unwrap();
    let wait = |condition: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs(8);
        while !condition() {
            assert!(Instant::now() < end, "{}", controller.state().message);
            std::thread::sleep(Duration::from_millis(30));
        }
    };
    wait(&|| controller.state().snapshot.is_some());
    controller.save_profile("Extended desk".into()).unwrap();
    wait(&|| DisplayProfiles::load(&config).is_ok_and(|c| c.profiles.len() == 1));
    let mut r = Randr::connect(&server.server.name()).unwrap();
    r.acquire().unwrap();
    let before = r.snapshot().unwrap();
    let mirror = plan(&before, &server.mirror()).unwrap();
    r.apply(&before, &mirror, None).unwrap();
    drop(r);
    wait(&|| controller.state().snapshot.is_some_and(|s| s.width == 640));
    controller
        .apply_profile(controller.state().snapshot.unwrap(), "Extended desk".into())
        .unwrap();
    wait(&|| controller.state().phase == "pending" && server.snapshot().width == 1280);
    controller
        .save_profile("Unconfirmed layout".into())
        .unwrap();
    wait(&|| {
        controller
            .state()
            .message
            .contains("pending display change")
    });
    assert_eq!(DisplayProfiles::load(&config).unwrap().profiles.len(), 1);
    controller.revert().unwrap();
    wait(&|| controller.state().phase == "reverted" && server.snapshot().width == 640);
}
