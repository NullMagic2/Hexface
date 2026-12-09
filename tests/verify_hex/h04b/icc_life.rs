//! Module: hex_toolkit.tests.verify_hex.h04b.icc_life
//! Purpose: Prove native ICC packing policy and lifecycles: analytic or bisection inverses by
//! conditioning, exact per-channel work accounting, sampled plateaus and extreme sample counts on
//! the GPU, prepared-output identity and ownership, refusals that keep caller ownership, ICC
//! profiles as owned shareable values (memory, threads and a test-made file under V), and numeric
//! color scans as independent values.
//! Created: 2026-11-25
//! Architecture: Profiles are synthesized with exactly representable s15Fixed16 parameters so the
//! documented join and conditioning rules give unambiguous expectations; GPU readback is checked
//! against the CPU ICC raster. Nothing reads or changes colord or monitor profiles.

use crate::hex_h04b_support::*;
use hex_toolkit::color::{ProfiledColor, RgbProfile};
use hex_toolkit::icc::{IccError, IccProfile, MAX_ICC_CURVE_SAMPLES};
use hex_toolkit::surface::RgbaPixel;
use hex_toolkit::vector_cpu::render_vector_cpu_with_icc;
use hex_toolkit::vector_render::{VectorCompositing, VectorCoverage, VectorScene};
use hex_toolkit::vulkan::dma_buf::{VulkanDmaBufError, VulkanDmaBufIccOutput};
use hex_toolkit::vulkan::presentation::{
    MAX_NATIVE_ICC_STORAGE_BYTES, NativeIccCurve, PresentationError, PresentationSurfaceKind,
    VulkanPresentationContext,
};
use std::sync::Arc;

/// Documented final-pass work: one evaluation for closed forms, 32 bisection steps, 13 sampled
/// search steps per channel.
const ANALYTIC_WORK: u64 = 1;
const BISECTION_WORK: u64 = 32;
const SAMPLED_WORK: u64 = 13;
const WORD_BYTES: usize = 4;
/// Alpha of the translucent fixture background.
const UNCOVERED_ALPHA: u8 = 200;

fn profile(curves: [IccCurveSpec; 3]) -> Arc<IccProfile> {
    Arc::new(IccProfile::parse(&icc_bytes(SRGB_D50_PRIMARIES, curves)).unwrap())
}

fn uniform(curve: IccCurveSpec) -> Arc<IccProfile> {
    profile([curve.clone(), curve.clone(), curve])
}

fn translucent_scene() -> VectorScene {
    let color = ProfiledColor::new([0.9, 0.3, 0.6], 0.55, RgbProfile::Srgb).unwrap();
    scene(
        12,
        10,
        RgbaPixel::new(40, 160, 220, UNCOVERED_ALPHA),
        VectorCoverage::FourSamples,
        &[
            solid(polygon(&[(0.5, 0.5), (11.5, 2.0), (4.0, 9.5)]), RED),
            hex_toolkit::vector_render::VectorFill {
                path: rectangle(2.0, 2.0, 8.0, 6.0),
                color,
                rule: hex_toolkit::vector_path::PathFillRule::NonZero,
            },
        ],
    )
}

fn assert_gpu_matches_cpu(
    renderer: &hex_toolkit::vulkan::VulkanRenderer,
    profile: &Arc<IccProfile>,
) {
    let output = VulkanDmaBufIccOutput::new(profile).unwrap();
    let approximate = output.info().curves.iter().any(|curve| {
        matches!(
            curve,
            NativeIccCurve::Parametric {
                analytic: false,
                ..
            } | NativeIccCurve::Sampled { .. }
        )
    });
    let tolerance = if approximate {
        GPU_TOLERANCE + 1
    } else {
        GPU_TOLERANCE
    };
    for compositing in [
        VectorCompositing::QuantizedLayers,
        VectorCompositing::LinearSamples,
    ] {
        let prepared = translucent_scene().with_compositing(compositing);
        let gpu = renderer.render_vector_gpu_icc(&prepared, &output).unwrap();
        let reference = render_vector_cpu_with_icc(&prepared, Arc::clone(profile)).unwrap();
        assert_pixels_close(gpu.pixels(), reference.pixels(), tolerance);
        // Uncovered and fully covered pixels need no single-precision coverage math.
        for (gpu, cpu) in gpu.pixels().iter().zip(reference.pixels()) {
            if matches!(cpu.alpha, UNCOVERED_ALPHA | u8::MAX) {
                assert_eq!(
                    gpu.alpha, cpu.alpha,
                    "the final ICC pass keeps alpha exactly"
                );
            }
        }
    }
}

#[test]
fn native_icc_packing_chooses_analytic_or_bisection_inverses_by_conditioning() {
    use IccCurveSpec::Parametric;
    // Continuous joins built from exact binary fractions: (x/2 + 1/2)^2 meets 9x/8 at x = 1/2.
    let continuous = vec![2.0, 0.5, 0.5, 1.125, 0.5];
    let jump = vec![2.0, 0.5, 0.5, 1.0, 0.5];
    let shallow = vec![2.0, 1.85, -0.85, 0.01, 0.5];
    let cases: [(Vec<f64>, u16, bool); 7] = [
        (vec![2.2, 1.0, 0.0], 1, true),
        (vec![2.0, 1.0, 0.0, 0.0], 2, true),
        (continuous.clone(), 3, true),
        (vec![2.0, 0.5, 0.5, 1.125, 0.5, 0.0, 0.0], 4, true),
        (vec![10.0, 1.0, 0.0], 1, false),
        (vec![2.2, 40.0, -39.0], 1, false),
        (jump, 3, false),
    ];
    let renderer = lavapipe();
    for (parameters, function, analytic) in cases {
        let prepared = uniform(Parametric(function, parameters.clone()));
        let info = VulkanDmaBufIccOutput::new(&prepared).unwrap().info();
        let expected = NativeIccCurve::Parametric {
            function: function as u8,
            analytic,
        };
        assert_eq!(info.curves, [expected; 3], "{function} {parameters:?}");
        let work = if analytic {
            ANALYTIC_WORK
        } else {
            BISECTION_WORK
        };
        assert_eq!(info.curve_work_per_pixel, 3 * work);
        assert_gpu_matches_cpu(&renderer, &prepared);
    }
    let degenerate = uniform(Parametric(3, shallow));
    let info = VulkanDmaBufIccOutput::new(&degenerate).unwrap().info();
    assert_eq!(
        info.curves[0],
        NativeIccCurve::Parametric {
            function: 3,
            analytic: false
        },
        "a degenerate linear-segment slope keeps bounded search"
    );
    let falling_join = IccProfile::parse(&icc_bytes(
        SRGB_D50_PRIMARIES,
        std::array::from_fn(|_| Parametric(3, vec![2.0, 0.5, 0.5, 1.25, 0.5])),
    ));
    assert!(
        matches!(falling_join, Err(IccError::InvalidCurve)),
        "a join that falls is refused before any packing"
    );
    // Channels are accounted independently and summed.
    let mixed = profile([
        IccCurveSpec::Linear,
        Parametric(3, continuous),
        IccCurveSpec::Sampled(vec![0, 20_000, 65_535]),
    ]);
    let info = VulkanDmaBufIccOutput::new(&mixed).unwrap().info();
    assert_eq!(info.curves[0], NativeIccCurve::Linear);
    assert_eq!(info.curves[2], NativeIccCurve::Sampled { samples: 3 });
    assert_eq!(info.curve_work_per_pixel, 1 + ANALYTIC_WORK + SAMPLED_WORK);
    assert_gpu_matches_cpu(&renderer, &mixed);
    assert_no_gpu_node();
}

#[test]
fn sampled_plateaus_and_extreme_sample_counts_pack_exactly_and_invert_like_the_cpu() {
    let renderer = lavapipe();
    let minimal = uniform(IccCurveSpec::Sampled(vec![0, 65_535]));
    let plateau = uniform(IccCurveSpec::Sampled(vec![
        0, 20_000, 20_000, 20_000, 65_535,
    ]));
    let dense_samples: Vec<u16> = (0..MAX_ICC_CURVE_SAMPLES)
        .map(|index| {
            let unit = index as f64 / (MAX_ICC_CURVE_SAMPLES - 1) as f64;
            (unit.powf(2.2) * f64::from(u16::MAX)).round() as u16
        })
        .collect();
    let dense = uniform(IccCurveSpec::Sampled(dense_samples));
    let infos: Vec<_> = [&minimal, &plateau, &dense]
        .into_iter()
        .map(|profile| VulkanDmaBufIccOutput::new(profile).unwrap().info())
        .collect();
    assert_eq!(infos[0].curves, [NativeIccCurve::Sampled { samples: 2 }; 3]);
    assert_eq!(
        infos[2].curves,
        [NativeIccCurve::Sampled {
            samples: MAX_ICC_CURVE_SAMPLES
        }; 3]
    );
    assert_eq!(
        infos[2].storage_bytes - infos[0].storage_bytes,
        3 * (MAX_ICC_CURVE_SAMPLES - 2) * WORD_BYTES,
        "every sample is stored once as one binary32 word"
    );
    assert_eq!(
        infos[2].storage_bytes, MAX_NATIVE_ICC_STORAGE_BYTES,
        "three maximal curves fill the cap"
    );
    for info in &infos {
        assert_eq!(info.curve_work_per_pixel, 3 * SAMPLED_WORK);
    }
    for profile in [&minimal, &plateau, &dense] {
        assert_gpu_matches_cpu(&renderer, profile);
    }
    let oversized = IccProfile::parse(&icc_bytes(
        SRGB_D50_PRIMARIES,
        std::array::from_fn(|_| IccCurveSpec::Sampled(vec![0; MAX_ICC_CURVE_SAMPLES + 1])),
    ));
    assert!(oversized.is_err(), "more than the sample cap never parses");
    assert_no_gpu_node();
}

#[test]
fn prepared_icc_outputs_own_fresh_identities_and_refusals_keep_caller_ownership() {
    let shared = srgb_icc();
    let first = VulkanDmaBufIccOutput::new(&shared).unwrap();
    let second = VulkanDmaBufIccOutput::new(&shared).unwrap();
    assert_ne!(
        first.info().id,
        second.info().id,
        "each preparation is a new identity"
    );
    let (a, b) = (first.info(), second.info());
    assert_eq!(
        (
            a.curves,
            a.storage_bytes,
            a.quantized_components,
            a.curve_work_per_pixel,
            a.version_major
        ),
        (
            b.curves,
            b.storage_bytes,
            b.quantized_components,
            b.curve_work_per_pixel,
            b.version_major
        )
    );
    assert!(Arc::ptr_eq(first.profile_owner(), &shared));
    assert!(std::ptr::eq(first.profile(), shared.as_ref()));
    let clone = first.clone();
    assert_eq!(clone.info(), first.info());
    let holders = Arc::strong_count(&shared);
    drop(clone);
    assert_eq!(
        Arc::strong_count(&shared),
        holders,
        "clones share one prepared owner"
    );
    drop((first, second));
    assert_eq!(Arc::strong_count(&shared), 1);

    let mut v4_bytes = icc_bytes(
        SRGB_D50_PRIMARIES,
        std::array::from_fn(|_| srgb_parametric_curve()),
    );
    v4_bytes[8] = 4;
    let v4 = Arc::new(IccProfile::parse(&v4_bytes).unwrap());
    assert_eq!(v4.version_major(), 4);
    assert_eq!(
        VulkanDmaBufIccOutput::new(&v4)
            .unwrap()
            .info()
            .version_major,
        4
    );

    let steep = Arc::new(
        IccProfile::parse(&icc_bytes(
            SRGB_D50_PRIMARIES,
            std::array::from_fn(|_| IccCurveSpec::Parametric(1, vec![1.0, 100.0, -99.0])),
        ))
        .unwrap(),
    );
    assert!(matches!(
        VulkanDmaBufIccOutput::new(&steep),
        Err(VulkanDmaBufError::IccPreparation(
            PresentationError::Unsupported(_)
        ))
    ));
    assert_eq!(
        Arc::strong_count(&steep),
        1,
        "a refused preparation retains nothing"
    );
    // Without a pass-through surface the explicit ICC presenter refuses; nothing is retained.
    let context = VulkanPresentationContext::new(PresentationSurfaceKind::Headless).unwrap();
    assert!(matches!(
        context.create_with_icc(selection(4, 4), Arc::clone(&shared)),
        Err(PresentationError::Unsupported(_))
    ));
    let context = VulkanPresentationContext::new(PresentationSurfaceKind::Headless).unwrap();
    assert!(matches!(
        context.create_with_icc(selection(4, 4), Arc::clone(&steep)),
        Err(PresentationError::Unsupported(_))
    ));
    assert_eq!(Arc::strong_count(&shared), 1);
    assert_eq!(Arc::strong_count(&steep), 1);
    assert_no_gpu_node();
}

/// Test-made files live under the runner's HOME, which is inside the verification directory.
fn scratch_dir() -> Option<std::path::PathBuf> {
    let home = std::path::PathBuf::from(std::env::var_os("HOME")?);
    home.starts_with("/home/x/.cache/hextk-verify")
        .then(|| home.join("hex2-h04-icc"))
}

#[test]
fn icc_profiles_are_owned_values_shared_across_threads_reparses_and_files() {
    let mut bytes = icc_bytes(
        SRGB_D50_PRIMARIES,
        [
            srgb_parametric_curve(),
            IccCurveSpec::Gamma(0x0233),
            IccCurveSpec::Sampled(vec![0, 9_000, 26_000, 65_535]),
        ],
    );
    let parsed = Arc::new(IccProfile::parse(&bytes).unwrap());
    let color = ProfiledColor::from_pixel(RgbaPixel::new(200, 90, 30, 255), RgbProfile::Srgb);
    let expected = parsed.from_color(color).unwrap();
    bytes.iter_mut().for_each(|byte| *byte = 0);
    assert_eq!(
        parsed.from_color(color).unwrap(),
        expected,
        "parsing copies everything it needs"
    );
    let reparsed = IccProfile::parse(&icc_bytes(
        SRGB_D50_PRIMARIES,
        [
            srgb_parametric_curve(),
            IccCurveSpec::Gamma(0x0233),
            IccCurveSpec::Sampled(vec![0, 9_000, 26_000, 65_535]),
        ],
    ))
    .unwrap();
    assert_eq!(reparsed.from_color(color).unwrap(), expected);
    assert_eq!(reparsed.inverse_work(), parsed.inverse_work());
    let cloned = (*parsed).clone();
    assert_eq!(cloned.from_color(color).unwrap(), expected);
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let shared = Arc::clone(&parsed);
            std::thread::spawn(move || shared.from_color(color).unwrap())
        })
        .collect();
    for worker in workers {
        assert_eq!(worker.join().unwrap(), expected);
    }
    assert_eq!(
        Arc::strong_count(&parsed),
        1,
        "threads released their shares"
    );
    let round_trip = parsed
        .to_color(expected.channels, color.alpha(), RgbProfile::Srgb)
        .unwrap();
    assert_pixels_close(
        &[round_trip.color.to_pixel()],
        &[color.to_pixel()],
        GPU_TOLERANCE,
    );

    let Some(directory) = scratch_dir() else {
        eprintln!("HOME is not inside the verification directory; file round trip skipped");
        return;
    };
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("profile.icc");
    let original = icc_bytes(
        SRGB_D50_PRIMARIES,
        std::array::from_fn(|_| srgb_parametric_curve()),
    );
    std::fs::write(&path, &original).unwrap();
    let loaded = IccProfile::load(&path).unwrap();
    assert_eq!(
        loaded.from_color(color).unwrap(),
        srgb_icc().from_color(color).unwrap()
    );
    std::fs::write(&path, &original[..original.len() - 1]).unwrap();
    assert!(
        IccProfile::load(&path).is_err(),
        "a truncated file is refused"
    );
    std::fs::remove_file(&path).unwrap();
    assert!(matches!(IccProfile::load(&path), Err(IccError::Io(_))));
    std::fs::remove_dir(&directory).unwrap();
}

#[test]
fn numeric_color_scans_are_independent_values_reused_across_threads_and_scenes() {
    let input = String::from(" rgba( 25% , 127.5 , 12.5% , 0.5 ) ");
    let first = ProfiledColor::parse_rgb_function(&input, RgbProfile::Srgb).unwrap();
    drop(input);
    assert_eq!(first.channels(), [0.25, 0.5, 0.125]);
    assert_eq!(first.alpha(), 0.5);
    let again = ProfiledColor::parse_rgb_function(
        " rgba( 25% , 127.5 , 12.5% , 0.5 ) ",
        RgbProfile::DisplayP3,
    )
    .unwrap();
    assert_eq!(
        again.channels(),
        first.channels(),
        "each scan is a fresh value"
    );
    assert_eq!(
        (first.profile(), again.profile()),
        (RgbProfile::Srgb, RgbProfile::DisplayP3)
    );
    let threads: Vec<_> = ["rgb(10%, 20%, 30%)", "rgb(255,0,0)", "RGBA(0,0,0,0)"]
        .into_iter()
        .map(|text| {
            std::thread::spawn(move || ProfiledColor::parse_rgb_function(text, RgbProfile::Srgb))
        })
        .collect();
    let parsed: Vec<_> = threads
        .into_iter()
        .map(|thread| thread.join().unwrap().unwrap())
        .collect();
    assert_eq!(parsed[0].channels(), [0.1, 0.2, 0.3]);
    assert_eq!(parsed[1].channels(), [1.0, 0.0, 0.0]);
    assert_eq!(parsed[2].alpha(), 0.0);
    let failure = ProfiledColor::parse_rgb_function("rgb(1, 2", RgbProfile::Srgb).unwrap_err();
    assert_eq!(failure.offset, 8);
    let after = ProfiledColor::parse_rgb_function("rgb(1, 2, 3)", RgbProfile::Srgb).unwrap();
    assert_eq!(
        after.to_pixel(),
        RgbaPixel::new(1, 2, 3, 255),
        "a failed scan leaves no state"
    );
    let painted = VectorScene::prepare(
        dims(2, 1),
        BLUE,
        RgbProfile::Srgb,
        VectorCoverage::Center,
        &[hex_toolkit::vector_render::VectorFill {
            path: rectangle(0.0, 0.0, 1.0, 1.0),
            color: parsed[1],
            rule: hex_toolkit::vector_path::PathFillRule::NonZero,
        }],
    )
    .unwrap();
    assert_eq!(cpu(&painted).pixels(), [RED, BLUE]);
}

#[test]
fn packed_icc_metadata_stays_stable_across_repreparation_clones_and_gpu_reuse() {
    use IccCurveSpec::Parametric;
    let profiles = [
        uniform(Parametric(3, vec![2.0, 0.5, 0.5, 1.125, 0.5])),
        uniform(Parametric(3, vec![2.0, 0.5, 0.5, 1.0, 0.5])),
        profile([
            IccCurveSpec::Gamma(0x0233),
            IccCurveSpec::Sampled(vec![0, 30_000, 65_535]),
            Parametric(1, vec![10.0, 1.0, 0.0]),
        ]),
    ];
    let renderer = lavapipe();
    let prepared = translucent_scene();
    for profile in &profiles {
        let first = VulkanDmaBufIccOutput::new(profile).unwrap();
        let first_info = first.info();
        let gpu_first = renderer.render_vector_gpu_icc(&prepared, &first).unwrap();
        drop(first);
        for _ in 0..2 {
            let again = VulkanDmaBufIccOutput::new(profile).unwrap();
            let info = again.info();
            assert_ne!(info.id, first_info.id);
            assert_eq!(
                info.curves, first_info.curves,
                "the inverse policy is a pure function"
            );
            assert_eq!(info.curve_work_per_pixel, first_info.curve_work_per_pixel);
            assert_eq!(info.storage_bytes, first_info.storage_bytes);
            assert_eq!(info.quantized_components, first_info.quantized_components);
            let clone = again.clone();
            for output in [&again, &clone] {
                let gpu = renderer.render_vector_gpu_icc(&prepared, output).unwrap();
                assert_eq!(
                    gpu.pixels(),
                    gpu_first.pixels(),
                    "identical packing renders identically"
                );
            }
        }
    }
    assert_no_gpu_node();
}
