//! Module: hexface.tests.session_legacy
//! Purpose: Check literal legacy argv validation and conservative optional-feature migration.
//! Created: 2026-12-08
//! Architecture: Pure boundary cases complement independent private-X11 legacy capture fixtures.
use hexface::session_manager::*;
#[test]
fn legacy_command_preserves_literal_arguments_and_rejects_empty_invalid_or_excessive_input() {
    assert_eq!(
        decode_legacy_command(b"app\0one space\0; $HOME `literal`\0").unwrap(),
        vec!["app", "one space", "; $HOME `literal`"]
    );
    assert_eq!(decode_legacy_command(b"app\0\0").unwrap(), vec!["app", ""]);
    for value in [vec![], vec![0], vec![255], vec![b'x'; 16385]] {
        assert!(decode_legacy_command(&value).is_err());
    }
    assert!(decode_legacy_command(&b"app\0".repeat(65)).is_err());
}
#[test]
fn schema_five_legacy_capture_is_explicit_and_older_schemas_migrate_disabled() {
    let mut current = SessionConfig::default();
    assert!(!current.features.legacy_save);
    current.features.xsmp = true;
    current.features.legacy_save = true;
    assert_eq!(
        SessionConfig::parse(&serde_json::to_vec(&current.value()).unwrap()).unwrap(),
        current
    );
    for version in 1..=4 {
        let mut old = current.value();
        old["version"] = version.into();
        old["features"]
            .as_object_mut()
            .unwrap()
            .remove("legacy_save");
        old["features"]
            .as_object_mut()
            .unwrap()
            .remove("command_lifecycle");
        if version < 4 {
            old["features"].as_object_mut().unwrap().remove("agents");
        }
        if version < 3 {
            old.as_object_mut().unwrap().remove("startup");
        }
        if version < 2 {
            old.as_object_mut().unwrap().remove("children");
        }
        let parsed = SessionConfig::parse(&serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(!parsed.features.legacy_save);
        assert!(parsed.features.xsmp);
        assert_eq!(parsed.value()["version"], CONFIG_VERSION);
    }
    let mut bad = current.value();
    bad["features"]["legacy_save"] = 1.into();
    assert!(SessionConfig::parse(&serde_json::to_vec(&bad).unwrap()).is_err());
}
