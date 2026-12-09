//! Module: hexface.tests.display_fixture
//! Purpose: Supply named synthetic RandR capabilities for profile and modeset policy scenarios.
//! Created: 2026-12-07
//! Architecture: Pure test data is independent of installed server XIDs and native drivers.
use hexface::display_modes::*;
use std::collections::BTreeMap;
pub fn fixture() -> Snapshot {
    let modes = BTreeMap::from([
        (
            1,
            Mode {
                id: 1,
                name: "640x480".into(),
                width: 640,
                height: 480,
                refresh_millihz: 60000,
            },
        ),
        (
            2,
            Mode {
                id: 2,
                name: "800x600".into(),
                width: 800,
                height: 600,
                refresh_millihz: 60000,
            },
        ),
    ]);
    Snapshot {
        root: 1,
        config_time: 1,
        width: 1280,
        height: 480,
        width_mm: 320,
        height_mm: 120,
        minimum: [1, 1],
        maximum: [8192, 8192],
        primary: 10,
        modes,
        crtcs: vec![
            Crtc {
                id: 20,
                x: 0,
                y: 0,
                mode: 1,
                rotation: ROTATE_NORMAL,
                rotations: 63,
                outputs: vec![10],
                transform_identity: true,
                panning: false,
            },
            Crtc {
                id: 21,
                x: 640,
                y: 0,
                mode: 1,
                rotation: ROTATE_NORMAL,
                rotations: 63,
                outputs: vec![11],
                transform_identity: true,
                panning: false,
            },
        ],
        outputs: vec![
            Output {
                id: 10,
                name: "one".into(),
                connected: true,
                crtc: 20,
                crtcs: vec![20, 21],
                modes: vec![1, 2],
                edid: None,
                clones: vec![11],
            },
            Output {
                id: 11,
                name: "two".into(),
                connected: true,
                crtc: 21,
                crtcs: vec![20, 21],
                modes: vec![1, 2],
                edid: None,
                clones: vec![10],
            },
        ],
    }
}
