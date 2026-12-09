//! Module: hexface.tests.wm_compositor
//! Purpose: Check independent compositor preference, clipping and transform expectations.
//! Created: 2026-12-08
//! Architecture: Pure policies reject malformed inputs; separate native fixtures inspect pixels,
//! selections, damage, shapes, presentation and cleanup on independent private X servers.
use hexface::compositor::*;
use hexface::xfconf::XfconfValue as V;
use std::collections::BTreeMap;

#[test]
fn legacy_absence_preserves_external_ownership_and_explicit_settings_enable_native_scene() {
    let empty = CompositorPreferences::default();
    assert!(!empty.enabled);
    assert_eq!(empty.vblank, Vblank::Auto);
    let values = BTreeMap::from([
        ("/general/use_compositing".into(), V::Bool(true)),
        ("/general/vblank_mode".into(), V::String("xpresent".into())),
    ]);
    let p = CompositorPreferences::from_values(&values).unwrap();
    assert!(p.enabled);
    assert_eq!(p.vblank, Vblank::Present);
    assert_eq!(p.frame_opacity, 100);
}

#[test]
fn opacity_shadow_and_zoom_preferences_check_ranges_and_types_before_replacing_state() {
    for (key, values) in [
        (
            "inactive_opacity",
            vec![V::I32(-1), V::I32(101), V::String("50".into())],
        ),
        ("shadow_delta_x", vec![V::I32(-129), V::I32(129)]),
        ("zoom_percent", vec![V::I32(99), V::I32(801)]),
        ("use_compositing", vec![V::I32(1)]),
        ("easy_click", vec![V::String("Any".into())]),
        ("vblank_mode", vec![V::String("pretend-sync".into())]),
    ] {
        for value in values {
            assert!(
                CompositorPreferences::from_values(&BTreeMap::from([(
                    format!("/general/{key}"),
                    value
                )]))
                .is_err(),
                "{key}"
            );
        }
    }
}

#[test]
fn percentage_opacity_multiplies_native_alpha_without_overflow_or_false_opaque_values() {
    assert_eq!(opacity(u32::MAX, 100), 65535);
    assert_eq!(opacity(u32::MAX, 50), 32767);
    assert_eq!(opacity(0, 100), 0);
    assert_eq!(opacity(0x80000000, 50), 16383);
    assert_eq!(opacity(1, 100), 0);
}

#[test]
fn clipping_handles_negative_edges_gaps_empty_and_offscreen_damage() {
    let screen = SceneRect {
        x: 0,
        y: 0,
        width: 640,
        height: 480,
    };
    let partly = SceneRect {
        x: -20,
        y: 470,
        width: 80,
        height: 40,
    };
    assert_eq!(
        screen.intersection(partly),
        Some(SceneRect {
            x: 0,
            y: 470,
            width: 60,
            height: 10
        })
    );
    assert!(
        screen
            .intersection(SceneRect {
                x: 640,
                y: 0,
                width: 30,
                height: 20
            })
            .is_none()
    );
    assert!(screen.intersection(SceneRect::default()).is_none());
    assert_eq!(partly.intersection(screen), screen.intersection(partly));
}

#[test]
fn zoom_fixed_transform_keeps_anchor_stable_and_samples_half_scale_at_double_zoom() {
    let identity = zoom_transform(100, (320, 240)).unwrap();
    assert_eq!(identity, [65536, 0, 0, 0, 65536, 0, 0, 0, 65536]);
    let m = zoom_transform(200, (320, 240)).unwrap();
    assert_eq!(m, [32768, 0, 10485760, 0, 32768, 7864320, 0, 0, 65536]);
    assert_eq!((m[0] * 320 + m[2]) / 65536, 320);
    assert!(zoom_transform(0, (0, 0)).is_err());
    assert!(zoom_transform(200, (i32::MAX, 0)).is_err());
}

#[test]
fn presentation_plans_report_missing_sync_and_glx_without_claiming_vblank() {
    assert_eq!(
        PresentationPlan::resolve(Vblank::Present, false),
        PresentationPlan {
            use_present: false,
            fallback: FALLBACK_MISSING_PRESENT
        }
    );
    assert_eq!(
        PresentationPlan::resolve(Vblank::Glx, true),
        PresentationPlan {
            use_present: false,
            fallback: FALLBACK_GLX
        }
    );
    assert!(PresentationPlan::resolve(Vblank::Auto, true).use_present);
    assert!(!PresentationPlan::resolve(Vblank::Auto, false).use_present);
    assert!(!PresentationPlan::resolve(Vblank::Off, true).use_present);
}
