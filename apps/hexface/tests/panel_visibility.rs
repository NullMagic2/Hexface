//! Module: hexface.tests.panel_visibility
//! Purpose: Verify autohide deadlines/freeze ownership and atomic physical reservations.
//! Created: 2026-12-06
//! Architecture: Explicit monotonic times and physical rectangles exercise policy independently
//! of a live desktop; temporary files cover prior-schema migration and rejected publication.

use hexface::desktop_panel::PanelItems;
use hexface::desktop_panel::layout::PanelEdge;
use hexface::desktop_panel::reservation::*;
use hexface::desktop_panel::visibility::*;
use hexface::desktop_wm::{DesktopReservation, DesktopReservationEdge, desktop_workarea};
use hexface::geometry::PixelRect;
use std::time::Duration;

fn at(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn rect(x: i64, y: i64, w: u32, h: u32) -> PixelRect {
    PixelRect::new(x, y, w, h).unwrap()
}

#[test]
fn never_always_and_intelligent_obey_delays_and_cancel_obsolete_targets() {
    let outside = VisibilityInput::default();
    let inside = VisibilityInput {
        pointer_inside: true,
        ..outside
    };
    let mut state = PanelVisibility::default();
    assert!(state.step(at(1_000_000), outside));
    state
        .configure(VisibilitySettings {
            mode: AutohideMode::Always,
            ..Default::default()
        })
        .unwrap();
    assert!(state.step(at(0), outside));
    assert_eq!(state.phase(), "waiting-hide");
    assert!(state.step(at(349), outside));
    assert!(!state.step(at(350), outside));
    assert!(!state.step(at(400), inside));
    assert_eq!(state.phase(), "waiting-show");
    assert!(!state.step(at(600), outside));
    assert_eq!(state.phase(), "hidden");
    assert!(!state.step(at(700), inside));
    assert!(!state.step(at(924), inside));
    assert!(state.step(at(925), inside));
    assert!(state.step(at(1000), outside));
    assert!(state.step(at(1100), inside));
    assert!(state.step(at(10_000), inside));
    state
        .configure(VisibilitySettings {
            mode: AutohideMode::Intelligent,
            ..Default::default()
        })
        .unwrap();
    assert!(state.step(at(11_000), outside));
    let overlap = VisibilityInput {
        active_overlap: true,
        ..outside
    };
    assert!(state.step(at(12_000), overlap));
    assert!(!state.step(at(12_350), overlap));
    assert!(!state.step(at(13_000), outside));
    assert!(state.step(at(13_225), outside));
    state
        .configure(VisibilitySettings {
            mode: AutohideMode::Never,
            ..Default::default()
        })
        .unwrap();
    assert!(state.step(at(14_000), overlap));
}

#[test]
fn nested_freezes_thaw_exactly_once_and_old_generations_cannot_change_replacements() {
    let mut state = PanelVisibility::default();
    state
        .configure(VisibilitySettings {
            mode: AutohideMode::Always,
            ..Default::default()
        })
        .unwrap();
    let input = VisibilityInput::default();
    assert!(state.step(at(0), input));
    let first = state.freeze().unwrap();
    let nested = state.freeze().unwrap();
    assert!(state.step(at(1000), input));
    assert!(state.thaw(nested.clone()));
    assert!(!state.thaw(nested));
    assert!(state.step(at(2000), input));
    assert!(state.thaw(first));
    assert!(state.step(at(3000), input));
    assert!(!state.step(at(3350), input));
    let old = state.freeze().unwrap();
    let generation = state.generation();
    state.invalidate().unwrap();
    assert!(state.generation() > generation);
    let replacement = state.freeze().unwrap();
    assert!(!state.thaw(old));
    assert!(state.step(at(100_000), input));
    let mut first_owner = PanelVisibility::default();
    let mut second_owner = PanelVisibility::default();
    let first_lease = first_owner.freeze().unwrap();
    let second_lease = second_owner.freeze().unwrap();
    assert!(
        !second_owner.thaw(first_lease),
        "identical local IDs in another controller must not match"
    );
    assert!(second_owner.thaw(second_lease));
    let mut unrelated = PanelVisibility::default();
    unrelated
        .configure(VisibilitySettings {
            mode: AutohideMode::Always,
            ..Default::default()
        })
        .unwrap();
    let foreign = unrelated.freeze().unwrap();
    assert!(
        !state.thaw(foreign),
        "another controller's lease cannot release this panel"
    );
    assert!(state.thaw(replacement));
    assert!(state.step(at(100_001), input));
    assert!(!state.step(at(100_351), input));
    state
        .configure(VisibilitySettings {
            mode: AutohideMode::Never,
            ..Default::default()
        })
        .unwrap();
    assert!(state.step(at(200_000), input));
}

#[test]
fn zero_delay_and_interaction_observations_preserve_revealed_content() {
    let mut state = PanelVisibility::default();
    state
        .configure(VisibilitySettings {
            mode: AutohideMode::Always,
            show_delay_ms: 0,
            hide_delay_ms: 0,
            ..Default::default()
        })
        .unwrap();
    assert!(!state.step(at(0), VisibilityInput::default()));
    assert!(state.step(
        at(1),
        VisibilityInput {
            interacting: true,
            ..Default::default()
        }
    ));
    assert!(state.step(
        at(100),
        VisibilityInput {
            interacting: true,
            active_overlap: true,
            ..Default::default()
        }
    ));
    assert!(!state.step(at(101), VisibilityInput::default()));
    assert!(state.step(
        at(102),
        VisibilityInput {
            pointer_inside: true,
            ..Default::default()
        }
    ));
}

#[test]
fn reveal_strips_cover_only_their_own_physical_edge_at_every_required_density() {
    for (n, d) in [(1, 1), (5, 4), (3, 2), (7, 4), (2, 1)] {
        let size = hexface::ScaleFactor::new(n, d)
            .unwrap()
            .snap_edge(3)
            .unwrap() as u32;
        let bounds = rect(-640, 480, 640, 72);
        assert_eq!(
            reveal_bounds(bounds, PanelEdge::Top, size).unwrap(),
            rect(-640, 480, 640, size)
        );
        assert_eq!(
            reveal_bounds(bounds, PanelEdge::Bottom, size).unwrap(),
            rect(-640, 552 - i64::from(size), 640, size)
        );
        assert_eq!(
            reveal_bounds(bounds, PanelEdge::Left, size).unwrap(),
            rect(-640, 480, size, 72)
        );
        assert_eq!(
            reveal_bounds(bounds, PanelEdge::Right, size).unwrap(),
            rect(-i64::from(size), 480, size, 72)
        );
    }
}

#[test]
fn atomic_reservations_validate_versions_edges_geometry_and_explicit_retirement() {
    assert_eq!(
        PanelReservation::decode(&PanelReservation::encode(None)).unwrap(),
        None
    );
    for edge in [
        PanelEdge::Top,
        PanelEdge::Bottom,
        PanelEdge::Left,
        PanelEdge::Right,
    ] {
        let reservation = PanelReservation {
            edge,
            bounds: rect(-640, 480, 640, 36),
        };
        assert_eq!(
            PanelReservation::decode(&PanelReservation::encode(Some(reservation))).unwrap(),
            Some(reservation)
        );
    }
    for bad in [
        vec![],
        vec![1, 1],
        vec![2, 1, 0, 0, 32, 32],
        vec![1, 99, 0, 0, 32, 32],
        vec![1, 0, 0, 0, 1, 0],
        vec![1, 1, 0, 0, 0, 32],
        vec![1, 1, 0, 0, 65536, 32],
        vec![1, 1, 32768, 0, 32, 32],
    ] {
        assert!(PanelReservation::decode(&bad).is_err(), "{bad:?}");
    }
}

#[test]
fn all_edge_workareas_combine_panels_without_reserving_adjacent_or_stacked_outputs() {
    let left = rect(0, 0, 640, 480);
    let right = rect(640, 120, 640, 480);
    let lower = rect(0, 480, 640, 480);
    let reservations = [
        DesktopReservation {
            edge: DesktopReservationEdge::Bottom,
            bounds: rect(0, 440, 640, 40),
        },
        DesktopReservation {
            edge: DesktopReservationEdge::Left,
            bounds: rect(640, 120, 30, 480),
        },
        DesktopReservation {
            edge: DesktopReservationEdge::Top,
            bounds: rect(0, 480, 640, 50),
        },
    ];
    assert_eq!(desktop_workarea(left, &reservations), rect(0, 0, 640, 440));
    assert_eq!(
        desktop_workarea(right, &reservations),
        rect(670, 120, 610, 480)
    );
    assert_eq!(
        desktop_workarea(lower, &reservations),
        rect(0, 530, 640, 430)
    );
    let same_edge = [
        DesktopReservation {
            edge: DesktopReservationEdge::Top,
            bounds: rect(0, 0, 640, 36),
        },
        DesktopReservation {
            edge: DesktopReservationEdge::Top,
            bounds: rect(0, 0, 640, 50),
        },
        DesktopReservation {
            edge: DesktopReservationEdge::Right,
            bounds: rect(610, 0, 30, 480),
        },
    ];
    assert_eq!(desktop_workarea(left, &same_edge), rect(0, 50, 610, 430));
    assert_eq!(desktop_workarea(right, &same_edge), right);
    for mode in [AutohideMode::Always, AutohideMode::Intelligent] {
        assert!(
            !VisibilitySettings {
                mode,
                ..Default::default()
            }
            .reserves()
        );
    }
    assert!(VisibilitySettings::default().reserves());
    assert!(
        !VisibilitySettings {
            reserve_space: false,
            ..Default::default()
        }
        .reserves()
    );
}

#[test]
fn version_three_migration_defaults_to_visible_and_invalid_visibility_cannot_replace_preferences() {
    let path = std::env::temp_dir().join(format!(
        "hexface-panel-visibility-{}.json",
        std::process::id()
    ));
    let mut initial = PanelItems::default();
    initial.bind_panels(&["one".into()]).unwrap();
    initial.save(&path).unwrap();
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    legacy["version"] = 3.into();
    legacy["panels"]["one"]
        .as_object_mut()
        .unwrap()
        .remove("visibility");
    let bytes = serde_json::to_vec(&legacy).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let mut restored = PanelItems::load(&path).unwrap();
    assert_eq!(
        restored.for_panel("one").unwrap().visibility,
        VisibilitySettings::default()
    );
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    restored.save(&path).unwrap();
    let saved = std::fs::read(&path).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&saved).unwrap()["version"],
        4
    );
    restored.panel_mut("one").unwrap().visibility.hide_delay_ms = MAX_DELAY_MS + 1;
    assert!(restored.save(&path).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), saved);
    let mut bad = VisibilitySettings::default().value();
    bad["unknown"] = true.into();
    assert!(VisibilitySettings::parse(&bad).is_err());
    bad = VisibilitySettings::default().value();
    bad["mode"] = "future".into();
    assert!(VisibilitySettings::parse(&bad).is_err());
    std::fs::remove_file(path).unwrap();
}
