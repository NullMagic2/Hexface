//! Module: hexface.tests.wm_preferences
//! Purpose: Verify typed WM preferences, serial-time activation and bounded theme decoding.
//! Created: 2026-12-07
//! Architecture: Policy cases use application models and private asset fixtures with SDK decoders.
use hexface::surface::{CpuSurface, RgbaPixel};
use hexface::window_decoration::DecorationTheme;
use hexface::wm_preferences::*;
use hexface::xfconf::XfconfValue as V;
use hexface::{PixelRect, ScaleFactor};
use std::collections::BTreeMap;

#[test]
fn preferences_validate_layout_actions_types_and_keep_different_focus_policies_explicit() {
    let p = WmPreferences::default();
    assert!(p.click_to_focus);
    assert!(p.focus_new);
    assert!(!p.raise_on_focus);
    let mut v = BTreeMap::from([
        ("/general/button_layout".into(), V::String("CM|OSTH".into())),
        (
            "/general/middle_click_action".into(),
            V::String("shade".into()),
        ),
        ("/general/click_to_focus".into(), V::Bool(false)),
        ("/general/focus_delay".into(), V::I32(120)),
    ]);
    let p = WmPreferences::from_values(&v).unwrap();
    assert!(!p.click_to_focus);
    assert_eq!(p.middle_click, TitleAction::Shade);
    assert_eq!(p.focus_delay.as_millis(), 120);
    for layout in ["CC|M", "|QQ", "OMHC", "O||MC", "../bad"] {
        v.insert("/general/button_layout".into(), V::String(layout.into()));
        assert!(WmPreferences::from_values(&v).is_err());
    }
    v.remove("/general/button_layout");
    for (name, value) in [
        ("focus_delay", V::I32(-1)),
        ("raise_delay", V::I32(10001)),
        ("click_to_focus", V::String("true".into())),
        ("double_click_action", V::String("command arbitrary".into())),
        ("theme", V::String("../outside".into())),
    ] {
        let mut candidate = v.clone();
        candidate.insert(format!("/general/{name}"), value);
        assert!(WmPreferences::from_values(&candidate).is_err());
    }
}

#[test]
fn button_geometry_is_shared_clipped_and_exact_across_density_and_layout_changes() {
    for (n, d) in [(1, 1), (5, 4), (3, 2), (2, 1)] {
        let scale = ScaleFactor::new(n, d).unwrap();
        let p = WmPreferences::default();
        let buttons = p.buttons(640, scale);
        let width = scale.snap_edge(32).unwrap();
        assert_eq!(buttons.iter().find(|b| b.0 == b'C').unwrap().1, 640 - width);
        assert_eq!(
            buttons.iter().find(|b| b.0 == b'M').unwrap().1,
            640 - width * 2
        );
        let mut ranges = buttons
            .iter()
            .map(|(_, x, w)| (*x, *x + *w))
            .collect::<Vec<_>>();
        ranges.sort();
        assert!(ranges.windows(2).all(|a| a[0].1 <= a[1].0));
        assert!(p.buttons(20, scale).is_empty());
    }
}

#[test]
fn activation_serial_arithmetic_refuses_absent_stale_future_and_half_range_times() {
    assert!(!activation_allowed(true, 1, 0, 100, 200));
    assert!(!activation_allowed(true, 1, 99, 100, 200));
    assert!(!activation_allowed(true, 1, 201, 100, 200));
    assert!(activation_allowed(true, 1, 150, 100, 200));
    assert!(activation_allowed(true, 2, 0, 100, 200));
    assert!(!activation_allowed(false, 99, 150, 100, 200));
    assert!(activation_allowed(true, 1, 5, u32::MAX - 20, 10));
    assert!(!timestamp_at_least(5u32.wrapping_add(1 << 31), 5));
}

#[test]
fn native_theme_reads_real_xpm_parts_transparency_colors_and_refuses_unsafe_assets() {
    let root = std::env::temp_dir().join(format!("hexface-wm-theme-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let path = root.join("Fixture/xfwm4");
    std::fs::create_dir_all(&path).unwrap();
    let asset = path.join("title-3-active.xpm");
    std::fs::write(
        &asset,
        "/* XPM */\nstatic char *a[]={\"2 1 2 1\",\"x c #123456\",\". c None\",\"x.\"};\n",
    )
    .unwrap();
    std::fs::write(path.join("themerc"), "active_text_color=#ffffff\n").unwrap();
    let theme = DecorationTheme::load("Fixture", &[root.clone()]).unwrap();
    let mut surface = CpuSurface::new(
        hexface::PixelDimensions::new(4, 2).unwrap(),
        RgbaPixel::BLACK,
    )
    .unwrap();
    assert!(theme.overlay(
        &mut surface,
        "title-3",
        true,
        false,
        PixelRect::new(0, 0, 4, 2).unwrap()
    ));
    assert_eq!(
        surface.pixel(0, 0),
        Some(RgbaPixel::new(0x12, 0x34, 0x56, 255))
    );
    assert_eq!(surface.pixel(3, 0), Some(RgbaPixel::BLACK));
    assert_eq!(theme.active_text, Some(RgbaPixel::WHITE));
    let revision = theme.revision;
    std::fs::write(&asset, "malformed image").unwrap();
    assert!(DecorationTheme::load("Fixture", &[root.clone()]).is_err());
    assert_eq!(theme.revision, revision);
    assert!(DecorationTheme::load("../Fixture", &[root.clone()]).is_err());
    std::fs::remove_file(&asset).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", &asset).unwrap();
    assert!(DecorationTheme::load("Fixture", &[root.clone()]).is_err());
    std::fs::remove_dir_all(root).unwrap();
}
