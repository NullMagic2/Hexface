//! Synthetic ICC matrix/TRC profiles and CPU scenes.
use hex_toolkit::color::{ProfiledColor, RgbProfile};
use hex_toolkit::geometry::PixelDimensions;
use hex_toolkit::icc::IccProfile;
use hex_toolkit::surface::RgbaPixel;
use hex_toolkit::vector_path::{
    FlattenOptions, FlattenedPath, PathCommand, PathFillRule, PathPoint, PathSnapshot,
};
use hex_toolkit::vector_render::{VectorCoverage, VectorFill, VectorScene};
use std::sync::Arc;

pub const HALF_LIGHT: u8 = 188;
pub fn dims(width: u32, height: u32) -> PixelDimensions {
    PixelDimensions::new(width, height).unwrap()
}

pub fn point(x: f64, y: f64) -> PathPoint {
    PathPoint::new(x, y).unwrap()
}

pub fn srgb(pixel: RgbaPixel) -> ProfiledColor {
    ProfiledColor::from_pixel(pixel, RgbProfile::Srgb)
}

/// Commands of one explicitly closed polygon through the given vertices.
pub fn polygon_commands(points: &[(f64, f64)]) -> Vec<PathCommand> {
    let mut commands = vec![PathCommand::Move(point(points[0].0, points[0].1))];
    commands.extend(
        points[1..]
            .iter()
            .map(|(x, y)| PathCommand::Line(point(*x, *y))),
    );
    commands.push(PathCommand::Close);
    commands
}

pub fn flatten(commands: Vec<PathCommand>) -> FlattenedPath {
    PathSnapshot::from_commands(commands)
        .unwrap()
        .flatten(FlattenOptions::default())
        .unwrap()
}

pub fn polygon(points: &[(f64, f64)]) -> Arc<FlattenedPath> {
    Arc::new(flatten(polygon_commands(points)))
}

/// Axis-aligned rectangle path with positive (counterclockwise in y-down) vertex order.
pub fn rectangle(x: f64, y: f64, width: f64, height: f64) -> Arc<FlattenedPath> {
    polygon(&[
        (x, y),
        (x + width, y),
        (x + width, y + height),
        (x, y + height),
    ])
}

pub fn solid(path: Arc<FlattenedPath>, pixel: RgbaPixel) -> VectorFill {
    VectorFill {
        path,
        color: srgb(pixel),
        rule: PathFillRule::NonZero,
    }
}

pub fn scene(
    width: u32,
    height: u32,
    background: RgbaPixel,
    coverage: VectorCoverage,
    fills: &[VectorFill],
) -> VectorScene {
    VectorScene::prepare(
        dims(width, height),
        background,
        RgbProfile::Srgb,
        coverage,
        fills,
    )
    .unwrap()
}

/// Tone reproduction curve records written into the synthetic ICC profile.
#[derive(Clone)]
pub enum IccCurveSpec {
    Linear,
    /// u8Fixed8 gamma, so 0x0233 is 2.19921875.
    Gamma(u16),
    Sampled(Vec<u16>),
    /// Parametric function index and s15Fixed16 parameters.
    Parametric(u16, Vec<f64>),
}

/// D50-adapted sRGB primaries (columns rXYZ, gXYZ, bXYZ) as stored by common profiles.
pub const SRGB_D50_PRIMARIES: [[f64; 3]; 3] = [
    [0.4361, 0.2225, 0.0139],
    [0.3851, 0.7169, 0.0971],
    [0.1431, 0.0606, 0.7141],
];
pub const D50_WHITE: [f64; 3] = [0.9642, 1.0, 0.8249];
const ICC_HEADER_BYTES: usize = 128;
const ICC_TAG_RECORD_BYTES: usize = 12;
const ICC_WORD: usize = 4;

pub fn fixed(value: f64) -> [u8; 4] {
    ((value * 65_536.0).round() as i32).to_be_bytes()
}

fn xyz_tag(values: [f64; 3]) -> Vec<u8> {
    let mut tag = b"XYZ \0\0\0\0".to_vec();
    for value in values {
        tag.extend(fixed(value));
    }
    tag
}

fn curve_tag(curve: &IccCurveSpec) -> Vec<u8> {
    match curve {
        IccCurveSpec::Linear => {
            let mut tag = b"curv\0\0\0\0".to_vec();
            tag.extend(0u32.to_be_bytes());
            tag
        }
        IccCurveSpec::Gamma(gamma) => {
            let mut tag = b"curv\0\0\0\0".to_vec();
            tag.extend(1u32.to_be_bytes());
            tag.extend(gamma.to_be_bytes());
            tag
        }
        IccCurveSpec::Sampled(samples) => {
            let mut tag = b"curv\0\0\0\0".to_vec();
            tag.extend((samples.len() as u32).to_be_bytes());
            for sample in samples {
                tag.extend(sample.to_be_bytes());
            }
            tag
        }
        IccCurveSpec::Parametric(kind, parameters) => {
            let mut tag = b"para\0\0\0\0".to_vec();
            tag.extend(kind.to_be_bytes());
            tag.extend([0, 0]);
            for parameter in parameters {
                tag.extend(fixed(*parameter));
            }
            tag
        }
    }
}

/// Build a v2 mntr RGB/XYZ profile with the given primaries and one curve per channel.
/// Tags start on four-byte boundaries; declared sizes exclude padding.
pub fn icc_bytes(primaries: [[f64; 3]; 3], curves: [IccCurveSpec; 3]) -> Vec<u8> {
    let mut tags: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"rXYZ", xyz_tag(primaries[0])),
        (*b"gXYZ", xyz_tag(primaries[1])),
        (*b"bXYZ", xyz_tag(primaries[2])),
        (*b"wtpt", xyz_tag(D50_WHITE)),
    ];
    for (signature, curve) in [*b"rTRC", *b"gTRC", *b"bTRC"].into_iter().zip(&curves) {
        tags.push((signature, curve_tag(curve)));
    }
    let mut offset = ICC_HEADER_BYTES + ICC_WORD + tags.len() * ICC_TAG_RECORD_BYTES;
    let mut table = (tags.len() as u32).to_be_bytes().to_vec();
    let mut data = Vec::new();
    for (signature, payload) in &tags {
        table.extend(signature);
        table.extend((offset as u32).to_be_bytes());
        table.extend((payload.len() as u32).to_be_bytes());
        data.extend(payload);
        let padding = payload.len().next_multiple_of(ICC_WORD) - payload.len();
        data.extend(std::iter::repeat_n(0u8, padding));
        offset += payload.len() + padding;
    }
    let mut header = vec![0u8; ICC_HEADER_BYTES];
    let total = ICC_HEADER_BYTES + table.len() + data.len();
    header[..4].copy_from_slice(&(total as u32).to_be_bytes());
    header[8] = 2;
    header[12..16].copy_from_slice(b"mntr");
    header[16..20].copy_from_slice(b"RGB ");
    header[20..24].copy_from_slice(b"XYZ ");
    header[36..40].copy_from_slice(b"acsp");
    for (index, value) in D50_WHITE.into_iter().enumerate() {
        header[68 + index * 4..72 + index * 4].copy_from_slice(&fixed(value));
    }
    let mut profile = header;
    profile.extend(table);
    profile.extend(data);
    profile
}

/// sRGB primaries with the IEC 61966-2-1 parametric function 3 curve on every channel.
pub fn srgb_parametric_curve() -> IccCurveSpec {
    IccCurveSpec::Parametric(
        3,
        vec![2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045],
    )
}

pub fn srgb_icc() -> Arc<IccProfile> {
    let curve = srgb_parametric_curve();
    Arc::new(
        IccProfile::parse(&icc_bytes(
            SRGB_D50_PRIMARIES,
            [curve.clone(), curve.clone(), curve],
        ))
        .unwrap(),
    )
}

/// sRGB primaries with a linear (identity) transfer curve: output bytes are linear light.
pub fn linear_icc() -> Arc<IccProfile> {
    Arc::new(
        IccProfile::parse(&icc_bytes(
            SRGB_D50_PRIMARIES,
            [
                IccCurveSpec::Linear,
                IccCurveSpec::Linear,
                IccCurveSpec::Linear,
            ],
        ))
        .unwrap(),
    )
}
