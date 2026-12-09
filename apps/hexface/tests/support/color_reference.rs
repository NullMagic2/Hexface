//! Module: hexface.tests.color_reference
//! Purpose: Read independent CMM golden data and build exact-center raster acceptance scenes.
//! Created: 2026-12-08
//! Architecture: Only test consumers parse the fixed JSON corpus; no production color math is
//! used to calculate expected RGB values. Image scenes exercise the installed final-pass APIs.
use hexface::color::RgbProfile;
use hexface::color_policy::*;
use hexface::surface::{CpuSurface, RgbaPixel};
use hexface::vector_path::*;
use hexface::vector_render::*;
use hexface::{PixelDimensions, PixelRect, ScaleFactor, VectorTransform};
use serde_json::Value;
use std::sync::Arc;

pub fn corpus() -> Value {
    serde_json::from_str(include_str!("../fixtures/color-reference.json")).unwrap()
}

pub fn bytes(record: &Value) -> Vec<u8> {
    record["profile_hex"]
        .as_str()
        .unwrap()
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

pub fn rgb(value: &Value, alpha: u8) -> RgbaPixel {
    let values = value.as_array().unwrap();
    RgbaPixel::new(
        values[0].as_u64().unwrap() as u8,
        values[1].as_u64().unwrap() as u8,
        values[2].as_u64().unwrap() as u8,
        alpha,
    )
}

pub fn expect(actual: RgbaPixel, expected: RgbaPixel, context: impl std::fmt::Debug) {
    for (a, b) in [actual.red, actual.green, actual.blue].into_iter().zip([
        expected.red,
        expected.green,
        expected.blue,
    ]) {
        assert!(
            a.abs_diff(b) <= COLOR_SAMPLE_TOLERANCE_RGB8,
            "{context:?}: {actual:?} != {expected:?}"
        );
    }
    assert_eq!(actual.alpha, expected.alpha, "{context:?}: alpha is exact");
}

pub fn binding(record: &Value) -> OutputBinding {
    OutputBinding {
        token: PolicyToken {
            owner: 10,
            snapshot: 11,
            revision: 1,
        },
        output: 1,
        bounds: PixelRect::new(0, 0, 640, 480).unwrap(),
        scale: ScaleFactor::default(),
        profile: Some(Arc::new(
            hexface::icc::IccProfile::parse(&bytes(record)).unwrap(),
        )),
    }
}

pub fn image_scene(pixels: CpuSurface, source: RgbProfile) -> VectorScene {
    let dimensions = pixels.dimensions();
    let width = f64::from(dimensions.width());
    let height = f64::from(dimensions.height());
    let point = |x, y| PathPoint::new(x, y).unwrap();
    let path = PathSnapshot::from_commands(vec![
        PathCommand::Move(point(0.0, 0.0)),
        PathCommand::Line(point(width, 0.0)),
        PathCommand::Line(point(width, height)),
        PathCommand::Line(point(0.0, height)),
        PathCommand::Close,
    ])
    .unwrap()
    .flatten(FlattenOptions::default())
    .unwrap();
    let paint = VectorImagePaint::new(
        Arc::new(hexface::image::ImagePixels::new(pixels, source)),
        dimensions.bounds(),
        VectorTransform::IDENTITY,
        VectorImageExtend::Transparent,
        VectorImageFilter::Nearest,
        VectorImageInterpolation::EncodedSource,
    )
    .unwrap();
    VectorScene::prepare_paints(
        dimensions,
        RgbaPixel::TRANSPARENT,
        source,
        VectorCoverage::Center,
        &[VectorPaintFill {
            path: Arc::new(path),
            rule: PathFillRule::NonZero,
            paint: VectorPaint::Image(paint),
        }],
    )
    .unwrap()
}

pub fn strip(rows: &[Value], alpha: u8) -> CpuSurface {
    let mut result = CpuSurface::new(
        PixelDimensions::new(rows.len() as u32, 1).unwrap(),
        RgbaPixel::BLACK,
    )
    .unwrap();
    for (index, row) in rows.iter().enumerate() {
        result
            .set_pixel(index as u32, 0, rgb(&row["input"], alpha))
            .unwrap();
    }
    result
}
