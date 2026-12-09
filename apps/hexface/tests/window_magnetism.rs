//! Module: hexface.tests.window_magnetism
//! Purpose: Verify magnetic thresholds, resistance, resize anchors and fresh obstacle behavior.
//! Created: 2026-12-07
//! Architecture: Independent physical-root fixtures exercise exact installed-SDK scaling and
//! Xfconf typing. Native interaction coverage lives in the separate private-Xorg test module.
use hexface::geometry::PixelRect;
use hexface::scaling::ScaleFactor;
use hexface::window_magnetism::*;
use hexface::xfconf::XfconfValue as V;
use std::collections::BTreeMap;

fn rect(x: i64, y: i64, w: u32, h: u32) -> PixelRect {
    PixelRect::new(x, y, w, h).unwrap()
}

fn windows() -> MagneticPreferences {
    MagneticPreferences {
        snap_to_border: false,
        snap_to_windows: true,
        ..Default::default()
    }
}

fn obstacle(frame: PixelRect) -> MagneticObstacle {
    MagneticObstacle {
        frame,
        reserved_border: false,
    }
}

#[test]
fn typed_xfwm_preferences_keep_upstream_defaults_and_reject_invalid_candidates() {
    let defaults = MagneticPreferences::from_values(&BTreeMap::new()).unwrap();
    assert_eq!(defaults.snap_width, 10);
    assert!(defaults.snap_to_border);
    assert!(!defaults.snap_to_windows && !defaults.snap_resist);
    for bad in [V::I32(-1), V::I32(101), V::String("10".into()), V::U32(10)] {
        assert!(
            MagneticPreferences::from_values(&BTreeMap::from([(
                "/general/snap_width".into(),
                bad
            )]))
            .is_err()
        );
    }
    for key in ["snap_to_border", "snap_to_windows", "snap_resist"] {
        assert!(
            MagneticPreferences::from_values(&BTreeMap::from([(
                format!("/general/{key}"),
                V::I32(1)
            )]))
            .is_err()
        );
    }
    let p = MagneticPreferences::from_values(&BTreeMap::from([
        ("/general/snap_width".into(), V::I32(0)),
        ("/general/snap_to_border".into(), V::Bool(false)),
        ("/general/snap_to_windows".into(), V::Bool(true)),
        ("/general/snap_resist".into(), V::Bool(true)),
    ]))
    .unwrap();
    assert_eq!(p.snap_width, 0);
    assert!(!p.snap_to_border && p.snap_to_windows && p.snap_resist);
}

#[test]
fn output_attraction_tracks_exact_density_negative_origins_and_disabled_options() {
    let output = rect(-1600, 100, 1600, 1000);
    for (n, d) in [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1)] {
        let scale = ScaleFactor::new(n, d).unwrap();
        let width = scale.snap_edge(10).unwrap();
        let before = rect(-1400, 300, 200, 150);
        let requested = rect(output.x() + width, 300, 200, 150);
        let p = MagneticPreferences::default();
        let result = p
            .apply(
                before,
                requested,
                output,
                &[],
                scale,
                MagneticInteraction::Move,
            )
            .unwrap();
        assert_eq!(result, rect(-1600, 300, 200, 150));
        let outside = rect(output.x() + width + 1, 300, 200, 150);
        assert_eq!(
            p.apply(
                before,
                outside,
                output,
                &[],
                scale,
                MagneticInteraction::Move
            )
            .unwrap(),
            outside
        );
        for off in [
            MagneticPreferences { snap_width: 0, ..p },
            MagneticPreferences {
                snap_to_border: false,
                ..p
            },
        ] {
            assert_eq!(
                off.apply(
                    before,
                    requested,
                    output,
                    &[],
                    scale,
                    MagneticInteraction::Move
                )
                .unwrap(),
                requested
            );
        }
        let bottom_right = rect(
            output.right() - 200 - width,
            output.bottom() - 150 - width,
            200,
            150,
        );
        assert_eq!(
            p.apply(
                before,
                bottom_right,
                output,
                &[],
                scale,
                MagneticInteraction::Move
            )
            .unwrap(),
            rect(output.right() - 200, output.bottom() - 150, 200, 150)
        );
    }
}

#[test]
fn window_attraction_requires_projected_overlap_and_is_order_independent() {
    let output = rect(0, 0, 1600, 1000);
    let old = rect(100, 200, 200, 100);
    let requested = rect(293, 200, 200, 100);
    let near = obstacle(rect(500, 190, 200, 200));
    let irrelevant = obstacle(rect(495, 500, 200, 100));
    let p = windows();
    let apply = |items: &[MagneticObstacle]| {
        p.apply(
            old,
            requested,
            output,
            items,
            ScaleFactor::default(),
            MagneticInteraction::Move,
        )
        .unwrap()
    };
    assert_eq!(apply(&[near, irrelevant]), rect(300, 200, 200, 100));
    assert_eq!(apply(&[irrelevant, near]), apply(&[near, irrelevant]));
    assert_eq!(apply(&[irrelevant]), requested);
    assert_eq!(
        MagneticPreferences::default()
            .apply(
                old,
                requested,
                output,
                &[near],
                ScaleFactor::default(),
                MagneticInteraction::Move
            )
            .unwrap(),
        requested
    );
    let tied_request = rect(305, 200, 200, 100);
    let tied = [
        obstacle(rect(500, 190, 200, 200)),
        obstacle(rect(510, 190, 200, 200)),
    ];
    let resolve = |neighbors: &[MagneticObstacle]| {
        p.apply(
            old,
            tied_request,
            output,
            neighbors,
            ScaleFactor::default(),
            MagneticInteraction::Move,
        )
        .unwrap()
    };
    assert_eq!(resolve(&tied), rect(300, 200, 200, 100));
    assert_eq!(resolve(&[tied[1], tied[0]]), resolve(&tied));
}

#[test]
fn resistance_waits_for_crossing_retains_near_pressure_and_releases_after_threshold() {
    let output = rect(0, 0, 1600, 1000);
    let near = obstacle(rect(500, 200, 200, 300));
    let p = MagneticPreferences {
        snap_resist: true,
        ..windows()
    };
    let apply = |previous, request| {
        p.apply(
            previous,
            request,
            output,
            &[near],
            ScaleFactor::default(),
            MagneticInteraction::Move,
        )
        .unwrap()
    };
    assert_eq!(
        apply(rect(280, 250, 200, 100), rect(295, 250, 200, 100)),
        rect(295, 250, 200, 100)
    );
    assert_eq!(
        apply(rect(295, 250, 200, 100), rect(303, 250, 200, 100)),
        rect(300, 250, 200, 100)
    );
    assert_eq!(
        apply(rect(300, 250, 200, 100), rect(309, 250, 200, 100)),
        rect(300, 250, 200, 100)
    );
    assert_eq!(
        apply(rect(300, 250, 200, 100), rect(311, 250, 200, 100)),
        rect(311, 250, 200, 100)
    );
    assert_eq!(
        apply(rect(300, 250, 200, 100), rect(296, 250, 200, 100)),
        rect(296, 250, 200, 100)
    );
    assert_eq!(
        apply(rect(705, 250, 200, 100), rect(696, 250, 200, 100)),
        rect(700, 250, 200, 100)
    );
    let border = MagneticPreferences {
        snap_to_border: true,
        snap_to_windows: false,
        ..p
    };
    assert_eq!(
        border
            .apply(
                rect(8, 250, 200, 100),
                rect(3, 250, 200, 100),
                output,
                &[],
                ScaleFactor::default(),
                MagneticInteraction::Move
            )
            .unwrap()
            .x(),
        3
    );
    assert_eq!(
        border
            .apply(
                rect(3, 250, 200, 100),
                rect(-4, 250, 200, 100),
                output,
                &[],
                ScaleFactor::default(),
                MagneticInteraction::Move
            )
            .unwrap()
            .x(),
        0
    );
}

#[test]
fn active_resize_edges_attract_without_moving_the_opposite_edge_at_each_density() {
    let output = rect(0, 0, 1600, 1000);
    let p = MagneticPreferences {
        snap_resist: true,
        ..windows()
    };
    for (n, d) in [(1, 1), (5, 4), (3, 2), (2, 1)] {
        let scale = ScaleFactor::new(n, d).unwrap();
        let gap = scale.snap_edge(8).unwrap();
        let cases = [
            (
                rect(500 + gap, 250, (200 - gap) as u32, 100),
                obstacle(rect(300, 200, 200, 200)),
                MagneticResizeEdges {
                    left: true,
                    ..Default::default()
                },
                rect(500, 250, 200, 100),
            ),
            (
                rect(300, 250, (200 - gap) as u32, 100),
                obstacle(rect(500, 200, 200, 200)),
                MagneticResizeEdges {
                    right: true,
                    ..Default::default()
                },
                rect(300, 250, 200, 100),
            ),
            (
                rect(250, 500 + gap, 100, (200 - gap) as u32),
                obstacle(rect(200, 300, 200, 200)),
                MagneticResizeEdges {
                    top: true,
                    ..Default::default()
                },
                rect(250, 500, 100, 200),
            ),
            (
                rect(250, 300, 100, (200 - gap) as u32),
                obstacle(rect(200, 500, 200, 200)),
                MagneticResizeEdges {
                    bottom: true,
                    ..Default::default()
                },
                rect(250, 300, 100, 200),
            ),
        ];
        for (requested, neighbor, edges, expected) in cases {
            assert_eq!(
                p.apply(
                    requested,
                    requested,
                    output,
                    &[neighbor],
                    scale,
                    MagneticInteraction::Resize(edges)
                )
                .unwrap(),
                expected
            );
        }
    }
}

#[test]
fn resize_corner_targets_screen_and_window_edges_with_fixed_anchors() {
    let output = rect(-1000, -500, 1000, 1000);
    let requested = rect(-700, -300, 695, 793);
    let p = MagneticPreferences::default();
    assert_eq!(
        p.apply(
            requested,
            requested,
            output,
            &[],
            ScaleFactor::default(),
            MagneticInteraction::Resize(MagneticResizeEdges {
                right: true,
                bottom: true,
                ..Default::default()
            })
        )
        .unwrap(),
        rect(-700, -300, 700, 800)
    );
    let same_edge_neighbor = obstacle(rect(-600, -100, 300, 100));
    let requested = rect(-605, -300, 200, 400);
    assert_eq!(
        windows()
            .apply(
                requested,
                requested,
                output,
                &[same_edge_neighbor],
                ScaleFactor::default(),
                MagneticInteraction::Resize(MagneticResizeEdges {
                    left: true,
                    ..Default::default()
                })
            )
            .unwrap(),
        rect(-600, -300, 195, 400)
    );
    // Downloaded resize overlap extends each projected interval by one physical pixel.
    for (neighbor_y, expected_width) in [(201, 200), (202, 195)] {
        let requested = rect(300, 99, 195, 100);
        let neighbor = obstacle(rect(500, neighbor_y, 200, 100));
        assert_eq!(
            windows()
                .apply(
                    requested,
                    requested,
                    rect(0, 0, 1600, 1000),
                    &[neighbor],
                    ScaleFactor::default(),
                    MagneticInteraction::Resize(MagneticResizeEdges {
                        right: true,
                        ..Default::default()
                    })
                )
                .unwrap()
                .width(),
            expected_width
        );
    }
}

#[test]
fn fresh_obstacles_remove_magnetism_and_fast_steps_escape_without_cached_latches() {
    let output = rect(0, 0, 1600, 1000);
    let previous = rect(100, 250, 200, 100);
    let near = obstacle(rect(500, 200, 200, 300));
    for resist in [false, true] {
        let p = MagneticPreferences {
            snap_resist: resist,
            ..windows()
        };
        for velocity in [1, 5, 9, 11, 40, 300] {
            let requested = rect(300 + velocity, 250, 200, 100);
            let placed = p
                .apply(
                    previous,
                    requested,
                    output,
                    &[near],
                    ScaleFactor::default(),
                    MagneticInteraction::Move,
                )
                .unwrap();
            assert_eq!(
                placed.x(),
                if velocity <= 10 { 300 } else { 300 + velocity }
            );
            assert_eq!(
                p.apply(
                    previous,
                    requested,
                    output,
                    &[],
                    ScaleFactor::default(),
                    MagneticInteraction::Move
                )
                .unwrap(),
                requested
            );
        }
    }
    let panel = MagneticObstacle {
        frame: rect(0, 0, 1600, 40),
        reserved_border: true,
    };
    let requested = rect(250, 46, 200, 100);
    assert_eq!(
        MagneticPreferences::default()
            .apply(
                previous,
                requested,
                output,
                &[panel],
                ScaleFactor::default(),
                MagneticInteraction::Move
            )
            .unwrap()
            .y(),
        40
    );
    assert_eq!(
        windows()
            .apply(
                previous,
                requested,
                output,
                &[panel],
                ScaleFactor::default(),
                MagneticInteraction::Move
            )
            .unwrap(),
        requested
    );
}

#[test]
fn invalid_geometry_options_and_unbounded_obstacles_are_refused() {
    let output = rect(0, 0, 1600, 1000);
    let p = windows();
    let frame = rect(100, 200, 200, 100);
    assert!(
        p.apply(
            frame,
            frame,
            output,
            &[],
            ScaleFactor::default(),
            MagneticInteraction::Resize(MagneticResizeEdges {
                left: true,
                right: true,
                ..Default::default()
            })
        )
        .is_err()
    );
    assert!(
        MagneticPreferences {
            snap_width: 101,
            ..p
        }
        .apply(
            frame,
            frame,
            output,
            &[],
            ScaleFactor::default(),
            MagneticInteraction::Move
        )
        .is_err()
    );
    assert!(
        p.apply(
            frame,
            frame,
            output,
            &vec![obstacle(frame); 1025],
            ScaleFactor::default(),
            MagneticInteraction::Move
        )
        .is_err()
    );
}
