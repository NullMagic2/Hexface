//! Module: hexface.tests.session_installation
//! Purpose: Qualify native login selection, owned rollback and active-session exclusion.
//! Created: 2026-12-09
//! Architecture: Only temporary prefixes/configuration roots are installed; independent file
//! reads and real alias help commands qualify effects without changing the host login.
use hexface::desktop_installation::DesktopComponentInstallation;
use hexface::session_manager::*;
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};
const PROGRAM: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    installation: ManagedSessionInstallation,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "hexface-session-install-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let base = DesktopComponentInstallation::new(
            &root.join("prefix space"),
            &root.join("config"),
            &root.join("data"),
            &root.join("config/scales.json"),
        )
        .unwrap();
        Self {
            root,
            installation: ManagedSessionInstallation::new(base),
        }
    }
    fn install(&self) {
        self.installation.install(Path::new(PROGRAM), None).unwrap();
    }
    fn file(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
#[test]
fn packaged_login_coexists_with_existing_xfce_and_survives_upgrade() {
    let f = Fixture::new();
    let prefix = f.file("data/hexface/login/native");
    let config = f.file("config/hexface/display-scales.json");
    let files = [
        f.file("config/xfce4/xfconf/xfce-perchannel-xml/xfce4-session.xml"),
        f.file("config/autostart/xfce4-panel.desktop"),
        f.file("data/applications/xfce-settings-manager.desktop"),
        prefix.join("share/xsessions/hextk-xfce.desktop"),
    ];
    for file in &files {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "existing user file").unwrap();
    }
    let deployment = ManagedSessionInstallation::new(
        DesktopComponentInstallation::packaged(&prefix, &config).unwrap(),
    );
    for _ in 0..2 {
        deployment.install(Path::new(PROGRAM), None).unwrap();
        let login = ManagedSessionInstallation::from_prefix(&prefix)
            .unwrap()
            .unwrap();
        assert!(login.desktop().is_packaged());
        assert_eq!(login.selected_backend().unwrap(), SessionBackend::Native);
        assert!(!login.desktop().session_configuration().exists());
        assert!(!prefix.join("config/autostart/xfce4-panel.desktop").exists());
        assert!(
            prefix
                .join("share/applications/hexface-settings-manager.desktop")
                .exists()
        );
        login.preflight().unwrap();
    }
    ManagedSessionInstallation::from_prefix(&prefix)
        .unwrap()
        .unwrap()
        .uninstall()
        .unwrap();
    for file in files {
        assert_eq!(fs::read_to_string(file).unwrap(), "existing user file");
    }
}

#[test]
fn native_entries_aliases_selection_upgrade_and_removal_preserve_user_configuration() {
    let f = Fixture::new();
    f.install();
    assert_eq!(
        f.installation.selected_backend().unwrap(),
        SessionBackend::Retained
    );
    for mode in ["native", "retained"] {
        let text =
            fs::read_to_string(f.file(&format!("data/xsessions/hexface-{mode}.desktop"))).unwrap();
        assert!(text.contains(&format!("--session-backend {mode}")));
    }
    for command in [
        "hexface-session-manager",
        "hexface-session-settings",
        "hexface-session-logout",
        "xfce4-session-settings",
    ] {
        let result = std::process::Command::new(f.file(&format!("prefix space/bin/{command}")))
            .arg("--help")
            .env_remove("DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("Hexface"));
    }
    let settings_entry = f.file("data/applications/hexface-notifications-settings.desktop");
    let entry = fs::read_to_string(&settings_entry).unwrap();
    assert!(entry.contains(" --notification-settings\n"));
    let settings = std::process::Command::new(f.installation.desktop().executable())
        .args(["--notification-settings", "--version"])
        .env_remove("DISPLAY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .output()
        .unwrap();
    assert!(
        settings.status.success()
            && settings
                .stdout
                .starts_with(b"hexface-notifications-settings ")
    );
    assert!(f.file("prefix space/bin/hexface-notifications").is_file());
    let xml = f.installation.desktop().session_configuration();
    let user = fs::read_to_string(&xml).unwrap().replace(
        "</channel>",
        "<property name=\"UserPreference\" type=\"bool\" value=\"true\"/></channel>",
    );
    fs::write(&xml, &user).unwrap();
    fs::write(f.file("config/scales.json"), b"user scale preferences").unwrap();
    fs::write(f.file("config/foreign-session"), b"foreign").unwrap();
    f.installation
        .select_backend(SessionBackend::Native)
        .unwrap();
    assert!(
        fs::read_to_string(f.file("data/xsessions/hextk-xfce.desktop"))
            .unwrap()
            .contains("--session-backend native")
    );
    f.install();
    assert_eq!(
        f.installation.selected_backend().unwrap(),
        SessionBackend::Native
    );
    f.installation
        .select_backend(SessionBackend::Retained)
        .unwrap();
    assert_eq!(fs::read_to_string(&xml).unwrap(), user);
    f.installation.uninstall().unwrap();
    assert!(!settings_entry.exists());
    assert!(!f.file("prefix space/bin/hexface-notifications").exists());
    assert!(!f.installation.desktop().executable().exists());
    assert!(!f.file("data/xsessions/hexface-native.desktop").exists());
    assert_eq!(fs::read_to_string(xml).unwrap(), user);
    assert_eq!(
        fs::read(f.file("config/scales.json")).unwrap(),
        b"user scale preferences"
    );
    assert_eq!(
        fs::read(f.file("config/foreign-session")).unwrap(),
        b"foreign"
    );
}
#[test]
fn active_managed_session_blocks_install_selection_and_uninstall() {
    let f = Fixture::new();
    f.install();
    let before = fs::read(f.file("data/xsessions/hextk-xfce.desktop")).unwrap();
    let guard = f.installation.acquire_session().unwrap();
    assert!(
        f.installation
            .select_backend(SessionBackend::Native)
            .is_err()
    );
    assert!(f.installation.install(Path::new(PROGRAM), None).is_err());
    assert!(f.installation.uninstall().is_err());
    assert_eq!(
        fs::read(f.file("data/xsessions/hextk-xfce.desktop")).unwrap(),
        before
    );
    drop(guard);
    f.installation
        .select_backend(SessionBackend::Native)
        .unwrap();
}
#[test]
fn foreign_files_images_helpers_and_redirected_parents_are_preserved() {
    let f = Fixture::new();
    fs::create_dir_all(f.file("data/xsessions")).unwrap();
    fs::write(f.file("data/xsessions/hexface-native.desktop"), b"foreign").unwrap();
    assert!(f.installation.install(Path::new(PROGRAM), None).is_err());
    assert_eq!(
        fs::read(f.file("data/xsessions/hexface-native.desktop")).unwrap(),
        b"foreign"
    );
    assert!(!f.installation.desktop().executable().exists());
    let f = Fixture::new();
    f.install();
    let replaced = f.file("replacement");
    fs::copy(PROGRAM, &replaced).unwrap();
    fs::rename(replaced, f.installation.desktop().executable()).unwrap();
    let bytes = fs::read(f.installation.desktop().executable()).unwrap();
    assert!(f.installation.uninstall().is_err());
    assert_eq!(
        fs::read(f.installation.desktop().executable()).unwrap(),
        bytes
    );
    let f = Fixture::new();
    f.install();
    let helper = f.file("prefix space/bin/hexface-session-settings");
    fs::remove_file(&helper).unwrap();
    fs::write(&helper, b"foreign helper").unwrap();
    assert!(f.installation.uninstall().is_err());
    assert_eq!(fs::read(helper).unwrap(), b"foreign helper");
    let f = Fixture::new();
    let elsewhere = f.file("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    symlink(&elsewhere, f.file("data")).unwrap();
    assert!(f.installation.install(Path::new(PROGRAM), None).is_err());
    assert_eq!(fs::read_dir(elsewhere).unwrap().count(), 0);
}
#[test]
fn returned_late_failure_rolls_back_desktop_image_aliases_receipts_and_selection() {
    let f = Fixture::new();
    f.install();
    f.installation
        .select_backend(SessionBackend::Native)
        .unwrap();
    let receipt = f.file("prefix space/share/hextk/session-install.json");
    let before = fs::read(&receipt).unwrap();
    let entry = fs::read(f.file("data/xsessions/hextk-xfce.desktop")).unwrap();
    let temp = f
        .file("prefix space/bin/hexface-session-settings")
        .with_extension(format!("hexface-session-install-{}", std::process::id()));
    fs::write(&temp, b"foreign temporary file").unwrap();
    assert!(f.installation.install(Path::new(PROGRAM), None).is_err());
    assert_eq!(fs::read(receipt).unwrap(), before);
    assert_eq!(
        fs::read(f.file("data/xsessions/hextk-xfce.desktop")).unwrap(),
        entry
    );
    assert_eq!(fs::read(&temp).unwrap(), b"foreign temporary file");
    fs::remove_file(temp).unwrap();
    f.installation.preflight().unwrap();
}
#[test]
fn managed_profile_is_complete_exclusive_and_never_replaces_user_data() {
    let f = Fixture::new();
    f.install();
    let path = SessionConfig::path_for(f.installation.desktop().preferences_path());
    let first = path
        .parent()
        .unwrap()
        .join("fresh/hextk/display-scales.session-manager.json");
    assert!(initialize_managed_profile(&first).unwrap().features.restore);
    assert!(first.is_file());
    let profile = initialize_managed_profile(&path).unwrap();
    assert!(
        profile.startup.enabled
            && profile.features.xsmp
            && profile.features.legacy_save
            && profile.features.autostart
            && profile.features.restore
            && profile.features.system_actions
    );
    assert!(!profile.features.command_lifecycle);
    let mut user = profile;
    user.features.autostart = false;
    fs::write(&path, serde_json::to_vec(&user.value()).unwrap()).unwrap();
    let before = fs::read(&path).unwrap();
    assert_eq!(initialize_managed_profile(&path).unwrap(), user);
    assert_eq!(fs::read(&path).unwrap(), before);
    f.installation.uninstall().unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
    let f = Fixture::new();
    f.install();
    let path = SessionConfig::path_for(f.installation.desktop().preferences_path());
    let target = f.file("foreign-profile");
    fs::write(&target, b"foreign").unwrap();
    symlink(&target, &path).unwrap();
    assert!(initialize_managed_profile(&path).is_err());
    assert_eq!(fs::read(target).unwrap(), b"foreign");
}

#[test]
fn backend_selection_cli_is_headless_and_rejects_unknown_or_ambiguous_actions() {
    let f = Fixture::new();
    f.install();
    let run = |mode: &str, install: bool| {
        let mut c = std::process::Command::new(PROGRAM);
        c.args(["--select-session-backend", mode, "--prefix"])
            .arg(f.file("prefix space"))
            .arg("--config")
            .arg(f.installation.desktop().preferences_path())
            .env_remove("DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS");
        if install {
            c.arg("--install");
        }
        c.output().unwrap()
    };
    assert!(run("native", false).status.success());
    assert_eq!(
        f.installation.selected_backend().unwrap(),
        SessionBackend::Native
    );
    let before = fs::read(f.file("prefix space/share/hextk/session-install.json")).unwrap();
    assert!(!run("wayland", false).status.success());
    assert!(!run("retained", true).status.success());
    assert_eq!(
        fs::read(f.file("prefix space/share/hextk/session-install.json")).unwrap(),
        before
    );
    assert!(run("retained", false).status.success());
}

#[test]
fn finder_v1_migration_preserves_data_and_rejects_foreign_launchers() {
    use std::os::unix::fs::MetadataExt;
    let f = Fixture::new();
    f.install();
    let receipt = f.file("prefix space/share/hextk/native-desktop-install.json");
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    legacy["version"] = 1.into();
    for key in ["commands", "files"] {
        legacy[key].as_array_mut().unwrap().retain(|v| {
            let path = Path::new(v.as_str().unwrap());
            if matches!(
                path.file_name().unwrap().to_str(),
                Some("hex-appfinder" | "hex-appfinder.desktop" | "hex-run.desktop")
            ) {
                assert!(path.starts_with(&f.root));
                fs::remove_file(path).unwrap();
                false
            } else {
                true
            }
        });
    }
    fs::write(&receipt, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let bin = f.file("prefix space/bin/hex-appfinder");
    let run = bin.with_file_name("xfrun4");
    let data = f.file("config/finder-user-settings");
    fs::write(&data, b"my preferences").unwrap();
    fs::write(&bin, b"foreign").unwrap();
    assert!(f.installation.install(Path::new(PROGRAM), None).is_err());
    assert_eq!(fs::read(&bin).unwrap(), b"foreign");
    fs::remove_file(&bin).unwrap();
    f.install();
    let image = fs::metadata(f.installation.desktop().executable()).unwrap();
    for name in ["hex-appfinder", "xfrun4", "xfce4-appfinder"] {
        let alias = fs::metadata(bin.with_file_name(name)).unwrap();
        assert_eq!((image.dev(), image.ino()), (alias.dev(), alias.ino()));
    }
    let current: serde_json::Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    assert_eq!(current["version"], 2);
    for name in ["hex-appfinder.desktop", "hex-run.desktop"] {
        let entry = current["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|p| p.as_str())
            .find(|p| Path::new(p).ends_with(name))
            .unwrap();
        let text = fs::read_to_string(entry).unwrap();
        assert!(text.contains("bin/hex-appfinder"));
        assert_eq!(text.contains("--collapsed"), name == "hex-run.desktop");
    }
    fs::remove_file(&run).unwrap();
    fs::write(&run, b"replacement").unwrap();
    assert!(f.installation.install(Path::new(PROGRAM), None).is_err());
    assert!(f.installation.uninstall().is_err());
    assert_eq!(fs::read(&run).unwrap(), b"replacement");
    fs::remove_file(&run).unwrap();
    fs::hard_link(&bin, &run).unwrap();
    f.installation.uninstall().unwrap();
    assert!(!bin.exists() && !run.exists());
    assert_eq!(fs::read(&data).unwrap(), b"my preferences");
}
