//! Module: hex_toolkit.tests.verify_desktop_snap
//! Purpose: Check snap wire validation and interactive placement authority.
//! Created: 2026-11-28
//! Architecture: Public controller contracts are exercised without an X server; actual WM
//! placement, pointer and decoration integration is covered in verify_desktop_wm.

use hex_toolkit::desktop_snap::*;
use hex_toolkit::{PixelRect, ScaleFactor};

fn frame() -> PixelRect {
    PixelRect::new(-320, 45, 320, 435).unwrap()
}

#[test]
fn snap_protocol_round_trips_signed_root_frames_and_rejects_unusable_requests() {
    for request in [
        DesktopSnapRequest::Clear,
        DesktopSnapRequest::Restore,
        DesktopSnapRequest::Place(frame()),
        DesktopSnapRequest::ToggleMaximize,
        DesktopSnapRequest::Layout {
            layout: DesktopSnapLayout::BottomRight,
            root_x: -200,
            root_y: 45,
        },
    ] {
        assert_eq!(
            DesktopSnapRequest::from_words(request.words().unwrap()),
            Ok(request)
        );
    }
    for words in [
        [3, 0, 0, 0, 0],
        [4, 1, 0, 0, 0],
        [0, 1, 0, 0, 0],
        [2, 0, 0, 0, 1],
        [1, 0, 0, 0, 100],
        [1, 0, 0, 100, 0],
        [1, 32768, 0, 100, 100],
        [1, 0, 0, 65536, 100],
        [3, 1, 32768, 0, 0],
        [3, 1, 0, 0, 1],
        [3, 10, 0, 0, 0],
    ] {
        assert!(DesktopSnapRequest::from_words(words).is_err(), "{words:?}");
    }
}

#[test]
fn move_candidates_commit_only_on_release_and_resize_or_other_clients_cannot_take_over() {
    let mut controller = DesktopSnapController::default();
    controller.begin(1, DesktopSnapInteractionKind::Move);
    assert!(controller.offer(2, target()).is_err());
    assert_eq!(controller.offer(1, target()), Ok(None));
    assert_eq!(controller.state(1), DesktopSnapState::Pending(frame()));
    assert_eq!(controller.finish(false), None);
    assert_eq!(controller.state(1), DesktopSnapState::Free);
    controller.begin(1, DesktopSnapInteractionKind::Resize);
    assert!(controller.offer(1, target()).is_err());
    assert_eq!(controller.finish(true), None);
    controller.begin(1, DesktopSnapInteractionKind::Move);
    controller.offer(1, target()).unwrap();
    assert_eq!(controller.finish(true), Some((1, target())));
    controller.applied(1, target());
    assert_eq!(controller.state(1), DesktopSnapState::Placed(frame()));
    controller.clear(1);
    assert_eq!(controller.state(1), DesktopSnapState::Free);
    assert_eq!(controller.offer(2, target()), Ok(Some(target())));
}

fn target() -> DesktopSnapTarget {
    DesktopSnapTarget {
        frame: frame(),
        layout: None,
    }
}

fn size(width: u32, height: u32) -> DesktopSnapSize {
    DesktopSnapSize { width, height }
}

#[test]
fn picker_cells_follow_density_fit_workareas_and_keep_gaps_unselectable() {
    let area = PixelRect::new(-640, 72, 640, 408).unwrap();
    for (n, d, width) in [(1, 1, 248), (5, 4, 310), (3, 2, 372), (2, 1, 496)] {
        let scale = ScaleFactor::new(n, d).unwrap();
        for anchor in [
            PixelRect::new(-50, 100, 32, 32).unwrap(),
            PixelRect::new(-600, 440, 32, 32).unwrap(),
        ] {
            let shape = DesktopSnapPickerGeometry::new(anchor, area, scale).unwrap();
            assert_eq!(shape.bounds.width(), width);
            assert_eq!(area.intersection(shape.bounds), Some(shape.bounds));
            assert!(shape.bounds.intersection(anchor).is_none());
            for (index, cell) in shape.cells.iter().enumerate() {
                assert_eq!(cell.intersection(shape.bounds), Some(*cell));
                assert!(!cell.is_empty());
                assert_eq!(
                    shape.hit(DesktopSnapPoint {
                        x: cell.x() + i64::from(cell.width() / 2),
                        y: cell.y() + i64::from(cell.height() / 2)
                    }),
                    Some(index)
                );
                for other in &shape.cells[index + 1..] {
                    assert!(cell.intersection(*other).is_none());
                }
            }
            assert_eq!(
                shape.hit(DesktopSnapPoint {
                    x: shape.bounds.x(),
                    y: shape.bounds.y()
                }),
                None
            );
        }
    }
    assert!(
        DesktopSnapPickerGeometry::new(
            PixelRect::new(0, 0, 10, 10).unwrap(),
            PixelRect::new(0, 0, 20, 20).unwrap(),
            ScaleFactor::default()
        )
        .is_err()
    );
    assert!(
        DesktopSnapPickerGeometry::new(
            PixelRect::new(1000, 0, 10, 10).unwrap(),
            area,
            ScaleFactor::default()
        )
        .is_err()
    );
}

#[test]
fn preview_outline_has_exact_bounds_native_density_and_an_uncovered_center() {
    let frame = PixelRect::new(-120, 72, 320, 408).unwrap();
    for (n, d, border) in [(1, 1, 3), (5, 4, 4), (3, 2, 5), (2, 1, 6)] {
        let shape = DesktopSnapPreviewGeometry {
            frame,
            scale: ScaleFactor::new(n, d).unwrap(),
        };
        let strips = shape.strips().unwrap();
        assert_eq!(strips.len(), 4);
        assert_eq!(strips[0], PixelRect::new(-120, 72, 320, border).unwrap());
        assert_eq!(
            strips[1],
            PixelRect::new(-120, 480 - i64::from(border), 320, border).unwrap()
        );
        let mut area = 0;
        for (index, strip) in strips.iter().enumerate() {
            assert_eq!(frame.intersection(*strip), Some(*strip));
            assert!(!DesktopSnapPoint { x: 40, y: 276 }.is_inside(*strip));
            area += u64::from(strip.width()) * u64::from(strip.height());
            for other in &strips[index + 1..] {
                assert!(strip.intersection(*other).is_none());
            }
        }
        assert_eq!(
            area,
            u64::from(320 * 408 - (320 - 2 * border) * (408 - 2 * border))
        );
    }
    let narrow = PixelRect::new(0, 0, 1, 100).unwrap();
    assert_eq!(
        DesktopSnapPreviewGeometry {
            frame: narrow,
            scale: ScaleFactor::new(2, 1).unwrap()
        }
        .strips()
        .unwrap(),
        vec![narrow]
    );
    assert!(
        DesktopSnapPreviewGeometry {
            frame: PixelRect::new(0, 0, 0, 100).unwrap(),
            scale: ScaleFactor::default()
        }
        .strips()
        .is_err()
    );
}

#[test]
fn pointer_targets_use_output_density_corner_priority_and_half_open_seams() {
    use DesktopSnapLayout::*;
    let bounds = PixelRect::new(-640, 100, 640, 480).unwrap();
    let point = |x, y| DesktopSnapPoint { x, y };
    for (n, d, edge, corner) in [
        (1, 1, 8, 32),
        (5, 4, 10, 40),
        (3, 2, 12, 48),
        (2, 1, 16, 64),
    ] {
        let scale = ScaleFactor::new(n, d).unwrap();
        let hit = |x, y| DesktopSnapLayout::at_pointer(bounds, scale, point(x, y));
        for (x, y, layout) in [
            (-640, 340, LeftHalf),
            (-1, 340, RightHalf),
            (-320, 100, Maximize),
            (-320, 579, BottomHalf),
            (-640, 100, TopLeft),
            (-1, 100, TopRight),
            (-640, 579, BottomLeft),
            (-1, 579, BottomRight),
        ] {
            assert_eq!(hit(x, y), Some(layout), "{n}/{d} at {x},{y}");
        }
        assert_eq!(hit(-640 + edge - 1, 340), Some(LeftHalf));
        assert_eq!(hit(-640 + edge, 340), None);
        assert_eq!(hit(-640 + corner - 1, 100), Some(TopLeft));
        assert_eq!(hit(-640 + corner, 100), Some(Maximize));
        assert_eq!(
            hit(-640 + edge, 100 + edge),
            None,
            "corner square alone must not arm"
        );
        assert_eq!(hit(0, 340), None);
        assert_eq!(hit(-641, 340), None);
        assert_eq!(hit(-320, 580), None);
    }
    let left = PixelRect::new(0, 0, 640, 480).unwrap();
    let right = PixelRect::new(640, 0, 640, 480).unwrap();
    assert_eq!(
        DesktopSnapLayout::at_pointer(left, ScaleFactor::default(), point(639, 240)),
        Some(RightHalf)
    );
    assert_eq!(
        DesktopSnapLayout::at_pointer(right, ScaleFactor::new(2, 1).unwrap(), point(639, 240)),
        None
    );
    assert_eq!(
        DesktopSnapLayout::at_pointer(right, ScaleFactor::new(2, 1).unwrap(), point(640, 240)),
        Some(LeftHalf)
    );
    assert_eq!(
        DesktopSnapLayout::at_pointer(
            PixelRect::new(0, 0, 1, 1).unwrap(),
            ScaleFactor::new(2, 1).unwrap(),
            point(0, 0)
        ),
        Some(TopLeft)
    );
}

#[test]
fn pointer_tracking_withdraws_old_candidates_and_cannot_take_over_other_interactions() {
    let mut controller = DesktopSnapController::default();
    assert!(controller.track_pointer(1, Some(target())).is_err());
    controller.begin(1, DesktopSnapInteractionKind::Move);
    controller.track_pointer(1, Some(target())).unwrap();
    assert_eq!(controller.state(1), DesktopSnapState::Pending(frame()));
    assert!(controller.track_pointer(2, None).is_err());
    assert_eq!(controller.state(1), DesktopSnapState::Pending(frame()));
    controller.track_pointer(1, None).unwrap();
    assert_eq!(controller.state(1), DesktopSnapState::Free);
    assert_eq!(controller.finish(true), None);
    controller.begin(1, DesktopSnapInteractionKind::Resize);
    assert!(controller.track_pointer(1, Some(target())).is_err());
    assert_eq!(controller.finish(true), None);
}

#[test]
fn layouts_partition_odd_signed_workareas_without_gaps_and_keep_constrained_edge_anchors() {
    use DesktopSnapLayout::*;
    let workarea = PixelRect::new(-641, 45, 641, 435).unwrap();
    let cases = [
        (LeftHalf, (-641, 45, 320, 435)),
        (RightHalf, (-321, 45, 321, 435)),
        (TopHalf, (-641, 45, 641, 217)),
        (BottomHalf, (-641, 262, 641, 218)),
        (TopLeft, (-641, 45, 320, 217)),
        (TopRight, (-321, 45, 321, 217)),
        (BottomLeft, (-641, 262, 320, 218)),
        (BottomRight, (-321, 262, 321, 218)),
        (Maximize, (-641, 45, 641, 435)),
    ];
    for (layout, (x, y, w, h)) in cases {
        let region = layout.region(workarea).unwrap();
        assert_eq!(region, PixelRect::new(x, y, w, h).unwrap());
        assert_eq!(layout.align(region, size(w, h)).unwrap(), region);
        assert!(layout.align(region, size(w + 1, h)).is_err());
    }
    assert_eq!(
        BottomRight
            .align(BottomRight.region(workarea).unwrap(), size(100, 80))
            .unwrap(),
        PixelRect::new(-100, 400, 100, 80).unwrap()
    );
    assert!(
        LeftHalf
            .region(PixelRect::new(0, 0, 1, 1).unwrap())
            .is_err()
    );
}

#[test]
fn constrained_sizes_preserve_minimum_maximum_increment_and_explicit_base_aspect_contracts() {
    let limits = DesktopSnapConstraints {
        minimum: size(80, 60),
        maximum: Some(size(305, 203)),
        base: size(80, 60),
        increment: size(10, 5),
        ..Default::default()
    };
    assert_eq!(limits.fit(size(630, 390)), Ok(size(300, 200)));
    assert!(limits.fit(size(79, 390)).is_err());
    let aspect = DesktopSnapConstraints {
        minimum: size(1, 1),
        maximum: None,
        base: size(10, 20),
        increment: size(7, 5),
        aspect: Some([4, 3, 4, 3]),
        aspect_base: size(10, 20),
    };
    // The largest legal 4:3 content grid is 140x105; add the explicit 10x20 base.
    assert_eq!(aspect.fit(size(200, 140)), Ok(size(150, 125)));
    let fallback = DesktopSnapConstraints {
        minimum: size(80, 60),
        base: size(80, 60),
        increment: size(10, 5),
        aspect: Some([1, 1, 1, 1]),
        ..Default::default()
    };
    assert_eq!(fallback.fit(size(200, 130)), Ok(size(130, 130)));
    assert_eq!(
        DesktopSnapConstraints {
            aspect_base: size(80, 60),
            ..fallback
        }
        .fit(size(200, 130)),
        Ok(size(150, 130))
    );
    assert!(
        DesktopSnapConstraints {
            minimum: size(400, 100),
            maximum: Some(size(300, 200)),
            ..Default::default()
        }
        .fit(size(640, 480))
        .is_err()
    );
    assert!(
        DesktopSnapConstraints {
            aspect: Some([2, 1, 1, 1]),
            ..Default::default()
        }
        .fit(size(300, 200))
        .is_err()
    );
    assert!(
        DesktopSnapConstraints {
            increment: size(0, 1),
            ..Default::default()
        }
        .fit(size(300, 200))
        .is_err()
    );
}

#[test]
fn aspect_and_increment_solver_matches_exhaustive_small_window_oracle() {
    for base in [size(0, 0), size(2, 3)] {
        for increment in [size(1, 1), size(3, 2), size(4, 5)] {
            for aspect in [None, Some([1, 1, 1, 1]), Some([4, 3, 16, 9])] {
                for capacity in [size(9, 8), size(17, 13), size(25, 19)] {
                    let hints = DesktopSnapConstraints {
                        minimum: size(3, 4),
                        maximum: Some(size(22, 18)),
                        base,
                        increment,
                        aspect,
                        aspect_base: base,
                    };
                    let expected = (1..=capacity.width)
                        .flat_map(|w| (1..=capacity.height).map(move |h| size(w, h)))
                        .filter(|s| {
                            s.width >= 3
                                && s.height >= 4
                                && s.width <= 22
                                && s.height <= 18
                                && s.width >= base.width
                                && s.height >= base.height
                                && (s.width - base.width) % increment.width == 0
                                && (s.height - base.height) % increment.height == 0
                        })
                        .filter(|s| {
                            aspect.is_none_or(|[a, b, c, d]| {
                                let w = u64::from(s.width - base.width);
                                let h = u64::from(s.height - base.height);
                                w > 0
                                    && h > 0
                                    && w * u64::from(b) >= h * u64::from(a)
                                    && w * u64::from(d) <= h * u64::from(c)
                            })
                        })
                        .map(|s| u64::from(s.width) * u64::from(s.height))
                        .max();
                    assert_eq!(
                        hints
                            .fit(capacity)
                            .ok()
                            .map(|s| u64::from(s.width) * u64::from(s.height)),
                        expected,
                        "{hints:?} {capacity:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn restore_snapshots_keep_fractional_logical_detail_and_validate_extreme_offsets() {
    let source = ScaleFactor::new(5, 4).unwrap();
    let target = ScaleFactor::new(2, 1).unwrap();
    let snapshot = DesktopSnapRestoreGeometry {
        client: PixelRect::new(80, 120, 242, 163).unwrap(),
        scale: source,
        output: PixelRect::new(0, 0, 640, 480).unwrap(),
    };
    assert_eq!(
        snapshot
            .on_output(PixelRect::new(640, 0, 640, 480).unwrap(), target)
            .unwrap(),
        PixelRect::new(768, 192, 387, 261).unwrap()
    );
    assert_eq!(
        snapshot.on_output(snapshot.output, source).unwrap(),
        snapshot.client
    );
    assert_eq!(
        ScaleFactor::new(1, 1)
            .unwrap()
            .rescale_edge(-1, ScaleFactor::new(1, 2).unwrap())
            .unwrap(),
        0
    );
    assert_eq!(
        ScaleFactor::new(1, 1)
            .unwrap()
            .rescale_edge(1, ScaleFactor::new(1, 2).unwrap())
            .unwrap(),
        1
    );
    assert!(source.rescale_edge(i64::MAX, target).is_err());
    let extreme = DesktopSnapRestoreGeometry {
        output: PixelRect::new(i64::MIN, 0, 1, 1).unwrap(),
        ..snapshot
    };
    assert!(extreme.on_output(snapshot.output, target).is_err());
    let anchor = DesktopSnapDragAnchor {
        frame: PixelRect::new(0, 45, 320, 435).unwrap(),
        press: DesktopSnapPoint { x: 160, y: 65 },
        scale: source,
        title_height: 40,
    };
    assert_eq!(
        anchor
            .place(
                DesktopSnapPoint { x: 1050, y: 180 },
                size(400, 328),
                target,
                64
            )
            .unwrap(),
        PixelRect::new(850, 148, 400, 328).unwrap()
    );
    let extreme = DesktopSnapDragAnchor {
        press: DesktopSnapPoint { x: i64::MIN, y: 65 },
        frame: PixelRect::new(i64::MAX - 1, 0, 1, 1).unwrap(),
        ..anchor
    };
    assert!(
        extreme
            .place(DesktopSnapPoint { x: 0, y: 0 }, size(1, 1), target, 1)
            .is_err()
    );
}

#[test]
fn published_snap_states_round_trip_and_reject_malformed_properties() {
    for state in [
        DesktopSnapState::Free,
        DesktopSnapState::Pending(frame()),
        DesktopSnapState::Placed(frame()),
    ] {
        assert_eq!(DesktopSnapState::from_words(state.words()), Ok(state));
    }
    for words in [
        [0, 0, 0, 0, 0, 0],
        [1, 3, 0, 0, 1, 1],
        [1, 0, 0, 0, 1, 1],
        [1, 2, 0, 0, 0, 1],
        [1, 1, 32768, 0, 1, 1],
    ] {
        assert!(DesktopSnapState::from_words(words).is_err());
    }
}
