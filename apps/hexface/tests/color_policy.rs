//! Module: hexface.tests.color_policy
//! Purpose: Verify bounded profile admission, durable assignment intent and monitor identity policy.
//! Created: 2026-12-08
//! Architecture: Independent ICC/EDID bytes and private files exercise public application APIs.
#[path = "support/color_fixture.rs"]
mod fixture;
use fixture::*;
use hexface::color_policy::*;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
fn store(d: &Directory) -> ColorStore {
    ColorStore::for_config(&d.0.join("scales.json"))
}
fn import(d: &Directory, s: &ColorStore, gamma: Option<u16>) -> u32 {
    let p = d.0.join("source.icc");
    fs::write(&p, profile(gamma, 0)).unwrap();
    s.import(&p, "Display").unwrap()
}
#[test]
fn supported_v2_v4_profiles_admit_only_explicit_relative_intent_and_bounded_work() {
    for version in [2, 4] {
        let mut b = profile(None, 0);
        b[8] = version;
        let p = ValidatedProfile::parse(b, RenderingIntent::RelativeColorimetric).unwrap();
        assert_eq!(p.capabilities()["lut"], false);
        assert!(p.admit_pixels(1).is_ok());
        assert!(p.admit_pixels(u64::MAX).is_err());
    }
    for intent in [
        RenderingIntent::Perceptual,
        RenderingIntent::Saturation,
        RenderingIntent::AbsoluteColorimetric,
    ] {
        assert!(ValidatedProfile::parse(profile(None, 0), intent).is_err());
    }
}
#[test]
fn corrupt_truncated_unsupported_intent_lut_hdr_and_oversized_profiles_are_rejected() {
    let parse = |b| ValidatedProfile::parse(b, RenderingIntent::RelativeColorimetric);
    for length in [0, 127, 131, 200] {
        assert!(parse(profile(None, 0)[..length].to_vec()).is_err());
    }
    for (at, bytes) in [
        (36, b"oops".to_vec()),
        (12, b"prtr".to_vec()),
        (16, b"CMYK".to_vec()),
        (64, 4u32.to_be_bytes().to_vec()),
        (132, b"A2B0".to_vec()),
        (132, b"cicp".to_vec()),
        (132, b"MHC2".to_vec()),
        (136, u32::MAX.to_be_bytes().to_vec()),
    ] {
        let mut b = profile(None, 0);
        b[at..at + 4].copy_from_slice(&bytes);
        assert!(parse(b).is_err(), "offset {at} {bytes:?}");
    }
    assert!(parse(profile(None, hexface::icc::MAX_ICC_PROFILE_BYTES)).is_err());
}
#[test]
fn imports_are_private_deduplicated_copies_independent_of_source_changes() {
    let d = Directory::new();
    let s = store(&d);
    let id = import(&d, &s, None);
    assert_eq!(import(&d, &s, None), id);
    assert_eq!(s.load().unwrap().revision, 1);
    fs::write(d.0.join("source.icc"), b"changed").unwrap();
    let c = s.load().unwrap();
    assert!(s.load_profile(&c.profiles[0]).is_ok());
    for path in [&s.catalog, &s.profile_path(id)] {
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(
        fs::metadata(&s.assets).unwrap().permissions().mode() & 0o777,
        0o700
    );
}
#[test]
fn catalog_schema_rejects_unknown_fields_versions_invalid_references_and_counters() {
    let d = Directory::new();
    let s = store(&d);
    let id = import(&d, &s, None);
    let out = vec![output(1, "DP-1", None)];
    s.edit(|c| {
        let device = c.device_for_edit(&out, "DP-1")?;
        c.assign(device, id, true)
    })
    .unwrap();
    let v = s.load().unwrap().value();
    assert_eq!(
        Catalog::parse(&serde_json::to_vec(&v).unwrap()).unwrap(),
        s.load().unwrap()
    );
    for mutate in [0, 1, 2, 3, 4] {
        let mut v = v.clone();
        match mutate {
            0 => {
                v["version"] = 99.into();
            }
            1 => {
                v["unknown"] = true.into();
            }
            2 => {
                v["devices"][0]["default"] = 999.into();
            }
            3 => {
                v["next_profile"] = 1.into();
            }
            _ => {
                v["devices"][0]["enabled"] = "true".into();
            }
        }
        assert!(Catalog::parse(&serde_json::to_vec(&v).unwrap()).is_err());
    }
    assert!(Catalog::parse(&vec![b' '; 65537]).is_err());
}
#[test]
fn full_unique_edid_survives_connector_and_resource_id_changes() {
    let mut c = Catalog::default();
    let e = edid(7);
    let original = vec![output(1, "DP-1", Some(&e))];
    let id = c.device_for_edit(&original, "DP-1").unwrap();
    let renamed = vec![output(77, "HDMI-4", Some(&e))];
    assert_eq!(c.resolve_device(&renamed, &renamed[0]).unwrap(), Some(id));
    let changed = vec![output(1, "DP-1", Some(&edid(8)))];
    assert_eq!(c.resolve_device(&changed, &changed[0]).unwrap(), None);
}
#[test]
fn duplicate_or_missing_edid_needs_exact_connector_and_invalid_edid_is_not_trusted() {
    let mut c = Catalog::default();
    let e = edid(2);
    let live = vec![output(1, "DP-1", Some(&e)), output(2, "DP-2", Some(&e))];
    let a = c.device_for_edit(&live, "DP-1").unwrap();
    let b = c.device_for_edit(&live, "DP-2").unwrap();
    assert_ne!(a, b);
    assert_eq!(c.resolve_device(&live, &live[1]).unwrap(), Some(b));
    let renamed = vec![output(3, "DP-3", Some(&e))];
    assert!(c.resolve_device(&renamed, &renamed[0]).is_err());
    let missing = vec![output(1, "VGA-1", None)];
    let id = c.device_for_edit(&missing, "VGA-1").unwrap();
    assert_eq!(c.resolve_device(&missing, &missing[0]).unwrap(), Some(id));
    let elsewhere = vec![output(4, "VGA-2", None)];
    assert_eq!(c.resolve_device(&elsewhere, &elsewhere[0]).unwrap(), None);
    let mut bad = e;
    bad[30] = 9;
    assert!(
        DeviceIdentity::capture("DP-1", Some(&bad))
            .unwrap()
            .edid
            .is_none()
    );
}
#[test]
fn candidates_default_remove_disable_reset_and_noop_revisions_are_durable() {
    let d = Directory::new();
    let s = store(&d);
    let a = import(&d, &s, None);
    let b = import(&d, &s, Some(512));
    let live = vec![output(1, "DP-1", None)];
    let device = s
        .edit(|c| {
            let id = c.device_for_edit(&live, "DP-1")?;
            c.assign(id, a, false)?;
            c.assign(id, b, false)?;
            Ok(id)
        })
        .unwrap();
    assert_eq!(s.load().unwrap().devices[0].default, Some(a));
    let revision = s.load().unwrap().revision;
    s.edit(|c| c.assign(device, a, false)).unwrap();
    assert_eq!(s.load().unwrap().revision, revision);
    s.edit(|c| c.assign(device, b, true)).unwrap();
    assert_eq!(s.load().unwrap().devices[0].default, Some(b));
    s.edit(|c| c.remove_assignment(device, b)).unwrap();
    assert_eq!(s.load().unwrap().devices[0].default, Some(a));
    s.edit(|c| {
        c.devices[0].enabled = false;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        ColorPlan::resolve(&s.load().unwrap(), &s, live.clone())
            .unwrap()
            .outputs[0]
            .state,
        "disabled"
    );
    s.edit(|c| c.reset(device)).unwrap();
    assert_eq!(
        ColorPlan::resolve(&s.load().unwrap(), &s, live)
            .unwrap()
            .outputs[0]
            .state,
        "unassigned"
    );
}
#[test]
fn missing_or_corrupt_assets_are_explicit_and_invalid_catalog_edits_preserve_bytes() {
    let d = Directory::new();
    let s = store(&d);
    let a = import(&d, &s, None);
    let live = vec![output(1, "DP-1", None)];
    s.edit(|c| {
        let id = c.device_for_edit(&live, "DP-1")?;
        c.assign(id, a, true)
    })
    .unwrap();
    fs::remove_file(s.profile_path(a)).unwrap();
    let plan = ColorPlan::resolve(&s.load().unwrap(), &s, live.clone()).unwrap();
    assert!(plan.outputs[0].state.starts_with("unavailable:"));
    assert!(plan.profiles.is_empty());
    s.edit(|c| {
        c.devices[0].enabled = false;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        ColorPlan::resolve(&s.load().unwrap(), &s, live)
            .unwrap()
            .outputs[0]
            .state,
        "disabled"
    );
    fs::write(&s.catalog, b"broken").unwrap();
    assert!(s.edit(|_| Ok(())).is_err());
    assert_eq!(fs::read(&s.catalog).unwrap(), b"broken");
}
#[test]
fn symlink_sources_destinations_and_asset_directories_are_rejected() {
    let d = Directory::new();
    let s = store(&d);
    let a = import(&d, &s, None);
    let link = d.0.join("link.icc");
    symlink(s.profile_path(a), &link).unwrap();
    assert!(s.import(&link, "Link").is_err());
    assert!(ValidatedProfile::load(&d.0).is_err());
    fs::rename(&s.assets, d.0.join("moved")).unwrap();
    symlink(d.0.join("moved"), &s.assets).unwrap();
    assert!(s.load_profile(&s.load().unwrap().profiles[0]).is_err());
    assert!(s.import(&d.0.join("source.icc"), "Another").is_err());
    fs::rename(&s.catalog, d.0.join("saved.json")).unwrap();
    symlink(d.0.join("saved.json"), &s.catalog).unwrap();
    assert!(s.edit(|_| Ok(())).is_err());
}
#[test]
fn concurrent_edits_serialize_without_lost_assignments_and_invalid_plans_are_refused() {
    let d = Directory::new();
    let config = d.0.join("scales.json");
    let handles = (1..=8)
        .map(|n| {
            let config = config.clone();
            std::thread::spawn(move || {
                let s = ColorStore::for_config(&config);
                s.edit(|c| {
                    c.device_for_edit(&[output(n, &format!("DP-{n}"), None)], &format!("DP-{n}"))
                })
                .unwrap()
            })
        })
        .collect::<Vec<_>>();
    for h in handles {
        h.join().unwrap();
    }
    let s = store(&d);
    let c = s.load().unwrap();
    assert_eq!(c.devices.len(), 8);
    assert_eq!(c.revision, 8);
    let mut plan = ColorPlan::resolve(&c, &s, vec![output(1, "DP-1", None)]).unwrap();
    assert!(plan.validate().is_ok());
    plan.outputs[0].state = "invented".into();
    assert!(plan.validate().is_err());
}

#[test]
fn aggregate_profile_budget_marks_only_excess_outputs_unavailable() {
    let d = Directory::new();
    let s = store(&d);
    let live = (1..=3)
        .map(|n| output(n, &format!("DP-{n}"), None))
        .collect::<Vec<_>>();
    for n in 1..=3 {
        let p = d.0.join("large.icc");
        fs::write(&p, profile(Some(256 * n as u16), 11 * 1024 * 1024)).unwrap();
        let id = s.import(&p, "Large").unwrap();
        s.edit(|c| {
            let id_device = c.device_for_edit(&live, &format!("DP-{n}"))?;
            c.assign(id_device, id, true)
        })
        .unwrap();
    }
    let plan = ColorPlan::resolve(&s.load().unwrap(), &s, live).unwrap();
    plan.validate().unwrap();
    assert_eq!(
        plan.outputs.iter().filter(|o| o.state == "active").count(),
        2
    );
    assert!(plan.outputs[2].state.contains("resource budget"));
    assert_eq!(plan.profiles.len(), 2);
}
