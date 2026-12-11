//! Module: hexface.tests.hex_desktop_wayland_color
//! Purpose: Independently qualify working-color, alpha and placement before compositor encoding.
//! Created: 2026-12-11
//! Architecture: Known tiny SDK images and native geometry receipts exercise pure pixel output;
//! device transforms remain outside the client and physical output qualification stays separate.
use hexface::hex_desktop::{backdrop::ImageStyle, wayland_color};
use hexface::{
    color::RgbProfile,
    geometry::PixelDimensions,
    image::ImagePixels,
    surface::{CpuSurface, RgbaPixel},
    wayland::{Configure, Geometry},
};

fn ticket(width: u32, height: u32, scale: u32, transform: u32) -> Configure {
    Configure {
        surface: 7,
        output: 4,
        generation: 8,
        serial: 3,
        geometry: Geometry::new([width, height], scale, transform, true).unwrap(),
    }
}

fn image(color: RgbaPixel, profile: RgbProfile) -> ImagePixels {
    ImagePixels::new(
        CpuSurface::new(PixelDimensions::new(1, 1).unwrap(), color).unwrap(),
        profile,
    )
}

#[test]
fn srgb_buffers_are_declared_working_values_without_device_output_encoding() {
    let source = image(RgbaPixel::new(35, 123, 209, 255), RgbProfile::Srgb);
    let frame = wayland_color::render(
        &ticket(2, 1, 120, 0),
        RgbaPixel::BLACK,
        Some(&source),
        ImageStyle::Zoomed,
    )
    .unwrap();
    assert_eq!(frame.profile(), RgbProfile::Srgb);
    assert_eq!(frame.pixels(), &[0xff237bd1, 0xff237bd1]);
    assert_eq!(frame.status()["client_output_icc_encode"], false);
    assert_eq!(frame.status()["output_owner"], "compositor");
    assert_eq!(frame.status()["x11_root_publication"], false);
}

#[test]
fn translucent_srgb_is_composed_in_working_linear_light_and_keeps_premultiplied_alpha() {
    let source = image(RgbaPixel::new(255, 255, 255, 128), RgbProfile::Srgb);
    let opaque = wayland_color::render(
        &ticket(1, 1, 120, 0),
        RgbaPixel::BLACK,
        Some(&source),
        ImageStyle::Scaled,
    )
    .unwrap();
    let pixel = opaque.pixels()[0];
    assert_eq!(pixel >> 24, 255);
    assert!((187..=189).contains(&((pixel >> 16) & 255)));
    let transparent = wayland_color::render(
        &ticket(1, 1, 120, 0),
        RgbaPixel::TRANSPARENT,
        Some(&source),
        ImageStyle::Scaled,
    )
    .unwrap();
    assert_eq!(transparent.pixels()[0], 0x80808080);
    let hidden = image(RgbaPixel::new(255, 0, 255, 0), RgbProfile::Srgb);
    assert_eq!(
        wayland_color::render(
            &ticket(1, 1, 120, 0),
            RgbaPixel::new(12, 34, 56, 255),
            Some(&hidden),
            ImageStyle::Scaled
        )
        .unwrap()
        .pixels(),
        &[0xff0c2238]
    );
}

#[test]
fn display_p3_source_is_converted_to_srgb_before_the_compositor_owned_final_stage() {
    let source = image(RgbaPixel::new(180, 100, 60, 255), RgbProfile::DisplayP3);
    let frame = wayland_color::render(
        &ticket(1, 1, 120, 0),
        RgbaPixel::BLACK,
        Some(&source),
        ImageStyle::Scaled,
    )
    .unwrap();
    let p = frame.pixels()[0];
    assert_ne!(p, 0xffb4643c);
    // Independent P3->sRGB matrix/TRC calculation rounds to these eight-bit channels.
    assert!((191..=194).contains(&((p >> 16) & 255)));
    assert!((93..=96).contains(&((p >> 8) & 255)));
    assert!((45..=51).contains(&(p & 255)));
}

#[test]
fn centered_and_tiled_sources_keep_their_actual_placement_and_transform_receipts() {
    let source = image(RgbaPixel::new(255, 0, 0, 255), RgbProfile::Srgb);
    let centered = wayland_color::render(
        &ticket(3, 3, 120, 0),
        RgbaPixel::new(0, 0, 255, 255),
        Some(&source),
        ImageStyle::Centered,
    )
    .unwrap();
    assert_eq!(
        centered
            .pixels()
            .iter()
            .filter(|p| **p == 0xffff0000)
            .count(),
        1
    );
    assert_eq!(centered.pixels()[4], 0xffff0000);
    let tiled = wayland_color::render(
        &ticket(3, 3, 120, 0),
        RgbaPixel::BLACK,
        Some(&source),
        ImageStyle::Tiled,
    )
    .unwrap();
    assert!(tiled.pixels().iter().all(|p| *p == 0xffff0000));
    for scale in [120, 150, 180, 210, 240] {
        for transform in 0..8 {
            let t = ticket(4, 2, scale, transform);
            let frame =
                wayland_color::render(&t, RgbaPixel::new(4, 8, 12, 255), None, ImageStyle::None)
                    .unwrap();
            assert_eq!(
                frame.pixels().len(),
                (t.geometry.pixels[0] * t.geometry.pixels[1]) as usize
            );
            assert!(frame.pixels().iter().all(|p| *p == 0xff04080c));
        }
    }
}
