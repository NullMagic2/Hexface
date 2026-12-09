//! Module: hexface.tests.wm_groups_geometry
//! Purpose: Verify relationship graphs, layered ordering, gravity and legal physical sizes.
//! Created: 2026-12-07
//! Architecture: Application policies consume independent bounded snapshots and installed SDK
//! size constraints. Cases check invariants across cycles, missing parents and exact gravity.
use hexface::PixelRect;
use hexface::desktop_snap::{DesktopSnapConstraints, DesktopSnapSize};
use hexface::desktop_wm::DesktopFrameExtents;
use hexface::window_geometry::*;
use hexface::window_groups::*;
use std::collections::{BTreeMap, BTreeSet};
const ROOT: u32 = 9999;
fn r(parent: Option<u32>, group: Option<u32>, modal: bool) -> WindowRelationship {
    WindowRelationship {
        transient_for: parent,
        group,
        modal,
    }
}
fn size(width: u32, height: u32) -> DesktopSnapSize {
    DesktopSnapSize { width, height }
}

#[test]
fn nested_relationships_missing_targets_and_cycles_resolve_without_phantom_clients() {
    let g = WindowGroups::resolve(
        ROOT,
        BTreeMap::from([
            (1, r(None, None, false)),
            (2, r(Some(1), None, false)),
            (3, r(Some(2), None, true)),
            (4, r(Some(77), None, false)),
        ]),
    )
    .unwrap();
    assert_eq!(g.ancestors(3), BTreeSet::from([1, 2]));
    assert!(g.parents(4).is_empty());
    assert!(g.modal_for(3, 1));
    assert_eq!(g.family(2), BTreeSet::from([1, 2, 3]));
    let cycles = WindowGroups::resolve(
        ROOT,
        BTreeMap::from([
            (1, r(Some(2), None, false)),
            (2, r(Some(1), None, false)),
            (3, r(Some(1), None, false)),
        ]),
    )
    .unwrap();
    assert!(cycles.parents(1).is_empty());
    assert!(cycles.parents(2).is_empty());
    assert_eq!(cycles.parents(3), [1]);
    assert_eq!(cycles.stack(&[2, 3, 1], &BTreeMap::new()), [2, 1, 3]);
}

#[test]
fn group_modal_without_transient_hint_and_root_transients_constrain_only_group_roots() {
    let g = WindowGroups::resolve(
        ROOT,
        BTreeMap::from([
            (1, r(None, Some(50), false)),
            (2, r(None, Some(50), false)),
            (3, r(None, Some(50), true)),
            (4, r(Some(ROOT), Some(50), true)),
            (5, r(None, Some(60), false)),
        ]),
    )
    .unwrap();
    assert_eq!(g.parents(3), [1, 2]);
    assert_eq!(g.parents(4), [1, 2]);
    assert!(g.modal_for(3, 2));
    assert!(!g.modal_for(3, 5));
    let s = g.stack(&[3, 2, 4, 1, 5], &BTreeMap::new());
    assert!(s.iter().position(|n| *n == 1) < s.iter().position(|n| *n == 3));
    assert_eq!(g.ancestors(3), BTreeSet::from([1, 2]));
}

#[test]
fn inherited_layers_keep_transients_above_fullscreen_and_docks_without_reordering_unrelated_peers()
{
    let g = WindowGroups::resolve(
        ROOT,
        BTreeMap::from([
            (1, r(None, None, false)),
            (2, r(Some(1), None, false)),
            (3, r(None, None, false)),
            (4, r(None, None, false)),
        ]),
    )
    .unwrap();
    let layers = BTreeMap::from([(1, 5), (2, 2), (3, 4), (4, 2)]);
    assert_eq!(g.stack(&[2, 4, 1, 3], &layers), [4, 3, 1, 2]);
    let layers = BTreeMap::from([(1, 2), (2, 2), (3, 4), (4, 2)]);
    assert_eq!(g.stack(&[4, 1, 2, 3], &layers), [4, 1, 2, 3]);
}

#[test]
fn relationship_inventory_is_bounded_and_large_acyclic_chains_remain_deterministic() {
    let g = WindowGroups::resolve(
        ROOT,
        (1..=1000)
            .map(|id| (id, r((id > 1).then_some(id - 1), None, false)))
            .collect(),
    )
    .unwrap();
    assert_eq!(g.ancestors(1000).len(), 999);
    assert_eq!(
        g.stack(&[], &BTreeMap::new()),
        (1..=1000).collect::<Vec<_>>()
    );
    assert!(
        WindowGroups::resolve(
            ROOT,
            (1..=1025).map(|id| (id, r(None, None, false))).collect()
        )
        .is_err()
    );
}

#[test]
fn explicit_gravity_covers_all_anchors_and_absent_legacy_gravity_preserves_content_origin() {
    let e = DesktopFrameExtents {
        left: 4,
        right: 6,
        top: 32,
        bottom: 8,
    };
    let offsets = [
        (4, 32),
        (-1, 32),
        (-6, 32),
        (4, 12),
        (-1, 12),
        (-6, 12),
        (4, -8),
        (-1, -8),
        (-6, -8),
        (0, 0),
    ];
    let old = PixelRect::new(100, 120, 200, 100).unwrap();
    for (index, offset) in offsets.into_iter().enumerate() {
        let g = WindowGravity::new(index as u32 + 1).unwrap();
        assert_eq!(g.offset(e), offset);
        let p = g
            .position(old, size(220, 140), Some(300), Some(250), e)
            .unwrap();
        assert_eq!((p.x(), p.y()), (300 + offset.0, 250 + offset.1));
    }
    assert_eq!(WindowGravity::default().offset(e), (0, 0));
    assert!(WindowGravity::new(0).is_err());
    assert!(WindowGravity::new(11).is_err());
    assert_eq!(
        WindowGravity::new(9)
            .unwrap()
            .position(old, size(220, 140), None, None, e)
            .unwrap()
            .x(),
        80
    );
}

#[test]
fn legal_sizes_honor_minimum_maximum_base_increments_and_aspect_after_base() {
    let c = DesktopSnapConstraints {
        minimum: size(90, 70),
        maximum: Some(size(400, 300)),
        base: size(10, 10),
        increment: size(10, 10),
        aspect: Some([1, 1, 2, 1]),
        aspect_base: size(10, 10),
    };
    for request in [size(1, 1), size(203, 111), size(399, 299), size(800, 900)] {
        let s = legal_size(c, request, size(1000, 1000)).unwrap();
        assert!(s.width >= 90 && s.height >= 70 && s.width <= 400 && s.height <= 300);
        assert_eq!((s.width - 10) % 10, 0);
        assert_eq!((s.height - 10) % 10, 0);
        assert!(s.width - 10 >= s.height - 10);
        assert!(s.width - 10 <= (s.height - 10) * 2);
    }
    let mut invalid = c;
    invalid.maximum = Some(size(5, 5));
    assert!(legal_size(invalid, size(100, 100), size(1000, 1000)).is_none());
    assert!(legal_size(c, size(200, 100), size(50, 50)).is_none());
}
