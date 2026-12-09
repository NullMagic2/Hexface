//! Module: hexface.tests.hexdesktop_policy
//! Purpose: Verify typed action profiles and source manual-cycle enable/no-op behavior.
use hexface::hexdesktop::policy::{Policy, file_uri};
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
