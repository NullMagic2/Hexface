//! Module: hexface.tests.default_applications
//! Purpose: Verify MIME association persistence, precedence, reset and fresh SDK launches.
//! Created: 2026-12-07
//! Architecture: Explicit temporary XDG roots and argument-recording applications avoid host
//! preferences. Desktop-specific overrides, stale editors and malformed data remain reviewable.
use hexface::default_applications::*;
use hexface::uri_launcher::{DesktopDirectories, UriLaunchEnvironment, launch_default_for_uri};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
static NEXT: AtomicUsize = AtomicUsize::new(0);
const MIME: &str = "application/x-hexface-fixture";
struct Fixture {
    root: PathBuf,
    dirs: DesktopDirectories,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "hexface-mime-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for p in [
            "user-config",
            "system-config",
            "user-data/applications",
            "system-data/applications",
            "system-data/mime",
        ] {
            std::fs::create_dir_all(root.join(p)).unwrap();
        }
        std::fs::write(
            root.join("record.py"),
            format!(
                "import sys\nwith open({:?},'a') as f: f.write(repr(sys.argv[1:])+'\\n')\n",
                root.join("launches.log")
            ),
        )
        .unwrap();
        for (name, side) in [("system", "system-data"), ("chosen", "user-data")] {
            std::fs::write(root.join(format!("{side}/applications/{name}.desktop")),format!("[Desktop Entry]\nType=Application\nName=Leitor café {name}\nExec=/usr/bin/python3 {} {name} %u\nMimeType={MIME};text/plain;\n",root.join("record.py").display())).unwrap();
        }
        std::fs::write(
            root.join("system-config/mimeapps.list"),
            format!("[Default Applications]\n{MIME}=system.desktop;\ntext/plain=system.desktop;\n"),
        )
        .unwrap();
        std::fs::write(
            root.join("system-data/mime/globs2"),
            format!("70:{MIME}:*.hexfacemime\n"),
        )
        .unwrap();
        std::fs::write(root.join("sample.hexfacemime"), "fixture").unwrap();
        let dirs = DesktopDirectories {
            config: vec![root.join("user-config"), root.join("system-config")],
            data: vec![root.join("user-data"), root.join("system-data")],
            desktops: vec!["hexface".into()],
        };
        Self { root, dirs }
    }
    fn editor(&self) -> DefaultApplications {
        DefaultApplications::new(self.dirs.clone()).unwrap()
    }
    fn observe(&self) -> AssociationObservation {
        self.editor().observe(&[MIME.into()]).unwrap()
    }
    fn launch(&self, expected: &str) {
        let uri = format!("file://{}", self.root.join("sample.hexfacemime").display());
        assert!(
            launch_default_for_uri(&uri, &self.dirs, &UriLaunchEnvironment::default()).unwrap()
        );
        let end = Instant::now() + Duration::from_secs(5);
        while !std::fs::read_to_string(self.root.join("launches.log"))
            .unwrap_or_default()
            .lines()
            .last()
            .is_some_and(|l| l.contains(expected))
        {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
#[test]
fn default_association_changes_and_resets_affect_fresh_sdk_file_launches() {
    let f = Fixture::new();
    let before = f.observe();
    assert_eq!(before.current[MIME].as_deref(), Some("system.desktop"));
    f.launch("system");
    let saved = f.editor().choose(&before, Some("chosen.desktop")).unwrap();
    assert_eq!(saved.current[MIME].as_deref(), Some("chosen.desktop"));
    f.launch("chosen");
    f.editor().choose(&saved, None).unwrap();
    f.launch("system");
}
#[test]
fn desktop_specific_user_overrides_are_retired_for_selected_types_only() {
    let f = Fixture::new();
    let advanced = f.root.join("user-config/hexface-mimeapps.list");
    std::fs::write(&advanced,format!("# advanced defaults\n[Default Applications]\n{MIME}=system.desktop;\ntext/plain=system.desktop;\n[Future Group]\nToken=kept\n")).unwrap();
    let generic = f.root.join("user-config/mimeapps.list");
    std::fs::write(&generic,format!("# comments survive\n[Removed Associations]\n{MIME}=chosen.desktop;\ntext/plain=chosen.desktop;\n[Future Group]\nValue=42\n")).unwrap();
    let changed = f
        .editor()
        .choose(&f.observe(), Some("chosen.desktop"))
        .unwrap();
    assert_eq!(changed.current[MIME].as_deref(), Some("chosen.desktop"));
    let advanced = std::fs::read_to_string(advanced).unwrap();
    assert!(!advanced.contains(MIME));
    assert!(advanced.contains("text/plain=system.desktop;"));
    assert!(advanced.contains("Token=kept"));
    let generic = std::fs::read_to_string(generic).unwrap();
    assert!(generic.contains("# comments survive"));
    assert!(generic.contains("text/plain=chosen.desktop;"));
    assert!(generic.contains("Value=42"));
}
#[test]
fn stale_editor_and_missing_application_are_refused_without_losing_unrelated_edits() {
    let f = Fixture::new();
    let old = f.observe();
    std::fs::write(
        f.root.join("user-config/mimeapps.list"),
        "[Future]\nKeep=one\n",
    )
    .unwrap();
    assert!(f.editor().choose(&old, Some("chosen.desktop")).is_err());
    let fresh = f.observe();
    std::fs::remove_file(f.root.join("user-data/applications/chosen.desktop")).unwrap();
    assert!(f.editor().choose(&fresh, Some("chosen.desktop")).is_err());
    assert_eq!(
        std::fs::read_to_string(f.root.join("user-config/mimeapps.list")).unwrap(),
        "[Future]\nKeep=one\n"
    );
}
#[test]
fn malformed_symlink_and_oversized_user_files_are_preserved_and_diagnosed() {
    let f = Fixture::new();
    let file = f.root.join("user-config/mimeapps.list");
    let bytes = "[Default Applications]\ntext/plain=a.desktop;\ntext/plain=b.desktop;\n";
    std::fs::write(&file, bytes).unwrap();
    assert!(f.editor().observe(&["text/plain".into()]).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), bytes);
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(f.root.join("system-config/mimeapps.list"), &file).unwrap();
    assert!(f.editor().observe(&[MIME.into()]).is_err());
    std::fs::remove_file(file).unwrap();
}
#[test]
fn mime_aliases_and_preferred_categories_use_consistent_validated_associations() {
    let f = Fixture::new();
    std::fs::write(
        f.root.join("system-data/mime/aliases"),
        format!("application/x-hexface-alias {MIME}\n"),
    )
    .unwrap();
    assert_eq!(
        f.editor()
            .observe(&["application/x-hexface-alias".into()])
            .unwrap()
            .types,
        [MIME]
    );
    for bad in [
        "",
        "text/plain\nInjected=value",
        "../text/plain",
        "text/plain;other",
        "text/*",
    ] {
        assert!(validate_mime(bad).is_err());
    }
    let types = PREFERRED[0]
        .1
        .iter()
        .map(|m| m.to_string())
        .collect::<Vec<_>>();
    let view = f.editor().observe(&types).unwrap();
    let after = f.editor().choose(&view, Some("chosen.desktop")).unwrap();
    assert!(
        after
            .current
            .values()
            .all(|v| v.as_deref() == Some("chosen.desktop"))
    );
}
#[test]
fn unavailable_or_hidden_applications_do_not_become_selectable_defaults() {
    let f = Fixture::new();
    for (id, extra) in [
        ("missing", "Exec=/no/such/program %u\n"),
        ("hidden", "Exec=/usr/bin/true %u\nHidden=true\n"),
        ("plain", "Exec=/usr/bin/true\n"),
        ("badfield", "Exec=/usr/bin/true %u %Z\n"),
    ] {
        std::fs::write(
            f.root.join(format!("user-data/applications/{id}.desktop")),
            format!("[Desktop Entry]\nType=Application\nName={id}\n{extra}"),
        )
        .unwrap();
    }
    let view = f.observe();
    assert_eq!(view.applications.len(), 2);
    assert!(
        view.applications
            .iter()
            .all(|a| a.name.starts_with("Leitor café"))
    );
    assert!(f.editor().choose(&view, Some("missing.desktop")).is_err());
}

#[test]
fn reset_clears_selected_legacy_user_data_overrides_without_writing_system_defaults() {
    let f = Fixture::new();
    let legacy = f.root.join("user-data/applications/mimeapps.list");
    std::fs::write(&legacy,format!("[Default Applications]\n{MIME}=chosen.desktop;\ntext/plain=chosen.desktop;\n[Added Associations]\n{MIME}=chosen.desktop;\n")).unwrap();
    let system = std::fs::read(f.root.join("system-config/mimeapps.list")).unwrap();
    let before = f.observe();
    f.editor().choose(&before, None).unwrap();
    assert_eq!(f.observe().current[MIME].as_deref(), Some("system.desktop"));
    let legacy = std::fs::read_to_string(legacy).unwrap();
    assert!(!legacy.contains(MIME));
    assert!(legacy.contains("text/plain=chosen.desktop;"));
    assert_eq!(
        std::fs::read(f.root.join("system-config/mimeapps.list")).unwrap(),
        system
    );
}
#[test]
fn write_denial_preserves_unrelated_defaults_and_restores_committed_files() {
    use std::os::unix::fs::PermissionsExt;
    // A refused first publication leaves every association byte-identical.
    let f = Fixture::new();
    std::fs::write(f.root.join("user-config/.hexface-mimeapps.lock"), "").unwrap();
    let types = [MIME.into(), "text/plain".into()];
    let before = f.editor().observe(&types).unwrap();
    assert_eq!(before.current[MIME].as_deref(), Some("system.desktop"));
    std::fs::set_permissions(
        f.root.join("user-config"),
        std::fs::Permissions::from_mode(0o555),
    )
    .unwrap();
    let outcome = f.editor().choose(&before, Some("chosen.desktop"));
    std::fs::set_permissions(
        f.root.join("user-config"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert!(outcome.is_err());
    assert!(!f.root.join("user-config/mimeapps.list").exists());
    let after = f.editor().observe(&types).unwrap();
    assert_eq!(after.current[MIME].as_deref(), Some("system.desktop"));
    assert_eq!(
        after.current["text/plain"].as_deref(),
        Some("system.desktop")
    );
    // A later denial restores the already-published file and keeps unrelated types.
    let f = Fixture::new();
    let generic = f.root.join("user-config/mimeapps.list");
    let generic_bytes =
        format!("[Default Applications]\n{MIME}=chosen.desktop;\ntext/plain=chosen.desktop;\n");
    std::fs::write(&generic, &generic_bytes).unwrap();
    let legacy = f.root.join("user-data/applications/mimeapps.list");
    let legacy_bytes = format!("[Default Applications]\n{MIME}=chosen.desktop;\n");
    std::fs::write(&legacy, &legacy_bytes).unwrap();
    let before = f.editor().observe(&types).unwrap();
    assert_eq!(before.current[MIME].as_deref(), Some("chosen.desktop"));
    std::fs::set_permissions(
        f.root.join("user-data/applications"),
        std::fs::Permissions::from_mode(0o555),
    )
    .unwrap();
    let outcome = f.editor().choose(&before, None);
    std::fs::set_permissions(
        f.root.join("user-data/applications"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert!(outcome.is_err());
    assert_eq!(std::fs::read_to_string(&generic).unwrap(), generic_bytes);
    assert_eq!(std::fs::read_to_string(&legacy).unwrap(), legacy_bytes);
    let after = f.editor().observe(&types).unwrap();
    assert_eq!(after.current[MIME].as_deref(), Some("chosen.desktop"));
    assert_eq!(
        after.current["text/plain"].as_deref(),
        Some("chosen.desktop")
    );
}
