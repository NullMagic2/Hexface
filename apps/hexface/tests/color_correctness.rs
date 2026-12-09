//! Module: hexface.tests.color_correctness
//! Purpose: Qualify color numerics and actual cache retirement against independent fixed data.
//! Created: 2026-12-08
//! Architecture: External CMM golden samples cover three ICC targets, two source spaces, ramps,
//! clipping and alpha. Required Vulkan execution cannot pass through a CPU fallback.
#[path = "support/color_reference.rs"]
mod reference;
use hexface::color::RgbProfile;
use hexface::color_policy::*;
use hexface::surface::{CpuSurface, RgbaPixel};
use hexface::{PixelDimensions, PixelRect, ScaleFactor};
use reference::*;
use std::sync::Arc;

#[test]
fn neutral_cube_clipping_and_hidden_rgb_match_independent_cmm_with_exact_alpha() {
    let corpus = corpus();
    assert_eq!(corpus["tolerance_rgb8"], COLOR_SAMPLE_TOLERANCE_RGB8);
    let mut pass = FinalPass::default();
    let mut maximum_delta = 0;
    let mut worst = String::new();
    for profile in corpus["profiles"].as_array().unwrap() {
        let binding = binding(profile);
        for source in profile["sources"].as_array().unwrap() {
            let space = if source["name"] == "srgb" {
                RgbProfile::Srgb
            } else {
                RgbProfile::DisplayP3
            };
            for alpha in [0, 1, 128, 255] {
                let rows = source["samples"].as_array().unwrap();
                let actual = pass
                    .encode(
                        WorkingFrame {
                            pixels: strip(rows, alpha),
                            source: space,
                        },
                        &binding,
                    )
                    .unwrap();
                for (index, row) in rows.iter().enumerate() {
                    let pixel = actual.pixels.pixel(index as u32, 0).unwrap();
                    let expected = rgb(&row["expected"], alpha);
                    assert_eq!(pixel.alpha, alpha);
                    let delta = [
                        pixel.red.abs_diff(expected.red),
                        pixel.green.abs_diff(expected.green),
                        pixel.blue.abs_diff(expected.blue),
                    ]
                    .into_iter()
                    .max()
                    .unwrap();
                    if delta > maximum_delta {
                        maximum_delta = delta;
                        worst = format!(
                            "{} {} {}: {pixel:?} != {expected:?}",
                            profile["name"], source["name"], row["input"]
                        );
                    }
                }
            }
        }
    }
    assert!(
        maximum_delta <= COLOR_SAMPLE_TOLERANCE_RGB8,
        "maximum delta {maximum_delta}: {worst}"
    );
}

#[test]
fn policy_geometry_backend_and_profile_replacement_retire_both_color_caches() {
    let corpus = corpus();
    let mut binding = binding(&corpus["profiles"][0]);
    let mut pass = FinalPass::default();
    let pixel = RgbaPixel::new(128, 128, 128, 255);
    let frame = || WorkingFrame {
        pixels: CpuSurface::new(PixelDimensions::new(1, 1).unwrap(), pixel).unwrap(),
        source: RgbProfile::Srgb,
    };
    let first = pass
        .encode(frame(), &binding)
        .unwrap()
        .pixels
        .pixel(0, 0)
        .unwrap();
    let old = Arc::downgrade(binding.profile.as_ref().unwrap());
    assert_eq!(pass.cache_state().colors, 1);
    let stable = pass.cache_state();
    pass.encode(frame(), &binding).unwrap();
    assert_eq!(pass.cache_state(), stable);
    binding.token.revision += 1;
    binding.profile = self::binding(&corpus["profiles"][1]).profile;
    let second = pass
        .encode(frame(), &binding)
        .unwrap()
        .pixels
        .pixel(0, 0)
        .unwrap();
    assert!(
        old.upgrade().is_none(),
        "old profile allocation is released"
    );
    assert_ne!(
        first, second,
        "equal input pixels must not reuse old encoded RGB"
    );
    assert!(pass.cache_state().generation > stable.generation);
    let changed = pass.cache_state().generation;
    binding.scale = ScaleFactor::new(2, 1).unwrap();
    pass.encode(frame(), &binding).unwrap();
    assert!(pass.cache_state().generation > changed);
    let changed = pass.cache_state().generation;
    binding.bounds = PixelRect::new(100, 0, 640, 480).unwrap();
    pass.encode(frame(), &binding).unwrap();
    assert!(pass.cache_state().generation > changed);
    let changed = pass.cache_state().generation;
    binding.profile = self::binding(&corpus["profiles"][0]).profile;
    pass.encode(frame(), &binding).unwrap();
    assert!(
        pass.cache_state().generation > changed,
        "a changed exact profile is retired even before a caller changes the token"
    );
    pass.synchronize(None);
    assert_eq!(pass.cache_state().colors, 0);
    assert_eq!(pass.cache_state().packed_profiles, 0);
    assert!(!pass.cache_state().retained_profile);
    let retired = pass.cache_state();
    pass.synchronize(None);
    assert_eq!(pass.cache_state(), retired, "no-op owner absence is stable");
}

#[test]
fn required_vulkan_and_cpu_final_match_the_external_reference_and_retire_packing() {
    let corpus = corpus();
    let mut pass = FinalPass::default();
    for profile in corpus["profiles"].as_array().unwrap() {
        let binding = binding(profile);
        for source in profile["sources"].as_array().unwrap() {
            let space = if source["name"] == "srgb" {
                RgbProfile::Srgb
            } else {
                RgbProfile::DisplayP3
            };
            let rows = source["samples"].as_array().unwrap();
            let scene = image_scene(strip(rows, 255), space);
            let cpu = pass.scene(&scene, &binding, FinalBackend::Cpu).unwrap();
            let gpu = pass.scene(&scene, &binding, FinalBackend::Gpu).unwrap();
            assert_eq!(gpu.execution, "vulkan");
            assert!(pass.cache_state().packed_profiles > 0);
            for (index, row) in rows.iter().enumerate() {
                let wanted = rgb(&row["expected"], 255);
                expect(
                    cpu.pixels.pixel(index as u32, 0).unwrap(),
                    wanted,
                    ("cpu", &row["input"]),
                );
                expect(
                    gpu.pixels.pixel(index as u32, 0).unwrap(),
                    wanted,
                    ("vulkan", &row["input"]),
                );
            }
            let generation = pass.cache_state().generation;
            pass.scene(&scene, &binding, FinalBackend::Cpu).unwrap();
            assert!(pass.cache_state().generation > generation);
            assert_eq!(
                pass.cache_state().packed_profiles,
                0,
                "backend change releases GPU packing"
            );
        }
    }
    pass.retire();
    assert_eq!(pass.cache_state().packed_profiles, 0);
}
