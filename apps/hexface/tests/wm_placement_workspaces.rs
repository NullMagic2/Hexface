//! Module: hexface.tests.wm_placement_workspaces
//! Purpose: Check placement, fullscreen spans and indexed workspace/layout policy.
//! Created: 2026-12-07
//! Architecture: Independent expected geometry and mappings exercise pure application policy;
//! native suites separately observe actual X11 placement, state and persisted workspace edits.
use hexface::PixelRect;
use hexface::desktop_snap::{DesktopSnapPoint, DesktopSnapSize};
use hexface::window_geometry::fullscreen_span;
use hexface::window_placement::{PlacementMode as Mode, keep_visible, place};
use hexface::wm_preferences::WmPreferences;
use hexface::workspaces::{MAX_WORKSPACES, WorkspaceEdit, WorkspaceLayout, WorkspaceSettings};
use hexface::xfconf::XfconfValue as V;
use std::collections::BTreeMap;
fn r(x: i64, y: i64, w: u32, h: u32) -> PixelRect {
    PixelRect::new(x, y, w, h).unwrap()
}
fn size(w: u32, h: u32) -> DesktopSnapSize {
    DesktopSnapSize {
        width: w,
        height: h,
    }
}

#[test]
fn placement_ratio_center_mouse_and_smart_choose_physical_workarea_positions() {
    let area = r(-640, 160, 640, 480);
    let pointer = DesktopSnapPoint { x: -500, y: 300 };
    assert_eq!(
        place(area, size(200, 100), pointer, Mode::Center, 100, &[]),
        r(-420, 350, 200, 100)
    );
    assert_eq!(
        place(area, size(200, 100), pointer, Mode::Mouse, 100, &[]),
        r(-600, 250, 200, 100)
    );
    let first = place(area, size(200, 100), pointer, Mode::Center, 100, &[]);
    assert_eq!(
        place(area, size(200, 100), pointer, Mode::Center, 100, &[first]),
        r(-372, 398, 200, 100)
    );
    let obstacle = r(-640, 160, 300, 200);
    let result = place(area, size(200, 100), pointer, Mode::Smart, 100, &[obstacle]);
    assert_eq!(result, r(-340, 160, 200, 100));
    assert!(result.intersection(obstacle).is_none());
    assert_eq!(
        place(area, size(200, 100), pointer, Mode::Center, 0, &[obstacle]),
        result
    );
    assert_eq!(
        place(
            area,
            size(200, 100),
            pointer,
            Mode::Smart,
            0,
            &[obstacle, obstacle]
        ),
        result
    );
}

#[test]
fn smart_overlap_ties_order_independence_and_large_candidate_inventories_are_bounded() {
    let area = r(0, 40, 600, 400);
    let p = DesktopSnapPoint { x: 0, y: 0 };
    let obstacles = [r(0, 40, 300, 400), r(300, 40, 300, 400)];
    assert_eq!(
        place(area, size(250, 200), p, Mode::Smart, 0, &obstacles),
        r(0, 40, 250, 200)
    );
    let mut many = (0..1024)
        .map(|n| r(n % 600, 40 + n % 400, 20, 20))
        .collect::<Vec<_>>();
    let a = place(area, size(200, 150), p, Mode::Smart, 0, &many);
    many.reverse();
    assert_eq!(a, place(area, size(200, 150), p, Mode::Smart, 0, &many));
    assert_eq!(keep_visible(a, area), a);
}

#[test]
fn keep_visible_preserves_oversized_client_dimensions_and_negative_density_coordinates() {
    let area = r(-960, 125, 960, 600);
    assert_eq!(
        keep_visible(r(-4000, -4000, 1300, 900), area),
        r(-960, 125, 1300, 900)
    );
    assert_eq!(
        keep_visible(r(9000, 9000, 250, 180), area),
        r(-250, 545, 250, 180)
    );
    assert_eq!(
        place(
            area,
            size(1300, 900),
            DesktopSnapPoint { x: -1, y: 1 },
            Mode::Center,
            100,
            &[]
        ),
        r(-960, 125, 1300, 900)
    );
}

#[test]
fn placement_preferences_are_typed_and_default_to_centered_windows() {
    let mut v = BTreeMap::new();
    assert_eq!(
        WmPreferences::from_values(&v).unwrap().placement,
        Some((Mode::Center, 100))
    );
    v.insert("/general/placement_mode".into(), V::String("mouse".into()));
    assert_eq!(
        WmPreferences::from_values(&v).unwrap().placement,
        Some((Mode::Mouse, 100))
    );
    // Xfce's default ratio must not send large windows to the top left.
    v.insert("/general/placement_ratio".into(), V::I32(20));
    assert_eq!(
        WmPreferences::from_values(&v).unwrap().placement,
        Some((Mode::Mouse, 100))
    );
    v.insert("/general/placement_mode".into(), V::String("random".into()));
    assert!(WmPreferences::from_values(&v).is_err());
}

#[test]
fn fullscreen_indices_use_unsorted_native_monitor_order_and_refuse_invalid_native_spans() {
    let monitors = [r(640, 160, 640, 480), r(0, 0, 640, 480)];
    assert_eq!(
        fullscreen_span(&monitors, [1, 0, 1, 0]),
        Some(r(0, 0, 1280, 640))
    );
    assert_eq!(fullscreen_span(&monitors, [0; 4]), Some(monitors[0]));
    assert_eq!(fullscreen_span(&monitors, [2, 0, 0, 0]), None);
    assert_eq!(fullscreen_span(&[r(-40000, 0, 80000, 400)], [0; 4]), None);
}

#[test]
fn indexed_edits_shift_names_clients_selection_and_sticky_sentinel_with_checked_limits() {
    let settings = WorkspaceSettings::new(
        4,
        vec![
            "A".into(),
            "B".into(),
            "C".into(),
            "D".into(),
            "Tail".into(),
        ],
    )
    .unwrap();
    let insert = WorkspaceEdit {
        previous_count: 4,
        index: 1,
        insert: true,
    };
    assert_eq!(
        insert.settings(&settings, "Inserted").unwrap().names,
        ["A", "Inserted", "B", "C", "D", "Tail"]
    );
    assert_eq!(
        (0..4)
            .map(|n| insert.relocate(n).unwrap())
            .collect::<Vec<_>>(),
        [0, 2, 3, 4]
    );
    assert_eq!(insert.relocate(u32::MAX).unwrap(), u32::MAX);
    let delete = WorkspaceEdit {
        previous_count: 4,
        index: 1,
        insert: false,
    };
    assert_eq!(
        delete.settings(&settings, "").unwrap().names,
        ["A", "C", "D", "Tail"]
    );
    assert_eq!(
        (0..4)
            .map(|n| delete.relocate(n).unwrap())
            .collect::<Vec<_>>(),
        [0, 1, 1, 2]
    );
    for edit in [
        WorkspaceEdit {
            previous_count: 1,
            index: 0,
            insert: false,
        },
        WorkspaceEdit {
            previous_count: MAX_WORKSPACES,
            index: 0,
            insert: true,
        },
        WorkspaceEdit {
            previous_count: 4,
            index: 4,
            insert: false,
        },
        WorkspaceEdit {
            previous_count: 4,
            index: 5,
            insert: true,
        },
    ] {
        assert!(edit.count().is_err());
    }
    assert!(insert.settings(&settings, "").is_err());
    assert!(delete.relocate(4).is_err());
}

#[test]
fn layout_navigation_respects_orientation_all_corners_holes_and_independent_wrap_preferences() {
    for orientation in 0..=1 {
        for corner in 0..=3 {
            let l = WorkspaceLayout::new(5, &[orientation, 3, 2, corner]).unwrap();
            for current in 0..5 {
                for direction in 0..6 {
                    assert!(l.target(current, direction, true, true).unwrap() < 5);
                    assert!(l.target(current, direction, false, false).unwrap() < 5);
                }
            }
        }
    }
    let l = WorkspaceLayout::new(5, &[0, 3, 2, 0]).unwrap();
    assert_eq!(l.target(2, 1, true, true).unwrap(), 0);
    assert_eq!(l.target(2, 1, false, true).unwrap(), 2);
    assert_eq!(l.target(4, 1, true, true).unwrap(), 3);
    assert_eq!(l.target(4, 5, false, true).unwrap(), 0);
    assert_eq!(l.target(4, 5, true, false).unwrap(), 4);
    assert_eq!(l.target(0, 4, true, true).unwrap(), 4);
    assert!(WorkspaceLayout::new(5, &[0, 2, 2, 0]).is_err());
    assert!(WorkspaceLayout::new(5, &[0, 0, 0, 0]).is_err());
}
