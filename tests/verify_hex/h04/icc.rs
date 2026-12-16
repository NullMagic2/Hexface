//! Verify Hexface's installed ICC parser, color conversions and CPU output.
use crate::hex_h04_support::{
    HALF_LIGHT, IccCurveSpec, SRGB_D50_PRIMARIES, icc_bytes, linear_icc, rectangle, scene, solid,
    srgb, srgb_icc, srgb_parametric_curve,
};
use hex_toolkit::color::{ProfiledColor, RgbProfile};
use hex_toolkit::icc::{IccError, IccProfile, MAX_ICC_CURVE_SAMPLES};
use hex_toolkit::surface::RgbaPixel;
use hex_toolkit::vector_cpu::render_vector_cpu_with_icc;
use hex_toolkit::vector_render::{VectorCompositing, VectorCoverage, VectorScene};
use std::sync::Arc;
const VERSION_BYTE: usize = 8;
const CLASS_BYTES: std::ops::Range<usize> = 12..16;
const PCS_BYTES: std::ops::Range<usize> = 20..24;
const SIGNATURE_BYTES: std::ops::Range<usize> = 36..40;
const FIRST_TAG_SIGNATURE: std::ops::Range<usize> = 132..136;

fn curves(curve: IccCurveSpec) -> [IccCurveSpec; 3] {
    [curve.clone(), curve.clone(), curve]
}

fn parse(bytes: &[u8]) -> Result<IccProfile, IccError> {
    IccProfile::parse(bytes)
}

fn complementary_halves() -> VectorScene {
    scene(
        2,
        1,
        RgbaPixel::BLACK,
        VectorCoverage::FourSamples,
        &[
            solid(rectangle(0.0, 0.0, 0.5, 1.0), RgbaPixel::WHITE),
            solid(rectangle(0.5, 0.0, 0.5, 1.0), RgbaPixel::WHITE),
        ],
    )
}

#[test]
fn icc_profiles_parse_matrix_trc_subset_and_reject_malformed_or_unsupported_data() {
    let valid = icc_bytes(SRGB_D50_PRIMARIES, curves(srgb_parametric_curve()));
    let parsed = parse(&valid).unwrap();
    assert_eq!(parsed.version_major(), 2);
    let mut v4 = valid.clone();
    v4[VERSION_BYTE] = 4;
    assert_eq!(parse(&v4).unwrap().version_major(), 4);
    let mutate = |change: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes = valid.clone();
        change(&mut bytes);
        parse(&bytes)
    };
    assert!(matches!(
        mutate(&|bytes| bytes[VERSION_BYTE] = 3),
        Err(IccError::UnsupportedProfile)
    ));
    assert!(matches!(
        mutate(&|bytes| bytes[CLASS_BYTES].copy_from_slice(b"scnr")),
        Err(IccError::UnsupportedProfile)
    ));
    assert!(matches!(
        mutate(&|bytes| bytes[PCS_BYTES].copy_from_slice(b"Lab ")),
        Err(IccError::UnsupportedProfile)
    ));
    assert!(matches!(
        mutate(&|bytes| bytes[SIGNATURE_BYTES].copy_from_slice(b"xxxx")),
        Err(IccError::Malformed)
    ));
    assert!(matches!(
        mutate(&|bytes| bytes.push(0)),
        Err(IccError::InvalidSize)
    ));
    assert!(matches!(parse(&valid[..100]), Err(IccError::InvalidSize)));
    assert!(matches!(
        mutate(&|bytes| bytes[FIRST_TAG_SIGNATURE].copy_from_slice(b"A2B0")),
        Err(IccError::UnsupportedTransform)
    ));
    assert!(
        matches!(
            mutate(&|bytes| bytes[FIRST_TAG_SIGNATURE].copy_from_slice(b"gXYZ")),
            Err(IccError::Malformed)
        ),
        "duplicate signature"
    );
    assert!(
        matches!(mutate(&|bytes| bytes[FIRST_TAG_SIGNATURE].copy_from_slice(b"desc")), Err(IccError::MissingTag(tag)) if &tag == b"rXYZ")
    );
    let zero = [[0.0; 3]; 3];
    assert!(matches!(
        parse(&icc_bytes(zero, curves(IccCurveSpec::Linear))),
        Err(IccError::SingularMatrix)
    ));
    for bad in [
        IccCurveSpec::Gamma(0),
        IccCurveSpec::Sampled(vec![0, 40_000, 30_000, 65_535]),
        IccCurveSpec::Sampled(vec![0, 30_000, 60_000]),
        IccCurveSpec::Sampled(vec![0; MAX_ICC_CURVE_SAMPLES + 1]),
        IccCurveSpec::Parametric(3, vec![2.0, 1.0, 0.0, 0.6, 0.5]),
    ] {
        assert!(matches!(
            parse(&icc_bytes(SRGB_D50_PRIMARIES, curves(bad))),
            Err(IccError::InvalidCurve)
        ));
    }
    assert!(matches!(
        parse(&icc_bytes(
            SRGB_D50_PRIMARIES,
            curves(IccCurveSpec::Parametric(5, vec![1.0; 7]))
        )),
        Err(IccError::UnsupportedTransform)
    ));
    let missing = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("hex-h04-missing.icc");
    assert!(matches!(IccProfile::load(&missing), Err(IccError::Io(_))));
    let stored = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("hex-h04-srgb.icc");
    std::fs::write(&stored, &valid).unwrap();
    assert_eq!(IccProfile::load(&stored).unwrap().version_major(), 2);
    std::fs::remove_file(&stored).unwrap();
}

#[test]
fn icc_conversions_match_builtin_srgb_clip_gamut_and_report_inverse_work() {
    let profile = srgb_icc();
    let color = ProfiledColor::new([0.5, 0.25, 0.75], 0.4, RgbProfile::Srgb).unwrap();
    let converted = profile.from_color(color).unwrap();
    for (actual, expected) in converted.channels.into_iter().zip(color.channels()) {
        assert!((actual - expected).abs() < 2e-3, "{actual} vs {expected}");
    }
    assert!(!converted.gamut_clipped);
    let xyz = profile.to_pcs_xyz([0.5, 0.25, 0.75]).unwrap();
    for (actual, expected) in xyz.into_iter().zip(color.to_xyz_d50()) {
        assert!((actual - expected).abs() < 2e-3);
    }
    let back = profile
        .to_color([0.5, 0.25, 0.75], 0.4, RgbProfile::Srgb)
        .unwrap();
    for (actual, expected) in back.color.channels().into_iter().zip(color.channels()) {
        assert!((actual - expected).abs() < 2e-3);
    }
    assert_eq!(back.color.alpha(), 0.4);
    let p3_red = ProfiledColor::new([1.0, 0.0, 0.0], 1.0, RgbProfile::DisplayP3).unwrap();
    let clipped = profile.from_color(p3_red).unwrap();
    assert!(clipped.gamut_clipped);
    assert!(
        clipped
            .channels
            .iter()
            .all(|value| (0.0..=1.0).contains(value))
    );
    let linear = linear_icc();
    let half = linear
        .from_color(srgb(RgbaPixel::new(HALF_LIGHT, 0, 0, 255)))
        .unwrap();
    assert!(
        (half.channels[0] - 0.5029).abs() < 1e-3,
        "linear TRC exposes linear light"
    );
    assert!(matches!(
        profile.to_pcs_xyz([1.5, 0.0, 0.0]),
        Err(IccError::InvalidColor)
    ));
    assert!(matches!(
        profile.from_pcs_xyz([f64::NAN, 0.0, 0.0]),
        Err(IccError::InvalidColor)
    ));
    let identity = profile.convert_to(&profile, [0.2, 0.4, 0.6]).unwrap();
    for (actual, expected) in identity.channels.into_iter().zip([0.2, 0.4, 0.6]) {
        assert!((actual - expected).abs() < 1e-6);
    }
    let plateau = profile_from_samples(vec![0, 32_768, 32_768, 65_535]);
    let low = plateau
        .from_pcs_xyz(plateau.to_pcs_xyz([0.25, 0.25, 0.25]).unwrap())
        .unwrap();
    assert!(
        (low.channels[0] - 0.25).abs() < 1e-9,
        "sampled inverse interpolates"
    );
    assert!(plateau.to_pcs_xyz([0.5; 3]).unwrap() == plateau.to_pcs_xyz([2.0 / 3.0; 3]).unwrap());
    assert_eq!(linear.inverse_work().channels, [3; 3]);
    assert_eq!(profile.inverse_work().per_pixel, 3 * 52);
    assert_eq!(plateau.inverse_work().channels, [7; 3]);
}

fn profile_from_samples(samples: Vec<u16>) -> IccProfile {
    parse(&icc_bytes(
        SRGB_D50_PRIMARIES,
        curves(IccCurveSpec::Sampled(samples)),
    ))
    .unwrap()
}

#[test]
fn direct_cpu_final_icc_resolves_linear_samples_before_first_encoding() {
    let linear = linear_icc();
    let quantized = complementary_halves();
    let layered = render_vector_cpu_with_icc(&quantized, Arc::clone(&linear)).unwrap();
    let resolved = render_vector_cpu_with_icc(
        &complementary_halves().with_compositing(VectorCompositing::LinearSamples),
        Arc::clone(&linear),
    )
    .unwrap();
    assert_eq!(resolved.pixel(0, 0), Some(RgbaPixel::WHITE));
    assert!(layered.pixel(0, 0).unwrap().red < 255);
    for compositing in [
        VectorCompositing::QuantizedLayers,
        VectorCompositing::LinearSamples,
    ] {
        let surface =
            render_vector_cpu_with_icc(&hidden_background(compositing), Arc::clone(&linear))
                .unwrap();
        assert_eq!(
            surface.pixel(0, 0),
            Some(RgbaPixel::new(128, 0, 0, 0)),
            "{compositing:?}"
        );
        assert_eq!(surface.pixel(1, 0).unwrap().alpha, 128);
    }
}

fn hidden_background(compositing: VectorCompositing) -> VectorScene {
    scene(
        2,
        1,
        RgbaPixel::new(HALF_LIGHT, 0, 0, 0),
        VectorCoverage::FourSamples,
        &[solid(rectangle(1.0, 0.0, 1.0, 0.5), RgbaPixel::WHITE)],
    )
    .with_compositing(compositing)
}
