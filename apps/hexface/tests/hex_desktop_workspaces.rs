//! Module: hexface.tests.hex_desktop_workspaces
//! Purpose: Verify source workspace selection and bounded qualified backdrop keys.
//! Created: 2026-12-09
//! Architecture: Group fixtures cover noncontiguous numbers and absent active/group states
//! that an EWMH screen cannot otherwise express independently for each output.
use hexface::hex_desktop::workspaces::{Group, backdrop_key};
#[test]
fn single_active_lowest_and_removed_recreated_workspace_selection_preserves_intent() {
    let mut group = Group {
        workspaces: vec![8, 2, 5],
        active: Some(5),
        fallback: false,
    };
    assert_eq!(group.selected(true, 8), Some(8));
    assert_eq!(group.selected(false, 8), Some(5));
    group.workspaces.retain(|n| *n != 8);
    assert_eq!(group.selected(true, 8), Some(5));
    group.active = Some(99);
    assert_eq!(group.selected(true, 8), Some(2));
    group.workspaces.push(8);
    assert_eq!(group.selected(true, 8), Some(8));
    group.workspaces.clear();
    assert_eq!(group.selected(true, 8), None);
}
#[test]
fn backdrop_namespaces_do_not_alias_outputs_screens_or_workspace_numbers() {
    assert_eq!(
        backdrop_key(1, "DP-2", 3).unwrap(),
        "/backdrop/screen1/monitorDP-2/workspace3"
    );
    assert_ne!(
        backdrop_key(0, "DP-1", 0).unwrap(),
        backdrop_key(0, "DP-2", 0).unwrap()
    );
    assert!(backdrop_key(0, "DP-1/workspace0", 1).is_err());
    assert!(backdrop_key(0, "DP-1", 32768).is_err());
    assert!(
        Group {
            workspaces: vec![1, 1],
            active: None,
            fallback: false
        }
        .validate()
        .is_err()
    );
}
