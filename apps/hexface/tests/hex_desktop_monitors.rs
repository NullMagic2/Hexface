//! Module: hexface.tests.hex_desktop_monitors
//! Purpose: Check source mirror grouping independent of native server coordinate restrictions.
//! Created: 2026-12-09
//! Architecture: Synthetic SDK observations cover negative origins, stable ties and reordering.
use hexface::gdk_desktop::{GdkMonitorGeometry, GdkMonitorSnapshot, GdkSubpixelLayout};
use hexface::hex_desktop::monitors::{Monitor, representatives};
fn monitor(key: &str, x: f64, y: f64, width: f64, primary: bool) -> Monitor {
    Monitor {
        key: key.into(),
        native: 1,
        index: 0,
        snapshot: GdkMonitorSnapshot {
            native_workarea: hexface::geometry::PixelRect::new(x as i64, y as i64, width as u32, 480)
                .unwrap(),
            native_bounds: hexface::geometry::PixelRect::new(x as i64, y as i64, width as u32, 480)
                .unwrap(),
            geometry: GdkMonitorGeometry {
                x,
                y,
                width,
                height: 480.0,
            },
            workarea: GdkMonitorGeometry {
                x,
                y,
                width,
                height: 480.0,
            },
            width_mm: 0,
            height_mm: 0,
            manufacturer: None,
            model: Some(key.into()),
            refresh_rate_millihz: 60000,
            scale: hexface::ScaleFactor::default(),
            subpixel: GdkSubpixelLayout::Unknown,
            primary,
            plug_name: key.into(),
        },
    }
}
#[test]
fn mirror_origin_primary_area_and_ties_do_not_depend_on_indices() {
    let a = monitor("A", -640.0, -100.0, 640.0, false);
    let b = monitor("B", -640.0, -100.0, 800.0, false);
    let c = monitor("C", 0.0, 0.0, 640.0, true);
    let result = representatives(&[a.clone(), b.clone(), c.clone()]).unwrap();
    assert_eq!(
        result.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(),
        ["B", "C"]
    );
    assert_eq!(
        result,
        representatives(&[c.clone(), b.clone(), a.clone()]).unwrap()
    );
    let mut primary = a.clone();
    primary.snapshot.primary = true;
    assert_eq!(representatives(&[b, primary]).unwrap()[0].key, "A");
    assert_eq!(representatives(&[]).unwrap().len(), 0);
    assert!(representatives(&[a.clone(), a]).is_err());
}
