//! Module: hexface.tests.wm_session_protocols
//! Purpose: Check session identity/schema/topology and ping/sync generation/deadline policy.
//! Created: 2026-12-08
//! Architecture: Pure fixtures use independent expected state; native clients separately observe
//! geometry, protocol ordering, actual XSync counters and timeout choices.
use hexface::wm_protocols::*;
use hexface::wm_session::*;
use hexface::xfconf::XfconfValue as V;
use hexface::{PixelRect, ScaleFactor};
use std::collections::BTreeMap;
fn window(role: &str) -> SessionWindow {
    SessionWindow {
        identity: SessionIdentity {
            client_id: Some("application-id".into()),
            role: role.into(),
            instance: "editor".into(),
            class: "Editor".into(),
            title: format!("Document {role}"),
            command: vec!["/bin/false".into()],
        },
        normal: PixelRect::new(1400, 200, 400, 240).unwrap(),
        output: "right".into(),
        output_bounds: PixelRect::new(1280, 0, 1280, 800).unwrap(),
        scale: ScaleFactor::new(2, 1).unwrap(),
        workspace: 3,
        horizontal: false,
        vertical: true,
        fullscreen: false,
        minimized: true,
        shaded: false,
        above: false,
        below: false,
        snap: None,
    }
}

#[test]
fn session_roles_match_once_in_reordered_launches_and_identical_duplicates_are_refused() {
    let a = window("a");
    let b = window("b");
    let mut book = SessionBook::new(vec![a.clone(), b.clone()]).unwrap();
    assert_eq!(book.claim(&b.identity).unwrap().identity.role, "b");
    assert_eq!(book.claim(&a.identity).unwrap().workspace, 3);
    assert!(book.claim(&a.identity).is_none());
    let mut duplicates = SessionBook::new(vec![a.clone(), a.clone()]).unwrap();
    assert!(duplicates.claim(&a.identity).is_none());
}

#[test]
fn session_sm_identity_ignores_changed_launch_argv_but_never_mixes_ids_or_roles() {
    let a = window("a");
    let mut book = SessionBook::new(vec![a.clone()]).unwrap();
    let mut identity = a.identity.clone();
    identity.command = vec!["different --session-id".into()];
    identity.title = "Renamed document".into();
    assert!(book.claim(&identity).is_some());
    let mut book = SessionBook::new(vec![a]).unwrap();
    identity.client_id = Some("another-app".into());
    assert!(book.claim(&identity).is_none());
}

#[test]
fn non_sm_matching_requires_literal_argv_class_and_compatible_identity() {
    let mut a = window("a");
    a.identity.client_id = None;
    a.identity.command = vec!["program".into(), "literal $HOME; operand".into()];
    let mut book = SessionBook::new(vec![a.clone()]).unwrap();
    let mut wrong = a.identity.clone();
    wrong.command[1] = "changed".into();
    assert!(book.claim(&wrong).is_none());
    assert!(book.claim(&a.identity).is_some());
    let mut absent = a.identity;
    absent.command.clear();
    assert!(!absent.valid());
}

#[test]
fn session_schema_roundtrip_rejects_unknown_version_fields_invalid_geometry_flags_and_oversize() {
    let mut book = SessionBook::new(vec![window("a")]).unwrap();
    book.current = 3;
    let v = book.value();
    let restored = SessionBook::from_value(v.clone()).unwrap();
    assert_eq!(restored.current, 3);
    assert_eq!(restored.windows, book.windows);
    for value in [serde_json::json!(99), serde_json::json!("one")] {
        let mut bad = v.clone();
        bad["version"] = value;
        assert!(SessionBook::from_value(bad).is_err());
    }
    let mut bad = v.clone();
    bad["unknown"] = true.into();
    assert!(SessionBook::from_value(bad).is_err());
    let mut bad = v.clone();
    bad["windows"][0]["normal"][2] = 0.into();
    assert!(SessionBook::from_value(bad).is_err());
    let mut bad = v;
    bad["windows"][0]["above"] = true.into();
    bad["windows"][0]["below"] = true.into();
    assert!(SessionBook::from_value(bad).is_err());
    assert!(SessionBook::new(vec![window("a"); MAX_WINDOWS + 1]).is_err());
}

#[test]
fn session_geometry_maps_logical_size_to_current_scale_and_keeps_disconnected_output_reachable() {
    let w = window("a");
    let outputs = vec![(
        "left".into(),
        PixelRect::new(-640, 0, 640, 480).unwrap(),
        ScaleFactor::new(1, 1).unwrap(),
    )];
    let (index, r) = restore_geometry(&w, &outputs).unwrap();
    assert_eq!(index, 0);
    assert_eq!(r, PixelRect::new(-580, 100, 200, 120).unwrap());
    let mut moved = w;
    moved.normal = PixelRect::new(2500, 700, 400, 240).unwrap();
    let (_, r) = restore_geometry(&moved, &outputs).unwrap();
    assert!(r.right() <= 0 && r.bottom() <= 480);
    assert!(restore_geometry(&moved, &[]).is_none());
}

#[test]
fn session_atomic_save_load_keeps_private_permissions_and_refuses_symlink_destinations() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = std::env::temp_dir().join(format!("hexface-session-pure-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("session.json");
    let book = SessionBook::new(vec![window("a")]).unwrap();
    book.save(&path).unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(SessionBook::load(&path).unwrap().windows, book.windows);
    let link = dir.join("link");
    let _ = std::fs::remove_file(&link);
    symlink(&path, &link).unwrap();
    assert!(book.save(&link).is_err());
    assert_eq!(SessionBook::load(&path).unwrap().windows, book.windows);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn ping_fences_wrong_tokens_generations_repeated_close_and_late_current_replies() {
    let mut flights = PingFlights::default();
    assert!(flights.begin(7, 10, 123, 0, 100));
    assert!(!flights.begin(7, 10, 124, 50, 100));
    assert!(!flights.reply(7, 9, 123));
    assert!(!flights.reply(7, 10, 122));
    flights.expire(99);
    assert!(!flights.entries[&7].expired);
    flights.expire(100);
    assert!(flights.entries[&7].expired);
    assert!(flights.reply(7, 10, 123));
    assert!(flights.entries.is_empty());
    flights.begin(7, 11, 125, 200, 100);
    assert!(!flights.reply(7, 10, 123));
    assert!(flights.reply(7, 11, 125));
}

#[test]
fn sync_coalesces_geometry_waits_for_ack_and_times_out_without_labeling_a_client_hung() {
    let mut r = ResizeFlight::new(1, 99, false, 40).unwrap();
    assert_eq!(
        r.resize((300, 180), 0, 100, true),
        ResizeDecision::Request(41)
    );
    assert_eq!(r.resize((340, 200), 20, 100, true), ResizeDecision::Wait);
    assert!(!r.observe(Some(40), 99));
    assert!(r.observe(Some(41), 99));
    assert_eq!(
        r.resize((340, 200), 99, 100, true),
        ResizeDecision::Request(42)
    );
    assert_eq!(r.resize((360, 200), 100, 100, true), ResizeDecision::Wait);
    assert!(r.observe(Some(41), 199));
    assert!(r.disabled);
    assert_eq!(r.resize((360, 200), 199, 100, true), ResizeDecision::Apply);
}

#[test]
fn extended_sync_needs_even_completion_and_counter_loss_or_overflow_falls_back() {
    let mut r = ResizeFlight::new(2, 100, true, 1).unwrap();
    assert_eq!(
        r.resize((300, 200), 0, 100, true),
        ResizeDecision::Request(242)
    );
    assert_eq!(r.resize((320, 200), 0, 100, true), ResizeDecision::Wait);
    assert!(!r.observe(Some(243), 50));
    assert!(r.observe(Some(244), 50));
    let mut r = ResizeFlight::new(2, 100, false, 0).unwrap();
    r.resize((300, 200), 0, 100, true);
    r.resize((320, 200), 1, 100, true);
    assert!(r.observe(None, 2));
    assert!(r.disabled);
    let mut overflow = ResizeFlight::new(2, 100, false, i64::MAX).unwrap();
    assert_eq!(
        overflow.resize((400, 200), 0, 100, true),
        ResizeDecision::Apply
    );
    assert!(overflow.disabled);
}

#[test]
fn protocol_preferences_validate_typed_bounded_deadlines_and_sync_disable() {
    let v = BTreeMap::from([
        ("/general/ping_timeout".into(), V::I32(150)),
        ("/general/sync_timeout".into(), V::I32(75)),
        ("/general/use_sync".into(), V::Bool(false)),
    ]);
    let p = ProtocolPreferences::from_values(&v).unwrap();
    assert_eq!(p.ping_timeout, 150);
    assert!(!p.sync);
    for value in [V::I32(0), V::I32(60001), V::String("100".into())] {
        let mut v = v.clone();
        v.insert("/general/ping_timeout".into(), value);
        assert!(ProtocolPreferences::from_values(&v).is_err());
    }
}
