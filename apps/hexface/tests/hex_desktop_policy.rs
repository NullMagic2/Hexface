//! Module: hexface.tests.hex_desktop_policy
//! Purpose: Verify typed action profiles and source manual-cycle enable/no-op behavior.
use hexface::hex_desktop::policy::{Policy, file_uri};
use serde_json::json;
#[test]
fn global_backdrop_advances_once_across_outputs_and_disabled_backdrops_do_not_advance() {
    let mut p=Policy::parse(&json!({"version":1,"backdrops":{"*":{"enabled":true,"images":["/a.png","/b.png"],"current":"/a.png"},"DP-2":{"enabled":false,"images":["/c.png","/d.png"],"current":"/c.png"}}})).unwrap();
    assert!(p.advance(&["DP-0".into(), "DP-1".into(), "DP-2".into()]));
    assert_eq!(
        p.backdrop("DP-0").unwrap().current.as_deref(),
        Some(std::path::Path::new("/b.png"))
    );
    assert_eq!(
        p.backdrop("DP-2").unwrap().current.as_deref(),
        Some(std::path::Path::new("/c.png"))
    );
    assert!(p.advance(&["DP-1".into()]));
    assert_eq!(
        p.backdrop("DP-0").unwrap().current.as_deref(),
        Some(std::path::Path::new("/a.png"))
    );
    assert_eq!(Policy::parse(&p.value()).unwrap(), p);
}
#[test]
fn malformed_profiles_reject_unknown_fields_paths_duplicates_and_invalid_types() {
    for v in [
        json!({"version":2}),
        json!({"version":1,"unknown":true}),
        json!({"version":1,"icons":1}),
        json!({"version":1,"icon_order":["../file"]}),
        json!({"version":1,"icon_order":["file","file"]}),
        json!({"version":1,"backdrops":{"*":{"enabled":true,"images":["relative.png"]}}}),
        json!({"version":1,"backdrops":{"*":{"enabled":"yes","images":[]}}}),
        json!({"version":1,"backdrops":{"*":{"images":["/a.png"],"current":"/missing.png"}}}),
    ] {
        assert!(Policy::parse(&v).is_err(), "{v}");
    }
    let p = Policy::parse(&json!({"version":1})).unwrap();
    assert!(!p.clone().advance(&["DP-0".into()]));
    assert_eq!(
        file_uri(std::path::Path::new("/tmp/a b\"c.png")).unwrap(),
        "file:///tmp/a%20b%22c.png"
    );
}

#[test]
fn renamed_component_profiles_read_old_preferences_and_write_only_the_new_name() {
    use hexface::hex_desktop::{names, policy::Policy};
    let root = std::env::temp_dir().join(format!(
        "hex-desktop-rename-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let new = Policy::path_for(&root.join("scales.json"));
    assert!(new.ends_with("scales.hex-desktop.json"));
    let old = root.join(format!("scales.{}.json", names::LEGACY_COMPONENT));
    let bytes = br#"{"version":1,"menu":false}"#;
    std::fs::write(&old, bytes).unwrap();
    let policy = Policy::load(&new).unwrap();
    assert!(!policy.menu);
    policy.save(&new).unwrap();
    assert_eq!(std::fs::read(&old).unwrap(), bytes);
    assert_eq!(Policy::load(&new).unwrap(), policy);
    std::fs::write(&new, b"malformed new preferences").unwrap();
    assert!(Policy::load(&new).is_err());
    let hints = root.join("scales.hex-desktop.metadata.json");
    let legacy = root.join(format!("scales.{}.metadata.json", names::LEGACY_COMPONENT));
    std::fs::write(&legacy, b"{}").unwrap();
    assert_eq!(names::read_path(&hints), legacy);
    std::fs::write(&hints, b"invalid").unwrap();
    assert_eq!(names::read_path(&hints), hints);
    std::fs::remove_dir_all(root).unwrap();
}
