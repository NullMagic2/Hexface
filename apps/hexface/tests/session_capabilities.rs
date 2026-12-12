//! Module: hexface.tests.session_capabilities
//! Purpose: Verify the declared target, every feature combination and offline capability queries.
//! Created: 2026-12-09
//! Architecture: Typed inventories and independent JSON reads reject unsupported selections;
//! CLI information requests require neither a display nor a session bus.
use hexface::session_manager::*;
use serde_json::json;
#[test]
fn every_runtime_configuration_combination_has_one_consistent_manifest() {
    for mask in 0u8..128 {
        let mut config = SessionConfig::default();
        config.startup.enabled = true;
        config.features = SessionFeatures {
            xsmp: mask & 1 != 0,
            legacy_save: mask & 2 != 0,
            command_lifecycle: mask & 4 != 0,
            autostart: mask & 8 != 0,
            agents: mask & 16 != 0,
            restore: mask & 32 != 0,
            system_actions: mask & 64 != 0,
        };
        config.validate().unwrap();
        assert_eq!(
            SessionConfig::parse(&serde_json::to_vec(&config.value()).unwrap()).unwrap(),
            config
        );
        let caps = SessionCapabilities::for_configuration(&config);
        assert_eq!(
            SessionCapabilities::from_value(&caps.value()).unwrap(),
            caps
        );
        for (feature, enabled) in [
            (SessionCapability::Xsmp, config.features.xsmp),
            (SessionCapability::LegacySave, config.features.legacy_save),
            (SessionCapability::Restore, config.features.restore),
            (SessionCapability::Logind, config.features.system_actions),
        ] {
            assert_eq!(caps.feature(feature).enabled, Some(enabled));
            assert_eq!(caps.require_enabled(feature).is_ok(), enabled);
        }
        assert!(caps.feature(SessionCapability::Wayland).implemented);
        assert_eq!(
            caps.feature(SessionCapability::Wayland).enabled,
            Some(false)
        );
        for feature in [
            SessionCapability::BsdPower,
            SessionCapability::TcpIce,
            SessionCapability::GtkModules,
        ] {
            assert!(!caps.feature(feature).implemented);
            assert!(caps.require_enabled(feature).is_err());
        }
    }
}
#[test]
fn unknown_or_falsely_advertised_capabilities_and_platforms_are_rejected() {
    let caps = SessionCapabilities::for_configuration(&SessionConfig::default());
    assert!(SessionCapability::parse("unknown-helper").is_err());
    for backend in ["wayland", "bsd", "unknown"] {
        assert!(SessionCapabilities::select_platform(backend).is_err());
        let mut value = SessionConfig::default().value();
        value["backend"] = json!(backend);
        assert!(SessionConfig::parse(&serde_json::to_vec(&value).unwrap()).is_err());
    }
    let mut value = caps.value();
    let row = value["features"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| r["id"] == "wayland-session")
        .unwrap();
    row["implemented"] = json!(true);
    row["enabled"] = json!(true);
    row["available"] = json!(true);
    assert!(SessionCapabilities::from_value(&value).is_err());
    let mut value = caps.value();
    value["features"][0]["id"] = json!("unknown-helper");
    assert!(SessionCapabilities::from_value(&value).is_err());
}
#[test]
fn static_cli_manifest_needs_no_display_bus_or_file_creation() {
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_hextk-desktop-session"))
        .arg("--session-capabilities")
        .env_remove("DISPLAY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let caps =
        SessionCapabilities::from_value(&serde_json::from_slice(&result.stdout).unwrap()).unwrap();
    assert!(!caps.runtime);
    assert_eq!(caps.feature(SessionCapability::Dbus).available, None);
    assert!(!caps.summary().is_empty());
}
