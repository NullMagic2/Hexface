//! Module: hexface.tests.density_resources
//! Purpose: Check application resource fencing and density-targeted asset policy independently.
//! Created: 2026-12-08
//! Architecture: Native tests separately qualify the installed SDK backing lifecycle and actual
//! panel asset pixels; these cases cover checked identities, variants, transforms and resampling.
use hexface::density_resources::*;
use hexface::surface::{CpuSurface, RgbaPixel};
use hexface::{PixelDimensions, PixelRect, ScaleFactor};
use std::sync::atomic::{AtomicUsize, Ordering};
static NEXT: AtomicUsize = AtomicUsize::new(0);
fn target(window: u32, parent: u32, scale: ScaleFactor, width: u32) -> RasterTarget {
    RasterTarget::new(
        window,
        parent,
        PixelRect::new(-20, 10, width, 40).unwrap(),
        scale,
    )
    .unwrap()
}

#[test]
fn queued_work_requires_current_window_parent_bounds_scale_and_nonretired_generation() {
    let epoch = ResourceEpoch::default();
    assert!(epoch.ticket().is_none());
    let one = ScaleFactor::default();
    let initial = target(7, 1, one, 40);
    assert!(epoch.bind(initial).unwrap());
    let old = epoch.ticket().unwrap();
    let other = ResourceEpoch::default();
    other.bind(initial).unwrap();
    assert!(
        !other.accepts(&old),
        "another owner cannot accept a reused native identity"
    );
    assert!(epoch.accepts(&old));
    assert!(!epoch.bind(initial).unwrap());
    assert!(epoch.accepts(&old));
    for changed in [
        target(7, 1, ScaleFactor::new(5, 4).unwrap(), 40),
        target(7, 1, one, 80),
        target(7, 2, one, 40),
        target(8, 1, one, 40),
    ] {
        let stale = epoch.ticket().unwrap();
        epoch.bind(changed).unwrap();
        assert!(!epoch.accepts(&stale));
    }
    epoch.retire();
    assert!(epoch.ticket().is_none());
    epoch.bind(initial).unwrap();
    assert!(
        !epoch.accepts(&old),
        "an identical rebound is a new lifetime"
    );
}

#[test]
fn invalid_resource_id_and_geometry_refuse_before_a_native_binding_is_created() {
    assert!(
        RasterTarget::new(
            0,
            1,
            PixelRect::new(0, 0, 20, 20).unwrap(),
            ScaleFactor::default()
        )
        .is_err()
    );
    assert!(
        RasterTarget::new(
            1,
            1,
            PixelRect::new(0, 0, 0, 20).unwrap(),
            ScaleFactor::default()
        )
        .is_err()
    );
    assert!(
        RasterTarget::new(
            1,
            1,
            PixelRect::new(0, 0, 65536, 20).unwrap(),
            ScaleFactor::default()
        )
        .is_err()
    );
}

#[test]
fn physical_detail_rounds_outward_at_fractional_density_without_changing_logical_request() {
    assert_eq!(
        physical_edge(16, ScaleFactor::new(5, 4).unwrap()).unwrap(),
        20
    );
    assert_eq!(
        physical_edge(25, ScaleFactor::new(5, 4).unwrap()).unwrap(),
        32
    );
    assert_eq!(
        physical_edge(1, ScaleFactor::new(5, 4).unwrap()).unwrap(),
        2
    );
    assert_eq!(
        physical_edge(24, ScaleFactor::new(2, 1).unwrap()).unwrap(),
        48
    );
    assert!(physical_edge(0, ScaleFactor::default()).is_err());
    assert!(physical_edge(4097, ScaleFactor::default()).is_err());
}

#[test]
fn variants_prefer_sufficient_detail_in_both_axes_then_smallest_adequate_source() {
    let variants = [[16, 16], [32, 32], [64, 64]];
    assert_eq!(raster_variant(&variants, 16), Some(0));
    assert_eq!(raster_variant(&variants, 20), Some(1));
    assert_eq!(raster_variant(&variants, 48), Some(2));
    assert_eq!(raster_variant(&variants, 96), Some(2));
    assert_eq!(
        raster_variant(&[[0, 0], [128, 8], [24, 24], [40, 40]], 30),
        Some(3)
    );
    assert_eq!(raster_variant(&[[128, 8], [24, 24]], 30), Some(1));
    assert!(raster_variant(&[], 20).is_none());
}

#[test]
fn overlay_composition_is_density_fitted_alpha_blended_and_aspect_preserving() {
    let base = CpuSurface::new(
        PixelDimensions::new(16, 8).unwrap(),
        RgbaPixel::new(200, 0, 0, 255),
    )
    .unwrap();
    let overlay = CpuSurface::new(
        PixelDimensions::new(64, 64).unwrap(),
        RgbaPixel::new(0, 200, 0, 128),
    )
    .unwrap();
    let image = compose_raster(&base, Some(&overlay), 32).unwrap();
    assert_eq!(image.dimensions(), PixelDimensions::new(32, 32).unwrap());
    assert_eq!(image.pixel(2, 2).unwrap().alpha, 0);
    assert_eq!(image.pixel(2, 12).unwrap().red, 200);
    let p = image.pixel(30, 20).unwrap();
    assert!(p.red > 140 && p.red < 151 && p.green > 140 && p.green < 151);
    assert!(compose_raster(&base, None, 0).is_err());
}

#[test]
fn svg_file_rasterization_tracks_current_density_and_retains_logical_dimensions() {
    let path = std::env::temp_dir().join(format!(
        "hexface-density-{}-{}.svg",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path,br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8"><rect width="16" height="8" fill="#00aaff"/></svg>"##).unwrap();
    let (one, logical) = file_asset(&path, 24, ScaleFactor::default()).unwrap();
    let (two, other) = file_asset(&path, 24, ScaleFactor::new(2, 1).unwrap()).unwrap();
    assert_eq!(logical, PixelDimensions::new(24, 12).unwrap());
    assert_eq!(logical, other);
    assert_eq!(one.dimensions(), PixelDimensions::new(24, 12).unwrap());
    assert_eq!(two.dimensions(), PixelDimensions::new(48, 24).unwrap());
    assert_eq!(
        two.surface().pixel(20, 10).unwrap(),
        RgbaPixel::new(0, 170, 255, 255)
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn drop_lines_keep_logical_thickness_with_fractional_density_and_clip_inside_target_edges() {
    let panel = PixelRect::new(-100, 20, 400, 40).unwrap();
    let marker = PixelRect::new(298, 20, 2, 40).unwrap();
    let scaled = drag_marker(marker, panel, true, ScaleFactor::new(2, 1).unwrap()).unwrap();
    assert_eq!(scaled.width(), 4);
    assert_eq!(scaled.right(), panel.right());
    let frac = drag_marker(marker, panel, true, ScaleFactor::new(5, 4).unwrap()).unwrap();
    assert_eq!(frac.width(), 3);
    let panel = PixelRect::new(10, -50, 40, 200).unwrap();
    let marker = PixelRect::new(10, 148, 40, 2).unwrap();
    let scaled = drag_marker(marker, panel, false, ScaleFactor::new(2, 1).unwrap()).unwrap();
    assert_eq!(scaled.height(), 4);
    assert_eq!(scaled.bottom(), panel.bottom());
}
