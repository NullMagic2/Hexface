//! Module: hexface.tests.display_profiles_policy
//! Purpose: Verify portable identities and hotplug/lid/resume policy independently of drivers.
//! Created: 2026-12-07
//! Architecture: Synthetic EDIDs and capabilities exercise ambiguous identity and no-blackout rules.
#[path = "support/display_fixture.rs"]
mod display_fixture;
use display_fixture::fixture;
use hexface::display_modes::*;
use hexface::display_policy::*;
use hexface::display_profiles::*;
use std::collections::BTreeSet;

fn edid(serial: u8) -> Vec<u8> {
    let mut data = vec![0; 128];
    data[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
    data[12] = serial;
    data[127] = 0u8.wrapping_sub(data[..127].iter().fold(0u8, |a, b| a.wrapping_add(*b)));
    data
}

#[test]
fn unique_edids_survive_connector_and_xid_changes_without_matching_a_different_monitor() {
    let mut source = fixture();
    source.outputs[0].edid = Some(edid(1));
    source.outputs[1].edid = Some(edid(2));
    let saved = DisplayProfile::capture("Desk", &source).unwrap();
    let mut live = source.clone();
    live.outputs[0].name = "DP-renamed".into();
    live.outputs[0].id = 50;
    live.crtcs[0].outputs = vec![50];
    live.primary = 50;
    assert_eq!(saved.resolve(&live).unwrap()[0].output, 50);
    live.outputs[0].edid = Some(edid(3));
    assert!(saved.resolve(&live).is_err());
}

#[test]
fn missing_and_duplicate_edids_require_exact_connectors_and_never_guess_ambiguous_sets() {
    let mut s = fixture();
    let missing = DisplayProfile::capture("Missing", &s).unwrap();
    assert!(missing.resolve(&s).is_ok());
    s.outputs[0].name = "renamed".into();
    assert!(missing.resolve(&s).is_err());
    let mut s = fixture();
    for o in &mut s.outputs {
        o.edid = Some(edid(7));
    }
    let saved = DisplayProfile::capture("Duplicates", &s).unwrap();
    assert!(saved.resolve(&s).is_ok());
    s.outputs[0].name = "renamed".into();
    assert!(saved.resolve(&s).is_err());
    assert!(validated_edid(&[0; 128]).is_none());
    let mut bad = edid(1);
    bad[13] = 1;
    assert!(validated_edid(&bad).is_none());
}

#[test]
fn profiles_resolve_mode_specifications_not_xids_and_reject_unavailable_modes() {
    let s = fixture();
    let saved = DisplayProfile::capture("Mode", &s).unwrap();
    let mut live = s.clone();
    let mut mode = live.modes.remove(&1).unwrap();
    mode.id = 999;
    live.modes.insert(999, mode);
    for o in &mut live.outputs {
        o.modes[0] = 999;
    }
    assert!(
        saved
            .resolve(&live)
            .unwrap()
            .iter()
            .all(|c| c.mode == Some(999))
    );
    live.modes.get_mut(&999).unwrap().refresh_millihz = 30000;
    assert!(saved.resolve(&live).is_err());
    live.outputs[1].connected = false;
    assert!(saved.resolve(&live).is_err());
}

#[test]
fn ambiguous_automatic_profiles_require_explicit_selection() {
    let s = fixture();
    let mut c = DisplayProfiles::default();
    c.profiles.push(DisplayProfile::capture("A", &s).unwrap());
    assert_eq!(c.matching(&s).unwrap().unwrap().name, "A");
    c.profiles.push(DisplayProfile::capture("B", &s).unwrap());
    assert!(c.matching(&s).is_err());
    assert!(c.profiles[0].resolve(&s).is_ok());
}

#[test]
fn locked_private_catalog_edits_round_trip_preserve_other_profiles_and_refuse_future_schemas() {
    let dir = std::env::temp_dir().join(format!("hexface-profile-catalog-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("scale.json");
    DisplayProfiles::edit(&config, |c| {
        c.profiles
            .push(DisplayProfile::capture("Desk", &fixture())?);
        c.automatic = true;
        c.new_display = NewDisplay::Extend;
        Ok(())
    })
    .unwrap();
    DisplayProfiles::edit(&config, |c| {
        c.profiles
            .push(DisplayProfile::capture("Mirror", &fixture())?);
        Ok(())
    })
    .unwrap();
    let c = DisplayProfiles::load(&config).unwrap();
    assert_eq!(c.profiles.len(), 2);
    assert!(c.automatic);
    assert_eq!(c.new_display, NewDisplay::Extend);
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(DisplayProfiles::path(&config))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let value = std::fs::read_to_string(DisplayProfiles::path(&config))
        .unwrap()
        .replace("\"version\": 1", "\"version\": 99");
    std::fs::write(DisplayProfiles::path(&config), &value).unwrap();
    assert!(
        DisplayProfiles::edit(&config, |c| {
            c.profiles.clear();
            Ok(())
        })
        .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(DisplayProfiles::path(&config)).unwrap(),
        value
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn lid_close_disables_internal_only_with_external_and_open_restores_its_prior_mode() {
    let mut s = fixture();
    s.outputs[0].name = "eDP-1".into();
    s.outputs[1].name = "DP-1".into();
    let mut policy = OutputPolicy::default();
    let settings = DisplayProfiles::default();
    let closed = policy
        .reconcile(&s, &settings, Some(true), &BTreeSet::new())
        .unwrap();
    assert_eq!(closed[0].mode, None);
    assert!(closed[1].mode.is_some());
    assert!(closed[1].primary);
    let p = plan(&s, &closed).unwrap();
    assert!(p.crtcs.iter().all(|c| !c.outputs.contains(&10)));
    let mut closed_state = s.clone();
    closed_state.outputs[0].crtc = 0;
    closed_state.crtcs[0].mode = 0;
    closed_state.primary = 11;
    let opened = policy
        .reconcile(&closed_state, &settings, Some(false), &BTreeSet::new())
        .unwrap();
    assert_eq!(opened[0].mode, Some(1));
    // A newly attached dock output must not block restoration of the original internal panel.
    let mut dock = closed_state.clone();
    let mut output = dock.outputs[1].clone();
    output.id = 12;
    output.name = "DP-2".into();
    output.crtc = 0;
    dock.outputs.push(output);
    let opened_dock = policy
        .reconcile(&dock, &settings, Some(false), &BTreeSet::new())
        .unwrap();
    assert_eq!(opened_dock[0].mode, Some(1));
    // Until commit, a busy native transaction may retry the same internal restoration.
    assert_eq!(
        policy
            .reconcile(&dock, &settings, Some(false), &BTreeSet::new())
            .unwrap()[0]
            .mode,
        Some(1)
    );
    policy.committed(Some(false));
    s.outputs[1].connected = false;
    s.crtcs[1].mode = 0;
    assert!(
        policy
            .reconcile(&s, &settings, Some(true), &BTreeSet::new())
            .unwrap()[0]
            .mode
            .is_some()
    );
}

#[test]
fn hotplug_extend_and_mirror_preserve_a_usable_layout_and_refuse_unsupported_mirroring() {
    let mut s = fixture();
    s.outputs[1].crtc = 0;
    s.crtcs[1].mode = 0;
    let mut c = DisplayProfiles::default();
    c.new_display = NewDisplay::Extend;
    let mut policy = OutputPolicy::default();
    let extended = policy
        .reconcile(&s, &c, None, &BTreeSet::from([10]))
        .unwrap();
    assert_eq!(extended[1].x, 640);
    assert!(extended[1].mode.is_some());
    c.new_display = NewDisplay::Mirror;
    let mirror = policy.reconcile(&s, &c, None, &BTreeSet::new()).unwrap();
    assert!(mirror.iter().all(|c| c.x == 0 && c.mode == Some(2)));
    s.outputs[1].modes.clear();
    assert!(policy.reconcile(&s, &c, None, &BTreeSet::new()).is_err());
}

#[test]
fn dock_debounce_ignores_geometry_but_reconciles_identity_lid_resume_and_preferences() {
    let mut gate = ReconcileGate::default();
    let mut s = fixture();
    let mut c = DisplayProfiles::default();
    assert!(!gate.observe(&s, None, 0, &c));
    assert!(gate.observe(&s, None, 0, &c));
    assert!(!gate.observe(&s, None, 0, &c));
    s.crtcs[0].x = 20;
    assert!(!gate.observe(&s, None, 0, &c));
    for (lid, resume) in [(Some(true), 0), (Some(false), 0), (Some(false), 1)] {
        assert!(!gate.observe(&s, lid, resume, &c));
        assert!(gate.observe(&s, lid, resume, &c));
    }
    s.outputs[0].edid = Some(edid(2));
    assert!(!gate.observe(&s, Some(false), 1, &c));
    assert!(gate.observe(&s, Some(false), 1, &c));
    c.new_display = NewDisplay::Extend;
    assert!(!gate.observe(&s, Some(false), 1, &c));
    assert!(gate.observe(&s, Some(false), 1, &c));
    gate.retry();
    assert!(!gate.observe(&s, Some(false), 1, &c));
}
