//! Module: hexface.tests.session_preferences
//! Purpose: Verify lossless autostart overrides, stale selections and strict logout options.
//! Created: 2026-12-09
//! Architecture: Temporary XDG trees and literal commands are observed only, never launched.
use hexface::desktop_bus::BusValue as B;
use hexface::session_actions::SessionAction;
use hexface::session_manager::*;
use std::collections::BTreeMap;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    editor: AutostartEditor,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "hexface-prefs-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for name in ["user/autostart", "system/autostart"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        std::fs::set_permissions(
            root.join("user/autostart"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let env = SessionEnvironment::new(
            BTreeMap::from([
                ("HOME".into(), root.clone().into_os_string()),
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("XDG_CONFIG_HOME".into(), root.join("user").into_os_string()),
                (
                    "XDG_CONFIG_DIRS".into(),
                    root.join("system").into_os_string(),
                ),
            ]),
            ":987",
        )
        .unwrap();
        let editor = AutostartEditor::new(env).unwrap();
        Self { root, editor }
    }
    fn system(&self, text: &str) {
        std::fs::write(self.root.join("system/autostart/item.desktop"), text).unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(
            self.root.join("user/autostart"),
            std::fs::Permissions::from_mode(0o700),
        );
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn fields(hook: u8) -> AutostartFields {
    AutostartFields {
        name: "Example".into(),
        comment: "Keep ; $() literal".into(),
        command: "/bin/echo \"literal ; $()\"".into(),
        hook,
    }
}
const SYSTEM: &str = "# vendor comment\n[Desktop Entry]\nType=Application\nName=System\nName[pt_BR]=Sistema\nExec=/bin/true\nOnlyShowIn=GNOME;\nIcon=vendor-icon\nX-Vendor-Key=unchanged\n[Other Group]\nCustom=retained\n";
#[test]
fn add_edit_all_hooks_toggle_and_remove_user_only_entries_never_execute_commands() {
    let f = Fixture::new();
    for hook in 0..=7 {
        let name = format!("user-{hook}.desktop");
        let added = f.editor.add(&name, &fields(hook)).unwrap();
        assert_eq!(added.fields.hook, hook);
        assert!(added.enabled);
        let mut next = added.fields.clone();
        next.name = "Updated".into();
        let edited = f.editor.edit(&added, &next).unwrap();
        assert_eq!(edited.fields.name, "Updated");
        let disabled = f.editor.set_enabled(&edited, false).unwrap();
        assert!(!disabled.enabled);
        let enabled = f.editor.set_enabled(&disabled, true).unwrap();
        assert!(enabled.enabled);
        f.editor.remove(&enabled).unwrap();
        assert!(f.editor.observe(&name).unwrap().is_none());
    }
    assert!(f.editor.catalog().unwrap().is_empty());
    let mut passive = fields(0);
    let marker = f.root.join("must-not-execute");
    passive.command = format!("/usr/bin/touch {}", marker.display());
    f.editor.add("passive.desktop", &passive).unwrap();
    assert!(!marker.exists());
}
#[test]
fn editing_system_entry_copies_user_override_and_preserves_localized_unknown_groups_and_source() {
    let f = Fixture::new();
    f.system(SYSTEM);
    let original = f.editor.observe("item.desktop").unwrap().unwrap();
    let edited = f.editor.edit(&original, &fields(3)).unwrap();
    let user = std::fs::read_to_string(&edited.path).unwrap();
    for text in [
        "# vendor comment",
        "Name[pt_BR]=Sistema",
        "Icon=vendor-icon",
        "X-Vendor-Key=unchanged",
        "[Other Group]\nCustom=retained",
    ] {
        assert!(user.contains(text), "{text}");
    }
    assert_eq!(
        std::fs::read_to_string(f.root.join("system/autostart/item.desktop")).unwrap(),
        SYSTEM
    );
    assert_eq!(
        std::fs::metadata(edited.path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}
#[test]
fn toggling_foreign_desktop_adds_override_and_removal_masks_system_without_deleting_it() {
    let f = Fixture::new();
    f.system(SYSTEM);
    let original = f.editor.observe("item.desktop").unwrap().unwrap();
    assert!(!original.enabled);
    let enabled = f.editor.set_enabled(&original, true).unwrap();
    assert!(enabled.enabled && enabled.eligible);
    let text = std::fs::read_to_string(&enabled.path).unwrap();
    assert!(text.contains("OnlyShowIn=GNOME;"));
    assert!(text.contains("X-XFCE-Autostart-Override=true"));
    f.editor.remove(&enabled).unwrap();
    assert!(!f.editor.observe("item.desktop").unwrap().unwrap().enabled);
    assert_eq!(
        std::fs::read_to_string(f.root.join("system/autostart/item.desktop")).unwrap(),
        SYSTEM
    );
}
#[test]
fn stale_replaced_removed_and_new_overrides_cannot_rewrite_another_launcher() {
    let f = Fixture::new();
    f.system(SYSTEM);
    let old = f.editor.observe("item.desktop").unwrap().unwrap();
    f.system(&SYSTEM.replace("Name=System", "Name=Changed"));
    assert!(f.editor.edit(&old, &fields(0)).is_err());
    assert!(f.editor.set_enabled(&old, true).is_err());
    assert!(f.editor.remove(&old).is_err());
    let current = f.editor.observe("item.desktop").unwrap().unwrap();
    std::fs::write(f.root.join("user/autostart/item.desktop"), SYSTEM).unwrap();
    assert!(f.editor.edit(&current, &fields(0)).is_err());
    let current = f.editor.observe("item.desktop").unwrap().unwrap();
    std::fs::remove_file(&current.path).unwrap();
    assert!(f.editor.remove(&current).is_err());
    assert!(f.editor.add("item.desktop", &fields(0)).is_err());
}
#[test]
fn invalid_commands_names_hooks_duplicates_and_symlinks_are_refused_without_publication() {
    let f = Fixture::new();
    for name in [
        "../other.desktop",
        "bad/name.desktop",
        ".private.desktop",
        "item.txt",
    ] {
        assert!(f.editor.add(name, &fields(0)).is_err());
    }
    for command in [
        "",
        "/bin/echo \"unterminated",
        "/missing/application",
        "/bin/true\n/bin/false",
    ] {
        let mut invalid = fields(0);
        invalid.command = command.into();
        assert!(f.editor.add("bad.desktop", &invalid).is_err());
    }
    assert!(f.editor.add("bad.desktop", &fields(8)).is_err());
    assert!(f.editor.catalog().unwrap().is_empty());
    f.system("[Desktop Entry]\nName=One\nName=Two\nExec=/bin/true\n");
    assert!(f.editor.observe("item.desktop").is_err());
    std::fs::remove_file(f.root.join("system/autostart/item.desktop")).unwrap();
    symlink("/bin/true", f.root.join("user/autostart/item.desktop")).unwrap();
    assert!(f.editor.observe("item.desktop").is_err());
}
#[test]
fn held_writer_lease_and_write_denial_leave_last_complete_user_entry_unchanged() {
    let f = Fixture::new();
    let original = f.editor.add("item.desktop", &fields(0)).unwrap();
    let before = std::fs::read(&original.path).unwrap();
    let lock = f.root.join("user/autostart/.hexface-autostart.lock");
    std::fs::write(&lock, "held").unwrap();
    assert!(f.editor.edit(&original, &fields(1)).is_err());
    assert_eq!(std::fs::read(&original.path).unwrap(), before);
    std::fs::remove_file(lock).unwrap();
    std::fs::set_permissions(
        f.root.join("user/autostart"),
        std::fs::Permissions::from_mode(0o500),
    )
    .unwrap();
    assert!(f.editor.edit(&original, &fields(1)).is_err());
    assert_eq!(std::fs::read(&original.path).unwrap(), before);
}
#[test]
fn enabling_explicit_current_desktop_exclusion_preserves_other_desktop_exclusions() {
    let f = Fixture::new();
    f.system("[Desktop Entry]\nName=Excluded\nExec=/bin/true\nNotShowIn=XFCE;Hexface;KDE;\n");
    let old = f.editor.observe("item.desktop").unwrap().unwrap();
    assert!(!old.enabled);
    let current = f.editor.set_enabled(&old, true).unwrap();
    assert!(current.eligible);
    assert!(
        std::fs::read_to_string(current.path)
            .unwrap()
            .contains("NotShowIn=KDE;")
    );
}
#[test]
fn logout_long_short_and_combined_flags_preserve_exact_save_and_action_arguments() {
    for (long, short, action, member) in [
        ("--logout", "-l", SessionAction::Logout, "Logout"),
        ("--halt", "-h", SessionAction::Shutdown, "Shutdown"),
        ("--reboot", "-r", SessionAction::Restart, "Restart"),
        ("--suspend", "-s", SessionAction::Suspend, "Suspend"),
        ("--hibernate", "-i", SessionAction::Hibernate, "Hibernate"),
        (
            "--hybrid-sleep",
            "-b",
            SessionAction::HybridSleep,
            "HybridSleep",
        ),
        (
            "--switch-user",
            "-u",
            SessionAction::SwitchUser,
            "SwitchUser",
        ),
    ] {
        for flag in [long, short] {
            for fast in [false, true] {
                let args = if fast {
                    vec![flag.into(), "--fast".into()]
                } else {
                    vec![flag.into()]
                };
                let options = LogoutOptions::parse(args).unwrap();
                assert_eq!(options.action, Some(action));
                let (method, body) = options.request();
                assert_eq!(method, member);
                assert_eq!(
                    body,
                    match action {
                        SessionAction::Logout => vec![B::Bool(false), B::Bool(!fast)],
                        SessionAction::Restart | SessionAction::Shutdown => vec![B::Bool(!fast)],
                        _ => vec![],
                    }
                );
            }
        }
    }
    assert_eq!(
        LogoutOptions::parse(Vec::<String>::new())
            .unwrap()
            .request(),
        ("Logout", vec![B::Bool(true), B::Bool(true)])
    );
    assert_eq!(
        LogoutOptions::parse(vec!["-lf".into()]).unwrap().request(),
        ("Logout", vec![B::Bool(false), B::Bool(false)])
    );
    assert!(LogoutOptions::parse(vec!["-V".into()]).unwrap().version);
}
#[test]
fn logout_rejects_conflicting_duplicate_unknown_and_information_action_mixtures() {
    for args in [
        vec!["--logout", "--reboot"],
        vec!["-lr"],
        vec!["--logout", "-l"],
        vec!["--fast", "-f"],
        vec!["--unknown"],
        vec!["--display", ":1"],
        vec!["--version", "--halt"],
        vec!["--help", "--fast"],
        vec!["--"],
        vec!["relative-argument"],
    ] {
        assert!(LogoutOptions::parse(args.into_iter().map(str::to_owned)).is_err());
    }
}
