//! Module: hexface.tests.hex_desktop_wayland_platform
//! Purpose: Qualify explicit platform intent, receipt migration and guarded next-login changes.
//! Created: 2026-12-11
//! Architecture: Disposable install prefixes and pure resolution avoid host display/settings.
use hexface::{
    desktop_installation::DesktopComponentInstallation,
    hex_desktop::{
        Backend,
        installation::DesktopBackend,
        wayland_platform::{DesktopPlatform, resolve},
    },
    session_manager::ManagedSessionInstallation,
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
    },
};
const PROGRAM: &str = env!("CARGO_BIN_EXE_hextk-desktop-session");
static NEXT: AtomicUsize = AtomicUsize::new(0);
static INSTALL_FIXTURES: Mutex<()> = Mutex::new(());
struct Fixture {
    // Forking command fixtures briefly inherit open flock descriptors until exec.
    _serial: MutexGuard<'static, ()>,
    root: PathBuf,
    managed: ManagedSessionInstallation,
}
impl Fixture {
    fn new() -> Self {
        let serial = INSTALL_FIXTURES.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "hex-desktop-platform-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let base = DesktopComponentInstallation::new(
            &root.join("prefix"),
            &root.join("config"),
            &root.join("data"),
            &root.join("config/scales.json"),
        )
        .unwrap();
        let managed = ManagedSessionInstallation::new(base);
        managed.install(Path::new(PROGRAM), None).unwrap();
        Self {
            _serial: serial,
            root,
            managed,
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
#[test]
fn explicit_managed_intent_is_not_overridden_by_environment_or_display_presence() {
    for session in [None, Some("x11"), Some("wayland")] {
        assert_eq!(
            resolve(DesktopPlatform::Wayland, None, session).unwrap(),
            Backend::Wayland
        );
        assert_eq!(
            resolve(DesktopPlatform::X11, None, session).unwrap(),
            Backend::X11
        );
    }
    assert!(resolve(DesktopPlatform::Wayland, Some(Backend::X11), None).is_err());
    assert!(
        resolve(
            DesktopPlatform::X11,
            Some(Backend::Wayland),
            Some("wayland")
        )
        .is_err()
    );
    assert_eq!(
        resolve(DesktopPlatform::Auto, None, Some("wayland")).unwrap(),
        Backend::Wayland
    );
    assert_eq!(
        resolve(DesktopPlatform::Auto, Some(Backend::X11), Some("wayland")).unwrap(),
        Backend::X11
    );
    assert_eq!(
        resolve(DesktopPlatform::Auto, None, None).unwrap(),
        if cfg!(feature = "native-wayland") {
            Backend::Wayland
        } else {
            Backend::X11
        }
    );
    assert_eq!(
        resolve(DesktopPlatform::Auto, None, Some("x11")).unwrap(),
        Backend::X11
    );
}
#[test]
fn version_one_migrates_to_auto_then_explicit_wayland_survives_upgrade() {
    let f = Fixture::new();
    let d = f.managed.desktop_deployment();
    assert_eq!(d.selected_platform().unwrap(), DesktopPlatform::Auto);
    let mut record: serde_json::Value =
        serde_json::from_slice(&fs::read(d.receipt()).unwrap()).unwrap();
    record["version"] = serde_json::json!(1);
    record.as_object_mut().unwrap().remove("platform");
    fs::write(d.receipt(), serde_json::to_vec(&record).unwrap()).unwrap();
    d.preflight().unwrap();
    assert_eq!(d.selected_platform().unwrap(), DesktopPlatform::Auto);
    f.managed.install(Path::new(PROGRAM), None).unwrap();
    let upgraded: serde_json::Value =
        serde_json::from_slice(&fs::read(d.receipt()).unwrap()).unwrap();
    assert_eq!(upgraded["version"], 2);
    assert_eq!(upgraded["platform"], "auto");
    f.managed
        .select_desktop_platform(DesktopPlatform::Wayland)
        .unwrap();
    f.managed.install(Path::new(PROGRAM), None).unwrap();
    assert_eq!(d.selected_platform().unwrap(), DesktopPlatform::Wayland);
    assert_eq!(d.selected().unwrap(), DesktopBackend::Native);
}
#[test]
fn changes_refuse_live_leases_and_retained_wayland_without_mutating_receipt() {
    let f = Fixture::new();
    let d = f.managed.desktop_deployment();
    let old = fs::read(d.receipt()).unwrap();
    let active = d.activity("desktop").unwrap();
    assert!(
        f.managed
            .select_desktop_platform(DesktopPlatform::Wayland)
            .is_err()
    );
    assert_eq!(fs::read(d.receipt()).unwrap(), old);
    drop(active);
    let retained = f.root.join("retained");
    fs::write(&retained, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&retained, fs::Permissions::from_mode(0o700)).unwrap();
    f.managed
        .select_desktop_backend(DesktopBackend::Retained, Some(&retained), None)
        .unwrap();
    let old = fs::read(d.receipt()).unwrap();
    assert!(
        f.managed
            .select_desktop_platform(DesktopPlatform::Wayland)
            .is_err()
    );
    assert_eq!(fs::read(d.receipt()).unwrap(), old);
    f.managed
        .select_desktop_backend(DesktopBackend::Native, None, None)
        .unwrap();
    f.managed
        .select_desktop_platform(DesktopPlatform::Wayland)
        .unwrap();
    let old = fs::read(d.receipt()).unwrap();
    assert!(
        f.managed
            .select_desktop_backend(DesktopBackend::Retained, None, None)
            .is_err()
    );
    assert_eq!(fs::read(d.receipt()).unwrap(), old);
}
#[test]
fn selected_platform_query_is_information_only_and_mismatch_refuses_before_bus() {
    let f = Fixture::new();
    let d = f.managed.desktop_deployment();
    let output = std::process::Command::new(PROGRAM)
        .args(["--select-desktop-platform", "wayland", "--prefix"])
        .arg(d.bin().parent().unwrap())
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = std::process::Command::new(PROGRAM)
        .args(["--desktop-selection", "--prefix"])
        .arg(d.bin().parent().unwrap())
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["platform"], "wayland");
    assert_eq!(value["execution"], false);
    let output = std::process::Command::new(d.bin().join("xfdesktop"))
        .args(["--backend", "x11"])
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("selected managed platform"));
    for option in ["--help", "--version", "--capabilities"] {
        assert!(
            std::process::Command::new(d.bin().join("xfdesktop"))
                .arg(option)
                .env_remove("DBUS_SESSION_BUS_ADDRESS")
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .status()
                .unwrap()
                .success()
        );
    }
}

#[cfg(feature = "native-wayland")]
#[test]
fn legacy_session_upgrade_claims_only_an_absent_wayland_entry() {
    let f = Fixture::new();
    let entry = f.root.join("data/wayland-sessions/hexface.desktop");
    let receipt = f.root.join("prefix/share/hextk/session-install.json");
    let mut record: serde_json::Value =
        serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    assert!(
        fs::read_to_string(&entry)
            .unwrap()
            .contains("--start-wayland-session")
    );
    record["version"] = 1.into();
    // A real v1 install predates both the Wayland entry and v3 notifications.
    let alias = f.root.join("prefix/bin/hexface-notifications");
    record["commands"]
        .as_array_mut()
        .unwrap()
        .retain(|p| p.as_str() != alias.to_str());
    fs::remove_file(&alias).unwrap();
    for relative in [
        "config/autostart/hexface-notifications.desktop",
        "data/applications/hexface-notifications-settings.desktop",
        "data/hextk/notifications/dbus-1/services/org.freedesktop.Notifications.service",
        "data/hextk/notifications/dbus-1/services/org.xfce.Notifyd.service",
    ] {
        let path = f.root.join(relative);
        record["records"]
            .as_object_mut()
            .unwrap()
            .remove(path.to_str().unwrap())
            .unwrap();
        fs::remove_file(path).unwrap();
    }
    record["records"]
        .as_object_mut()
        .unwrap()
        .remove(entry.to_str().unwrap())
        .unwrap();
    fs::write(&receipt, serde_json::to_vec(&record).unwrap()).unwrap();
    fs::write(&entry, "foreign session").unwrap();
    assert!(f.managed.install(Path::new(PROGRAM), None).is_err());
    assert!(f.managed.uninstall().is_err());
    assert_eq!(fs::read_to_string(&entry).unwrap(), "foreign session");
    fs::remove_file(&entry).unwrap();
    f.managed.install(Path::new(PROGRAM), None).unwrap();
    assert!(alias.exists());
    assert!(
        fs::read_to_string(&entry)
            .unwrap()
            .contains("--start-wayland-session")
    );
    f.managed.uninstall().unwrap();
    assert!(!entry.exists());
}
