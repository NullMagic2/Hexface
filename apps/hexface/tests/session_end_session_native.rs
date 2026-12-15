//! Module: hexface.tests.session_end_session_native
//! Purpose: Verify installed-SDK end-session confirmation on a private X server.
//! Created: 2026-12-09
//! Architecture: Native widgets emit intent only; test events never touch the host display or OS actions.
use hexface_core::ui::accessibility::WidgetAccessibility as _;
use hexface::application::ApplicationRuntime;
use hexface::gdk_event::{GdkEvent, GdkEventPayload, GdkEventType};
use hexface::session_manager::*;
use hexface::toolkit_init::GtkInitialization;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(5);
struct DisplayFixture {
    root: PathBuf,
    server: Child,
    display: String,
}
impl DisplayFixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hexface-end-prompt-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let mut server = Command::new("/usr/bin/Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                "800x600x24",
                "-nolisten",
                "tcp",
                "-ac",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::from(
                fs::File::create(root.join("xvfb.log")).unwrap(),
            ))
            .spawn()
            .unwrap();
        let mut display = String::new();
        BufReader::new(server.stdout.take().unwrap())
            .read_line(&mut display)
            .unwrap();
        assert!(!display.trim().is_empty());
        Self {
            root,
            server,
            display: format!(":{}", display.trim()),
        }
    }
}
impl Drop for DisplayFixture {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}
fn decision() -> PolicyDecision {
    PolicyDecision {
        revision: 1,
        session_name: "Prompt fixture".into(),
        save_session: true,
        lock_before_sleep: false,
    }
}

#[test]
fn installed_sdk_prompt_confirm_cancel_escape_and_save_checkbox_return_generation_qualified_intent_only()
 {
    let fixture = DisplayFixture::new();
    let runtime = ApplicationRuntime::default();
    let initialization = GtkInitialization::new(&runtime);
    let mut args = vec![
        "end-prompt-fixture".into(),
        "--display".into(),
        fixture.display.clone(),
    ];
    assert!(
        runtime
            .context()
            .wait_future(initialization.init_check(&mut args), WAIT)
            .unwrap()
    );
    let registry = InhibitorRegistry::new().unwrap();
    let mut coordinator = EndSessionCoordinator::default();
    let id = coordinator
        .request(
            EndSessionAction::Logout,
            true,
            true,
            ":1.1",
            &decision(),
            &registry,
            Instant::now(),
        )
        .unwrap();
    let prompt = EndSessionPrompt::new(&runtime, coordinator.current().unwrap()).unwrap();
    prompt.show().unwrap();
    assert!(prompt.window.take_native_error().is_none());
    assert_eq!(
        prompt.confirm.widget().desktop_accessible().unwrap().get_name(),
        Some("Log out".into())
    );
    assert!(prompt.save.is_active());
    prompt.save.set_active(false).unwrap();
    prompt.confirm.clicked().unwrap();
    assert_eq!(
        prompt.take_result(),
        Some(EndSessionPromptResult {
            request_id: id,
            confirmed: true,
            allow_save: false
        })
    );
    assert!(prompt.take_result().is_none());
    assert_eq!(
        coordinator.current().unwrap().phase,
        EndSessionPhase::AwaitingDialog
    );
    drop(prompt);
    coordinator.cancel(id).unwrap();
    let next = coordinator
        .request(
            EndSessionAction::Logout,
            true,
            false,
            ":1.1",
            &decision(),
            &registry,
            Instant::now(),
        )
        .unwrap();
    let prompt = EndSessionPrompt::new(&runtime, coordinator.current().unwrap()).unwrap();
    prompt.show().unwrap();
    assert!(!prompt.save.is_active());
    assert!(!prompt.save.widget().is_sensitive());
    prompt.save.set_active(true).unwrap();
    prompt.confirm.clicked().unwrap();
    assert_eq!(
        prompt.take_result(),
        Some(EndSessionPromptResult {
            request_id: next,
            confirmed: true,
            allow_save: false
        })
    );
    let mut event = GdkEvent::new(GdkEventType::KeyPress);
    event
        .set_payload(GdkEventPayload::Key {
            time: 1,
            state: 0,
            keyval: 0xff1b,
            hardware_keycode: 0,
            group: 0,
            is_modifier: false,
            text: vec![],
        })
        .unwrap();
    assert!(
        prompt
            .key_controller()
            .controller()
            .handle_event(&event)
            .unwrap()
    );
    assert_eq!(
        prompt.take_result(),
        Some(EndSessionPromptResult {
            request_id: next,
            confirmed: false,
            allow_save: false
        })
    );
    prompt.cancel.clicked().unwrap();
    assert_eq!(
        prompt.take_result(),
        Some(EndSessionPromptResult {
            request_id: next,
            confirmed: false,
            allow_save: false
        })
    );
    coordinator.cancel(next).unwrap();
    let update = coordinator
        .request(
            EndSessionAction::Shutdown,
            true,
            false,
            ":1.1",
            &decision(),
            &registry,
            Instant::now(),
        )
        .unwrap();
    coordinator
        .set_caption(update, "Update and shut down")
        .unwrap();
    let prompt = EndSessionPrompt::new(&runtime, coordinator.current().unwrap()).unwrap();
    assert_eq!(
        prompt.confirm.widget().desktop_accessible().unwrap().get_name(),
        Some("Update and shut down".into())
    );
    assert_eq!(coordinator.value()["os_action_completed"], false);
}
