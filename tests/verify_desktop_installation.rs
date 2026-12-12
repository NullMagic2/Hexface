//! Module: hex_toolkit.tests.verify_desktop_installation
//! Purpose: Verify reversible native session installation and shared component preferences.
//! Created: 2026-11-26
//! Architecture: Temporary prefixes own all targets. Real installed executable/help commands
//! verify stable targets; collision and Xfconf rewrite scenarios verify upgrade ownership.

use hex_toolkit::desktop_installation::{DESKTOP_COMPONENT_COMMANDS, DesktopComponentInstallation};
use hex_toolkit::desktop_shell::DesktopComponentPreferences;
use std::path::{Path, PathBuf};

const DESKTOP: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");

struct Directory(PathBuf);
impl Directory {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("hextk-d03-install-{}-{name}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn layout(&self) -> DesktopComponentInstallation {
        DesktopComponentInstallation::new(
            &self.0.join("prefix space"),
            &self.0.join("config"),
            &self.0.join("data"),
            &self.0.join("config/scales.json"),
        )
        .unwrap()
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn installed_helpers_survive_source_removal_and_upgrade_preserves_rewritten_session() {
    let dir = Directory::new("upgrade");
    let layout = dir.layout();
    let source = dir.0.join("source");
    std::fs::copy(DESKTOP, &source).unwrap();
    layout.install(&source).unwrap();
    let descriptor =
        std::fs::read_to_string(dir.0.join("data/xsessions/hextk-xfce.desktop")).unwrap();
    assert!(descriptor.contains("Name=Hexface\n"));
    assert!(descriptor.contains("DesktopNames=Hexface;XFCE;HexTk;\n"));
    std::fs::remove_file(source).unwrap();
    let session = layout.session_configuration();
    let rewritten = std::fs::read_to_string(&session)
        .unwrap()
        .replace("<!-- X-HexTk-NativeDesktop=true -->", "")
        .replace(
            "SaveOnExit\" type=\"bool\" value=\"false",
            "SaveOnExit\" type=\"bool\" value=\"true",
        );
    std::fs::write(&session, &rewritten).unwrap();
    let preferences = dir.0.join("config/scales.json");
    std::fs::write(&preferences, "saved-preferences").unwrap();
    layout.install(Path::new(DESKTOP)).unwrap();
    assert_eq!(std::fs::read_to_string(&session).unwrap(), rewritten);
    for (name, _) in DESKTOP_COMPONENT_COMMANDS {
        let output = std::process::Command::new(layout.executable().parent().unwrap().join(name))
            .arg("--help")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let help = String::from_utf8_lossy(&output.stdout);
        assert!(help.contains(if *name == "xfce4-session-logout" {
            "Hexface session logout"
        } else {
            "HexTk"
        }));
    }
    layout.uninstall().unwrap();
    assert!(!layout.executable().exists());
    assert!(!session.exists());
    assert_eq!(
        std::fs::read_to_string(preferences).unwrap(),
        "saved-preferences"
    );
}

#[test]
fn foreign_targets_and_symlinks_are_rejected_before_installation() {
    for name in [
        "data/applications/xfce-ui-settings.desktop",
        "prefix space/bin/xfce4-appfinder",
    ] {
        let dir = Directory::new(if name.contains("applications") {
            "foreign-entry"
        } else {
            "foreign-command"
        });
        let target = dir.0.join(name);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, "foreign").unwrap();
        assert!(dir.layout().install(Path::new(DESKTOP)).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "foreign");
        assert!(!dir.layout().executable().exists());
    }
    #[cfg(unix)]
    {
        let dir = Directory::new("symlink");
        let target = dir.0.join("data/applications/xfce-ui-settings.desktop");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink("/dev/null", &target).unwrap();
        assert!(dir.layout().install(Path::new(DESKTOP)).is_err());
        assert!(
            std::fs::symlink_metadata(target)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
}

#[test]
fn upgrading_the_old_session_adds_the_native_wm_without_overwriting_foreign_helpers() {
    let dir = Directory::new("wm-upgrade");
    let layout = dir.layout();
    layout.install(Path::new(DESKTOP)).unwrap();
    let helper = layout.executable().with_file_name("xfwm4");
    std::fs::remove_file(&helper).unwrap();
    let receipt = dir
        .0
        .join("prefix space/share/hextk/native-desktop-install.json");
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&receipt).unwrap()).unwrap();
    // The pre-WM receipt predates both the finder executable and its desktop files.
    legacy["version"] = 1.into();
    for field in ["files", "commands"] {
        legacy[field].as_array_mut().unwrap().retain(|path| {
            let p = Path::new(path.as_str().unwrap());
            if p == helper {
                return false;
            }
            if p.ends_with("hex-appfinder")
                || p.ends_with("hex-appfinder.desktop")
                || p.ends_with("hex-run.desktop")
            {
                assert!(p.starts_with(&dir.0));
                std::fs::remove_file(p).unwrap();
                return false;
            }
            true
        });
    }
    std::fs::write(&receipt, serde_json::to_vec(&legacy).unwrap()).unwrap();
    std::fs::write(&helper, "foreign WM command").unwrap();
    assert!(layout.install(Path::new(DESKTOP)).is_err());
    assert_eq!(
        std::fs::read_to_string(&helper).unwrap(),
        "foreign WM command"
    );
    std::fs::remove_file(&helper).unwrap();
    layout.install(Path::new(DESKTOP)).unwrap();
    assert!(helper.is_file());
    assert_eq!(
        DesktopComponentInstallation::from_receipt(&dir.0.join("prefix space"))
            .unwrap()
            .unwrap()
            .executable(),
        layout.executable()
    );
}

#[test]
fn desktop_preferences_validate_before_replacing_the_last_valid_file() {
    let dir = Directory::new("preferences");
    let path = dir.0.join("desktop.json");
    let preferences = DesktopComponentPreferences {
        panel_height: 48,
        desktop_color: "#123456".into(),
        desktop_directory: Some(dir.0.clone()),
    };
    preferences.save(&path).unwrap();
    assert_eq!(
        DesktopComponentPreferences::load(&path).unwrap(),
        preferences
    );
    for invalid in [
        DesktopComponentPreferences {
            panel_height: 0,
            ..preferences.clone()
        },
        DesktopComponentPreferences {
            desktop_color: "red; * {color: white}".into(),
            ..preferences.clone()
        },
        DesktopComponentPreferences {
            desktop_directory: Some("relative".into()),
            ..preferences.clone()
        },
    ] {
        assert!(invalid.save(&path).is_err());
        assert_eq!(
            DesktopComponentPreferences::load(&path).unwrap(),
            preferences
        );
    }
}

#[test]
fn application_and_command_launch_preserve_arguments_without_inventing_uri_operands() {
    use hex_toolkit::uri_launcher::{
        DesktopAppRegistry, DesktopDirectories, UriLaunchEnvironment, launch_command_line,
    };
    use std::time::{Duration, Instant};
    let dir = Directory::new("launch");
    let applications = dir.0.join("applications");
    std::fs::create_dir(&applications).unwrap();
    let script = dir.0.join("record.py");
    let result = dir.0.join("arguments.json");
    std::fs::write(&script, "import sys,json,os\nopen(sys.argv[1],'w').write(json.dumps([sys.argv[2:],os.environ.get('DISPLAY')]))\n").unwrap();
    let entry = applications.join("fixture.desktop");
    std::fs::write(&entry, format!("[Desktop Entry]\nType=Application\nName=Native fixture\nExec=/usr/bin/python3 {} {} \"two words\" %c %% %U\n", script.display(), result.display())).unwrap();
    let registry = DesktopAppRegistry::new(&DesktopDirectories {
        data: vec![dir.0.clone()],
        ..Default::default()
    });
    let environment = UriLaunchEnvironment {
        display: Some(":fixture".into()),
        ..Default::default()
    };
    registry
        .launch_application("fixture.desktop", &environment)
        .unwrap();
    let wait = || {
        let start = Instant::now();
        while !result.exists() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        }
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&result).unwrap()).unwrap()
    };
    assert_eq!(
        wait(),
        serde_json::json!([["two words", "Native fixture", "%"], ":fixture"])
    );
    std::fs::remove_file(&result).unwrap();
    launch_command_line(
        &format!(
            "/usr/bin/python3 {} {} 'literal $(touch nope)'",
            script.display(),
            result.display()
        ),
        &environment,
    )
    .unwrap();
    assert_eq!(
        wait(),
        serde_json::json!([["literal $(touch nope)"], ":fixture"])
    );
    assert!(!dir.0.join("nope").exists());
    assert!(launch_command_line("'unterminated", &environment).is_err());
    assert!(
        registry
            .launch_application("missing.desktop", &environment)
            .is_err()
    );
}

#[test]
fn failed_upgrade_rolls_back_desktop_and_controller_and_removes_backups() {
    use hex_toolkit::display_scaling::OutputScaleInstallation;
    use std::os::unix::fs::PermissionsExt;
    fn executable(path: &Path, bytes: &[u8]) {
        std::fs::write(path, bytes).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    fn no_backups(directory: &Path) {
        for entry in std::fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            assert!(
                !entry
                    .file_name()
                    .to_string_lossy()
                    .contains(".hextk-backup-"),
                "orphan backup: {}",
                entry.path().display()
            );
            if entry.file_type().unwrap().is_dir() {
                no_backups(&entry.path());
            }
        }
    }
    let dir = Directory::new("rollback");
    let layout = dir.layout();
    let controller = OutputScaleInstallation::new(
        &dir.0.join("prefix space"),
        &dir.0.join("data/applications"),
        dir.0.join("config/autostart/hextk-display-scaling.desktop"),
        dir.0.join("config/scales.json"),
        None,
    )
    .unwrap();
    let desktop_source = dir.0.join("desktop-image");
    let controller_source = dir.0.join("controller-image");
    executable(&desktop_source, b"first desktop image");
    executable(&controller_source, b"first controller image");
    layout
        .install_with_controller(&desktop_source, &controller, &controller_source)
        .unwrap();
    controller.startup().set_enabled(false).unwrap();
    let session = std::fs::read_to_string(layout.session_configuration())
        .unwrap()
        .replace(
            "SaveOnExit\" type=\"bool\" value=\"false",
            "SaveOnExit\" type=\"bool\" value=\"true",
        );
    std::fs::write(layout.session_configuration(), &session).unwrap();
    let receipt = dir
        .0
        .join("prefix space/share/hextk/native-desktop-install.json");
    let before_receipt = std::fs::read(&receipt).unwrap();
    executable(&desktop_source, b"second desktop image");
    executable(&controller_source, b"second controller image");
    let blocked = layout
        .executable()
        .with_file_name("xfwm4")
        .with_extension(format!("hextk-install-{}", std::process::id()));
    std::fs::write(&blocked, "foreign temporary collision").unwrap();
    assert!(
        layout
            .install_with_controller(&desktop_source, &controller, &controller_source)
            .is_err()
    );
    assert_eq!(
        std::fs::read(layout.executable()).unwrap(),
        b"first desktop image"
    );
    assert_eq!(
        std::fs::read(controller.executable_path()).unwrap(),
        b"first controller image"
    );
    assert_eq!(std::fs::read(&receipt).unwrap(), before_receipt);
    assert_eq!(
        std::fs::read_to_string(layout.session_configuration()).unwrap(),
        session
    );
    assert!(!controller.startup().is_enabled().unwrap());
    assert_eq!(
        std::fs::read_to_string(&blocked).unwrap(),
        "foreign temporary collision"
    );
    no_backups(&dir.0);
    std::fs::remove_file(blocked).unwrap();
    layout
        .install_with_controller(&desktop_source, &controller, &controller_source)
        .unwrap();
    assert_eq!(
        std::fs::read(layout.executable()).unwrap(),
        b"second desktop image"
    );
    assert_eq!(
        std::fs::read(controller.executable_path()).unwrap(),
        b"second controller image"
    );
    assert!(!controller.startup().is_enabled().unwrap());
    no_backups(&dir.0);
}

#[test]
fn failed_first_session_install_removes_created_targets_and_retains_preferences() {
    use hex_toolkit::display_scaling::OutputScaleInstallation;
    use std::os::unix::fs::PermissionsExt;
    let dir = Directory::new("rollback-first");
    let layout = dir.layout();
    let preferences = dir.0.join("config/scales.json");
    std::fs::create_dir_all(preferences.parent().unwrap()).unwrap();
    std::fs::write(&preferences, "retained preference bytes").unwrap();
    let controller = OutputScaleInstallation::new(
        &dir.0.join("prefix space"),
        &dir.0.join("data/applications"),
        dir.0.join("config/autostart/hextk-display-scaling.desktop"),
        preferences.clone(),
        None,
    )
    .unwrap();
    let source = dir.0.join("image");
    std::fs::write(&source, "native executable fixture").unwrap();
    std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o700)).unwrap();
    let blocked = layout
        .executable()
        .with_file_name("xfwm4")
        .with_extension(format!("hextk-install-{}", std::process::id()));
    std::fs::create_dir_all(blocked.parent().unwrap()).unwrap();
    std::fs::write(&blocked, "foreign temporary collision").unwrap();
    assert!(
        layout
            .install_with_controller(&source, &controller, &source)
            .is_err()
    );
    assert!(!layout.executable().exists());
    assert!(!layout.session_configuration().exists());
    assert!(
        !dir.0
            .join("prefix space/share/hextk/native-desktop-install.json")
            .exists()
    );
    assert!(!controller.is_installed().unwrap());
    assert!(!controller.startup().entry_path().exists());
    assert_eq!(
        std::fs::read_to_string(preferences).unwrap(),
        "retained preference bytes"
    );
    assert_eq!(
        std::fs::read_to_string(blocked).unwrap(),
        "foreign temporary collision"
    );
}
