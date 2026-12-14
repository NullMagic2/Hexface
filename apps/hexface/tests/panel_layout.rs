//! Module: hexface.tests.panel_layout
//! Purpose: Verify panel output binding, drag policy and bounded sizing independently of UI.
//! Created: 2026-12-06
//! Architecture: Explicit monitor/scale fixtures and temporary native records exercise policy
//! without contacting the live display, configuration service or installed SDK files.

use hexface::desktop_panel::layout::*;
use hexface::desktop_panel::{MAX_PANEL_HEIGHT, MIN_PANEL_HEIGHT, PanelItems};
use hexface::gdk_desktop::{GdkMonitorGeometry, GdkMonitorSnapshot, GdkSubpixelLayout};
use hexface::geometry::PixelRect;
use hexface::scaling::ScaleFactor;

fn monitor(
    name: &str,
    x: i64,
    y: i64,
    w: u32,
    h: u32,
    numerator: u32,
    denominator: u32,
) -> GdkMonitorSnapshot {
    let bounds = PixelRect::new(x, y, w, h).unwrap();
    let scale = ScaleFactor::new(numerator, denominator).unwrap();
    GdkMonitorSnapshot {
        native_bounds: bounds,
        native_workarea: bounds,
        geometry: GdkMonitorGeometry::from_native(bounds, scale),
        workarea: GdkMonitorGeometry::from_native(bounds, scale),
        width_mm: 0,
        height_mm: 0,
        manufacturer: None,
        model: None,
        refresh_rate_millihz: 0,
        scale,
        subpixel: GdkSubpixelLayout::Unknown,
        primary: false,
        plug_name: name.into(),
    }
}

#[test]
fn all_edges_and_floating_positions_follow_exact_density_and_negative_origins() {
    for (n, d) in [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1)] {
        let outputs = [monitor("one", -1600, 120, 1600, 1200, n, d)];
        let thickness = outputs[0].scale.snap_edge(32).unwrap() as u32;
        for (edge, mode) in [
            (PanelEdge::Top, PanelMode::Horizontal),
            (PanelEdge::Bottom, PanelMode::Horizontal),
            (PanelEdge::Left, PanelMode::Vertical),
            (PanelEdge::Right, PanelMode::Deskbar),
        ] {
            let layout = PanelLayout {
                edge,
                mode,
                length: 5000,
                position: 10_000,
                ..Default::default()
            };
            let placed = layout.place("one", &outputs, 32, 100).unwrap().unwrap();
            let b = placed.bounds;
            assert!(outputs[0].native_bounds.intersection(b) == Some(b));
            match edge {
                PanelEdge::Top => assert_eq!(
                    (b.x(), b.y(), b.width(), b.height()),
                    (-800, 120, 800, thickness)
                ),
                PanelEdge::Bottom => assert_eq!(
                    (b.x(), b.bottom(), b.width(), b.height()),
                    (-800, 1320, 800, thickness)
                ),
                PanelEdge::Left => assert_eq!(
                    (b.x(), b.y(), b.width(), b.height()),
                    (-1600, 720, thickness, 600)
                ),
                PanelEdge::Right => assert_eq!(
                    (b.right(), b.y(), b.width(), b.height()),
                    (0, 720, thickness, 600)
                ),
                _ => unreachable!(),
            }
        }
        let float = PanelLayout {
            edge: PanelEdge::Floating,
            length: 5000,
            floating_x: 5000,
            floating_y: 10_000,
            ..Default::default()
        };
        let b = float
            .place("one", &outputs, 32, 100)
            .unwrap()
            .unwrap()
            .bounds;
        assert_eq!((b.x(), b.bottom()), (-1200, 1320));
    }
}

#[test]
fn spanning_excludes_holes_staggered_edges_and_unlike_scales() {
    let outputs = [
        monitor("a", 0, 0, 640, 480, 1, 1),
        monitor("b", 640, 0, 640, 480, 1, 1),
        monitor("hole", 1500, 0, 640, 480, 1, 1),
        monitor("staggered", 1280, 120, 640, 480, 1, 1),
        monitor("dense", -640, 0, 640, 480, 2, 1),
    ];
    let layout = PanelLayout {
        span: true,
        ..Default::default()
    };
    let a = layout.place("a", &outputs, 32, 100).unwrap().unwrap();
    assert_eq!(a.bounds, PixelRect::new(0, 0, 1280, 32).unwrap());
    let mut reversed = outputs.to_vec();
    reversed.reverse();
    assert_eq!(a, layout.place("a", &reversed, 32, 100).unwrap().unwrap());
    let bound = PanelLayout {
        output: Some("b".into()),
        ..Default::default()
    };
    assert_eq!(
        bound.place("a", &outputs, 32, 100).unwrap().unwrap().output,
        "b"
    );
    assert!(bound.place("a", &outputs[..1], 32, 100).unwrap().is_none());
    assert_eq!(
        bound.place("a", &outputs, 32, 100).unwrap().unwrap().output,
        "b"
    );
}

#[test]
fn lengths_rows_and_oversized_content_clamp_without_overflow() {
    let outputs = [monitor("a", 0, 0, 1001, 800, 5, 4)];
    let mut layout = PanelLayout {
        length: 1250,
        maximum_length: 5000,
        auto_length: true,
        rows: 3,
        ..Default::default()
    };
    let b = layout.place("a", &outputs, 32, 0).unwrap().unwrap().bounds;
    assert_eq!((b.width(), b.height()), (126, 120));
    assert_eq!(
        layout
            .place("a", &outputs, 32, 240)
            .unwrap()
            .unwrap()
            .bounds
            .width(),
        300
    );
    assert_eq!(
        layout
            .place("a", &outputs, 32, 100_000)
            .unwrap()
            .unwrap()
            .bounds
            .width(),
        501
    );
    layout.auto_length = false;
    assert_eq!(
        layout
            .place("a", &outputs, 32, 100_000)
            .unwrap()
            .unwrap()
            .bounds
            .width(),
        126
    );
    let tiny = [monitor("a", 0, 0, 3, 2, 2, 1)];
    layout.rows = MAX_ROWS;
    assert_eq!(
        layout
            .place("a", &tiny, MAX_PANEL_HEIGHT, 100_000)
            .unwrap()
            .unwrap()
            .bounds,
        PixelRect::new(0, 0, 1, 2).unwrap()
    );
    let zero = [monitor("a", 0, 0, 0, 0, 1, 1)];
    assert!(layout.place("a", &zero, 32, 100).unwrap().is_none());
    assert!(
        layout
            .place("a", &outputs, MIN_PANEL_HEIGHT - 1, 100)
            .is_err()
    );
    assert!(
        layout
            .place("a", &outputs, MAX_PANEL_HEIGHT + 1, 100)
            .is_err()
    );
    let unreachable = [monitor("a", 32767, 0, 1000, 800, 1, 1)];
    let right = PanelLayout {
        edge: PanelEdge::Right,
        mode: PanelMode::Vertical,
        ..Default::default()
    };
    assert!(
        right.place("a", &unreachable, 32, 100).is_err(),
        "unrepresentable core X11 positions must be rejected"
    );
    assert_eq!(
        PanelLayout {
            icon_size: MAX_ICON_SIZE,
            ..Default::default()
        }
        .effective_icon_size(32),
        22
    );
}

#[test]
fn drag_snap_lock_and_offscreen_cancellation_preserve_other_preferences() {
    let outputs = [
        monitor("a", 0, 0, 640, 480, 1, 1),
        monitor("b", 640, 120, 640, 480, 3, 2),
    ];
    let layout = PanelLayout {
        rows: 3,
        length: 5000,
        ..Default::default()
    };
    let moved = layout.dropped(&outputs, 1279, 300).unwrap();
    assert_eq!(moved.output.as_deref(), Some("b"));
    assert_eq!(moved.edge, PanelEdge::Right);
    assert_eq!(moved.mode, PanelMode::Vertical);
    assert_eq!((moved.rows, moved.length), (3, 5000));
    assert_eq!(
        layout.dropped(&outputs, 900, 350).unwrap().edge,
        PanelEdge::Floating
    );
    let locked = PanelLayout {
        locked: true,
        ..layout.clone()
    };
    assert!(locked.dropped(&outputs, 640, 200).is_err());
    assert!(layout.dropped(&outputs, -50, 100).is_err());
    assert_eq!(
        layout,
        PanelLayout {
            rows: 3,
            length: 5000,
            ..Default::default()
        }
    );
}

#[test]
fn version_two_migration_keeps_ids_and_rejects_invalid_updates_before_publication() {
    let path =
        std::env::temp_dir().join(format!("hexface-panel-layout-{}.json", std::process::id()));
    let old = serde_json::json!({"version":2,"launchers":[],"panels":{"a":{"id":7,"height":48,"launchers":[]}},"selected_panel":"a","imports":{}});
    let bytes = serde_json::to_vec(&old).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let mut items = PanelItems::load(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    let panel = items.panel_mut("a").unwrap();
    assert_eq!(panel.layout, PanelLayout::default());
    panel.layout.output = Some("b".into());
    panel.layout.locked = true;
    panel.layout.length = 3333;
    panel.layout.rows = 3;
    items.bind_panels(&["b".into()]).unwrap();
    assert_eq!(items.for_panel("a").unwrap().id, 7);
    items.save(&path).unwrap();
    let saved = std::fs::read(&path).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&saved).unwrap()["version"],
        4
    );
    assert_eq!(PanelItems::load(&path).unwrap(), items);
    items.panel_mut("a").unwrap().layout.rows = 0;
    assert!(items.save(&path).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), saved);
    let mut bad = PanelLayout::default().value();
    bad["unknown"] = true.into();
    assert!(PanelLayout::parse(&bad).is_err());
    bad = PanelLayout::default().value();
    bad["length"] = 0.into();
    assert!(PanelLayout::parse(&bad).is_err());
    bad = PanelLayout::default().value();
    bad["maximum_length"] = 9999.into();
    assert!(PanelLayout::parse(&bad).is_err());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn occupied_home_keys_survive_rebinding_even_when_their_original_output_has_no_panel() {
    let mut panels = PanelItems::default();
    panels.bind_panels(&["A".into(), "B".into()]).unwrap();
    let panel = panels.panel_mut("A").unwrap();
    panel.layout.output = Some("B".into());
    panel.layout.edge = PanelEdge::Bottom;
    panel.height = Some(48);
    let expected = panels.clone();
    assert!(!panels.bind_panels(&["A".into(), "B".into()]).unwrap());
    assert_eq!(panels, expected);
}
