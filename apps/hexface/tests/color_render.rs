//! Module: hexface.tests.color_render
//! Purpose: Verify one final transform, profile/geometry/scale fencing and separate calibration.
//! Created: 2026-12-08
//! Architecture: Independent ICC/EDID/calibration fixtures exercise installed engine adapters.
#[path = "support/color_fixture.rs"]
mod data;
use data::*;
use hexface::color::RgbProfile;
use hexface::color_policy::*;
use hexface::surface::{CpuSurface, RgbaPixel};
use hexface::{PixelDimensions, PixelRect, ScaleFactor};
use std::{fs, sync::Arc};
fn snapshot() -> ColorSnapshot {
    let d = Directory::new();
    let s = ColorStore::for_config(&d.0.join("scales.json"));
    let source = d.0.join("one.icc");
    fs::write(&source, profile(None, 0)).unwrap();
    let id = s.import(&source, "one").unwrap();
    let outputs = vec![output(1, "DP-1", None), output(2, "DP-2", None)];
    s.edit(|c| {
        let device = c.device_for_edit(&outputs, "DP-1")?;
        c.assign(device, id, true)
    })
    .unwrap();
    ColorSnapshot {
        token: PolicyToken {
            owner: 10,
            snapshot: 11,
            revision: 1,
        },
        configuration: "fixture".into(),
        plan: ColorPlan::resolve(&s.load().unwrap(), &s, outputs).unwrap(),
    }
}
#[test]
fn final_encoding_preserves_alpha_hidden_rgb_and_source_profile() {
    let snapshot = snapshot();
    let binding = snapshot.bind_output(1).unwrap();
    let mut pass = FinalPass::default();
    for alpha in [0, 1, 128, 255] {
        let pixel = RgbaPixel::new(128, 80, 30, alpha);
        let frame = WorkingFrame {
            pixels: CpuSurface::new(PixelDimensions::new(1, 1).unwrap(), pixel).unwrap(),
            source: RgbProfile::Srgb,
        };
        let encoded = pass.encode(frame, &binding).unwrap();
        let p = encoded.pixels.pixel(0, 0).unwrap();
        assert_eq!(p.alpha, alpha);
        assert!(p.red < 80);
        assert!(p.green < 40);
        assert_eq!(encoded.token, snapshot.token);
    }
    let p = RgbaPixel::new(180, 50, 60, 255);
    assert_ne!(
        pass.encode_pixel(p, RgbProfile::Srgb, binding.profile.as_ref().unwrap())
            .unwrap(),
        pass.encode_pixel(p, RgbProfile::DisplayP3, binding.profile.as_ref().unwrap())
            .unwrap()
    );
}
#[test]
fn binding_invalidates_for_revision_scale_bounds_identity_and_removed_outputs() {
    let mut snapshot = snapshot();
    let bound = snapshot.bind_output(1).unwrap();
    assert!(bound.current(&snapshot));
    snapshot.token.revision += 1;
    assert!(!bound.current(&snapshot));
    snapshot.token = bound.token;
    snapshot.plan.outputs[0].output.scale = ScaleFactor::new(5, 4).unwrap();
    assert!(!bound.current(&snapshot));
    snapshot.plan.outputs[0].output.scale = bound.scale;
    snapshot.plan.outputs[0].output.bounds = PixelRect::new(0, 0, 640, 480).unwrap();
    assert!(!bound.current(&snapshot));
    snapshot.plan.outputs.clear();
    assert!(!bound.current(&snapshot));
}
#[test]
fn per_output_seams_and_clone_conflicts_are_explicit() {
    let mut s = snapshot();
    assert_eq!(s.output_at(1279, 10).unwrap().unwrap().output.id, 1);
    assert_eq!(s.output_at(1280, 10).unwrap().unwrap().output.id, 2);
    assert!(s.output_at(0, 10).unwrap().is_none());
    s.plan.outputs[1].output.bounds = s.plan.outputs[0].output.bounds;
    assert!(s.output_at(700, 10).is_err());
    s.plan.outputs[1].profile = s.plan.outputs[0].profile;
    assert!(s.output_at(700, 10).is_ok());
}
#[test]
fn live_fence_includes_monitor_edid_even_when_geometry_and_scale_stay_equal() {
    let s = snapshot();
    let mut live = s
        .plan
        .outputs
        .iter()
        .map(|p| p.output.clone())
        .collect::<Vec<_>>();
    assert!(s.matches_outputs(&live));
    live[0].identity = DeviceIdentity::capture("DP-1", Some(&edid(2))).unwrap();
    assert!(!s.matches_outputs(&live));
}
#[test]
fn calibration_tables_resample_without_multiplying_existing_ramps() {
    let bytes = calibration_table(&[0, 16384, 65535]);
    let c = CalibrationCurve::parse(&bytes).unwrap();
    let seven = c.resample(7).unwrap();
    assert_eq!(
        seven.channels[0],
        vec![0, 5461, 10923, 16384, 32768, 49151, 65535]
    );
    assert_eq!(c.resample(3).unwrap(), c);
    assert!(c.resample(1).is_err());
    let p = ValidatedProfile::parse(
        with_calibration(profile(None, 0), bytes),
        RenderingIntent::RelativeColorimetric,
    )
    .unwrap();
    assert_eq!(p.calibration().unwrap(), &c);
}
#[test]
fn malformed_nonmonotonic_unsupported_and_excessive_calibration_tags_fail_admission() {
    for tag in [
        b"bad".to_vec(),
        calibration_table(&[65535, 0]),
        calibration_table(&[0]),
        calibration_table(&vec![0; 4097]),
    ] {
        assert!(CalibrationCurve::parse(&tag).is_err());
        assert!(
            ValidatedProfile::parse(
                with_calibration(profile(None, 0), tag),
                RenderingIntent::RelativeColorimetric
            )
            .is_err()
        );
    }
    let mut wrong = calibration_table(&[0, 65535]);
    wrong[8..12].copy_from_slice(&99u32.to_be_bytes());
    assert!(CalibrationCurve::parse(&wrong).is_err());
}
#[test]
fn formula_calibration_is_bounded_and_has_exact_endpoints() {
    let mut tag = b"vcgt\0\0\0\0".to_vec();
    tag.extend(1u32.to_be_bytes());
    for _ in 0..3 {
        for n in [2.0, 0.0, 1.0] {
            tag.extend(fixed(n));
        }
    }
    let c = CalibrationCurve::parse(&tag).unwrap();
    assert_eq!(c.channels[0].first(), Some(&0));
    assert_eq!(c.channels[0].last(), Some(&65535));
    assert!(c.channels[0][2048] < 17000);
    tag[12..16].copy_from_slice(&0u32.to_be_bytes());
    assert!(CalibrationCurve::parse(&tag).is_err());
}
#[test]
fn version_one_catalog_migrates_without_enabling_calibration_or_gpu() {
    let d = Directory::new();
    let s = ColorStore::for_config(&d.0.join("scales.json"));
    let mut v = s.load().unwrap().value();
    v["version"] = 1.into();
    v.as_object_mut().unwrap().remove("renderer");
    v.as_object_mut().unwrap().remove("external_metadata");
    let c = Catalog::parse(&serde_json::to_vec(&v).unwrap()).unwrap();
    assert_eq!(c.renderer, FinalBackend::Cpu);
    assert_eq!(c.value()["version"], 3);
    assert_eq!(CalibrationMode::default(), CalibrationMode::External);
}
#[test]
fn final_pass_reuses_profile_but_never_reuses_encoded_working_pixels() {
    let s = snapshot();
    let b = s.bind_output(1).unwrap();
    let p = RgbaPixel::new(128, 128, 128, 255);
    let mut pass = FinalPass::default();
    let first = pass
        .encode_pixel(p, RgbProfile::Srgb, b.profile.as_ref().unwrap())
        .unwrap();
    let second = pass
        .encode_pixel(p, RgbProfile::Srgb, b.profile.as_ref().unwrap())
        .unwrap();
    assert_eq!(first, second);
    let doubled = pass
        .encode_pixel(first, RgbProfile::Srgb, b.profile.as_ref().unwrap())
        .unwrap();
    assert!(doubled.red < first.red);
    let other = Arc::new(hexface::icc::IccProfile::parse(&profile(Some(512), 0)).unwrap());
    assert_ne!(
        pass.encode_pixel(p, RgbProfile::Srgb, &other).unwrap(),
        first
    );
}

#[test]
fn unassigned_output_converts_explicit_p3_content_to_working_srgb() {
    let s = snapshot();
    let binding = s.bind_output(2).unwrap();
    let original = RgbaPixel::new(180, 50, 60, 128);
    let encoded = FinalPass::default()
        .encode(
            WorkingFrame {
                pixels: CpuSurface::new(PixelDimensions::new(1, 1).unwrap(), original).unwrap(),
                source: RgbProfile::DisplayP3,
            },
            &binding,
        )
        .unwrap();
    let actual = encoded.pixels.pixel(0, 0).unwrap();
    assert!(actual.red > original.red);
    assert!(actual.green < original.green);
    assert_eq!(actual.alpha, 128);
}

#[test]
fn explicitly_profiled_images_normalize_before_a_single_final_encode() {
    let s = snapshot();
    let binding = s.bind_output(1).unwrap();
    let source = binding.profile.as_ref().unwrap();
    let original = RgbaPixel::new(128, 128, 128, 128);
    let frame = WorkingFrame::from_icc(
        CpuSurface::new(PixelDimensions::new(1, 1).unwrap(), original).unwrap(),
        source,
    )
    .unwrap();
    assert!(frame.pixels.pixel(0, 0).unwrap().red > 180);
    let encoded = FinalPass::default().encode(frame, &binding).unwrap();
    let actual = encoded.pixels.pixel(0, 0).unwrap();
    assert!(actual.red.abs_diff(original.red) <= 1);
    assert_eq!(actual.alpha, 128);
}

#[test]
fn finder_icon_normalization_and_output_profile_fallback_preserve_alpha() {
    use hexface::{hex_desktop::assets::working, image::ImagePixels};
    let icon = Arc::new(ImagePixels::new(
        CpuSurface::new(
            PixelDimensions::new(1, 1).unwrap(),
            RgbaPixel::new(142, 98, 56, 128),
        )
        .unwrap(),
        RgbProfile::DisplayP3,
    ));
    let normalized = working(icon).unwrap();
    assert_eq!(normalized.profile(), RgbProfile::Srgb);
    assert!(Arc::ptr_eq(
        &normalized,
        &working(normalized.clone()).unwrap()
    ));
    let s = snapshot();
    let mut pass = FinalPass::default();
    let mut render = |id| {
        pass.encode(
            WorkingFrame {
                pixels: normalized.surface().clone(),
                source: normalized.profile(),
            },
            &s.bind_output(id).unwrap(),
        )
        .unwrap()
        .pixels
        .pixel(0, 0)
        .unwrap()
    };
    let (managed, fallback) = (render(1), render(2));
    assert_eq!((managed.alpha, fallback.alpha), (128, 128));
    assert_ne!(managed, fallback);
    assert_eq!(fallback, normalized.surface().pixel(0, 0).unwrap());
}
