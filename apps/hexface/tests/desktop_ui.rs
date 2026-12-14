//! Module: hexface.tests.desktop_ui
//! Purpose: Verify physical workareas, stable logical dialog intent and compatibility boundaries.
//! Created: 2026-12-08
//! Architecture: Pure policy cases use exact fractional scales and independent expected edges.
use hexface::desktop_scale_bridge::*;
use hexface::desktop_ui::*;
use hexface::display_scaling::OutputScaleConfig;
use hexface::gdk_desktop::{GdkMonitorGeometry, GdkMonitorSnapshot, GdkSubpixelLayout};
use hexface::{PixelRect, ScaleFactor};
use std::collections::BTreeMap;
fn monitor(scale: ScaleFactor) -> GdkMonitorSnapshot {
    let ratio = f64::from(scale.denominator()) / f64::from(scale.numerator());
    GdkMonitorSnapshot {
        native_bounds: PixelRect::new(-640, 0, 640, 480).unwrap(),
        native_workarea: PixelRect::new(-610, 40, 610, 420).unwrap(),
        geometry: GdkMonitorGeometry {
            x: -640.0 * ratio,
            y: 0.0,
            width: 640.0 * ratio,
            height: 480.0 * ratio,
        },
        workarea: GdkMonitorGeometry {
            x: -610.0 * ratio,
            y: 40.0 * ratio,
            width: 610.0 * ratio,
            height: 420.0 * ratio,
        },
        width_mm: 0,
        height_mm: 0,
        manufacturer: None,
        model: None,
        refresh_rate_millihz: 0,
        scale,
        subpixel: GdkSubpixelLayout::Unknown,
        primary: true,
        plug_name: "Left".into(),
    }
}
#[test]
fn workareas_reconstruct_exact_physical_edges_at_all_five_densities_and_negative_origins() {
    for (n, d) in [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1)] {
        let m = monitor(ScaleFactor::new(n, d).unwrap());
        assert_eq!(
            OutputViewport::from_monitor(&m).unwrap().usable,
            PixelRect::new(-610, 40, 610, 420).unwrap()
        );
    }
    let mut m = monitor(ScaleFactor::default());
    m.workarea.width = f64::NAN;
    assert!(OutputViewport::from_monitor(&m).is_err());
    m.workarea.width = 0.0;
    assert!(OutputViewport::from_monitor(&m).is_err());
}
#[test]
fn dialog_frames_fit_current_usable_edges_without_compounding_logical_size_rounding() {
    let initial = PixelRect::new(-600, 80, 400, 300).unwrap();
    for (n, d) in [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1), (1, 1)] {
        let scale = ScaleFactor::new(n, d).unwrap();
        let viewport = OutputViewport::from_monitor(&monitor(scale)).unwrap();
        let frame = PixelRect::new(-605, 55, 410, 330).unwrap();
        let fitted = viewport
            .fit_client(initial, frame, (400.0, 300.0), scale)
            .unwrap();
        assert!(fitted.x() - 5 >= viewport.usable.x());
        assert!(fitted.y() - 25 >= viewport.usable.y());
        assert!(fitted.right() + 5 <= viewport.usable.right());
        assert!(fitted.bottom() + 5 <= viewport.usable.bottom());
        if n == 1 {
            assert_eq!((fitted.width(), fitted.height()), (400, 300));
        }
    }
}
#[test]
fn notifications_exclude_reserved_edges_and_convert_each_stack_row_once() {
    for (n, d) in [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1)] {
        let scale = ScaleFactor::new(n, d).unwrap();
        let v = OutputViewport::from_monitor(&monitor(scale)).unwrap();
        let first = v.notification((180, 60), 0, 8).unwrap().unwrap();
        assert_eq!(first.y(), 40 + scale.snap_edge(8).unwrap());
        let next = v.notification((180, 60), 68, 8).unwrap().unwrap();
        assert_eq!(
            next.y(),
            40 + scale.snap_edge(8).unwrap() + scale.snap_edge(68).unwrap()
        );
        assert!(first.x() >= v.usable.x() && next.right() <= v.usable.right());
        assert!(v.notification((180, 60), 1000, 8).unwrap().is_none());
    }
}
#[test]
fn output_selection_uses_physical_overlap_then_nearest_surviving_output() {
    let left = OutputViewport::from_monitor(&monitor(ScaleFactor::default())).unwrap();
    let mut right = left.clone();
    right.name = "Right".into();
    right.output = PixelRect::new(0, 0, 640, 480).unwrap();
    right.usable = right.output;
    let client = PixelRect::new(-20, 100, 300, 100).unwrap();
    let outputs = [left.clone(), right];
    assert_eq!(select_output(&outputs, client).unwrap().name, "Right");
    assert_eq!(select_output(&[left], client).unwrap().name, "Left");
    assert!(select_output(&[], client).is_none());
}
#[test]
fn compatibility_reports_select_global_integer_only_for_explicit_uniform_single_screen_intent() {
    let profile = DesktopScaleBridgeProfile {
        enabled: true,
        ..Default::default()
    };
    let mut config = OutputScaleConfig::default();
    for name in ["A", "B"] {
        config
            .set(name, Some(ScaleFactor::new(2, 1).unwrap()))
            .unwrap();
    }
    let uniform = CompatibilityReport::inspect(&profile, &config, &["A", "B"], 1).unwrap();
    assert_eq!(uniform.global_window_scale, Some(2));
    assert!(uniform.shared_appearance);
    for (n, d, blocker) in [
        (5, 4, DesktopScaleBridgeBlocker::MixedScales),
        (3, 2, DesktopScaleBridgeBlocker::MixedScales),
    ] {
        config
            .set("B", Some(ScaleFactor::new(n, d).unwrap()))
            .unwrap();
        let before = config.clone();
        let r = CompatibilityReport::inspect(&profile, &config, &["A", "B"], 1).unwrap();
        assert_eq!(r.blocker, Some(blocker));
        assert_eq!(r.global_window_scale, None);
        assert!(r.shared_appearance);
        assert_eq!(config, before);
    }
    config
        .set("A", Some(ScaleFactor::new(3, 2).unwrap()))
        .unwrap();
    assert_eq!(
        CompatibilityReport::inspect(&profile, &config, &["A", "B"], 1)
            .unwrap()
            .blocker,
        Some(DesktopScaleBridgeBlocker::FractionalScale)
    );
    for (names, screens, blocker) in [
        (vec!["A"], 2, DesktopScaleBridgeBlocker::MultipleScreens),
        (vec![], 1, DesktopScaleBridgeBlocker::NoOutputs),
        (vec!["C"], 1, DesktopScaleBridgeBlocker::UnmanagedOutput),
    ] {
        let r = CompatibilityReport::inspect(&profile, &config, &names, screens).unwrap();
        assert_eq!(r.blocker, Some(blocker));
        assert!(!r.shared_appearance);
        assert_eq!(
            r.value()["publication"],
            "capability-only; no settings written"
        );
    }
    let disabled =
        CompatibilityReport::inspect(&DesktopScaleBridgeProfile::default(), &config, &["A"], 1)
            .unwrap();
    assert_eq!(disabled.mode, "disabled");
    assert_eq!(disabled.value()["external_per_output_fractional"], false);
}
#[test]
fn compatibility_scale_rejects_noninteger_types_before_xsettings_serials_can_change() {
    use hexface::xfconf::XfconfValue as V;
    for value in [V::Bool(true), V::I32(0), V::I32(-1), V::String("2".into())] {
        assert!(
            hexface::settings_publication::from_xfconf(
                &BTreeMap::from([("/Gdk/WindowScalingFactor".into(), value)]),
                96
            )
            .is_err()
        );
    }
    let values = BTreeMap::from([
        ("/Gdk/WindowScalingFactor".into(), V::I32(2)),
        ("/Xft/DPI".into(), V::I32(96)),
    ]);
    let mapped = hexface::settings_publication::from_xfconf(&values, 96).unwrap();
    assert_eq!(
        mapped["Xft/DPI"],
        hexface::x11::xsettings::X11SettingValue::Integer(96 * 1024)
    );
    let (_, packet) = hexface::settings_publication::SettingsPacket::default()
        .candidate(&mapped)
        .unwrap()
        .unwrap();
    assert!(packet.candidate(&mapped).unwrap().is_none());
}
