//! Module: hex_toolkit.tests.verify_hex.h04.icc
//! Purpose: Prove bounded ICC matrix/TRC parsing and conversion, explicit CPU output encoding,
//! direct CPU final ICC resolve, native ICC packing metadata, GPU ICC readback on lavapipe and
//! the managed final policies with their exact-profile packing cache.
//! Created: 2026-11-18
//! Architecture: Profiles are synthesized by support::icc_bytes. A linear-TRC sRGB profile
//! makes output bytes equal linear light, so expected pixels follow from simple arithmetic;
//! GPU results are compared with the CPU final path within one byte.

use crate::hex_h04_support::{
    BLUE, GPU_TOLERANCE, HALF_LIGHT, IccCurveSpec, RED, SRGB_D50_PRIMARIES, assert_pixels_close,
    automatic, dims, icc_bytes, linear_icc, polygon, rect, rectangle, scene, solid, srgb, srgb_icc,
    srgb_parametric_curve,
};
use hex_toolkit::color::{ProfiledColor, RgbProfile};
use hex_toolkit::icc::{IccError, IccProfile, MAX_ICC_CURVE_SAMPLES};
use hex_toolkit::managed_renderer::{
    MAX_MANAGED_ICC_PROFILE_CACHE, ManagedRenderError, ManagedVectorFinalCache,
    ManagedVectorFinalFrame, ManagedVectorFinalPolicy, ManagedVectorGpuRefusal,
};
use hex_toolkit::renderer::{
    FillMode, GpuRenderError, RenderFallback, RenderFill, RenderSettings, Renderer,
};
use hex_toolkit::surface::RgbaPixel;
use hex_toolkit::vector_cpu::render_vector_cpu_with_icc;
use hex_toolkit::vector_render::{VectorCompositing, VectorCoverage, VectorFill, VectorScene};
use hex_toolkit::vulkan::dma_buf::{VulkanDmaBufError, VulkanDmaBufIccOutput};
use hex_toolkit::vulkan::presentation::{
    MAX_NATIVE_ICC_CURVE_WORK, NativeIccCurve, PresentationError,
};
use std::sync::Arc;

const HEADER_PACKED_BYTES: usize = 240;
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

fn profile(curve: IccCurveSpec) -> Arc<IccProfile> {
    Arc::new(parse(&icc_bytes(SRGB_D50_PRIMARIES, curves(curve))).unwrap())
}

fn sampled() -> IccCurveSpec {
    IccCurveSpec::Sampled(vec![0, 13_107, 32_768, 65_535])
}

/// Parses but needs a parametric coefficient beyond the binary32 shader policy (|a| > 64).
fn steep_parametric() -> Arc<IccProfile> {
    profile(IccCurveSpec::Parametric(1, vec![1.0, 100.0, -99.0]))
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
fn explicit_cpu_icc_output_follows_working_raster_and_keeps_alpha_and_hidden_rgb() {
    let linear = linear_icc();
    let renderer = Renderer::software();
    let translucent = RgbaPixel::new(HALF_LIGHT, 0, 255, 77);
    let fills = [RenderFill {
        rectangle: rect(1, 0, 1, 1),
        color: srgb(translucent),
        mode: FillMode::Replace,
    }];
    let surface = renderer
        .render_with_icc(
            dims(2, 1),
            srgb(RgbaPixel::new(HALF_LIGHT, HALF_LIGHT, HALF_LIGHT, 0)),
            &fills,
            RenderSettings::default(),
            Arc::clone(&linear),
        )
        .unwrap();
    assert_eq!(surface.pixel(0, 0), Some(RgbaPixel::new(128, 128, 128, 0)));
    assert_eq!(surface.pixel(1, 0), Some(RgbaPixel::new(128, 0, 255, 77)));
    let oversized = renderer.render_with_icc(
        dims(8192, 4096),
        srgb(BLUE),
        &[],
        RenderSettings::default(),
        Arc::clone(&linear),
    );
    assert!(matches!(oversized, Err(ManagedRenderError::Render(_))));
    let vector = complementary_halves();
    let encoded = renderer
        .render_vector_with_icc(&vector, Arc::clone(&linear))
        .unwrap();
    let working = Renderer::software().render_vector(&vector).unwrap();
    let byte = working.surface().pixel(0, 0).unwrap().red;
    let expected = ProfiledColor::from_pixel(RgbaPixel::new(byte, 0, 0, 255), RgbProfile::Srgb);
    let expected = (linear.from_color(expected).unwrap().channels[0] * 255.0).round() as u8;
    assert_eq!(
        encoded.pixel(0, 0).unwrap().red,
        expected,
        "encoding follows the 8-bit raster"
    );
    assert!(
        byte < 255,
        "per-layer quantization darkens the shared pixel"
    );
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
    let renderer = Renderer::software();
    let cpu_final = renderer
        .render_vector_with_icc_final(
            &quantized,
            Arc::clone(&linear),
            ManagedVectorFinalPolicy::CpuFinal,
        )
        .unwrap();
    assert!(matches!(cpu_final, ManagedVectorFinalFrame::Cpu(_)));
    assert_eq!(cpu_final.surface().pixels(), layered.pixels());
    let preferred = renderer
        .render_vector_with_icc_final(
            &quantized,
            Arc::clone(&linear),
            ManagedVectorFinalPolicy::PreferGpuFinal,
        )
        .unwrap();
    assert!(
        matches!(preferred, ManagedVectorFinalFrame::Cpu(_)),
        "software falls back to CPU"
    );
    let required = renderer
        .render_vector_with_icc_final(
            &quantized,
            Arc::clone(&linear),
            ManagedVectorFinalPolicy::RequireGpuFinal,
        )
        .unwrap_err();
    assert!(required.cpu_error.is_none());
    assert!(matches!(
        required.gpu_refusal,
        Some(ManagedVectorGpuRefusal::Render(
            GpuRenderError::Unavailable(RenderFallback::SoftwareRequested)
        ))
    ));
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

#[test]
fn native_icc_packing_reports_curves_storage_quantization_and_work_bounds() {
    let srgb_output = VulkanDmaBufIccOutput::new(&srgb_icc()).unwrap();
    let info = srgb_output.info();
    assert_eq!(info.version_major, 2);
    assert_eq!(
        info.curves,
        [NativeIccCurve::Parametric {
            function: 3,
            analytic: true
        }; 3]
    );
    assert_eq!(info.storage_bytes, HEADER_PACKED_BYTES);
    assert_eq!(info.curve_work_per_pixel, 3);
    assert!(
        info.quantized_components > 0,
        "binary64 matrices round to binary32"
    );
    let sampled_output = VulkanDmaBufIccOutput::new(&profile(sampled())).unwrap();
    assert_eq!(
        sampled_output.info().curves,
        [NativeIccCurve::Sampled { samples: 4 }; 3]
    );
    assert_eq!(
        sampled_output.info().storage_bytes,
        HEADER_PACKED_BYTES + 3 * 4 * 4
    );
    assert_eq!(sampled_output.info().curve_work_per_pixel, 3 * 13);
    let gamma = VulkanDmaBufIccOutput::new(&profile(IccCurveSpec::Gamma(0x0233))).unwrap();
    assert_eq!(gamma.info().curves, [NativeIccCurve::Gamma; 3]);
    let jump = profile(IccCurveSpec::Parametric(3, vec![2.0, 1.0, 0.0, 0.05, 0.5]));
    let bisection = VulkanDmaBufIccOutput::new(&jump).unwrap();
    assert_eq!(
        bisection.info().curves[0],
        NativeIccCurve::Parametric {
            function: 3,
            analytic: false
        },
        "a large join gap keeps bounded bisection"
    );
    assert_eq!(bisection.info().curve_work_per_pixel, 3 * 32);
    let power = profile(IccCurveSpec::Parametric(1, vec![2.2, 1.0, 0.0]));
    assert_eq!(
        VulkanDmaBufIccOutput::new(&power)
            .unwrap()
            .info()
            .curve_work_per_pixel,
        3
    );
    assert!(MAX_NATIVE_ICC_CURVE_WORK >= 3 * 32);
    let owner = srgb_icc();
    let first = VulkanDmaBufIccOutput::new(&owner).unwrap();
    let second = VulkanDmaBufIccOutput::new(&owner).unwrap();
    assert_ne!(
        first.info().id,
        second.info().id,
        "each preparation is a new identity"
    );
    assert_eq!(first.clone().info().id, first.info().id);
    assert!(Arc::ptr_eq(first.profile_owner(), &owner));
    assert_eq!(first.profile().version_major(), 2);
    let steep = steep_parametric();
    assert!(matches!(
        VulkanDmaBufIccOutput::new(&steep),
        Err(VulkanDmaBufError::IccPreparation(
            PresentationError::Unsupported(_)
        ))
    ));
    assert_eq!(
        Arc::strong_count(&steep),
        1,
        "refusal retains no profile owner"
    );
}

#[test]
fn gpu_icc_readback_matches_cpu_final_and_keeps_exact_profile_identity() {
    let renderer = automatic();
    let fills = [
        solid(polygon(&[(0.5, 0.5), (9.0, 1.0), (4.0, 7.5)]), RED),
        VectorFill {
            path: rectangle(2.0, 2.0, 6.0, 4.0),
            color: ProfiledColor::new([0.1, 0.8, 0.3], 0.6, RgbProfile::Srgb).unwrap(),
            rule: Default::default(),
        },
    ];
    let background = RgbaPixel::new(40, 60, 200, 128);
    for curve in [
        srgb_parametric_curve(),
        sampled(),
        IccCurveSpec::Gamma(0x0233),
        IccCurveSpec::Linear,
    ] {
        let output_profile = profile(curve);
        let output = VulkanDmaBufIccOutput::new(&output_profile).unwrap();
        for compositing in [
            VectorCompositing::QuantizedLayers,
            VectorCompositing::LinearSamples,
        ] {
            let prepared = scene(10, 8, background, VectorCoverage::FourSamples, &fills)
                .with_compositing(compositing);
            let frame = renderer.render_vector_gpu_icc(&prepared, &output).unwrap();
            assert!(Arc::ptr_eq(&frame.output_profile, &output_profile));
            assert!(frame.device.software_device);
            let reference =
                render_vector_cpu_with_icc(&prepared, Arc::clone(&output_profile)).unwrap();
            assert_pixels_close(frame.surface.pixels(), reference.pixels(), GPU_TOLERANCE);
            assert_eq!(
                frame.surface.pixel(9, 7).unwrap().alpha,
                128,
                "alpha stays independent"
            );
        }
    }
    let software = Renderer::software();
    let output = VulkanDmaBufIccOutput::new(&linear_icc()).unwrap();
    assert!(matches!(
        software.render_vector_gpu_icc(&complementary_halves(), &output),
        Err(GpuRenderError::Unavailable(
            RenderFallback::SoftwareRequested
        ))
    ));
}

#[test]
fn managed_final_policies_select_gpu_on_lavapipe_and_cache_exact_profile_packing() {
    let renderer = automatic();
    let prepared = complementary_halves().with_compositing(VectorCompositing::LinearSamples);
    let linear = linear_icc();
    let mut cache = ManagedVectorFinalCache::new();
    assert!(cache.is_empty());
    for policy in [
        ManagedVectorFinalPolicy::PreferGpuFinal,
        ManagedVectorFinalPolicy::RequireGpuFinal,
    ] {
        let frame = renderer
            .render_vector_with_icc_final_cached(&prepared, Arc::clone(&linear), policy, &mut cache)
            .unwrap();
        let ManagedVectorFinalFrame::Gpu(gpu) = &frame else {
            panic!("lavapipe must take the GPU final path for {policy:?}");
        };
        assert!(Arc::ptr_eq(&gpu.output_profile, &linear));
        assert_eq!(frame.surface().pixel(0, 0), Some(RgbaPixel::WHITE));
    }
    assert_eq!(cache.len(), 1, "the same Arc reuses its packing");
    let cpu = renderer
        .render_vector_with_icc_final_cached(
            &prepared,
            linear_icc(),
            ManagedVectorFinalPolicy::CpuFinal,
            &mut cache,
        )
        .unwrap();
    assert!(matches!(cpu, ManagedVectorFinalFrame::Cpu(_)));
    assert_eq!(cache.len(), 1, "CpuFinal bypasses packing");
    let equal_but_distinct = linear_icc();
    renderer
        .render_vector_with_icc_final_cached(
            &prepared,
            equal_but_distinct,
            ManagedVectorFinalPolicy::RequireGpuFinal,
            &mut cache,
        )
        .unwrap();
    assert_eq!(cache.len(), 2, "independently parsed equal profiles miss");
    for _ in 0..2 {
        renderer
            .render_vector_with_icc_final_cached(
                &prepared,
                srgb_icc(),
                ManagedVectorFinalPolicy::PreferGpuFinal,
                &mut cache,
            )
            .unwrap();
    }
    assert_eq!(cache.len(), MAX_MANAGED_ICC_PROFILE_CACHE);
    let steep = steep_parametric();
    let refused = renderer
        .render_vector_with_icc_final_cached(
            &prepared,
            Arc::clone(&steep),
            ManagedVectorFinalPolicy::RequireGpuFinal,
            &mut cache,
        )
        .unwrap_err();
    assert!(matches!(
        refused.gpu_refusal,
        Some(ManagedVectorGpuRefusal::Packing(
            VulkanDmaBufError::IccPreparation(_)
        ))
    ));
    assert!(refused.cpu_error.is_none());
    assert_eq!(
        cache.len(),
        MAX_MANAGED_ICC_PROFILE_CACHE,
        "failed packing keeps entries"
    );
    let fallback = renderer
        .render_vector_with_icc_final_cached(
            &prepared,
            steep,
            ManagedVectorFinalPolicy::PreferGpuFinal,
            &mut cache,
        )
        .unwrap();
    assert!(
        matches!(fallback, ManagedVectorFinalFrame::Cpu(_)),
        "preferred GPU falls back"
    );
    cache.clear();
    assert!(cache.is_empty());
    let uncached = renderer
        .render_vector_with_icc_final(
            &prepared,
            Arc::clone(&linear),
            ManagedVectorFinalPolicy::PreferGpuFinal,
        )
        .unwrap();
    assert!(matches!(uncached, ManagedVectorFinalFrame::Gpu(_)));
    assert_eq!(HALF_LIGHT, 188);
}

const SYSTEM_PROFILES: &str = "/usr/share/color/icc";

fn system_profile(relative: &str) -> Option<Result<IccProfile, IccError>> {
    let path = std::path::Path::new(SYSTEM_PROFILES).join(relative);
    if !path.exists() {
        eprintln!(
            "system profile {} is absent; that comparison is skipped",
            path.display()
        );
        return None;
    }
    Some(IccProfile::load(path))
}

#[test]
fn installed_display_profiles_parse_convert_and_pack_at_the_native_sample_limit() {
    let sample = ProfiledColor::new([0.5, 0.25, 0.75], 1.0, RgbProfile::Srgb).unwrap();
    for (relative, tolerance) in [("colord/sRGB.icc", 2e-3), ("ghostscript/srgb.icc", 5e-3)] {
        let Some(parsed) = system_profile(relative) else {
            continue;
        };
        let profile = parsed.unwrap();
        let converted = profile.from_color(sample).unwrap();
        for (actual, expected) in converted.channels.into_iter().zip(sample.channels()) {
            assert!(
                (actual - expected).abs() < tolerance,
                "{relative}: {actual} vs {expected}"
            );
        }
    }
    if let Some(adobe) = system_profile("colord/AdobeRGB1998.icc") {
        let adobe = adobe.unwrap();
        let red = adobe.from_color(srgb(RED)).unwrap();
        assert!(
            (red.channels[0] - 0.8594).abs() < 0.01,
            "sRGB red inside Adobe RGB"
        );
        assert!(red.channels[1] < 0.01 && red.channels[2] < 0.01);
        // Adobe RGB shares the sRGB red primary, so fixed-point matrices may flag tiny
        // negative components on that axis; an interior grey must not clip.
        let grey = adobe
            .from_color(srgb(RgbaPixel::new(128, 128, 128, 255)))
            .unwrap();
        assert!(!grey.gamut_clipped);
    }
    for unsupported in ["colord/FOGRA39L_coated.icc", "colord/Crayons.icc"] {
        if let Some(result) = system_profile(unsupported) {
            assert!(
                matches!(result, Err(IccError::UnsupportedProfile)),
                "{unsupported}"
            );
        }
    }
    let Some(rec709) = system_profile("colord/Rec709.icc") else {
        return;
    };
    let rec709 = Arc::new(rec709.unwrap());
    let output = VulkanDmaBufIccOutput::new(&rec709).unwrap();
    assert_eq!(
        output.info().curves,
        [NativeIccCurve::Sampled {
            samples: MAX_ICC_CURVE_SAMPLES
        }; 3]
    );
    assert_eq!(
        output.info().storage_bytes,
        hex_toolkit::vulkan::presentation::MAX_NATIVE_ICC_STORAGE_BYTES,
        "three maximal sampled curves fill the native storage cap exactly"
    );
    let prepared = scene(
        6,
        4,
        RgbaPixel::new(10, 200, 90, 255),
        VectorCoverage::FourSamples,
        &[solid(polygon(&[(0.5, 0.5), (5.5, 1.0), (2.0, 3.5)]), RED)],
    );
    let gpu = automatic()
        .render_vector_gpu_icc(&prepared, &output)
        .unwrap();
    let reference = render_vector_cpu_with_icc(&prepared, Arc::clone(&rec709)).unwrap();
    assert_pixels_close(gpu.surface.pixels(), reference.pixels(), GPU_TOLERANCE);
}
