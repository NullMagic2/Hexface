//! Module: hexface.tests.session_preferences_native
//! Purpose: Drive installed-SDK logout/autostart controls with keyboard events on private Xvfb.
//! Created: 2026-12-09
//! Architecture: Native state, accessible names and independent file reads qualify effects;
//! no host display, session service or executable launcher is used.
use hexface_core::ui::accessibility::WidgetAccessibility as _;
use hexface::application::ApplicationRuntime;
use hexface::event_controller::EventControllerKey;
use hexface::gdk_event::{GdkEvent, GdkEventPayload, GdkEventType};
use hexface::session_actions::SessionAction;
use hexface::session_manager::*;
use hexface::toolkit_init::GtkInitialization;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
const WAIT: Duration = Duration::from_secs(5);
struct Fixture {
    root: PathBuf,
    display: String,
    server: Child,
}
impl Fixture {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "hexface-preferences-ui-{}-{name}",
            std::process::id()
        ));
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
        Self {
            root,
            display: format!(":{}", display.trim()),
            server,
        }
    }
    fn runtime(&self) -> ApplicationRuntime {
        let runtime = ApplicationRuntime::default();
        let init = GtkInitialization::new(&runtime);
        let mut args = vec![
            "preferences-test".into(),
            "--display".into(),
            self.display.clone(),
        ];
        assert!(
            runtime
                .context()
                .wait_future(init.init_check(&mut args), WAIT)
                .unwrap()
        );
        runtime
    }
    fn editor(&self) -> AutostartEditor {
        let env = SessionEnvironment::new(
            BTreeMap::from([
                ("HOME".into(), self.root.clone().into_os_string()),
                ("PATH".into(), "/usr/bin:/bin".into()),
                (
                    "XDG_CONFIG_HOME".into(),
                    self.root.join("user").into_os_string(),
                ),
                (
                    "XDG_CONFIG_DIRS".into(),
                    self.root.join("system").into_os_string(),
                ),
            ]),
            &self.display,
        )
        .unwrap();
        AutostartEditor::new(env).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}
fn key(controller: &EventControllerKey, keyval: u32, state: u32) -> bool {
    let mut event = GdkEvent::new(GdkEventType::KeyPress);
    event
        .set_payload(GdkEventPayload::Key {
            time: 1,
            state,
            keyval,
            hardware_keycode: 0,
            group: 0,
            is_modifier: false,
            text: vec![],
        })
        .unwrap();
    controller.controller().handle_event(&event).unwrap()
}
fn capabilities() -> Value {
    let mut v = json!({});
    for a in SessionAction::ALL {
        v[action_key(a)] = json!({"available":matches!(a,SessionAction::Logout|SessionAction::Restart),"label":a.caption()});
    }
    v
}
fn intent() -> EndSessionIntent {
    let mut c = EndSessionCoordinator::default();
    c.request(
        EndSessionAction::Logout,
        true,
        true,
        ":1.1",
        &PolicyDecision {
            revision: 1,
            session_name: "UI fixture".into(),
            save_session: true,
            lock_before_sleep: false,
        },
        &InhibitorRegistry::new().unwrap(),
        Instant::now(),
    )
    .unwrap();
    c.current().unwrap().clone()
}
#[test]
fn installed_sdk_autostart_keyboard_add_edit_toggle_remove_preserves_system_and_unknown_fields() {
    let f = Fixture::new("autostart");
    let runtime = f.runtime();
    let view = AutostartPreferences::new(&runtime, f.editor()).unwrap();
    view.show().unwrap();
    for _ in 0..8 {
        runtime.main_loop().main_iteration_do(false).unwrap();
    }
    assert!(view.window.take_native_error().is_none());
    assert!(view.window.default_size().height <= 600);
    assert!(key(view.key_controller(), u32::from('n'), 4));
    view.filename.set_text("keyboard.desktop").unwrap();
    view.name.set_text("Keyboard fixture").unwrap();
    view.comment.set_text("Does not execute").unwrap();
    view.command.set_text("/bin/echo literal").unwrap();
    view.hook.set_active_id(Some("4")).unwrap();
    assert!(key(view.key_controller(), u32::from('s'), 4));
    let path = f.root.join("user/autostart/keyboard.desktop");
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("RunHook=4"));
    assert!(text.contains("Name=Keyboard fixture"));
    assert_eq!(
        view.name.widget().desktop_accessible().unwrap().get_name(),
        Some("Name".into())
    );
    view.list.widget().grab_focus().unwrap();
    assert!(
        key(view.key_controller(), 0xff50, 0),
        "List did not receive Home: {}",
        view.status()
    );
    view.name.set_text("Edited by keyboard").unwrap();
    key(view.key_controller(), u32::from('s'), 4);
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("Name=Edited by keyboard")
    );
    view.list.widget().grab_focus().unwrap();
    key(view.key_controller(), 0xff50, 0);
    key(view.key_controller(), 0x20, 0);
    assert!(fs::read_to_string(&path).unwrap().contains("Hidden=true"));
    view.list.widget().grab_focus().unwrap();
    key(view.key_controller(), 0xff50, 0);
    key(view.key_controller(), 0xffff, 0);
    assert!(path.exists());
    view.confirm_remove.set_active(true).unwrap();
    key(view.key_controller(), 0xffff, 0);
    assert!(!path.exists());
    let system = f.root.join("system/autostart");
    fs::create_dir_all(&system).unwrap();
    let source = "[Desktop Entry]\nName=Vendor\nExec=/bin/true\nX-Vendor=preserved\n";
    fs::write(system.join("vendor.desktop"), source).unwrap();
    key(view.key_controller(), 0xffc2, 0);
    view.list.widget().grab_focus().unwrap();
    key(view.key_controller(), 0xff50, 0);
    view.name.set_text("Local override").unwrap();
    key(view.key_controller(), u32::from('s'), 4);
    assert_eq!(
        fs::read_to_string(system.join("vendor.desktop")).unwrap(),
        source
    );
    assert!(
        fs::read_to_string(f.root.join("user/autostart/vendor.desktop"))
            .unwrap()
            .contains("X-Vendor=preserved")
    );
    key(view.key_controller(), 0xff1b, 0);
    assert!(view.window.widget().is_destroyed());
}
#[test]
fn native_logout_keyboard_cancel_disabled_actions_and_fresh_accessible_update_labels_emit_intent_only()
 {
    let f = Fixture::new("logout");
    let runtime = f.runtime();
    let view = LogoutDialog::new(&runtime, &intent(), capabilities()).unwrap();
    view.show().unwrap();
    assert!(view.window.default_size().height <= 600);
    assert!(view.window.default_size().width <= 800);
    assert!(key(view.key_controller(), 0xff1b, 0));
    assert_eq!(view.take_choice().unwrap().action, None);
    assert!(view.take_choice().is_none());
    let shutdown = &view
        .actions
        .iter()
        .find(|(a, _)| *a == SessionAction::Shutdown)
        .unwrap()
        .1;
    let _ = shutdown.clicked();
    assert!(view.take_choice().is_none());
    key(view.key_controller(), 0xff50, 0);
    key(view.key_controller(), 0xff0d, 0);
    let choice = view.take_choice().unwrap();
    assert_eq!(choice.action, Some(SessionAction::Logout));
    assert!(choice.allow_save);
    let mut changed = capabilities();
    changed["restart"]["label"] = "Restart and update".into();
    view.refresh(changed).unwrap();
    let restart = &view
        .actions
        .iter()
        .find(|(a, _)| *a == SessionAction::Restart)
        .unwrap()
        .1;
    assert_eq!(
        restart.widget().desktop_accessible().unwrap().get_name(),
        Some("Restart and update".into())
    );
    restart.widget().grab_focus().unwrap();
    key(view.key_controller(), 0xff0d, 0);
    assert_eq!(view.take_choice().unwrap().caption, "Restart and update");
    let mut fast = intent();
    fast.requested_save = false;
    fast.save_session = false;
    let fast = LogoutDialog::new(&runtime, &fast, capabilities()).unwrap();
    assert!(!fast.save.widget().is_sensitive());
    fast.save.set_active(true).unwrap();
    fast.actions
        .iter()
        .find(|(a, _)| *a == SessionAction::Logout)
        .unwrap()
        .1
        .clicked()
        .unwrap();
    assert!(!fast.take_choice().unwrap().allow_save);
    assert!(view.window.take_native_error().is_none());
}
