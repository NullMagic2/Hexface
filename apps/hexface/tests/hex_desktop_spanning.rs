//! Module: hexface.tests.hex_desktop_spanning
//! Purpose: Qualify controller identity and physical crop geometry independent of server limits.
//! Created: 2026-12-09
//! Architecture: Synthetic SDK monitor snapshots include stagger, mirrors, negative origins,
//! extreme union bounds and enumeration reorder; no host display is accessed.
use hexface::gdk_desktop::{GdkMonitorGeometry, GdkMonitorSnapshot, GdkSubpixelLayout};
use hexface::hex_desktop::{
    backdrop::{ImageStyle, Placement},
    monitors::Monitor,
    spanning::{Canvas, Controller},
};
fn output(
    name: &str,
    index: usize,
    x: i64,
    y: i64,
    w: u32,
    h: u32,
    scale: hexface::ScaleFactor,
) -> Monitor {
    let logical = |v: f64| v * scale.denominator() as f64 / scale.numerator() as f64;
    let geometry = GdkMonitorGeometry {
        x: logical(x as f64),
        y: logical(y as f64),
        width: logical(w as f64),
        height: logical(h as f64),
    };
    Monitor {
        key: name.into(),
        native: index as u32 + 1,
        index,
        snapshot: GdkMonitorSnapshot {
            native_workarea: hexface::geometry::PixelRect::new(x, y, w, h).unwrap(),
            native_bounds: hexface::geometry::PixelRect::new(x, y, w, h).unwrap(),
            geometry,
            workarea: geometry,
            width_mm: 0,
            height_mm: 0,
            manufacturer: None,
            model: None,
            refresh_rate_millihz: 60000,
            scale,
            subpixel: GdkSubpixelLayout::Unknown,
            primary: index == 0,
            plug_name: name.into(),
        },
    }
}
#[test]
fn staggered_negative_mixed_scale_outputs_share_one_physical_canvas_and_stable_owner() {
    let a = output(
        "A",
        0,
        -800,
        -120,
        800,
        600,
        hexface::ScaleFactor::new(5, 4).unwrap(),
    );
    let b = output(
        "B",
        1,
        100,
        80,
        1024,
        768,
        hexface::ScaleFactor::new(7, 4).unwrap(),
    );
    let canvas = Canvas::from_outputs(&[a.clone(), b.clone()])
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            canvas.bounds.x(),
            canvas.bounds.y(),
            canvas.bounds.width(),
            canvas.bounds.height()
        ),
        (-800, -120, 1924, 968)
    );
    assert_eq!(canvas.crop(a.snapshot.native_bounds).unwrap(), [0, 0]);
    assert_eq!(canvas.crop(b.snapshot.native_bounds).unwrap(), [900, 200]);
    let mut owner = Controller::default();
    owner.update(&[b.clone(), a.clone()]).unwrap();
    assert_eq!(owner.key(), Some("A"));
    let (mut ar, mut br) = (a.clone(), b.clone());
    ar.index = 1;
    br.index = 0;
    owner.update(&[br, ar]).unwrap();
    assert_eq!(owner.key(), Some("A"));
    owner.update(&[b.clone()]).unwrap();
    assert_eq!(owner.key(), Some("B"));
    owner.update(&[]).unwrap();
    assert_eq!(owner.key(), None);
    assert_eq!(
        Placement::solve(ImageStyle::Spanning, [4, 2], [1924, 968]).unwrap(),
        Placement::solve(ImageStyle::Zoomed, [4, 2], [1924, 968]).unwrap()
    );
}
#[test]
fn mirror_extents_gaps_and_union_budgets_are_checked_without_reapplying_scale() {
    let a = output("A", 0, 0, 0, 640, 480, hexface::ScaleFactor::default());
    let b = output(
        "B",
        1,
        0,
        0,
        1280,
        960,
        hexface::ScaleFactor::new(2, 1).unwrap(),
    );
    let c = Canvas::from_outputs(&[a.clone(), b.clone()])
        .unwrap()
        .unwrap();
    assert_eq!((c.bounds.width(), c.bounds.height()), (1280, 960));
    assert_eq!(
        hexface::hex_desktop::monitors::representatives(&[a.clone(), b])
            .unwrap()
            .len(),
        1
    );
    assert!(
        c.crop(hexface::geometry::PixelRect::new(-1, 0, 10, 10).unwrap())
            .is_err()
    );
    assert!(Canvas::from_outputs(&[a.clone(), a]).is_err());
    assert!(Canvas::from_outputs(&[]).unwrap().is_none());
    let a = output("A", 0, -10000, 0, 640, 480, hexface::ScaleFactor::default());
    let b = output("B", 1, 10000, 0, 640, 480, hexface::ScaleFactor::default());
    assert!(Canvas::from_outputs(&[a, b]).is_err());
}
