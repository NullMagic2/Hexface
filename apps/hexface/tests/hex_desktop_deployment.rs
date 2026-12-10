//! Module: hexface.tests.hex_desktop_deployment
//! Purpose: Qualify owned companions, role selection, rollback and preservation.
//! Created: 2026-12-10
//! Architecture: Disposable prefixes and executable fixtures never change host login settings;
//! native tests separately exercise real ownership and managed startup on private displays.
use hexface::{
    desktop_installation::DesktopComponentInstallation,
    hex_desktop::{
        Backend,
        capabilities::{Context, Feature, Manifest, Observation, validate_start},
        installation::DesktopBackend,
    },
    session_manager::ManagedSessionInstallation,
};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};
const PROGRAM: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    managed: ManagedSessionInstallation,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "hex-desktop-deploy-{}-{}",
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
            managed: ManagedSessionInstallation::new(base),
        }
    }
    fn install(&self) {
        self.managed.install(Path::new(PROGRAM), None).unwrap();
    }
    fn path(&self, p: &str) -> PathBuf {
        self.root.join(p)
    }
    fn script(&self, name: &str) -> PathBuf {
        let p = self.path(name);
        fs::write(&p, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
        p
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
#[test]
fn installation_owns_companions_and_aliases_and_never_owns_desktop_or_layout_data() {
    let f = Fixture::new();
    let desktop = f.path("Desktop");
    fs::create_dir(&desktop).unwrap();
    fs::write(desktop.join("Precious.txt"), b"user desktop").unwrap();
    fs::create_dir_all(f.path("config/xfce4/desktop")).unwrap();
    fs::write(
        f.path("config/xfce4/desktop/icons.screen0.yaml"),
        b"original imported layout",
    )
    .unwrap();
    fs::write(
        f.path("config/xfce4/desktop/xfdesktop-icon-positions-800x600.rc"),
        b"legacy source",
    )
    .unwrap();
    f.install();
    let d = f.managed.desktop_deployment();
    assert_eq!(d.selected().unwrap(), DesktopBackend::Native);
    for name in ["hex-desktop", "hex-desktop-settings", "xfdesktop"] {
        assert!(d.bin().join(name).is_file());
    }
    assert!(
        fs::read_to_string(f.path("data/applications/hex-desktop-settings.desktop"))
            .unwrap()
            .contains("--desktop-preferences")
    );
    let receipt: serde_json::Value =
        serde_json::from_slice(&fs::read(d.receipt()).unwrap()).unwrap();
    assert!(!receipt.to_string().contains("Precious.txt"));
    f.managed.uninstall().unwrap();
    assert_eq!(
        fs::read(desktop.join("Precious.txt")).unwrap(),
        b"user desktop"
    );
    assert_eq!(
        fs::read(f.path("config/xfce4/desktop/icons.screen0.yaml")).unwrap(),
        b"original imported layout"
    );
    assert_eq!(
        fs::read(f.path("config/xfce4/desktop/xfdesktop-icon-positions-800x600.rc")).unwrap(),
        b"legacy source"
    );
    assert!(!d.bin().join("xfdesktop").exists());
}
#[test]
fn retained_selection_uses_explicit_unchanged_programs_and_survives_upgrade() {
    let f = Fixture::new();
    f.install();
    let desktop = f.script("retained desktop");
    let settings = f.script("retained settings");
    f.managed
        .select_desktop_backend(DesktopBackend::Retained, Some(&desktop), Some(&settings))
        .unwrap();
    let d = f.managed.desktop_deployment();
    assert_eq!(
        d.desktop_command().unwrap().get_program(),
        desktop.as_os_str()
    );
    assert_eq!(
        d.settings_command().unwrap().get_program(),
        settings.as_os_str()
    );
    f.install();
    assert_eq!(d.selected().unwrap(), DesktopBackend::Retained);
    fs::write(&desktop, b"#!/bin/sh\nexit 7\n").unwrap();
    assert!(d.desktop_command().is_err());
    f.managed
        .select_desktop_backend(DesktopBackend::Retained, Some(&desktop), None)
        .unwrap();
    assert!(d.desktop_command().is_ok());
    f.managed
        .select_desktop_backend(DesktopBackend::Native, None, None)
        .unwrap();
    assert_eq!(d.selected().unwrap(), DesktopBackend::Native);
}
#[test]
fn missing_optional_commands_recursive_aliases_and_bad_selection_never_change_selection() {
    let f = Fixture::new();
    f.install();
    let d = f.managed.desktop_deployment();
    let before = fs::read(d.receipt()).unwrap();
    assert!(
        f.managed
            .select_desktop_backend(DesktopBackend::Retained, None, None)
            .is_err()
    );
    assert!(
        f.managed
            .select_desktop_backend(
                DesktopBackend::Retained,
                Some(&d.bin().join("xfdesktop")),
                None
            )
            .is_err()
    );
    assert!(
        f.managed
            .select_desktop_backend(DesktopBackend::Retained, Some(&f.path("missing")), None)
            .is_err()
    );
    assert_eq!(fs::read(d.receipt()).unwrap(), before);
    use std::os::unix::ffi::OsStrExt;
    let unsupported = f.root.join(std::ffi::OsStr::from_bytes(b"\xff-tool"));
    fs::write(&unsupported, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&unsupported, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        f.managed
            .select_desktop_backend(DesktopBackend::Retained, Some(&unsupported), None)
            .is_err()
    );
    let retained = f.script("retained");
    f.managed
        .select_desktop_backend(DesktopBackend::Retained, Some(&retained), None)
        .unwrap();
    assert!(
        d.settings_command().is_err(),
        "No guessed PATH fallback for missing optional settings"
    );
}
#[test]
fn active_desktop_settings_and_coordinator_leases_block_upgrade_selection_and_removal() {
    let f = Fixture::new();
    f.install();
    let d = f.managed.desktop_deployment();
    let before = fs::read(d.receipt()).unwrap();
    for role in ["desktop", "settings", "components"] {
        let guard = d.activity(role).unwrap();
        assert!(f.managed.install(Path::new(PROGRAM), None).is_err());
        assert!(f.managed.uninstall().is_err());
        assert!(
            f.managed
                .select_desktop_backend(DesktopBackend::Native, None, None)
                .is_err()
        );
        assert_eq!(fs::read(d.receipt()).unwrap(), before);
        drop(guard);
    }
    f.managed.preflight().unwrap();
}
#[test]
fn changed_launchers_binaries_and_redirected_roots_are_preserved() {
    let f = Fixture::new();
    f.install();
    let launcher = f.path("data/applications/hex-desktop-settings.desktop");
    fs::write(&launcher, b"user edited launcher").unwrap();
    assert!(f.managed.install(Path::new(PROGRAM), None).is_err());
    assert!(f.managed.uninstall().is_err());
    assert_eq!(fs::read(launcher).unwrap(), b"user edited launcher");
    let f = Fixture::new();
    f.install();
    let binary = f.path("prefix space/bin/hex-desktop");
    let replacement = f.script("replacement");
    fs::rename(&replacement, &binary).unwrap();
    assert!(f.managed.uninstall().is_err());
    assert_eq!(fs::read(binary).unwrap(), b"#!/bin/sh\nexit 0\n");
    let f = Fixture::new();
    fs::create_dir(f.path("elsewhere")).unwrap();
    symlink(f.path("elsewhere"), f.path("prefix space")).unwrap();
    assert!(f.managed.install(Path::new(PROGRAM), None).is_err());
    assert_eq!(fs::read_dir(f.path("elsewhere")).unwrap().count(), 0);
}
#[test]
fn late_failure_restores_exact_owned_files_and_never_removes_a_foreign_staging_file() {
    let f = Fixture::new();
    f.install();
    let d = f.managed.desktop_deployment();
    let before = fs::read(d.receipt()).unwrap();
    let old = fs::metadata(d.bin().join("hex-desktop")).unwrap();
    let stage = d
        .bin()
        .join("xfdesktop")
        .with_extension(format!("hex-desktop-install-{}", std::process::id()));
    fs::write(&stage, b"foreign staging").unwrap();
    assert!(f.managed.install(Path::new(PROGRAM), None).is_err());
    assert_eq!(fs::read(d.receipt()).unwrap(), before);
    use std::os::unix::fs::MetadataExt;
    assert_eq!(
        fs::metadata(d.bin().join("hex-desktop")).unwrap().ino(),
        old.ino()
    );
    assert_eq!(fs::read(&stage).unwrap(), b"foreign staging");
    fs::remove_file(stage).unwrap();
    f.managed.preflight().unwrap();
}
#[test]
fn interrupted_or_foreign_deployment_without_a_receipt_is_refused_before_replacement() {
    let f = Fixture::new();
    fs::create_dir_all(f.path("prefix space/bin")).unwrap();
    let path = f.path("prefix space/bin/hex-desktop");
    fs::write(&path, b"partial or foreign").unwrap();
    assert!(f.managed.install(Path::new(PROGRAM), None).is_err());
    assert_eq!(fs::read(path).unwrap(), b"partial or foreign");
    assert!(!f.managed.desktop().executable().exists());
}
#[test]
fn capability_inventory_distinguishes_support_intent_and_observation_without_probing() {
    let pure = Manifest::pure(None).value();
    let rows = pure["features"].as_array().unwrap();
    let ids = rows
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids.len(), rows.len());
    for row in rows {
        if row["implemented"] == true {
            assert!(row["available"].is_null());
        } else {
            assert_eq!(row["available"], false);
        }
    }
    let mut c = Context {
        runtime: true,
        backend: Some(Backend::X11),
        active: Some(true),
        icon_mode: Some(0),
        applications_menu: Some(false),
        ..Default::default()
    };
    c.observations.insert(
        Feature::FileBackend,
        Observation::owner(Some(":1.42".into()), None),
    );
    let m = Manifest::new(c).value();
    let row = |id: &str| {
        m["features"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()
    };
    assert_eq!(row("file-icons")["enabled"], false);
    assert_eq!(row("file-manager")["available"], false);
    assert_eq!(row("x11")["available"], true);
    assert_eq!(row("applications-menu")["enabled"], false);
    let mut c = Context {
        runtime: true,
        icon_mode: Some(2),
        ..Default::default()
    };
    c.observations.insert(
        Feature::FileBackend,
        Observation::owner(Some(":1.42".into()), None),
    );
    let m = Manifest::new(c).value();
    assert!(
        m["features"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "file-manager")
            .unwrap()["available"]
            .is_null()
    );
}
#[test]
fn unsupported_platform_features_and_unknown_ids_are_rejected_before_startup() {
    assert!(validate_start(Some(Backend::Wayland), &[]).is_ok());
    assert!(validate_start(Some(Backend::Wayland), &[Feature::FileIcons]).is_err());
    for feature in [Feature::Webp, Feature::Thunarx, Feature::Atspi] {
        assert!(feature.require().is_err());
    }
    assert!(Feature::parse("unknown").is_err());
    assert_eq!(
        Feature::ApplicationsMenu.require().is_ok(),
        cfg!(feature = "desktop-applications-menu")
    );
    assert!(validate_start(Some(Backend::X11), &[Feature::Png, Feature::Svg]).is_ok());
}

#[test]
fn headless_capability_queries_and_unsupported_requests_have_no_startup_side_effects() {
    let f = Fixture::new();
    for binary in [
        env!("CARGO_BIN_EXE_hex-desktop"),
        env!("CARGO_BIN_EXE_hex-desktop-settings"),
    ] {
        let out = std::process::Command::new(binary)
            .arg("--capabilities")
            .env("HOME", &f.root)
            .env("DISPLAY", ":invalid")
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/nonexistent-hex-desktop-capability-bus",
            )
            .env("XDG_SESSION_TYPE", "wayland")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(value["runtime"], false);
    }
    for args in [
        vec!["--require-feature", "thunarx-binary-plugins"],
        vec!["--backend", "wayland", "--require-feature", "file-icons"],
    ] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_hex-desktop"))
            .args(args)
            .env("HOME", &f.root)
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/nonexistent-hex-desktop-capability-bus",
            )
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("bus address"));
    }
    assert_eq!(fs::read_dir(&f.root).unwrap().count(), 0);
}

#[test]
fn upgrading_from_the_installed_image_removes_only_its_own_noop_staging_links() {
    let f = Fixture::new();
    f.install();
    f.managed
        .install(f.managed.desktop().executable(), None)
        .unwrap();
    for e in fs::read_dir(f.managed.desktop_deployment().bin()).unwrap() {
        let e = e.unwrap();
        assert!(!e.file_name().to_string_lossy().contains("install-"));
    }
    f.managed.preflight().unwrap();
}

#[test]
fn restored_owned_desktop_roles_are_deduplicated_without_rewriting_foreign_launchers() {
    use hexface::session_manager::{ChildSpec, SessionEnvironment, StartupClient, StartupPlan};
    let f = Fixture::new();
    let environment = SessionEnvironment::capture(":9").unwrap();
    let client = |id: &str, command: &str| StartupClient {
        id: id.into(),
        previous_id: None,
        command: vec![command.into()],
        priority: 35,
        per_screen: false,
        screen: 0,
        directory: None,
        restart_hint: 0,
    };
    let exe = f.path("prefix/bin/hextk-desktop-session");
    let native = f.path("prefix/bin/hex-desktop");
    let mut plan = StartupPlan {
        source: "restored: fixture".into(),
        clients: vec![
            client("native", native.to_str().unwrap()),
            client("legacy", "xfdesktop"),
            client("foreign", "/other/hex-desktop"),
        ],
        diagnostics: vec![],
    };
    plan.prepare(&exe, &f.path("scales.json"), &environment, &[])
        .unwrap();
    assert_eq!(plan.clients.len(), 2);
    assert_eq!(plan.clients[0].command[0], exe.to_str().unwrap());
    assert_eq!(plan.clients[0].command[1], "--desktop");
    assert_eq!(plan.clients[1].command[0], "/other/hex-desktop");
    let mut plan = StartupPlan {
        source: "fixture".into(),
        clients: vec![
            client("native", native.to_str().unwrap()),
            client("legacy", "xfdesktop"),
        ],
        diagnostics: vec![],
    };
    plan.prepare(
        &exe,
        &f.path("scales.json"),
        &environment,
        &[ChildSpec {
            program: exe.clone(),
            arguments: vec!["--session".into()],
            required: false,
        }],
    )
    .unwrap();
    assert!(plan.clients.is_empty());
}
